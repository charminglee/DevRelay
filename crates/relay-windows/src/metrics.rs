use std::collections::BTreeMap;
use std::io;
use std::mem::size_of;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::time::Duration;

use anyhow::{Result, ensure};
use serde_json::{Value, json};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1};
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::Performance::*;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use crate::wide;

fn cpu() -> Result<(u64, u64)> {

    let mut idle = FILETIME::default();

    let mut kernel = FILETIME::default();

    let mut user = FILETIME::default();

    ensure!(
        unsafe {

            GetSystemTimes(&mut idle, &mut kernel, &mut user)
        } != 0,
        io::Error::last_os_error()
    );

    let ticks = |t: FILETIME| u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime);

    Ok((ticks(idle), ticks(kernel) + ticks(user)))
}

fn ram() -> Result<Value> {

    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };

    ensure!(
        unsafe {

            GlobalMemoryStatusEx(&mut m)
        } != 0,
        io::Error::last_os_error()
    );

    Ok(
        json!({"total_bytes":m.ullTotalPhys,"available_bytes":m.ullAvailPhys,"used_bytes":m.ullTotalPhys-m.ullAvailPhys,"percent":m.dwMemoryLoad}),
    )
}

fn disk(dir: &Path) -> Result<Value> {

    let mut free = 0;

    let mut total = 0;

    let target = dir.ancestors().find(|p| p.is_dir()).unwrap_or(dir);

    ensure!(
        unsafe {

            GetDiskFreeSpaceExW(wide(target).as_ptr(), &mut free, &mut total, null_mut())
        } != 0,
        io::Error::last_os_error()
    );

    Ok(json!({"path":target,"total_bytes":total,"available_bytes":free}))
}

fn power() -> Result<Value> {

    let mut p = SYSTEM_POWER_STATUS::default();

    ensure!(
        unsafe {

            GetSystemPowerStatus(&mut p)
        } != 0,
        io::Error::last_os_error()
    );

    Ok(json!({"ac":(p.ACLineStatus<2).then_some(p.ACLineStatus==1),
        "battery_percent":(p.BatteryLifePercent<=100).then_some(p.BatteryLifePercent),
        "has_battery":(p.BatteryFlag!=255).then_some(p.BatteryFlag&128==0),
        "battery_saver":p.SystemStatusFlag!=0}))
}

struct Counters {
    query:  PDH_HQUERY,
    engine: PDH_HCOUNTER,
    memory: PDH_HCOUNTER,
}

impl Drop for Counters {
    fn drop(&mut self) {

        unsafe {

            PdhCloseQuery(self.query);
        }
    }
}

impl Counters {
    fn begin() -> Result<Self> {

        let mut q = null_mut();

        let code = unsafe {

            PdhOpenQueryW(null(), 0, &mut q)
        };

        ensure!(code == 0, "打开性能计数器失败 {code:#x}");

        let mut counters = Self {
            query:  q,
            engine: null_mut(),
            memory: null_mut(),
        };

        unsafe {

            PdhAddEnglishCounterW(
                q,
                wide(r"\GPU Engine(*)\Utilization Percentage").as_ptr(),
                0,
                &mut counters.engine,
            );

            PdhAddEnglishCounterW(
                q,
                wide(r"\GPU Adapter Memory(*)\Dedicated Usage").as_ptr(),
                0,
                &mut counters.memory,
            );

            let code = PdhCollectQueryData(q);

            ensure!(code == 0, "GPU 性能计数器不可用 {code:#x}");
        }

        Ok(counters)
    }

    fn values(handle: PDH_HCOUNTER) -> Vec<(String, f64)> {

        if handle.is_null() {

            return Vec::new();
        }

        let mut count = 0;

        let mut size = 0;

        let format = PDH_FMT_DOUBLE;

        let code = unsafe {

            PdhGetFormattedCounterArrayW(handle, format, &mut size, &mut count, null_mut())
        };

        if code != PDH_MORE_DATA || size == 0 || size > 64 * 1024 * 1024 {

            return Vec::new();
        }

        let words = (size as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());

        let mut buffer = vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); words];

        let code = unsafe {

            PdhGetFormattedCounterArrayW(handle, format, &mut size, &mut count, buffer.as_mut_ptr())
        };

        if code != 0 || count as usize > words {

            return Vec::new();
        }

        let end = buffer.as_ptr_range().end as usize;

        let mut out = Vec::new();

        for item in &buffer[..count as usize] {

            let ptr = item.szName as usize;

            if item.FmtValue.CStatus > 1 || ptr < buffer.as_ptr() as usize || ptr >= end || !ptr.is_multiple_of(2) {

                continue;
            }

            // PDH 将实例名写在同一块缓冲区内，读取范围不超过调用者分配的容量。
            let raw = unsafe {

                std::slice::from_raw_parts(item.szName, (end - ptr) / 2)
            };

            let name = String::from_utf16_lossy(&raw[..raw.iter().position(|v| *v == 0).unwrap_or(raw.len())]);

            let value = unsafe {

                item.FmtValue.Anonymous.doubleValue
            };

            if value.is_finite() && value >= 0.0 {

                out.push((name.to_ascii_lowercase(), value));
            }
        }

        out
    }
}

