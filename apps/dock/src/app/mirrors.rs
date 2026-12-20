//! Simultaneous Dock mirrors on secondary displays when `dockAllDisplays` is enabled.

use std::time::Instant;

use anyhow::Result;
use muelle_core::{
    frame::{DockEdge, Frame as DockFrame},
    layout::{ItemKind, Metrics, layout},
    magnify::Magnifier,
    spring::Spring,
};
use muelle_shell::{
    appbar::{AppBar, Edge},
    launcher,
    system::{self, Monitor},
    tracker,
};
use windows::{
    UI::Composition::Desktop::DesktopWindowTarget,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, IDC_ARROW,
                LoadCursorW, MA_NOACTIVATE, RegisterClassW, SetTimer, WINDOW_EX_STYLE,
                WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_RBUTTONUP,
                WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
                WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
            },
        },
    },
    core::{Interface, w},
};

use crate::scene::{Frame, Scene, SceneInput, SlotContent, Theme};

use super::{
    APPBAR_CALLBACK, App, ENTER_HALO, Entry, FLOAT_MARGIN, HIDE_DELAY_MS, HIDE_TIMER, HOVER_OMEGA,
    LABEL_ROOM, LEAVE_HALO, Outside, REVEAL_STRIP, Role, SHADOW_ROOM, SIDE_LABEL_MAX, Stage,
    StageKey, WM_MOUSELEAVE, place,
    rendering::{dock_origin, indicator_edge_padding},
    window_of, with_app, with_app_then,
};

const MIRROR_CLASS: windows::core::PCWSTR = w!("MuelleDockMirror");
/// Extended style for a secondary display's visual surface. `WS_EX_TRANSPARENT`
/// only passes clicks through to other processes when paired with `WS_EX_LAYERED`
/// (issue #205).
const VISUAL_EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_NOREDIRECTIONBITMAP.0
        | WS_EX_TOPMOST.0
        | WS_EX_TOOLWINDOW.0
        | WS_EX_NOACTIVATE.0
        | WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0,
);

pub(super) struct DockMirror {
    pub(super) screen: RECT,
    pub(super) visual: HWND,
    pub(super) input: HWND,
    pub(super) target: DesktopWindowTarget,
    pub(super) appbar: Option<AppBar>,
    pub(super) stage: Option<Stage>,
    pub(super) fullscreen: bool,
    pub(super) hovering: bool,
    pub(super) cursor: f32,
    pub(super) amount: Spring,
    /// 0 out, 1 away: it hides as the main Dock does (issue #235).
    pub(super) slide: Spring,
    pub(super) hovered: Option<usize>,
}

impl Drop for DockMirror {
    fn drop(&mut self) {
        self.appbar = None;
        // SAFETY: Both HWNDs are owned by this mirror on the UI thread.
        unsafe {
            let _ = DestroyWindow(self.input);
            let _ = DestroyWindow(self.visual);
        }
    }
}

