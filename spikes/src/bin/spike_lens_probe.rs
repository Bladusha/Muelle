//! Verify an optical shift against our own generated stripes, never the desktop.
//! No screenshots leave this program; it reports the measured best translation.
use anyhow::{Result, bail};
use std::{
    mem::{size_of, size_of_val},
    time::{Duration, Instant},
};
use windows::{
    UI::{
        Color,
        Composition::{Compositor, ContainerVisual},
    },
    Win32::{
        Foundation::HWND,
        Graphics::{
            Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmFlush, DwmSetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, HDC, HGDIOBJ, SelectObject,
            },
        },
        System::WinRT::{
            Composition::ICompositorDesktopInterop, CreateDispatcherQueueController, DQTAT_COM_STA,
            DQTYPE_THREAD_CURRENT, DispatcherQueueOptions,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, DispatchMessageW, GetSystemMetrics, MSG, PM_REMOVE,
                PeekMessageW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNOACTIVATE, ShowWindow,
                WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

const W: i32 = 244;
const H: i32 = 172;
const X_PLAIN: usize = 53;
const X_SHIFT: usize = 181;
const SHIFT: i32 = 8;
const TOP: usize = 24;
const BOT: usize = 144;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, destination: HDC, flags: u32) -> BOOL;
}

struct OwnedWindow(HWND);
impl Drop for OwnedWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

fn window(x: i32, y: i32, title: windows::core::PCWSTR, margin: i32) -> Result<OwnedWindow> {
    let own = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            w!("STATIC"),
            title,
            WS_POPUP,
            x - margin,
            y - margin,
            W + 2 * margin,
            H + 2 * margin,
            None,
            None,
            None,
            None,
        )
    }?;
    Ok(OwnedWindow(own))
}

fn rect(
    c: &Compositor,
    node: &ContainerVisual,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    brush: &windows::UI::Composition::CompositionBrush,
) -> windows::core::Result<()> {
    let item = c.CreateSpriteVisual()?;
    item.SetSize(Vector2::new(w, h))?;
    item.SetOffset(Vector3::new(x, y, 0.0))?;
    item.SetBrush(brush)?;
    node.Children()?.InsertAtTop(&item)
}

fn pump(duration: Duration) {
    let started = Instant::now();
    loop {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let _ = DwmFlush();
        }
        if started.elapsed() >= duration {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

fn rows_of_own_generated_window(hwnd: HWND) -> Result<(Vec<f32>, Vec<f32>)> {
    // Limit pixel reading to this short-lived fixture HWND. No screen DC is
    // created, and no display/window frame data is written to a file.
    let mut bits = std::ptr::null_mut();
    let mut info = BITMAPINFO::default();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: W,
        biHeight: -H,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(dc, HGDIOBJ(bitmap.0));
        let painted = PrintWindow(hwnd, dc, 2).as_bool();
        let data = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (W * H) as usize);
        let series = |x: usize| {
            (0..H as usize)
                .map(|row| {
                    (x - 3..=x + 3)
                        .map(|col| {
                            let [b, g, r, _] = data[row * W as usize + col];
                            f32::from(r) * 0.2126 + f32::from(g) * 0.7152 + f32::from(b) * 0.0722
                        })
                        .sum::<f32>()
                        / 7.0
                })
                .collect::<Vec<_>>()
        };
        let observed = painted.then(|| (series(X_PLAIN), series(X_SHIFT)));
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(dc);
        observed.ok_or_else(|| anyhow::anyhow!("PrintWindow unavailable for owned test fixture"))
    }
}

