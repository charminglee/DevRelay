use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use windows_capture::capture::{CaptureControl, Context as CaptureContext, GraphicsCaptureApiHandler};
use windows_capture::encoder::{
    AudioSettingsBuilder,
    ContainerSettingsBuilder,
    ImageEncoder,
    ImageEncoderPixelFormat,
    ImageFormat,
    VideoEncoder,
    VideoSettingsBuilder,
    VideoSettingsSubType,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat,
    CursorCaptureSettings,
    DirtyRegionSettings,
    DrawBorderSettings,
    GraphicsCaptureItemType,
    MinimumUpdateIntervalSettings,
    SecondaryWindowSettings,
    Settings,
};
use windows_capture::window::Window;
use windows_sys::Win32::Storage::FileSystem::{FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE};

use super::{capture_target, check_size, displays, interactive};

const FIRST_FRAME: Duration = Duration::from_secs(4);

fn start<H>(
    window: Option<&str>,
    display: Option<&str>,
    handler: H,
) -> Result<(CaptureControl<H, anyhow::Error>, Value)>
where
    H: GraphicsCaptureApiHandler<Flags=H, Error=anyhow::Error>+Send+'static,
{
    ensure!(window.is_none() || display.is_none(), "窗口和显示器不能同时指定");
    interactive()?;

    let (control, meta) = if let Some(id) = window {
        let (hwnd, meta) = capture_target(id)?;
        (
            H::start_free_threaded(settings(Window::from_raw_hwnd(hwnd), handler)),
            meta,
        )
    } else {
        let target = displays()?
            .into_iter()
            .find(|d| match display {
                None | Some("primary") => d.primary,
                Some(id) => id == d.id,
            })
            .context("未找到指定显示器")?;
        let rect = target.rect;
        check_size(rect.right - rect.left, rect.bottom - rect.top)?;
        (
            H::start_free_threaded(settings(Monitor::from_raw_hmonitor(target.handle), handler)),
            json!({"display_id":target.id}),
        )
    };

    Ok((control.map_err(|e| anyhow!("启动图形捕获失败，{e}"))?, meta))
}

fn settings<H, T: TryInto<GraphicsCaptureItemType>>(item: T, handler: H) -> Settings<H, T> {
    Settings::new(
        item,
        CursorCaptureSettings::Default,
        DrawBorderSettings::Default,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        handler,
    )
}

fn validate(window: Option<&str>) -> Result<()> {
    interactive()?;
    if let Some(id) = window {
        capture_target(id)?;
    }
    Ok(())
}

struct Screenshot {
    ready: mpsc::Sender<Result<(u32, u32, Vec<u8>)>>,
}

impl GraphicsCaptureApiHandler for Screenshot {
    type Error = anyhow::Error;
    type Flags = Self;

    fn new(ctx: CaptureContext<Self>) -> Result<Self> {
        Ok(ctx.flags)
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<()> {
        let result = (|| -> Result<_> {
            let (width, height) = (frame.width(), frame.height());
            check_size(width as i32, height as i32)?;
            let buffer = frame.buffer()?;
            let mut packed = Vec::new();
            let pixels = buffer.as_nopadding_buffer(&mut packed);
            ensure!(
                pixels.as_chunks::<4>().0.iter().any(|p| p[..3] != [0, 0, 0]),
                "图像为全黑，窗口可能受保护或使用不支持的渲染方式"
            );
            let png =
                ImageEncoder::new(ImageFormat::Png, ImageEncoderPixelFormat::Bgra8)?.encode(pixels, width, height)?;
            ensure!(png.len() <= 8 * 1024 * 1024, "PNG 超过 8 MiB，请选择较小窗口");
            Ok((width, height, png))
        })();
        let _ = self.ready.send(result.map_err(|e| anyhow!("{e:#}")));
        control.stop();
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        let _ = self.ready.send(Err(anyhow!("捕获目标已关闭")));
        Ok(())
    }
}

pub fn capture(window: Option<&str>, display: Option<&str>) -> Result<Value> {
    let (ready, receiver) = mpsc::channel();
    let (control, mut meta) = start(window, display, Screenshot { ready })?;
    let Ok(result) = receiver.recv_timeout(FIRST_FRAME) else {
        control.stop()?;
        bail!("等待截图超时");
    };
    control.wait()?;
    let (width, height, png) = result?;
    validate(window)?;

    meta["capture_method"] = json!("Windows.Graphics.Capture");
    meta["width"] = json!(width);
    meta["height"] = json!(height);
    meta["captured_ms"] = json!(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis());

    Ok(
        json!({"content":[{"type":"image","mimeType":"image/png","data":STANDARD.encode(png)}],
        "structuredContent":meta,"isError":false}),
    )
}

struct Recording {
    window:   Option<String>,
    path:     PathBuf,
    fps:      u32,
    progress: Box<dyn Fn(u32, u32, u64, u64)+Send>,
    encoder:  Option<VideoEncoder>,
    size:     (u32, u32),
    frames:   u64,
    begin:    Option<Instant>,
    next:     Duration,
    warning:  Option<String>,
}

impl GraphicsCaptureApiHandler for Recording {
    type Error = anyhow::Error;
    type Flags = Self;

