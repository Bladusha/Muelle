//! Opt-in live lens coordinator; no capture before OS picker AND own consent.
use super::{
    App,
    lens_capture::{CaptureFrames, PendingMonitorPick, VerifiedMonitor, Wake, rect_size},
};
use anyhow::{Context, Result, bail, ensure};
use muelle_config::Appearance;
use muelle_shell::{
    dock_link::LensCaptureState as Status,
    lens_gpu::{LensDevice, LensTarget},
    system,
};
use std::{
    cell::RefCell,
    process,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Graphics::Capture::GraphicsCaptureSession,
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        UI::WindowsAndMessaging::{
            GetWindowDisplayAffinity, GetWindowThreadProcessId, IDYES, MB_ICONQUESTION,
            MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW, PostMessageW,
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WINDOW_DISPLAY_AFFINITY, WM_APP,
        },
    },
    core::{PCWSTR, w},
};

pub(super) const PREFLIGHT: u32 = WM_APP + 28;
pub(super) const WAKE: u32 = WM_APP + 29;

static STATUS: AtomicUsize = AtomicUsize::new(Status::Disconnected as usize);
thread_local! { static STATE:RefCell<Controller>=RefCell::new(Controller::default()); }

pub(super) fn status() -> usize {
    STATUS.load(Ordering::Acquire)
}
fn publish(status: Status) {
    STATUS.store(status as usize, Ordering::Release);
}

struct DisplayExclusion {
    hwnd: HWND,
    previous: u32,
}
impl DisplayExclusion {
    fn new(hwnd: HWND) -> Result<Self> {
        ensure!(
            system::is_windows_11(),
            "visual exclusion requires supported Windows"
        );
        let mut previous = 0;
        unsafe { GetWindowDisplayAffinity(hwnd, &mut previous)? }
        let ours = Self { hwnd, previous };
        unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)? }
        let mut active = 0;
        unsafe { GetWindowDisplayAffinity(hwnd, &mut active)? }
        ensure!(
            active == WDA_EXCLUDEFROMCAPTURE.0,
            "capture feedback exclusion was not confirmed"
        );
        Ok(ours)
    }
}
impl Drop for DisplayExclusion {
    fn drop(&mut self) {
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(self.hwnd, Some(&mut pid));
            if pid == process::id() {
                let _ = SetWindowDisplayAffinity(self.hwnd, WINDOW_DISPLAY_AFFINITY(self.previous));
            }
        }
    }
}

struct Pending {
    native: PendingMonitorPick,
    expected: RECT,
    display_name: String,
}
struct Live {
    verified: VerifiedMonitor,
    frames: Option<CaptureFrames>,
    exclusion: Option<DisplayExclusion>,
    target: Option<LensTarget>,
    row: Vec<[f32; 4]>,
    uploaded_row: Option<(u64, [u32; 2])>,
    last_draw: Option<Instant>,
    surface_bound: bool,
    started_at: Option<Instant>,
}
impl Live {
    fn pause(&mut self) {
        self.frames.take();
        self.target.take();
        self.exclusion.take();
        self.row.clear();
        self.uploaded_row = None;
        self.last_draw = None;
        self.surface_bound = false;
        self.started_at = None;
    }
}

#[derive(Default)]
struct Controller {
    device: Option<LensDevice>,
    pending: Option<Pending>,
    live: Option<Live>,
    device_unavailable: bool,
}

fn allowed(app: &App) -> bool {
    app.config.appearance == Appearance::LiquidGlass && app.config.glass.lens.enabled
}

fn capture_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        system::is_windows_11() && GraphicsCaptureSession::IsSupported().unwrap_or(false)
    })
}

fn wake(hwnd: HWND) -> Wake {
    let hwnd = hwnd.0 as isize;
    Arc::new(move || unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WAKE, WPARAM(0), LPARAM(0));
    })
}

pub(super) fn armed() -> bool {
    STATE.with(|slot| slot.try_borrow().is_ok_and(|state| state.live.is_some()))
}

pub(super) fn preflight(app: &mut App) -> Result<()> {
    STATE.with(|slot| {
        let mut state = slot.borrow_mut();
        if state.pending.is_some() || state.live.is_some() {
            return Ok(());
        }
        if !allowed(app) || !capture_supported() || state.device_unavailable {
            publish(Status::Unsupported);
            return Ok(());
        }
        // A status view must not create another D3D device on a weak PC.
        // Probe the adapter only once someone actually confirms the monitor.
        publish(Status::Ready);
        Ok(())
    })
}