impl DockMirror {
    fn create(gfx: &crate::gfx::Gfx, screen: RECT, slide_omega: f32) -> Result<Self> {
        let (visual, input) = unsafe {
            let instance = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(mirror_dock_wndproc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: MIRROR_CLASS,
                ..Default::default()
            });
            let visual = CreateWindowExW(
                VISUAL_EX_STYLE,
                MIRROR_CLASS,
                w!("Muelle"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let _ = system::enable_host_backdrop(visual.0 as isize);
            let input = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                MIRROR_CLASS,
                w!("Muelle"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let _ = windows::Win32::UI::WindowsAndMessaging::SetLayeredWindowAttributes(
                input,
                windows::Win32::Foundation::COLORREF(0),
                1,
                windows::Win32::UI::WindowsAndMessaging::LWA_ALPHA,
            );
            (visual, input)
        };
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(visual, true)?
        };
        system::set_window_transitions(visual.0 as isize, false);
        let appbar = AppBar::register(visual, APPBAR_CALLBACK);
        Ok(Self {
            screen,
            visual,
            input,
            target,
            appbar,
            stage: None,
            fullscreen: tracker::foreground_is_fullscreen(screen),
            hovering: false,
            cursor: 0.0,
            amount: Spring::at(0.0, HOVER_OMEGA),
            slide: Spring::at(0.0, slide_omega),
            hovered: None,
        })
    }

    pub(super) fn place_windows(&self) -> Result<()> {
        let Some(stage) = &self.stage else {
            return Ok(());
        };
        let visible = !self.fullscreen;
        place(self.visual, &stage.window_zone, visible)?;
        // Away, only the strip at the screen edge brings it out, as the main
        // Dock's: windows under it take every other click.
        let ornament_open = !stage.key.focused_magnification || self.amount.target > 0.0;
        let input_zone = if self.hovering && ornament_open {
            &stage.hover_zone
        } else if self.slide.target == 1.0 {
            &stage.edge_zone
        } else {
            &stage.rest_zone
        };
        place(self.input, input_zone, visible)
    }

    pub(super) fn render(
        &mut self,
        show_labels: bool,
        wave: crate::scene::WaveConfig,
    ) -> Result<()> {
        let Some(stage) = &mut self.stage else {
            return Ok(());
        };
        let entries_len = stage.key.entries.len();
        let mut state = wave.hover_magnify(
            &stage.layout,
            stage.wave_motion.map_or(self.cursor, |s| s.value),
            self.amount.value,
            &stage.magnifier,
            stage.gap,
        );
        self.hovered = self
            .hovering
            .then(|| state.icon_at(&stage.layout, self.cursor, stage.gap))
            .flatten()
            .filter(|&i| i < entries_len);
        let at_rest = self.amount.value == 0.0;
        let profile = stage.scene.fit_wave_icons(
            &mut state,
            &stage.layout,
            &stage.magnifier,
            self.cursor,
            wave,
            &[],
            None,
            true,
        );
        if profile.is_some() && self.hovering && self.amount.target > 0.0 {
            self.hovered = state
                .icon_at(&stage.layout, self.cursor, stage.gap)
                .filter(|&i| i < entries_len);
        }
        stage.scene.apply_prepared(
            &Frame {
                state: &state,
                hovered: self.hovered,
                lifts: &[],
                drag: None,
                target: None,
                slide: self.slide.value,
                snap: at_rest,
                show_labels,
                wave,
            },
            profile.as_ref(),
        )?;
        stage.ornament_outline = profile;
        Ok(())
    }
}

unsafe extern "system" fn mirror_dock_wndproc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => with_app("dock secundario", |app| app.mirror_mouse_move(hwnd)),
        WM_MOUSELEAVE => with_app("dock secundario", |app| app.mirror_mouse_leave(hwnd)),
        WM_LBUTTONUP => with_app_then("clic dock secundario", |app| app.mirror_click(hwnd)),
        WM_MBUTTONUP => with_app_then("clic central dock secundario", |app| {
            app.mirror_middle_click(hwnd)
        }),
        WM_RBUTTONUP => with_app_then("menú dock secundario", |app| app.mirror_right_click(hwnd)),
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

impl App {
    pub(super) fn sync_dock_mirrors(&mut self, primary_screen: RECT) -> Result<()> {
        if !self.config.dock_all_displays {
            self.dock_mirrors.clear();
            return Ok(());
        }
        // Turning mirrors on need not change the primary scene key. A local
        // primary Dock may never have requested the other displays' icons.
        if self.tracks_display_apps()
            && let Some((scale, look, wanted, edge, _)) = self.assets_for
        {
            self.prepare_assets(wanted, scale, look, edge);
        }
        let connected = system::displays::connected();
        self.display_ids = connected
            .iter()
            .map(|d| (d.monitor.screen, d.id.clone()))
            .collect();
        let others: Vec<Monitor> = connected
            .into_iter()
            .filter(|d| {
                d.monitor.screen != primary_screen
                    && !self
                        .config
                        .dock_disabled_displays
                        .iter()
                        .any(|id| id == &d.id)
            })
            .map(|d| d.monitor)
            .collect();
        self.dock_mirrors
            .retain(|mirror| others.iter().any(|m| m.screen == mirror.screen));
        for monitor in &others {
            if !self
                .dock_mirrors
                .iter()
                .any(|mirror| mirror.screen == monitor.screen)
                && let Ok(mirror) = DockMirror::create(
                    &self.gfx,
                    monitor.screen,
                    self.config.dock_auto_hide_speed.omega(),
                )
            {
                self.dock_mirrors.push(mirror);
            }
        }
        for index in 0..self.dock_mirrors.len() {
            let screen = self.dock_mirrors[index].screen;
            if let Some(monitor) = others.iter().find(|m| m.screen == screen) {
                self.refresh_dock_mirror(index, *monitor)?;
            }
        }
        // A new display's Dock hides at once if the main one would.
        self.hide_unused_dock_mirrors();
        Ok(())
    }