    fn new(ctx: CaptureContext<Self>) -> Result<Self> {
        Ok(ctx.flags)
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, control: InternalCaptureControl) -> Result<()> {
        let now = Instant::now();
        let elapsed = self.begin.map_or(Duration::ZERO, |t| now.duration_since(t));
        if elapsed < self.next {
            return Ok(());
        }
        let size = (frame.width(), frame.height());
        if let Err(e) = validate(self.window.as_deref()) {
            self.warning = Some(format!("{e:#}"));
            control.stop();
            return Ok(());
        }
        let encoder = if let Some(encoder) = &mut self.encoder {
            if self.size != size {
                self.warning = Some("捕获目标尺寸发生变化".into());
                control.stop();
                return Ok(());
            }
            encoder
        } else {
            check_size(size.0 as i32, size.1 as i32)?;
            self.size = size;
            let (w, h) = (size.0.next_multiple_of(2), size.1.next_multiple_of(2));
            self.encoder.insert(VideoEncoder::new(
                VideoSettingsBuilder::new(w, h)
                    .sub_type(VideoSettingsSubType::H264)
                    .frame_rate(self.fps)
                    .bitrate((w * h * self.fps / 5).clamp(500_000, 24_000_000)),
                AudioSettingsBuilder::default().disabled(true),
                ContainerSettingsBuilder::default(),
                &self.path,
            )?)
        };
        encoder.send_frame(frame)?;
        self.begin.get_or_insert(now);
        self.frames += 1;
        let tick = (elapsed.as_nanos() * u128::from(self.fps) / 1_000_000_000) as u64;
        self.next = Duration::from_secs(tick + 1) / self.fps;
        (self.progress)(
            size.0.next_multiple_of(2),
            size.1.next_multiple_of(2),
            self.frames,
            elapsed.as_millis() as u64,
        );
        Ok(())
    }

    fn on_closed(&mut self) -> Result<()> {
        self.warning = Some("捕获目标已关闭".into());
        Ok(())
    }
}

pub fn record(
    window: Option<&str>,
    display: Option<&str>,
    path: &Path,
    fps: u32,
    duration: Duration,
    stop: mpsc::Receiver<()>,
    progress: impl Fn(u32, u32, u64, u64)+Send+'static,
) -> Result<Value> {
    ensure!(window.is_some() != display.is_some(), "必须指定一个窗口或显示器");
    ensure!(
        (1..=30).contains(&fps) && !duration.is_zero() && duration <= Duration::from_secs(600),
        "录屏参数无效"
    );
    ensure!(
        matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "已取消启动录屏"
    );
    let recording = Recording {
        window: window.map(str::to_owned),
        path: path.to_owned(),
        fps,
        progress: Box::new(progress),
        encoder: None,
        size: (0, 0),
        frames: 0,
        begin: None,
        next: Duration::ZERO,
        warning: None,
    };
    // 编码器按路径重新打开文件，期间禁止替换这个新文件。
    let guard = fs::File::options()
        .write(true)
        .create_new(true)
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
        .context("无法新建录屏文件")?;
    let result = (|| {
        let (control, _) = start(window, display, recording)?;
        let state = control.callback();
        let waiting = Instant::now();
        let reason = loop {
            if control.is_finished() {
                break "source_lost";
            }
            let begin = state.lock().begin;
            let left = match begin {
                Some(t) => duration.saturating_sub(t.elapsed()),
                None => FIRST_FRAME.saturating_sub(waiting.elapsed()),
            };
            if left.is_zero() {
                break "duration";
            }
            if !matches!(
                stop.recv_timeout(left.min(Duration::from_millis(100))),
                Err(RecvTimeoutError::Timeout)
            ) {
                break "stop";
            }
            if let Err(e) = validate(window) {
                state.lock().warning = Some(format!("{e:#}"));
                break "source_lost";
            }
        };
        // 先等库结束回调，防止最后一帧和文件收尾并发。
        control.stop()?;
        let mut recording = state.lock();
        let elapsed = recording.begin.context("录屏未收到有效首帧")?.elapsed();
        recording.encoder.take().context("录屏未启动")?.finish()?;
        let (w, h) = recording.size;
        let bytes = guard.metadata()?.len();
        ensure!(bytes > 0, "录屏文件为空");
        Ok(
            json!({"reason":reason,"warning":recording.warning,"bytes":bytes,"frames":recording.frames,"duration_ms":elapsed.as_millis(),
            "width":w.next_multiple_of(2),"height":h.next_multiple_of(2)}),
        )
    })();
    drop(guard);
    result.inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}
