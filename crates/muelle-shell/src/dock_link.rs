//! How other Muelle processes talk to the running dock.

use windows::{
    Win32::{
        Foundation::{LPARAM, WPARAM},
        UI::WindowsAndMessaging::{
            FindWindowW, PostMessageW, RegisterWindowMessageW, SPI_SETDESKWALLPAPER,
            WM_SETTINGCHANGE,
        },
    },
    core::{PCWSTR, w},
};

pub const DOCK_WINDOW_CLASS: PCWSTR = w!("MuelleWindow");
/// Name of the registered window message meaning "the configuration file changed".
pub const CONFIG_CHANGED: PCWSTR = w!("Muelle.ConfigChanged");
/// A direct selection in Settings requests a finite preview after reloading.
pub const PREVIEW_MASCOT: usize = 1;
/// `true` if a dock is running in this session.
#[must_use]
pub fn is_running() -> bool {
    // SAFETY: Read-only window lookup.
    unsafe { FindWindowW(DOCK_WINDOW_CLASS, None).is_ok() }
}

/// Tells the dock, if it is running, to reload its configuration. A window
/// message instead of a file watcher: the dock spends nothing while idle.
pub fn notify_config_changed() {
    notify_config_changed_with_preview(false);
}

/// Like `notify_config_changed`, with an explicit selection preview. No
/// character or pointer crosses processes; the saved config stays authoritative.
pub fn notify_config_changed_with_preview(preview_mascot: bool) {
    // SAFETY: Looks up a window and posts a message without associated data.
    unsafe {
        if let Ok(dock) = FindWindowW(DOCK_WINDOW_CLASS, None) {
            let message = RegisterWindowMessageW(CONFIG_CHANGED);
            let _ = PostMessageW(
                Some(dock),
                message,
                WPARAM(if preview_mascot { PREVIEW_MASCOT } else { 0 }),
                LPARAM(0),
            );
        }
    }
}

/// Refreshes Muelle's backdrop after a successful wallpaper change. Posting
/// only to our window neither waits for nor wakes unrelated applications.
pub fn notify_wallpaper_changed() {
    // SAFETY: No pointers or borrowed data cross the process boundary.
    unsafe {
        if let Ok(dock) = FindWindowW(DOCK_WINDOW_CLASS, None) {
            let _ = PostMessageW(
                Some(dock),
                WM_SETTINGCHANGE,
                WPARAM(SPI_SETDESKWALLPAPER.0 as usize),
                LPARAM(0),
            );
        }
    }
}

/// Capture requests are ordinary scalar window messages. The picker and a
/// second full-display confirmation are owned by the dock, never by IPC.
pub const LENS_PICKER: PCWSTR = w!("Muelle.LensPicker");
pub const LENS_STOP: PCWSTR = w!("Muelle.LensStop");
pub const LENS_STATUS: PCWSTR = w!("Muelle.LensStatus");

#[repr(usize)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LensCaptureState {
    #[default]
    Disconnected,
    Unsupported,
    Ready,
    Choosing,
    Confirming,
    Starting,
    Active,
    Stopping,
}

pub fn lens_messages() -> [u32; 3] {
    static MESSAGES: std::sync::OnceLock<[u32; 3]> = std::sync::OnceLock::new();
    *MESSAGES.get_or_init(|| unsafe {
        [
            RegisterWindowMessageW(LENS_PICKER),
            RegisterWindowMessageW(LENS_STOP),
            RegisterWindowMessageW(LENS_STATUS),
        ]
    })
}

pub fn start_lens_picker(width: u32, height: u32) -> windows::core::Result<()> {
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return Err(windows::Win32::Foundation::E_INVALIDARG.into());
    }
    unsafe {
        let dock = FindWindowW(DOCK_WINDOW_CLASS, None)?;
        PostMessageW(
            Some(dock),
            lens_messages()[0],
            WPARAM(width as usize),
            LPARAM(height as isize),
        )
    }
}

pub fn stop_lens_capture() -> windows::core::Result<()> {
    unsafe {
        let dock = FindWindowW(DOCK_WINDOW_CLASS, None)?;
        PostMessageW(Some(dock), lens_messages()[1], WPARAM(0), LPARAM(0))
    }
}

#[must_use]
pub fn lens_capture_state() -> LensCaptureState {
    use windows::Win32::UI::WindowsAndMessaging::{
        SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW,
    };
    let mut result = 0;
    unsafe {
        let Ok(dock) = FindWindowW(DOCK_WINDOW_CLASS, None) else {
            return LensCaptureState::Disconnected;
        };
        let reply = SendMessageTimeoutW(
            dock,
            lens_messages()[2],
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            150,
            Some(&mut result),
        );
        if reply.0 == 0 {
            return LensCaptureState::Disconnected;
        }
    }
    match result {
        1 => LensCaptureState::Unsupported,
        2 => LensCaptureState::Ready,
        3 => LensCaptureState::Choosing,
        4 => LensCaptureState::Confirming,
        5 => LensCaptureState::Starting,
        6 => LensCaptureState::Active,
        7 => LensCaptureState::Stopping,
        _ => LensCaptureState::Disconnected,
    }
}
