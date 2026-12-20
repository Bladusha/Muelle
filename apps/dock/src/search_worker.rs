//! The search window runs in a process of its own (`muelle.exe
//! --search-worker`), which the dock starts while search is on. It exits by
//! itself when the dock does.

use std::{
    env, process,
    process::Command,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

use muelle_config::WinKeyMode;
use muelle_shell::{launcher, search_link};

/// The setting in effect, for the menu bar's button.
static ENABLED: AtomicBool = AtomicBool::new(false);
static WIN_KEY_MODE: AtomicU8 = AtomicU8::new(0);

fn encode_mode(mode: WinKeyMode) -> u8 {
    match mode {
        WinKeyMode::CustomStart => 0,
        WinKeyMode::Search => 1,
        WinKeyMode::Windows => 2,
        WinKeyMode::Launchpad => 3,
    }
}

fn decode_mode(value: u8) -> WinKeyMode {
    match value {
        1 => WinKeyMode::Search,
        2 => WinKeyMode::Windows,
        3 => WinKeyMode::Launchpad,
        _ => WinKeyMode::CustomStart,
    }
}

fn worker_needed(search_enabled: bool, win_key_mode: WinKeyMode) -> bool {
    search_enabled || win_key_mode != WinKeyMode::Windows
}

/// Starts the search process as the dock starts, if search or custom Win menu is on.
pub fn launch(search_enabled: bool, win_key_mode: WinKeyMode) {
    ENABLED.store(search_enabled, Ordering::Relaxed);
    WIN_KEY_MODE.store(encode_mode(win_key_mode), Ordering::Relaxed);
    if worker_needed(search_enabled, win_key_mode) {
        start();
    }
}

/// Starts, updates or closes the search process after the settings change.
/// Never waits for it.
pub fn sync(search_enabled: bool, win_key_mode: WinKeyMode) {
    ENABLED.store(search_enabled, Ordering::Relaxed);
    WIN_KEY_MODE.store(encode_mode(win_key_mode), Ordering::Relaxed);
    if !worker_needed(search_enabled, win_key_mode) {
        search_link::quit();
    } else if search_link::is_running() {
        search_link::reload();
    } else {
        start();
    }
}

/// The dock's Start button while Launchpad takes Start's place.
pub fn open_launchpad() {
    if !search_link::show_launchpad() {
        // It stopped by itself; have it ready for next time.
        start();
    }
}

/// The menu bar's search button: the search window, or Windows Search while
/// ours is off or not running.
pub fn open() {
    let enabled = ENABLED.load(Ordering::Relaxed);
    if enabled && search_link::show() {
        return;
    }
    launcher::open_search();
    // If it stopped by itself, have it ready for next time.
    if enabled {
        start();
    }
}

/// Dock Start button click: opens our glass Win menu, Muelle Search, or Windows Start.
pub fn open_start(anchor: Option<launcher::StartAnchor>) {
    match decode_mode(WIN_KEY_MODE.load(Ordering::Relaxed)) {
        WinKeyMode::CustomStart | WinKeyMode::Search => {
            if !search_link::show_start() {
                start();
                launcher::open_start_menu();
            }
        }
        WinKeyMode::Launchpad => open_launchpad(),
        WinKeyMode::Windows => match anchor {
            Some(anchor) => launcher::open_start_menu_from(anchor),
            None => launcher::open_start_menu(),
        },
    }
}

fn start() {
    // A second copy started meanwhile leaves the first in charge.
    let started = env::current_exe().and_then(|exe| {
        Command::new(exe)
            .args([muelle_search::FLAG, &process::id().to_string()])
            .spawn()
    });
    if let Err(error) = started {
        muelle_shell::log::line(&format!("no se pudo iniciar la búsqueda: {error}"));
    }
}