    fn refresh_dock_mirror(&mut self, index: usize, monitor: Monitor) -> Result<()> {
        let edge = self.position_on(monitor.screen);
        let icon_size = self.icon_size_on(monitor.screen);
        let max_scale = self.max_scale_on(monitor.screen);
        let magnify_range = self.config.dock_magnify_range.clamp(15, 60);
        let key = StageKey {
            edge_gap: self.config.dock_edge_gap,
            window_gap: self.config.dock_window_gap,
            screen: monitor.screen,
            edge,
            top_inset: self.menu_bar_inset(monitor.screen, edge),
            scale: monitor.scale,
            look: crate::appearance::current(),
            glass: crate::appearance::glass(),
            bin_full: self.bin_full,
            // Its reserved strip follows hiding: rebuilt when that changes.
            auto_hide: self.config.auto_hide,
            smart_hide: self.config.smart_hide,
            icon_size,
            density: self.config.dock_density,
            max_scale,
            magnify_range,
            focused_magnification: self.config.dock_wave_background,
            start_icon_style: self.config.start_icon_style,
            indicators: self.config.show_indicators,
            widgets: Vec::new(),
            weather_compact: false,
            tiles: self.icon_tiles(),
            entries: self.entries_on_display(monitor.screen),
        };
        if key.entries.is_empty() {
            let mirror = &mut self.dock_mirrors[index];
            mirror.stage = None;
            mirror.hovering = false;
            mirror.hovered = None;
            mirror.amount.value = 0.0;
            mirror.amount.target = 0.0;
            let _ = place(mirror.visual, &RECT::default(), false);
            let _ = place(mirror.input, &RECT::default(), false);
            if let Some(appbar) = &mut mirror.appbar {
                let side = match edge {
                    DockEdge::Bottom => Edge::Bottom,
                    DockEdge::Left => Edge::Left,
                    DockEdge::Right => Edge::Right,
                };
                appbar.reserve(side, monitor.screen, 0);
            }
            return Ok(());
        }
        if self.dock_mirrors[index]
            .stage
            .as_ref()
            .is_some_and(|stage| stage.key == key)
        {
            return Ok(());
        }

        let scale = monitor.scale;
        let max_scale = key.max_scale;
        let (gap, padding) = key.density.spacing();
        let edge_padding = indicator_edge_padding(scale, key.indicators);
        let mut metrics = Metrics {
            icon: key.icon_size as f32,
            gap,
            padding,
            ..Metrics::DEFAULT
        }
        .scaled(scale);
        metrics.edge_padding = edge_padding;
        let theme = Theme::new(key.look);
        let px = |logical: f32| (logical * scale).round();
        let screen = monitor.screen;
        let screen_width = (screen.right - screen.left) as f32;
        let span_start = (screen.top + key.top_inset) as f32;
        let length_room = if edge.is_vertical() {
            screen.bottom as f32 - span_start
        } else {
            screen_width
        };
        let kinds: Vec<ItemKind> = key.entries.iter().map(|entry| entry.kind).collect();
        let mut dock = layout(&kinds, &metrics);
        let available = (length_room - 2.0 * px(FLOAT_MARGIN)).max(1.0);
        let range_icons = self.magnify_range_icons();
        let spread = if edge.is_vertical() || key.focused_magnification {
            let mag = Magnifier {
                range: range_icons * (metrics.icon + metrics.gap),
                max_scale,
                focused: key.focused_magnification,
            };
            2.0 * crate::scene::WaveConfig::side_room(&mag, metrics.icon, metrics.gap, dock.height)
        } else {
            0.0
        };
        if dock.width + spread > available {
            metrics = metrics.scaled(available / (dock.width + spread));
            metrics.edge_padding = edge_padding;
            dock = layout(&kinds, &metrics);
        }
        dock.width = dock.width.round();
        dock.elastic_width = dock.width;
        dock.height = dock.height.round();

        let magnifier = Magnifier {
            range: range_icons * (metrics.icon + metrics.gap),
            max_scale,
            focused: key.focused_magnification,
        };
        let side_growth =
            crate::scene::WaveConfig::side_room(&magnifier, metrics.icon, metrics.gap, dock.height);
        let rise = (metrics.icon * (max_scale - 1.0)).ceil();
        let margin = px(key.edge_gap as f32);
        let (dock_x, dock_y) = dock_origin(
            screen,
            edge,
            key.top_inset,
            (dock.width, dock.height),
            margin,
        );
        let frame = DockFrame::new(edge, (dock_x, dock_y), dock.height);
        let strip = if self.config.hides_automatically() {
            0
        } else {
            (dock.height + margin + px(key.window_gap as f32)) as i32
        };
        let (box_width, box_height) = if edge.is_vertical() {
            (dock.height, dock.width)
        } else {
            (dock.width, dock.height)
        };
        let (dock_right, dock_bottom) = (dock_x + box_width, dock_y + box_height);
        let zone = move |before: f32, inward: f32, after: f32, outward: f32| match edge {
            DockEdge::Bottom => RECT {
                left: (dock_x - before) as i32,
                top: (dock_y - inward) as i32,
                right: (dock_right + after) as i32,
                bottom: ((dock_bottom + outward) as i32).min(screen.bottom),
            },
            DockEdge::Left => RECT {
                left: ((dock_x - outward) as i32).max(screen.left),
                top: (dock_y - before) as i32,
                right: (dock_right + inward) as i32,
                bottom: (dock_bottom + after) as i32,
            },
            DockEdge::Right => RECT {
                left: (dock_x - inward) as i32,
                top: (dock_y - before) as i32,
                right: ((dock_right + outward) as i32).min(screen.right),
                bottom: (dock_bottom + after) as i32,
            },
        };
        let room = px(SHADOW_ROOM);
        let label_room = if edge.is_vertical() {
            px(12.0) + px(SIDE_LABEL_MAX) * 0.5
        } else {
            px(LABEL_ROOM)
        };
        let wave_extra = crate::scene::WaveConfig::maximum_extra(rise).ceil() + px(4.0);
        let (room_x, room_top) = (room + side_growth, rise + wave_extra + label_room);
        // Shadow overscan must never put the lens sampling area across
        // another display or beyond the screen texture.
        let bounds = zone(room_x, room_top, room_x, room.max(margin));
        let window_zone = RECT {
            left: bounds.left.max(screen.left),
            top: bounds.top.max(screen.top),
            right: bounds.right.min(screen.right),
            bottom: bounds.bottom.min(screen.bottom),
        };
        let window_frame = DockFrame::new(
            edge,
            (
                dock_x - window_zone.left as f32,
                dock_y - window_zone.top as f32,
            ),
            dock.height,
        );
        let primary_matches = self
            .assets_for
            .is_some_and(|(asset_scale, _, _, asset_edge, _)| {
                asset_edge == edge && (asset_scale - scale).abs() < 0.01
            });
        let custom_labels: Vec<Option<crate::gfx::LabelBrush>> = if primary_matches {
            Vec::new()
        } else {
            key.entries
                .iter()
                .map(|entry| {
                    let asset = entry.id.as_ref().and_then(|id| self.assets.get(id))?;
                    if asset.label_text.is_empty() {
                        return None;
                    }
                    self.gfx
                        .label_brush(&asset.label_text, scale, key.look.light, edge)
                        .ok()
                })
                .collect()
        };
        let contents: Vec<SlotContent<'_>> = key
            .entries
            .iter()
            .enumerate()
            .map(|(i, entry)| {
                let asset = entry.id.as_ref().and_then(|id| self.assets.get(id));
                let label = if primary_matches {
                    asset.and_then(|asset| asset.label.as_ref())
                } else {
                    custom_labels.get(i).and_then(Option::as_ref)
                };
                let badge = entry
                    .id
                    .as_deref()
                    .and_then(window_of)
                    .and_then(|hwnd| self.windows.iter().find(|window| window.hwnd == hwnd))
                    .and_then(|window| self.assets.get(&window.app_id))
                    .and_then(|asset| asset.icon.as_ref());
                SlotContent {
                    icon: asset.and_then(|asset| asset.icon.as_ref()),
                    label,
                    running: entry.running && self.config.show_indicators,
                    badge,
                }
            })
            .collect();
        let scene = Scene::build(
            &self.gfx,
            &SceneInput {
                layout: &dock,
                contents: &contents,
                theme,
                scale,
                frame: window_frame,
                remove_label: self.remove_label.as_ref(),
            },
        )?;
        let enter = px(ENTER_HALO);
        let leave = px(LEAVE_HALO);
        let stage = Stage {
            key,
            window_zone,
            scene,
            ornament_outline: None,
            ornament_grip: None,
            wave_motion: None,
            reorder: None,
            magnifier,
            icon: metrics.icon,
            gap: metrics.gap,
            scale,
            frame,
            window_frame,
            rest_zone: zone(enter, enter, enter, enter.max(margin)),
            hover_zone: zone(
                side_growth + leave,
                rise + leave + if magnifier.focused { wave_extra } else { 0.0 },
                side_growth + leave,
                leave.max(margin),
            ),
            edge_zone: match edge {
                DockEdge::Bottom => RECT {
                    left: (dock_x - side_growth) as i32,
                    top: screen.bottom - REVEAL_STRIP,
                    right: (dock_right + side_growth) as i32,
                    bottom: screen.bottom,
                },
                DockEdge::Left => RECT {
                    left: screen.left,
                    top: (dock_y - side_growth) as i32,
                    right: screen.left + REVEAL_STRIP,
                    bottom: (dock_bottom + side_growth) as i32,
                },
                DockEdge::Right => RECT {
                    left: screen.right - REVEAL_STRIP,
                    top: (dock_y - side_growth) as i32,
                    right: screen.right,
                    bottom: (dock_bottom + side_growth) as i32,
                },
            },
            slide_distance: dock.height + margin + room,
            weather_place: None,
            clock_place: None,
            layout: dock,
        };
        let show_labels = self.config.show_labels;
        let wave = self.wave_config();
        let mirror = &mut self.dock_mirrors[index];
        mirror.target.SetRoot(&stage.scene.root)?;
        mirror.stage = Some(stage);
        mirror.fullscreen = tracker::foreground_is_fullscreen(screen);
        mirror.place_windows()?;
        mirror.render(show_labels, wave)?;
        if let Some(appbar) = &mut mirror.appbar {
            let side = match edge {
                DockEdge::Bottom => Edge::Bottom,
                DockEdge::Left => Edge::Left,
                DockEdge::Right => Edge::Right,
            };
            appbar.reserve(side, screen, strip);
        }
        Ok(())
    }