fn measured(a: &[f32], b: &[f32]) -> Result<(i32, f32, f32)> {
    let contrast = |v: &[f32]| {
        let (lo, hi) = v[TOP..BOT]
            .iter()
            .fold((255.0_f32, 0.0_f32), |(lo, hi), &x| (lo.min(x), hi.max(x)));
        hi - lo
    };
    if contrast(a) < 24.0 || contrast(b) < 24.0 {
        bail!(
            "window-only sample did not return real stripe pixels: {:.1}, {:.1}",
            contrast(a),
            contrast(b)
        );
    }
    let error = |delta: i32| {
        (TOP..BOT)
            .map(|y| (a[(y as i32 - delta) as usize] - b[y]).powi(2))
            .sum::<f32>()
            / (BOT - TOP) as f32
    };
    let best = (-14..=14)
        .min_by(|&x, &y| error(x).total_cmp(&error(y)))
        .expect("fixed range");
    Ok((best, error(0), error(best)))
}

fn main() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _queue = unsafe {
        CreateDispatcherQueueController(DispatcherQueueOptions {
            dwSize: size_of::<DispatcherQueueOptions>() as u32,
            threadType: DQTYPE_THREAD_CURRENT,
            apartmentType: DQTAT_COM_STA,
        })
    }?;
    let c = Compositor::new()?;
    let inter: ICompositorDesktopInterop = c.cast()?;
    let (x, y) = unsafe {
        (
            (GetSystemMetrics(SM_CXSCREEN) - W) / 2,
            (GetSystemMetrics(SM_CYSCREEN) - H) / 2,
        )
    };
    let source = window(x, y, w!("Muelle lens synthetic stripes"), 24)?;
    let lens = window(x, y, w!("Muelle lens probe: owned test card"), 0)?;
    let flag = BOOL(1);
    unsafe {
        DwmSetWindowAttribute(
            lens.0,
            DWMWA_USE_HOSTBACKDROPBRUSH,
            (&flag as *const BOOL).cast(),
            size_of_val(&flag) as u32,
        )
    }?;

    let source_root = c.CreateContainerVisual()?;
    let pattern = [7_i32, 17, 11, 23, 9, 13, 20, 7, 10, 16];
    let mut iy = 0;
    for (i, h) in pattern.into_iter().cycle().enumerate() {
        if iy >= H + 48 {
            break;
        }
        let v = if i % 2 == 0 { 14 } else { 238 };
        let brush = c.CreateColorBrushWithColor(Color {
            A: 255,
            R: v,
            G: v,
            B: v,
        })?;
        rect(
            &c,
            &source_root,
            0.0,
            iy as f32,
            (W + 48) as f32,
            h as f32,
            &brush.cast()?,
        )?;
        iy += h;
    }
    let source_target = unsafe { inter.CreateDesktopWindowTarget(source.0, true) }?;
    source_target.SetRoot(&source_root)?;
    let lens_root = c.CreateContainerVisual()?;
    let plain = c.CreateHostBackdropBrush()?;
    let translated = muelle_shell::glass_fx::try_translated_host_brush(&c, 0.0, SHIFT as f32)?;
    rect(
        &c,
        &lens_root,
        0.0,
        0.0,
        (W / 2) as f32,
        H as f32,
        &plain.cast()?,
    )?;
    rect(
        &c,
        &lens_root,
        (W / 2) as f32,
        0.0,
        (W / 2) as f32,
        H as f32,
        &translated,
    )?;
    let lens_target = unsafe { inter.CreateDesktopWindowTarget(lens.0, true) }?;
    lens_target.SetRoot(&lens_root)?;

    unsafe {
        let _ = ShowWindow(source.0, SW_SHOWNOACTIVATE);
        let _ = ShowWindow(lens.0, SW_SHOWNOACTIVATE);
    }
    pump(Duration::from_millis(650));
    let (a, b) = rows_of_own_generated_window(lens.0)?;
    let (best, zero_error, best_error) = measured(&a, &b)?;
    println!("Stripe shift: {best}px, baseline MSE {zero_error:.1}, aligned MSE {best_error:.1}");
    if (best - SHIFT).abs() > 1 || zero_error < best_error * 2.0 + 25.0 {
        bail!("host effect factory exists but a real 8px shift is not proven");
    }
    println!("HOST_AFFINE_SHIFT_VERIFIED");
    Ok(())
}