pub(super) fn pick(app: &mut App, width: usize, height: usize) -> Result<()> {
    preflight(app)?;
    if status() != Status::Ready as usize {
        return Ok(());
    }
    STATE.with(|slot| {
        let mut state = slot.borrow_mut();
        let screen = app
            .stage
            .as_ref()
            .context("dock display is not ready")?
            .key
            .screen;
        let size = rect_size(screen)?;
        if width != size.Width as usize || height != size.Height as usize {
            // Different explicitly chosen monitor, not the current dock.
            let notice = w!("Сначала перемести док на выбранный экран. Сейчас захват не начался.");
            unsafe {
                let _ = MessageBoxW(
                    Some(app.input),
                    notice,
                    w!("Чистая линза"),
                    MB_TOPMOST | MB_SETFOREGROUND,
                );
            }
            return Ok(());
        }
        let displays = system::displays::connected();
        let display = displays
            .iter()
            .find(|display| display.monitor.screen == screen)
            .context("dock monitor is no longer connected")?;
        let sizes = displays
            .iter()
            .filter_map(|display| rect_size(display.monitor.screen).ok())
            .collect::<Vec<_>>();
        let native = PendingMonitorPick::begin(app.input, screen, &sizes, wake(app.input))?;
        state.pending = Some(Pending {
            native,
            expected: screen,
            display_name: display.name.clone(),
        });
        publish(Status::Choosing);
        Ok(())
    })
}

fn prompt(app: &App, display: &str, item: &str, rect: RECT) -> bool {
    let trim = |s: &str| {
        s.chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect::<String>()
    };
    let message = format!(
        "Выбранный источник Windows: «{}».\n\nПодтверди, что это ВЕСЬ экран «{}» ({} × {}), а не окно, развернутое на весь экран. Если не уверен, нажми «Нет».\n\nЛинза обработает пиксели на видеокарте, ничего не запишет и не отправит. Индикатор захвата Windows останется. Док может отсутствовать в записи экрана.",
        trim(item),
        trim(display),
        rect.right - rect.left,
        rect.bottom - rect.top
    );
    let text = message.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    unsafe {
        MessageBoxW(
            Some(app.input),
            PCWSTR(text.as_ptr()),
            w!("Подтверди выбор экрана"),
            MB_YESNO | MB_TOPMOST | MB_SETFOREGROUND | MB_ICONQUESTION,
        ) == IDYES
    }
}

fn clear_view(app: &App) -> Result<()> {
    if let Some(stage) = &app.stage {
        let _ = stage.scene.prepare_gpu_lens(false)?;
    }
    Ok(())
}

pub(super) fn stop(app: &mut App) -> Result<()> {
    STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        if s.pending.is_some() || s.live.is_some() {
            publish(Status::Stopping)
        }
        s.pending.take();
        s.live.take();
        s.device.take();
        publish(
            if allowed(app) && capture_supported() && !s.device_unavailable {
                Status::Ready
            } else {
                Status::Disconnected
            },
        );
    });
    clear_view(app)
}

fn poll_picker(app: &mut App) -> Result<()> {
    STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        let Some(pending) = s.pending.as_mut() else {
            return Ok(());
        };
        let Some(choice) = pending.native.take_result() else {
            return Ok(());
        };
        let display_name = pending.display_name.clone();
        let expected = pending.expected;
        s.pending.take();
        let Ok(chosen) = choice else {
            publish(Status::Ready);
            return Ok(());
        };
        let live_rect = app
            .stage
            .as_ref()
            .context("dock display was closed")?
            .key
            .screen;
        if !allowed(app) || live_rect != expected {
            publish(Status::Ready);
            return Ok(());
        }
        publish(Status::Confirming);
        if !prompt(app, &display_name, &chosen.name, expected) {
            publish(Status::Ready);
            return Ok(());
        }
        let verified = chosen.confirm_entire_display(true, live_rect)?;
        if s.device.is_none() {
            match LensDevice::new() {
                Ok(device) => s.device = Some(device),
                Err(e) => {
                    s.device_unavailable = true;
                    publish(Status::Unsupported);
                    muelle_shell::log::line(&format!("lens GPU unavailable: {e}"));
                    return Ok(());
                }
            }
        }
        s.live = Some(Live {
            verified,
            frames: None,
            exclusion: None,
            target: None,
            row: Vec::new(),
            uploaded_row: None,
            last_draw: None,
            surface_bound: false,
            started_at: None,
        });
        publish(Status::Starting);
        Ok(())
    })
}