    pub(super) fn render_dock_mirrors(&mut self) -> Result<()> {
        let show_labels = self.config.show_labels;
        let wave = self.wave_config();
        for mirror in &mut self.dock_mirrors {
            mirror.render(show_labels, wave)?;
        }
        Ok(())
    }

    pub(super) fn step_dock_mirrors(&mut self, dt: f32) {
        for mirror in &mut self.dock_mirrors {
            mirror.amount.step(dt);
            if let Some(motion) = mirror.stage.as_mut().and_then(|s| s.wave_motion.as_mut()) {
                motion.step(dt);
            }
            mirror.slide.step(dt);
        }
    }

    pub(super) fn dock_mirrors_animating(&self) -> bool {
        self.dock_mirrors.iter().any(|m| {
            !m.amount.is_settled()
                || !m.slide.is_settled()
                || m.stage.as_ref().is_some_and(|s| s.wave_moving())
        })
    }

    pub(super) fn refresh_dock_mirror_backdrops(&self) -> Result<()> {
        for mirror in &self.dock_mirrors {
            if let Some(stage) = &mirror.stage {
                self.gfx
                    .refresh_window_backdrops(mirror.visual, &stage.scene.root)?;
            }
        }
        Ok(())
    }

    pub(super) fn update_dock_mirrors_fullscreen(&mut self) -> Result<bool> {
        let mut any_full = false;
        for mirror in &mut self.dock_mirrors {
            let full = tracker::foreground_is_fullscreen(mirror.screen);
            any_full |= full;
            if mirror.fullscreen != full {
                mirror.fullscreen = full;
                if full {
                    mirror.hovering = false;
                    mirror.amount.target = 0.0;
                }
                mirror.place_windows()?;
            }
        }
        Ok(any_full)
    }