fn pci_slot(luid: windows::Win32::Foundation::LUID) -> Option<String> {

    use windows::Wdk::Graphics::Direct3D::*;

    let mut handle = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter:    0,
    };

    unsafe {

        D3DKMTOpenAdapterFromLuid(&mut handle)
    }
    .ok()
    .ok()?;

    let mut address = D3DKMT_ADAPTERADDRESS::default();

    let mut request = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle.hAdapter,
        Type: KMTQAITYPE_ADAPTERADDRESS,
        pPrivateDriverData: std::ptr::from_mut(&mut address).cast(),
        PrivateDriverDataSize: size_of::<D3DKMT_ADAPTERADDRESS>() as u32,
    };

    let status = unsafe {

        D3DKMTQueryAdapterInfo(&mut request)
    };

    let _ = unsafe {

        D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: handle.hAdapter,
        })
    };

    status.ok().ok()?;

    if address.BusNumber == u32::MAX || address.DeviceNumber > 31 || address.FunctionNumber > 7 {

        return None;
    }

    Some(format!(
        "{}:{}:{}",
        address.BusNumber, address.DeviceNumber, address.FunctionNumber
    ))
}

fn adapters(counters: Result<Counters>) -> Result<Value> {

    let mut engine = vec![];

    let mut memory = vec![];

    let mut reason = None;

    match counters {
        Ok(c)
            if unsafe {

                PdhCollectQueryData(c.query)
            } == 0 =>
        {

            engine = Counters::values(c.engine);

            memory = Counters::values(c.memory);
        },
        Err(e) => reason = Some(e.to_string()),
        _ => reason = Some("GPU 采样失败".to_owned()),
    }

    let factory: IDXGIFactory1 = unsafe {

        CreateDXGIFactory1()?
    };

    let mut devices = BTreeMap::new();

    for index in 0..64 {

        let Ok(adapter) = (unsafe {

            factory.EnumAdapters1(index)
        }) else {

            break;
        };

        let desc = unsafe {

            adapter.GetDesc1()?
        };

        if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {

            continue;
        }

        let name = String::from_utf16_lossy(&desc.Description)
            .trim_end_matches('\0')
            .to_owned();

        let luid = format!(
            "luid_0x{:08x}_0x{:08x}_",
            desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart
        );

        let mut utilization = BTreeMap::new();

        for (instance, usage) in &engine {

            if let Some((_, id)) = instance.split_once(&luid) {

                *utilization.entry(id).or_insert(0.0) += usage;
            }
        }

        let percent = utilization.into_values().reduce(f64::max).map(|v| v.min(100.0));

        let bytes = memory
            .iter()
            .filter(|(instance, _)| instance.contains(&luid))
            .map(|(_, val)| *val as u64)
            .reduce(|l, r| l + r);

        let missing = if percent.is_none() || bytes.is_none() {

            Some(
                reason
                    .as_deref()
                    .unwrap_or("当前驱动或登录会话没有返回相应 GPU 引擎或显存计数器"),
            )
        } else {

            None
        };

        let pci = pci_slot(desc.AdapterLuid);

        let id = (
            desc.VendorId,
            desc.DeviceId,
            pci.clone().unwrap_or_else(|| luid.clone()),
        );

        let device = json!({"name":name,"percent":percent,"dedicated_bytes":desc.DedicatedVideoMemory,
            "dedicated_used_bytes":bytes,"unavailable":missing,"pci":pci,"luid":luid,"flags":desc.Flags});

        let score = u8::from(percent.is_some()) + u8::from(bytes.is_some());

        if devices.get(&id).is_none_or(|(old, _)| score > *old) {

            devices.insert(id, (score, device));
        }
    }

    ensure!(!devices.is_empty(), "未找到可枚举的硬件显卡");

    let physical = devices
        .iter()
        .filter_map(|((vendor, device, _), (_, v))| v["pci"].is_string().then_some((*vendor, *device)))
        .collect::<std::collections::BTreeSet<_>>();

    let gpus = devices
        .into_iter()
        .filter_map(|((vendor, device, _), (score, gpu))| {

            if score == 0 && gpu["pci"].is_null() && physical.contains(&(vendor, device)) {

                return None;
            }

            Some(gpu)
        })
        .collect::<Vec<_>>();

    Ok(json!(gpus))
}

pub fn sample(dir: &Path) -> Value {

    let counters = Counters::begin();

    let start = cpu();

    std::thread::sleep(Duration::from_millis(250));

    let usage = (|| -> Result<Value> {

        let (idle, total) = start?;

        let (end_idle, end_total) = cpu()?;

        let elapsed = end_total.saturating_sub(total);

        ensure!(elapsed != 0, "CPU 采样区间过短");

        let busy = elapsed.saturating_sub(end_idle.saturating_sub(idle));

        Ok(json!(busy as f64 * 100.0 / elapsed as f64))
    })();

    let mut result = json!({"unavailable":{}});

    for (name, value) in [
        ("cpu_percent", usage),
        ("memory", ram()),
        ("disk", disk(dir)),
        ("power", power()),
        ("gpus", adapters(counters)),
    ] {

        match value {
            Ok(value) => result[name] = value,
            Err(e) => {

                result[name] = Value::Null;

                result["unavailable"][name] = json!(e.to_string());
            },
        }
    }

    result
}
