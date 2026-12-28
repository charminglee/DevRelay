use std::sync::mpsc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::Imaging::SoftwareBitmap;
use windows::Graphics::SizeInt32;
use windows::Storage::Streams::{Buffer, DataReader};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::CreateDirect3D11DeviceFromDXGIDevice;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::{Interface, factory};

use super::{check_size, encode};

fn device() -> Result<IDirect3DDevice> {

    let mut d3d = None;

    unsafe {

        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut d3d),
            None,
            None,
        )?;

        let dxgi = d3d.context("未创建 Direct3D 设备")?.cast::<IDXGIDevice>()?;

        Ok(CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?)
    }
}

fn frame(hwnd: HWND) -> Result<(SizeInt32, Vec<u8>)> {

    ensure!(GraphicsCaptureSession::IsSupported()?, "系统不支持窗口图形捕获");

    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;

    let item: GraphicsCaptureItem = unsafe {

        interop.CreateForWindow(hwnd)?
    };

    let size = item.Size()?;

    check_size(size.Width, size.Height)?;

    let device = device()?;

    let pool =
        Direct3D11CaptureFramePool::CreateFreeThreaded(&device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 1, size)?;

    let session = pool.CreateCaptureSession(&item)?;

    let (send, receive) = mpsc::sync_channel(1);

    let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {

        let _ = send.try_send(());

        Ok(())
    }))?;

    let result = (|| -> Result<_> {

        session.StartCapture()?;

        receive.recv_timeout(Duration::from_secs(3)).context("等待窗口帧超时")?;

        let frame = pool.TryGetNextFrame()?;

        ensure!(frame.ContentSize()? == size, "捕获期间窗口尺寸发生变化");

        let bitmap = SoftwareBitmap::CreateCopyFromSurfaceAsync(&frame.Surface()?)?.join()?;

        ensure!(
            bitmap.PixelWidth()? == size.Width && bitmap.PixelHeight()? == size.Height,
            "窗口帧尺寸异常"
        );

        Ok(bitmap)
    })();

    let _ = pool.RemoveFrameArrived(token);

    let _ = session.Close();

    let _ = pool.Close();

    let bitmap = result?;

    let len = (size.Width * size.Height * 4) as u32;

    let buffer = Buffer::Create(len)?;

    bitmap.CopyToBuffer(&buffer)?;

    let mut bgra = vec![0; len as usize];

    DataReader::FromBuffer(&buffer)?.ReadBytes(&mut bgra)?;

    Ok((size, bgra))
}

pub(super) fn capture(hwnd: windows_sys::Win32::Foundation::HWND) -> Result<(i32, i32, Vec<u8>)> {

    unsafe {

        RoInitialize(RO_INIT_MULTITHREADED)?;
    }

    let result = frame(HWND(hwnd));

    unsafe {

        RoUninitialize();
    }

    let (size, bgra) = result?;

    let png = encode(size.Width as u32, size.Height as u32, &bgra)?;

    Ok((size.Width, size.Height, png))
}