    fn mirror_mouse_move(&mut self, hwnd: HWND) -> Result<()> {
        let show_labels = self.config.show_labels;
        let wave = self.wave_config();
        let Some(index) = self.dock_mirrors.iter().position(|m| m.input == hwnd) else {
            return Ok(());
        };
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point)? };
        let idle = !self.is_animating();
        let mirror = &mut self.dock_mirrors[index];
        if mirror.fullscreen {
            return Ok(());
        }
        let Some(stage) = &mut mirror.stage else {
            return Ok(());
        };
        let (along, across) = stage.to_dock(point);
        let (cap, _) = wave.hover_amounts(mirror.amount.value);
        let rise = stage.icon * (stage.magnifier.max_scale - 1.0) * cap;
        if !wave.enabled && mirror.hovering && across < -rise - LEAVE_HALO * stage.scale {
            return self.mirror_mouse_leave(hwnd);
        }
        let was_hovering = mirror.hovering;
        let previous_target = mirror.amount.target;
        let active = was_hovering && previous_target > 0.0;
        let focus = if wave.enabled {
            stage.ornament_focus(mirror.cursor, along, across, mirror.slide.value, active)
        } else {
            Some(along)
        };
        if let Some(cursor) = focus {
            stage.aim_wave(cursor, active);
            mirror.cursor = cursor;
        }
        mirror.hovering = true;
        wave.retarget_hover(&mut mirror.amount, if focus.is_some() { 1.0 } else { 0.0 });
        // Its edge strip brings it out, as the main Dock's.
        mirror.slide.target = 0.0;
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: mirror.input,
            dwHoverTime: 0,
        };
        unsafe {
            let _ = TrackMouseEvent(&mut track);
        }
        if !was_hovering || previous_target != mirror.amount.target {
            mirror.place_windows()?;
        }
        if !mirror.stage.as_ref().is_some_and(|s| s.wave_moving()) {
            mirror.render(show_labels, wave)?;
        }
        // Do not reset the frame clock on every mouse packet.
        if idle {
            self.last_frame = Instant::now();
        }
        Ok(())
    }

    fn mirror_mouse_leave(&mut self, hwnd: HWND) -> Result<()> {
        let show_labels = self.config.show_labels;
        let wave = self.wave_config();
        let Some(index) = self.dock_mirrors.iter().position(|m| m.input == hwnd) else {
            return Ok(());
        };
        let mirror = &mut self.dock_mirrors[index];
        if !mirror.hovering {
            return Ok(());
        }
        mirror.hovering = false;
        if let Some(stage) = &mut mirror.stage {
            stage.ornament_grip = None;
        }
        wave.retarget_hover(&mut mirror.amount, 0.0);
        mirror.place_windows()?;
        mirror.render(show_labels, wave)?;
        self.last_frame = Instant::now();
        if self.config.hides_automatically() {
            // SAFETY: Timer on the main Dock's window, whose expiry decides
            // every Dock's hiding (`hide_if_unused`).
            unsafe { SetTimer(Some(self.input), HIDE_TIMER, HIDE_DELAY_MS, None) };
        }
        Ok(())
    }

    fn mirror_entry_at(&self, hwnd: HWND) -> Option<(Entry, POINT, RECT)> {
        let mirror = self.dock_mirrors.iter().find(|m| m.input == hwnd)?;
        let stage = mirror.stage.as_ref()?;
        let mut point = POINT::default();
        unsafe { GetCursorPos(&mut point).ok()? };
        let (along, _) = stage.to_dock(point);
        let state = self.wave_config().hover_magnify(
            &stage.layout,
            along,
            mirror.amount.value,
            &stage.magnifier,
            stage.gap,
        );
        let idx = if stage.ornament_outline.is_some() {
            stage.shown_icon_at(along)?
        } else {
            state.icon_at(&stage.layout, along, stage.gap)?
        };
        stage
            .key
            .entries
            .get(idx)
            .cloned()
            .map(|entry| (entry, point, mirror.screen))
    }

    /// Where Start opens for the Start icon under the pointer on a mirror.
    fn mirror_start_anchor(&self, hwnd: HWND) -> Option<launcher::StartAnchor> {
        let mirror = self.dock_mirrors.iter().find(|m| m.input == hwnd)?;
        let stage = mirror.stage.as_ref()?;
        let mut point = POINT::default();
        // SAFETY: Writes only the local point.
        unsafe { GetCursorPos(&mut point).ok()? };
        let (along, _) = stage.to_dock(point);
        let state = self.wave_config().hover_magnify(
            &stage.layout,
            along,
            mirror.amount.value,
            &stage.magnifier,
            stage.gap,
        );
        let index = if stage.ornament_outline.is_some() {
            stage.shown_icon_at(along)?
        } else {
            state.icon_at(&stage.layout, along, stage.gap)?
        };
        let rect = stage
            .scene
            .rendered_icon(index)
            .or_else(|| state.rects.get(index).copied())?;
        Some(stage.start_anchor(rect))
    }

    fn mirror_click(&mut self, hwnd: HWND) -> Result<Option<Outside>> {
        let Some((entry, _, screen)) = self.mirror_entry_at(hwnd) else {
            return Ok(None);
        };
        let (Some(id), role) = (entry.id.clone(), entry.role) else {
            return Ok(None);
        };
        Ok(match role {
            Role::App => self.click_app_on(id, Some(screen)),
            Role::Start => Some(self.open_start(self.mirror_start_anchor(hwnd))),
            Role::Window => window_of(&id).and_then(|w| self.activating(vec![w])),
            Role::Folder | Role::PinnedFolder | Role::Trash | Role::Shortcuts => {
                Some(Outside::Open(id))
            }
            Role::Separator => None,
            Role::Group => {
                let member = entry
                    .members
                    .iter()
                    .find(|id| {
                        self.config.dock_apps == muelle_config::DockApps::Display
                            && !self.windows_of_on(id, Some(screen)).is_empty()
                    })
                    .or_else(|| entry.members.first())
                    .cloned();
                member.and_then(|id| self.click_app_on(id, Some(screen)))
            }
        })
    }

    fn mirror_middle_click(&mut self, hwnd: HWND) -> Result<Option<Outside>> {
        let Some((entry, _, _)) = self.mirror_entry_at(hwnd) else {
            return Ok(None);
        };
        let (Some(id), Role::App) = (entry.id.clone(), entry.role) else {
            return Ok(None);
        };
        Ok(Some(Outside::Open(id)))
    }

    fn mirror_right_click(&mut self, hwnd: HWND) -> Result<Option<Outside>> {
        let Some((_, point, _)) = self.mirror_entry_at(hwnd) else {
            return Ok(None);
        };
        let _ = point;
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_visual_window_is_click_through_across_processes() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW};
        // SAFETY: Registers a test-local class and creates/destroys a hidden 0x0 HWND.
        let ex_style = unsafe {
            let instance = GetModuleHandleW(None)?;
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(mirror_dock_wndproc),
                hInstance: instance.into(),
                lpszClassName: MIRROR_CLASS,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                VISUAL_EX_STYLE,
                MIRROR_CLASS,
                w!("Muelle mirror visual test"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let _ = DestroyWindow(hwnd);
            style
        };
        assert_ne!(ex_style & WS_EX_NOREDIRECTIONBITMAP.0, 0);
        assert_ne!(ex_style & WS_EX_LAYERED.0, 0);
        assert_ne!(ex_style & WS_EX_TRANSPARENT.0, 0);
        assert_ne!(ex_style & WS_EX_NOACTIVATE.0, 0);
        Ok(())
    }
}