pub(super) fn on_wake(app: &mut App) -> Result<()> {
    if let Err(e) = poll_picker(app) {
        publish(Status::Ready);
        return Err(e);
    }
    tick(app, true)
}

pub(super) fn tick(app: &mut App, new_frame: bool) -> Result<()> {
    if !allowed(app) {
        let pending = STATE.with(|s| {
            s.try_borrow()
                .is_ok_and(|v| v.pending.is_some() || v.live.is_some())
        });
        if pending {
            stop(app)?;
        }
        return Ok(());
    }
    let result = STATE.with(|slot| -> Result<()> {
        let mut holder = slot.borrow_mut();
        let state = &mut *holder;
        let (Some(device), Some(live)) = (&state.device, &mut state.live) else {
            return Ok(());
        };
        let stage = app.stage.as_ref().context("dock display disconnected")?;
        let monitor = live.verified.monitor_rect();
        ensure!(
            monitor == stage.key.screen,
            "dock moved to a different display"
        );
        let lens = app.config.glass.lens.sanitized();
        let (bend, spectral) = (
            lens.max_shift_dip() * stage.scale,
            f32::from(lens.dispersion) * 0.02 * stage.scale,
        );
        // Never acquire while the pane is hidden, sliding out, or rendering
        // has been disarmed. The in-memory chosen item survives a short hide,
        // but the capture session and affinity do not.
        if app.fullscreen || app.slide.value > 0.015 || (bend <= 0.01 && spectral <= 0.01) {
            if live.frames.is_some() {
                live.pause();
                clear_view(app)?;
            }
            publish(Status::Starting);
            return Ok(());
        }
        if !stage.scene.prepare_gpu_lens(true)? {
            bail!("this dock cannot show lens output")
        }
        let zone = stage.window_zone;
        ensure!(
            zone.left >= monitor.left
                && zone.top >= monitor.top
                && zone.right <= monitor.right
                && zone.bottom <= monitor.bottom,
            "dock sampling rectangle extends outside the chosen monitor"
        );
        let size = [
            (zone.right - zone.left) as u32,
            (zone.bottom - zone.top) as u32,
        ];
        let offset = [
            (zone.left - monitor.left) as u32,
            (zone.top - monitor.top) as u32,
        ];
        let content = [
            (monitor.right - monitor.left) as u32,
            (monitor.bottom - monitor.top) as u32,
        ];
        if live.target.as_ref().is_none_or(|v| v.size() != size) {
            live.target = Some(device.create_target(&app.gfx.compositor, size)?);
            live.uploaded_row = None;
            live.surface_bound = false;
        }
        if live.frames.is_none() {
            let exclusion = DisplayExclusion::new(app.visual)?;
            let capture =
                CaptureFrames::start(device.device(), live.verified.clone(), wake(app.input))?;
            live.exclusion = Some(exclusion);
            live.frames = Some(capture);
            live.started_at = Some(Instant::now());
            publish(Status::Starting);
        }
        if !new_frame {
            return Ok(());
        }
        let frames = live.frames.as_ref().context("no capture frames")?;
        let Some(frame) = frames.take_latest()? else {
            return Ok(());
        };
        if live
            .last_draw
            .is_some_and(|last| last.elapsed() < Duration::from_millis(32))
        {
            return Ok(());
        }
        let Some((params, row_changed)) = stage.scene.gpu_lens_uniforms(
            size,
            lens.width_dip() * stage.scale,
            bend.min(8.0),
            spectral.min(2.0),
            live.uploaded_row,
            &mut live.row,
        ) else {
            return Ok(());
        };
        let target = live.target.as_ref().context("no swapchain target")?;
        if let Some(key) = row_changed {
            device.update_edge_row(target, &live.row)?;
            live.uploaded_row = Some(key);
        }
        if device.draw(target, frame.texture(), offset, content, &params, None)? {
            live.last_draw = Some(Instant::now());
            if !live.surface_bound || !stage.scene.gpu_lens_visible() {
                ensure!(
                    stage.scene.show_gpu_lens(&target.brush, size)?,
                    "dock lens overlay unavailable"
                );
                live.surface_bound = true;
                publish(Status::Active);
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        let _ = stop(app);
        muelle_shell::log::line(&format!("lens stopped; DWM fallback: {e}"));
    }
    Ok(())
}
