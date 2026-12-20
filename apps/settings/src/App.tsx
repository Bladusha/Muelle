import { getVersion } from "@tauri-apps/api/app";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  type Appearance,
  type Config,
  type DockPosition,
  type DockDensity,
  type DockApps,
  type DockDisplayContent,
  type DockAutoHideSpeed,
  type DockHidingMode,
  type GlassStyle,
  type LensStyle,
  type LensCaptureState,
  lensCaptureState,
  startLensPicker,
  stopLensCapture,
  DEFAULT_GLASS,
  DEFAULT_WIN_MENU,
  previewStart,
  DEFAULT_LENS,
  type IconStyle,
  type StartIconStyle,
  type GenieSpeed,
  type MascotCharacter,
  type IslandStyle, type IslandPosition, type PlayerStyle,
  type UsageGrouping, type UsageGauge, type ClockFormat,
  type Language,
  type UpdateInfo,
  type WindowsPreferences,
  type WindowPreviews,
  ICON_SIZE,
  DOCK_EDGE_GAP,
  DOCK_WINDOW_GAP,
  USAGE_SPACING,
  USAGE_INNER_SPACING,
  MAX_MAGNIFIED_SIZE,
  type IconProblem,
  type MenuBarIcon,
  type MenuBarInk,
  type SearchMonitor,
  type WinKeyMode,
  menuIconPreview,
  pickMenuIcon,
  checkUpdate,
  defaultConfig,
  getAutostart,
  initialSection,
  openAnimationSettings,
  loadWindowsPreferences,
  installUpdate,
  loadConfig,
  loadWallpaperPreview,
  logError,
  takeSettingsTarget,
  openReleaseNotes,
  openRepository,
  diagnostics,
  importSettings,
  pickClockTarget,
  pickFolder,
  saveConfig,
  setAutostart,
} from "./config";
import { Card, FeatureTile, FeatureTiles, Row, Segmented, Select, Slider, SubRow, Toggle, VisualChoices } from "./controls";
import {
  AccessoriesTilePreview, DisplaysTilePreview, DockClockPreview, DockDensityPreview, DockItemPreview, DockPreview, dockWidgets, HidingPreview, HoverPreview,
  IslandPreview, MascotPreview, MenuIconPreview, MonitorTilePreview, MusicTilePreview, MusicVisualizerPreview, NotificationsTilePreview, PlayerStylePreview, SettingIcon,
  SpeedPreview, ThemePreview, UsageGaugePreview, UsageTilePreview, IconStylePreview, TintSwatches,
} from "./visuals";
import { type SectionId, SectionIcon } from "./icons";
import { SearchSection } from "./SearchSection";
import { UpdateBanner } from "./UpdateBanner";
import { WallpaperGallery } from "./WallpaperGallery";
import { WeatherSettings } from "./WeatherSettings";
import { type Texts, LANGUAGE_OPTIONS, resolveLanguage, textsFor } from "./i18n";

type UpdateState =
  | { kind: "off" }
  | { kind: "checking" }
  | { kind: "current" }
  | { kind: "available"; info: UpdateInfo }
  | { kind: "installing"; info: UpdateInfo; progress: number | null }
  | { kind: "installFailed"; info: UpdateInfo }
  | { kind: "error" };

const toUpdateState = (found: UpdateInfo | null): UpdateState =>
  found ? { kind: "available", info: found } : { kind: "current" };

/** An update is waiting for the user: the banner and the badge show. */
const pendingUpdate = (state: UpdateState): UpdateInfo | null =>
  state.kind === "available" || state.kind === "installing" || state.kind === "installFailed"
    ? state.info
    : null;

interface ProgressEvent {
  downloaded: number;
  total: number | null;
}

/** Coalesce input without postponing the preview until a slider stops moving. */
const SAVE_INTERVAL_MS = 32;
/** How long the reset button stays armed after the first click. */
const RESET_CONFIRM_MS = 4000;

export function App() {
  const [config, setConfig] = useState<Config | null>(null);
  const [autostart, setAutostartState] = useState(false);
  const [windowsPreferences, setWindowsPreferences] = useState<WindowsPreferences | null>(null);
  // Keep the animation notice from flashing while the initial system read is pending.
  const animations = windowsPreferences?.animations ?? true;
  const [section, setSection] = useState<SectionId>("dock");

  const [lensState, setLensState] = useState<LensCaptureState>("disconnected");
  const [lensDisplay, setLensDisplay] = useState("");
  const [lensCommandBusy, setLensCommandBusy] = useState(false);
  const [lensCommandError, setLensCommandError] = useState(false);
  const lensPanelVisible = section === "glass" && config?.appearance === "liquidGlass" && config.glass?.lens?.enabled === true;
  useEffect(() => {
    if (!lensPanelVisible) return;
    let done = false;
    let timer = 0;
    const read = async () => {
      if (!document.hidden) {
        const state = await lensCaptureState().catch(() => "disconnected" as const);
        if (!done) setLensState(state);
      }
      if (!done) timer = window.setTimeout(read, 1000);
    };
    void read();
    return () => { done = true; window.clearTimeout(timer); };
  }, [lensPanelVisible]);
  const [weatherTarget, setWeatherTarget] = useState(0);
  const [failed, setFailed] = useState<string | null>(null);
  const [version, setVersion] = useState("");
  const [updateState, setUpdateState] = useState<UpdateState>({ kind: "checking" });
  const [confirmingReset, setConfirmingReset] = useState(false);
  const [previewError, setPreviewError] = useState(false);
  const [projectError, setProjectError] = useState(false);
  const [diagnosticsState, setDiagnosticsState] = useState<"" | "copied" | "error">("");
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const [importState, setImportState] = useState<"" | "done" | "empty" | "invalid" | "error">("");
  const [wallpaper, setWallpaper] = useState<string | null>(null);
  const wallpaperRevision = useRef(0);
  /** "Later" hides the banner until Settings is opened again. */
  const [bannerDismissed, setBannerDismissed] = useState(false);
  const pending = useRef<Partial<Config> | null>(null);
  const pendingMascotPreview = useRef(false);
  const writes = useRef(Promise.resolve(true));
  const timer = useRef<number | undefined>(undefined);
  const resetTimer = useRef<number | undefined>(undefined);

  const flushSettings = useCallback(() => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    if (pending.current) {
      writes.current = writes.current.then(async () => {
        // Take the patch when its turn starts. A failed earlier write can then
        // rejoin the queue without overwriting a newer choice for the same key.
        const latest = pending.current;
        if (!latest) return true;
        pending.current = null;
        const previewMascot = pendingMascotPreview.current;
        pendingMascotPreview.current = false;
        try {
          await saveConfig(latest, previewMascot);
          setFailed(null);
          return true;
        } catch (error) {
          const newerMascotChoice = pending.current && "mascotCharacter" in pending.current;
          pending.current = Object.assign({}, latest, pending.current);
          if (!newerMascotChoice) pendingMascotPreview.current ||= previewMascot;
          setFailed(String(error));
          return false;
        }
      });
    }
    return writes.current;
  }, []);

  useEffect(() => {
    let alive = true;
    let focusRead = 0;
    const readWindowsPreferences = () => {
      loadWindowsPreferences()
        .then((values) => { if (alive) setWindowsPreferences(values); })
        .catch(logError("Windows preferences"));
    };
    const refreshOnFocus = async () => {
      const read = ++focusRead;
      readWindowsPreferences();
      const queued = flushSettings();
      if (!await queued || !alive || pending.current || writes.current !== queued) return;
      const loaded = await loadConfig();
      // A dock menu may have hidden an item. Never replace a newer local edit
      // or a newer focus read with an older snapshot from the native bridge.
      if (alive && read === focusRead && !pending.current && writes.current === queued) {
        setConfig(loaded);
      }
    };
    const refreshWallpaper = () => {
      const read = ++wallpaperRevision.current;
      loadWallpaperPreview().then((image) => {
        if (alive && read === wallpaperRevision.current) setWallpaper(image);
      });
    };
    const onFocus = () => { refreshWallpaper(); readTarget(); void refreshOnFocus().catch(logError("refresh on focus")); };
    readWindowsPreferences();
    refreshWallpaper();
    window.addEventListener("focus", onFocus);
    Promise.all([loadConfig(), getAutostart()])
      .then(([loaded, starts]) => {
        if (!alive) return;
        setConfig(loaded);
        setAutostartState(starts);
        // The only network access in Muelle, and the user can turn it off.
        if (!loaded.checkUpdates) {
          setUpdateState({ kind: "off" });
          return;
        }
        checkUpdate()
          .then((found) => alive && setUpdateState(toUpdateState(found)))
          .catch(() => alive && setUpdateState({ kind: "error" }));
      })
      .catch((error) => alive && setFailed(String(error)));
    // The search window's "settings" result opens this app at its page, and
    // the island's menu at the Island page.
    const openSection = (wanted: string | null) => {
      if (alive && (wanted === "search" || wanted === "island" || wanted === "start" || wanted === "glass")) setSection(wanted);
    };
    initialSection().then(openSection).catch(() => { });
    const shown = listen<string>("show-section", ({ payload }) => openSection(payload));
    getVersion()
      .then((current) => alive && setVersion(current))
      .catch(logError("version"));
    const progress = listen<ProgressEvent>("update-progress", ({ payload }) => {
      const share = payload.total ? Math.min(payload.downloaded / payload.total, 1) : null;
      setUpdateState((state) => (state.kind === "installing" ? { ...state, progress: share } : state));
    });
    const readTarget = () => {
      void takeSettingsTarget().then((target) => {
        if (alive && target === "weather") {
          setSection("dock");
          setWeatherTarget((current) => current + 1);
        }
      }).catch(logError("settings target"));
    };
    // Subscribe before consuming the initial target; the native one-shot state
    // retains requests made before this webview finished loading.
    const navigation = listen("settings-navigation", readTarget).then((unlisten) => {
      if (alive) readTarget();
      return unlisten;
    }).catch(() => {
      if (alive) readTarget();
      return () => { };
    });
    let closing = false;
    const close = getCurrentWindow().onCloseRequested(async (event) => {
      if (!alive || closing) {
        event.preventDefault();
        return;
      }
      closing = true;
      // A change can be buffered or queued while an earlier write finishes.
      let drained: Promise<boolean>;
      do {
        drained = flushSettings();
        if (!await drained) {
          event.preventDefault();
          closing = false;
          return;
        }
      } while (pending.current || writes.current !== drained);
    });
    return () => {
      alive = false;
      window.removeEventListener("focus", onFocus);
      window.clearTimeout(timer.current);
      window.clearTimeout(resetTimer.current);
      progress.then((unlisten) => unlisten()).catch(() => { });
      shown.then((unlisten) => unlisten()).catch(() => { });
      navigation.then((unlisten) => unlisten()).catch(() => { });
      close.then((unlisten) => unlisten()).catch(() => { });
    };
  }, [flushSettings]);

  useEffect(() => {
    if (config && section === "dock" && weatherTarget) {
      const target = document.getElementById("weather-settings");
      if (target) {
        target.scrollIntoView({ block: "start" });
        setWeatherTarget(0);
      }
    }
  }, [!!config, section, weatherTarget]);

  // Shows the change at once and saves the latest value shortly after, so a
  // slider drag does not write the file on every pixel.
  const update = useCallback((patch: Partial<Config>, previewMascot = false) => {
    setConfig((current) => {
      if (!current) return current;
      const next = { ...current, ...patch };
      if (next.magnifiedSize < next.iconSize) next.magnifiedSize = next.iconSize;
      return next;
    });
    pending.current = { ...pending.current, ...patch };
    if ("mascotCharacter" in patch) pendingMascotPreview.current = previewMascot;
    if (timer.current === undefined) {
      timer.current = window.setTimeout(() => void flushSettings(), SAVE_INTERVAL_MS);
    }
  }, [flushSettings]);

  const changeAutostart = useCallback((enabled: boolean) => {
    setAutostartState(enabled);
    setAutostart(enabled).catch((error) => {
      setAutostartState(!enabled);
      setFailed(String(error));
    });
  }, []);

  const recheck = useCallback(() => {
    setUpdateState({ kind: "checking" });
    checkUpdate()
      .then((found) => setUpdateState(toUpdateState(found)))
      .catch(() => setUpdateState({ kind: "error" }));
  }, []);

  const install = useCallback((info: UpdateInfo) => {
    setUpdateState({ kind: "installing", info, progress: null });
    // On success the installer replaces this app and this process exits.
    installUpdate().catch(() => setUpdateState({ kind: "installFailed", info }));
  }, []);

  const showNotes = useCallback((info: UpdateInfo) => {
    if (info.notes) openReleaseNotes(info.notes).catch(logError("release notes"));
  }, []);

  // Built by the backend with the location and user name removed; the user
  // decides where to paste it.
  const copyDiagnostics = useCallback(() => {
    diagnostics()
      .then((text) => navigator.clipboard.writeText(text))
      .then(() => setDiagnosticsState("copied"))
      .catch((error) => {
        logError("diagnostics")(error);
        setDiagnosticsState("error");
      });
  }, []);

  // Saves any change still waiting first, so it cannot overwrite what was
  // imported a moment later.
  const runImport = useCallback(() => {
    void flushSettings()
      .then(() => importSettings(importText))
      .then((imported) => {
        setConfig(imported);
        setImportText("");
        setImportOpen(false);
        setImportState("done");
      })
      .catch((error) => {
        const code = String(error);
        setImportState(code === "empty" || code === "invalid" ? code : "error");
        if (code !== "empty" && code !== "invalid") logError("import settings")(error);
      });
  }, [flushSettings, importText]);

  const showProject = useCallback(() => {
    openRepository().then(() => setProjectError(false)).catch(() => setProjectError(true));
  }, []);

  // Two clicks: the first arms the button, the second resets. Pinned and
  // recent apps stay; they belong to the user, not to the settings.
  const reset = useCallback(() => {
    if (!confirmingReset) {
      setConfirmingReset(true);
      resetTimer.current = window.setTimeout(() => setConfirmingReset(false), RESET_CONFIRM_MS);
      return;
    }
    window.clearTimeout(resetTimer.current);
    setConfirmingReset(false);
    defaultConfig()
      .then(({ pinned: _pinned, recent: _recent, shortcutsFolder: _folder, ...defaults }) =>
        // The folders and keywords the user added are theirs, too.
        update(config?.search ? {
          ...defaults,
          search: {
            ...defaults.search,
            folders: config.search.folders,
            excludedFolders: config.search.excludedFolders,
            keywords: config.search.keywords,
          },
        } : defaults),
      )
      .catch((error) => setFailed(String(error)));
  }, [confirmingReset, update, config]);

  const [iconPreview, setIconPreview] = useState<string | null>(null);
  const [iconProblem, setIconProblem] = useState<IconProblem | null>(null);
  const iconFile = config?.menuBarIconFile;
  useEffect(() => {
    let alive = true;
    setIconPreview(null);
    if (iconFile) {
      menuIconPreview(iconFile)
        .then((picture) => { if (alive) setIconPreview(picture); })
        .catch(() => { });
    }
    return () => { alive = false; };
  }, [iconFile]);

  const appearance = config?.appearance ?? "auto";
  useEffect(() => {
    getCurrentWindow().setTheme(windowTheme(appearance)).catch(logError("window theme"));
  }, [appearance]);

  if (!config) return (
    <div className="loading-screen" data-tauri-drag-region>
      {failed ? <><p role="alert">{failed}</p><button className="push" onClick={() => location.reload()}>↻ Muelle</button></> : "Muelle"}
    </div>
  );
  const language = resolveLanguage(config.language, config.language === "auto" ? navigator.language : "");
  const t = textsFor(language);
  const durationFormat = new Intl.NumberFormat(config.language === "auto" ? navigator.language : config.language);
  const chooseFolder = () => {
    pickFolder(config.shortcutsFolder)
      .then((folder) => folder && update({ shortcutsFolder: folder }))
      .catch((error) => setFailed(String(error)));
  };
  const chooseClockTarget = () => {
    pickClockTarget(config.menuBarClockTarget ?? null, t.clockTargetApps, t.clockTargetAllFiles)
      .then((target) => target && update({ menuBarClockTarget: target }))
      .catch((error) => setFailed(String(error)));
  };
  const chooseMusicFolder = () => {
    pickFolder(config.menuBarMusicFolder ?? null)
      .then((folder) => folder && update({ menuBarMusicFolder: folder }))
      .catch((error) => setFailed(String(error)));
  };
  const chooseMenuIcon = () => {
    pickMenuIcon(config.menuBarIconFile ?? null, t.menuBarIconImages)
      .then((file) => {
        setIconProblem(null);
        if (file) update({ menuBarIconFile: file });
      })
      .catch((code) => setIconProblem(ICON_PROBLEMS.find((problem) => problem === code) ?? "save"));
  };
  const menuIcon = config.menuBarIcon ?? "windows";
  const iconShown = config.menuBarCircle ?? true;
  const isRu = language === "ru";
  const winMenu = { ...DEFAULT_WIN_MENU, ...config.winMenu };
  const updateMenu = (patch: Partial<typeof winMenu>) => update({ winMenu: { ...winMenu, ...patch } });
  const previewMenu = async () => {
    setPreviewError(false);
    if (await flushSettings()) setPreviewError(!await previewStart().catch(() => false));
  };
  const toggleDisplayDisabled = (list: string[] | undefined, id: string, enabled: boolean): string[] => {
    const current = list ?? [];
    const others = current.filter(item => item.toLowerCase() !== id.toLowerCase());
    return enabled ? others : [...others, id];
  };
  const displayMapGet = <T,>(map: Record<string, T> | undefined, id: string): T | undefined => {
    if (!map) return undefined;
    if (id in map) return map[id];
    const lower = id.toLowerCase();
    const match = Object.entries(map).find(([key]) => key.toLowerCase() === lower);
    return match?.[1];
  };
  const withDisplayMapValue = <T,>(
    map: Record<string, T> | undefined,
    id: string,
    value: T | undefined,
  ): Record<string, T> => {
    const next: Record<string, T> = {};
    const lower = id.toLowerCase();
    for (const [k, v] of Object.entries(map ?? {})) {
      if (k.toLowerCase() !== lower) next[k] = v;
    }
    if (value !== undefined) next[id] = value;
    return next;
  };
  const ownMenuBarTheme = config.menuBarAppearance != null;
  // The island needs the menu bar and something to put in it.
  const islandAvailable = config.menuBar && (config.menuBarMusic || config.aiUsage);
  const islandShown = islandAvailable && (config.menuBarIsland ?? true);
  // Unless one was chosen, each style keeps its own place.
  const islandPosition = config.menuBarIslandPosition && config.menuBarIslandPosition !== "auto"
    ? config.menuBarIslandPosition
    : config.menuBarIslandStyle === "bubble" ? "right" : "center";
  // Separate from the island, the AI usage shows even while the island is hidden.
  const usageAvailable = config.menuBar && config.aiUsage;
  const usageSeparate = usageAvailable && (config.menuBarUsageSeparate ?? false);
  const usagePosition = config.menuBarUsagePosition && config.menuBarUsagePosition !== "auto"
    ? config.menuBarUsagePosition
    : "right";
  const usageGrouping = config.menuBarUsageGrouping ?? "together";
  // The border needs a capsule per AI. Elsewhere the classic design stands in
  // for it, and the saved choice stays as it was.
  const borderOffered = usageSeparate && usageGrouping === "capsules";
  const savedGauge = config.menuBarUsageGauge ?? "classic";
  const usageGauge = savedGauge === "border" && !borderOffered ? "classic" : savedGauge;
  const gaugeChoices: readonly UsageGauge[] = borderOffered ? ["classic", "ring", "border"] : ["classic", "ring"];
  const usageShown = usageAvailable && (usageSeparate || islandShown);
  const usageInNotch = !usageSeparate && config.menuBarIslandStyle !== "bubble";
  const usageManualSpacing = config.menuBarUsageManualSpacing ?? false;
  const playerShown = islandShown && config.menuBarMusic;
  const displays = windowsPreferences?.displays ?? [];
  const expectedLensDisplay = displays.find(display => display.id === lensDisplay);
  const canStopLens = ["choosing", "confirming", "starting", "active"].includes(lensState);
  const runLensCommand = async (stop: boolean) => {
    if (lensCommandBusy || (stop ? !canStopLens : lensState !== "ready" || !expectedLensDisplay)) return;
    setLensCommandBusy(true);
    setLensCommandError(false);
    try {
      if (!stop && !await flushSettings()) return;
      if (stop) await stopLensCapture();
      else if (expectedLensDisplay) await startLensPicker(expectedLensDisplay.width,expectedLensDisplay.height);
      setLensState(await lensCaptureState());
    } catch { setLensCommandError(true); }
    finally { setLensCommandBusy(false); }
  };
  const selectedDisplay = displays.find((display) => display.id.toLowerCase() === config.dockMonitor?.toLowerCase());
  const allDisplaysValue = "__all_displays__";
  const tileColorCount = Object.keys(config.iconTileColors ?? {}).length;
  const monitorChoices = [
    { value: "", label: t.dockMonitorAutomatic },
    { value: allDisplaysValue, label: t.dockMonitorAll },
    ...displays.map((display, index) => ({
      value: display.id,
      label: `${index + 1} · ${display.name} · ${display.width} × ${display.height}${display.primary ? ` · ${t.dockMonitorPrimary}` : ""}`,
    })),
  ];
  if (config.dockMonitor && !selectedDisplay) {
    monitorChoices.push({ value: config.dockMonitor, label: t.dockMonitorDisconnected });
  }
  const themeChoices = THEMES.map((theme) => ({
    value: theme,
    label: themeName(t, theme),
    preview: <ThemePreview appearance={theme} wallpaper={wallpaper} />,
  }));
  const appWindow = getCurrentWindow();
  const waiting = pendingUpdate(updateState);
  // An update the user asked for keeps its banner even after "Later".
  const upstreamNotice = isRu
    ? "Обновления приходят из оригинального Muelle. Установка заменит сборку Bladusha и её доработки."
    : "Updates come from the original Muelle project. Installing one will replace the Bladusha build and its custom features.";
  const showBanner =
    waiting !== null && (updateState.kind !== "available" ||
      (section === "system" && config.checkUpdates && !bannerDismissed));

  return (
    <div className="window" lang={language} dir={language === "ar" ? "rtl" : "ltr"}>
      <aside className="sidebar" data-tauri-drag-region>
        <div className="traffic">
          <button
            type="button"
            className="light light-close"
            aria-label={t.close}
            onClick={() => appWindow.close()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 3.5 3.5 L 8.5 8.5 M 8.5 3.5 L 3.5 8.5"
                stroke="#4c0002"
                strokeWidth="1.2"
                strokeLinecap="round"
              />
            </svg>
          </button>
          <button
            type="button"
            className="light light-minimize"
            aria-label={t.minimize}
            onClick={() => appWindow.minimize()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 2.5 6 L 9.5 6"
                stroke="#995700"
                strokeWidth="1.3"
                strokeLinecap="round"
              />
            </svg>
          </button>
          <button
            type="button"
            className="light light-zoom"
            aria-label={t.zoom}
            onClick={() => appWindow.toggleMaximize()}
          >
            <svg viewBox="0 0 12 12" className="light-icon" aria-hidden="true">
              <path
                d="M 9.5 2.5 L 9.5 6.5 L 5.5 2.5 Z M 2.5 9.5 L 2.5 5.5 L 6.5 9.5 Z"
                fill="#006500"
              />
            </svg>
          </button>
        </div>
        <nav>
          {SECTIONS.map((id) => (
            <NavItem
              key={id}
              section={id}
              active={section === id}
              onSelect={() => setSection(id)}
              badge={id === "system" && waiting ? t.updateBadge : undefined}
            >
              {sectionTitle(t, id, isRu)}
            </NavItem>
          ))}
        </nav>
        <footer className="sidebar-footer">
          <button type="button" className="project-link" onClick={showProject}>
            <SettingIcon name="star" size={20} />
            <span><strong>{t.githubTitle}</strong><span>{t.githubStar}</span></span>
            <SettingIcon name="external" size={12} />
          </button>
          {projectError ? <p className="project-error" role="alert">{t.githubError}</p> : null}
          <div className="sidebar-version"><span>Muelle</span><span>{version ? `v${version}` : ""}</span></div>
        </footer>
      </aside>

      <main className="content">
        <header className="content-title" data-tauri-drag-region>
          {sectionTitle(t, section, isRu)}
        </header>
        {showBanner && waiting ? (
          <UpdateBanner
            t={{ ...t, updateBannerBody: upstreamNotice }}
            info={waiting}
            progress={updateState.kind === "installing" ? updateState.progress : null}
            installing={updateState.kind === "installing"}
            failed={updateState.kind === "installFailed"}
            onInstall={() => install(waiting)}
            onLater={() => setBannerDismissed(true)}
            onNotes={() => showNotes(waiting)}
          />
        ) : null}
        <div className="content-body" key={section}>
          {section === "appearance" ? (
            <>
              <Card>
                <VisualChoices<Appearance>
                  label={ownMenuBarTheme ? t.themeDock : t.theme}
                  columns={3}
                  value={config.appearance ?? "auto"}
                  options={themeChoices}
                  onChange={(appearance) => update({ appearance })}
                />
                <p className="card-note row-hint">{ownMenuBarTheme ? t.themeDockHint : t.themeHint}</p>
                <Row icon={<SettingIcon name="menu" />} label={t.menuBarThemeSame} hint={t.menuBarThemeSameHint}>
                  <Toggle
                    label={t.menuBarThemeSame}
                    checked={!ownMenuBarTheme}
                    // Turning it off starts from the dock's theme, so nothing
                    // changes on screen until another theme is chosen.
                    onChange={(same) => update({ menuBarAppearance: same ? null : config.appearance ?? "auto" })}
                  />
                </Row>
                <SubRow label={t.menuBarTheme} stacked open={ownMenuBarTheme}>
                  <VisualChoices<Appearance>
                    label={t.menuBarTheme}
                    hideLabel
                    columns={3}
                    value={config.menuBarAppearance ?? config.appearance ?? "auto"}
                    options={themeChoices}
                    onChange={(menuBarAppearance) => update({ menuBarAppearance })}
                  />
                </SubRow>
                {config.menuBar ? (
                  <Row icon={<SettingIcon name="menu" />} label={t.menuBarWindowTint} hint={t.menuBarWindowTintHint}>
                    <Toggle
                      label={t.menuBarWindowTint}
                      checked={config.menuBarWindowTint ?? false}
                      onChange={(menuBarWindowTint) => update({ menuBarWindowTint })}
                    />
                  </Row>
                ) : null}
              </Card>
              <Card>
                <Row label={sectionTitle(t, "glass", isRu)} hint={isRu ? "Размытие, оттенок, блики и толщина обводки" : "Blur, tint, highlights and border width"}>
                  <button className="push" type="button" onClick={() => setSection("glass")}>{isRu ? "Настроить" : "Customize"} →</button>
                </Row>
              </Card>
              <WallpaperGallery texts={t} onApplied={(image) => {
                wallpaperRevision.current += 1;
                setWallpaper(image);
              }} />
            </>
          ) : section === "glass" ? (
            <>
              <Card>
                <Row label={isRu ? "Материал дока" : "Dock material"}>
                  <Select<Appearance> label={t.theme} value={config.appearance ?? "auto"} options={themeChoices} onChange={appearance => update({ appearance })} />
                </Row>
              </Card>
              {(() => {
                const lens: LensStyle = { ...DEFAULT_LENS, ...(config.glass?.lens ?? {}) };
                const glass: GlassStyle = { ...DEFAULT_GLASS, ...(config.glass ?? {}), lens };
                const updateGlass = (patch: Partial<GlassStyle>) =>
                  update({ glass: { ...glass, ...patch } });
                const updateLens = (patch: Partial<LensStyle>) => updateGlass({ lens: { ...lens, ...patch } });
                const formatLensWidth = (value: number) => (value / 10).toLocaleString(isRu ? "ru-RU" : "en-US", {
                  minimumFractionDigits: 1, maximumFractionDigits: 1,
                }) + " px";
                return (
                  <>
                    <Card title={isRu ? "Фон и оттенок" : "Backdrop and tint"}>
                      <p className="card-note">
                        {isRu
                          ? "Применяется сразу ко всем стеклянным элементам: док-бар, верхняя панель, поиск, меню и всплывающие окна."
                          : "Applies uniformly to Dock, Menu Bar, Search/Start, Context Menus, and Popups."}
                      </p>
                      <Row
                        label={isRu ? "Радиус размытия" : "Gaussian blur radius"}
                        hint={isRu ? "Глубина размытия фона под стеклом на GPU" : "GPU-accelerated backdrop blur radius"}
                      >
                        <Slider
                          label="Gaussian blur radius"
                          value={glass.blurRadius}
                          min={0}
                          max={60}
                          unit="px"
                          onChange={(blurRadius) => updateGlass({ blurRadius })}
                        />
                      </Row>
                      <Row
                        label={isRu ? "Насыщенность фона (Saturation)" : "Backdrop saturation"}
                        hint={isRu ? "Сочность цветов за стеклом (100% — естественно, 125% — как в macOS)" : "Color richness behind the glass (100% neutral, 125% vivid)"}
                      >
                        <Slider
                          label="Backdrop saturation"
                          value={glass.saturation}
                          min={0}
                          max={200}
                          unit="%"
                          onChange={(saturation) => updateGlass({ saturation })}
                        />
                      </Row>
                      <Row
                        label={isRu ? "Задать непрозрачность" : "Custom tint opacity"}
                        hint={isRu ? "Переопределить плотность стекла для всех меню" : "Override glass tint opacity across all menus"}
                      >
                        <Toggle
                          label="Custom tint opacity"
                          checked={glass.tintOpacity != null}
                          onChange={(on) => updateGlass({ tintOpacity: on ? 32 : null })}
                        />
                      </Row>
                      <SubRow label={isRu ? "Непрозрачность" : "Tint opacity"} open={glass.tintOpacity != null}>
                        <Slider
                          label="Tint opacity"
                          value={glass.tintOpacity ?? 32}
                          min={0}
                          max={100}
                          unit="%"
                          onChange={(tintOpacity) => updateGlass({ tintOpacity })}
                        />
                      </SubRow>
                      <Row
                        label={isRu ? "Свой оттенок стекла" : "Custom tint color"}
                        hint={isRu ? "Единый цветовой оттенок стекла вместо стандартной палитры темы" : "Unified glass tint color overriding theme palette"}
                      >
                        <Toggle
                          label="Custom tint color"
                          checked={glass.tintColor != null}
                          onChange={(on) => updateGlass({ tintColor: on ? "#1c222e" : null })}
                        />
                      </Row>
                      <SubRow label={isRu ? "Цвет оттенка" : "Tint color"} open={glass.tintColor != null}>
                        <div className="push-group" style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <input
                            type="color"
                            aria-label="Unified glass tint color"
                            value={glass.tintColor ?? "#1c222e"}
                            onChange={(e) => updateGlass({ tintColor: e.target.value })}
                            style={{ width: 32, height: 26, border: "none", background: "transparent", cursor: "pointer", padding: 0 }}
                          />
                          <span className="row-hint" style={{ fontFamily: "monospace" }}>
                            {glass.tintColor ?? "#1c222e"}
                          </span>
                          <button type="button" className="push" onClick={() => updateGlass({ tintColor: null })}>
                            {isRu ? "Сброс" : "Reset"}
                          </button>
                        </div>
                      </SubRow>
                      <Row
                        label={isRu ? "Текстура матового стекла (Acrylic Noise)" : "Frosted grain noise"}
                        hint={isRu ? "Микрозернистость матового стекла в масштабе 1:1 к пикселям экрана" : "1:1 physical-pixel frosted Acrylic micro-grain texture"}
                      >
                        <Slider
                          label="Frosted grain noise"
                          value={glass.noise}
                          min={0}
                          max={100}
                          unit="%"
                          onChange={(noise) => updateGlass({ noise })}
                        />
                      </Row>
                      <Row
                        label={isRu ? "Блик и линзовое отражение (Sheen)" : "Specular sheen"}
                        hint={isRu ? "Яркость верхнего блика и стеклянной линзы (100% — по умолчанию)" : "Top specular highlight & lens coating intensity"}
                      >
                        <Slider
                          label="Specular sheen"
                          value={glass.sheen}
                          min={0}
                          max={200}
                          unit="%"
                          onChange={(sheen) => updateGlass({ sheen })}
                        />
                      </Row>
                    </Card>

                    {config.appearance === "liquidGlass" ? (
                      <Card title={isRu ? "Чистая линза" : "Clear Lens"}>
                        <Row
                          label={isRu ? "Оптика кромки" : "Lens edge optics"}
                          hint={isRu ? "Более прозрачное стекло и оптические блики по контуру дока." : "Clearer glass with optical highlights along the Dock’s contour."}
                        >
                          <Toggle
                            label={isRu ? "Оптика кромки" : "Lens edge optics"}
                            checked={lens.enabled}
                            onChange={(enabled) => updateLens({ enabled })}
                          />
                        </Row>
                        <SubRow label={isRu ? "Свечение кромки" : "Edge glow"} open={lens.enabled && glass.borderEnabled && glass.borderOpacity > 0}>
                          <Slider
                            label={isRu ? "Свечение кромки" : "Edge glow"}
                            value={lens.glow} min={0} max={100} unit="%"
                            onChange={(glow) => updateLens({ glow })}
                          />
                        </SubRow>
                        <SubRow label={isRu ? "Ширина свечения" : "Glow width"} open={lens.enabled && glass.borderEnabled && glass.borderOpacity > 0 && lens.glow > 0}>
                          <Slider
                            label={isRu ? "Ширина свечения" : "Glow width"}
                            value={lens.glowWidthTenths} min={20} max={100} formatValue={formatLensWidth}
                            onChange={(glowWidthTenths) => updateLens({ glowWidthTenths })}
                          />
                        </SubRow>
                        <SubRow
                          label={isRu ? "Спектральный блик" : "Spectral glint"}
                          open={lens.enabled && glass.borderEnabled && glass.borderOpacity > 0}
                          hint={isRu ? "Цветной свет по кромке, без разделения цветов фона." : "Colored edge lighting, not separation of backdrop colors."}
                        >
                          <Slider
                            label={isRu ? "Спектральный блик" : "Spectral glint"}
                            value={lens.spectral} min={0} max={100} unit="%"
                            onChange={(spectral) => updateLens({ spectral })}
                          />
                        </SubRow>
                        <SubRow label={isRu ? "Ширина цветного блика" : "Spectral glint width"} open={lens.enabled && glass.borderEnabled && glass.borderOpacity > 0 && lens.spectral > 0}>
                          <Slider
                            label={isRu ? "Ширина цветного блика" : "Spectral glint width"}
                            value={lens.spectralWidthTenths} min={5} max={25} formatValue={formatLensWidth}
                            onChange={(spectralWidthTenths) => updateLens({ spectralWidthTenths })}
                          />
                        </SubRow>

                        {lens.enabled ? (
                          <>
                            <Row
                              stacked
                              label={isRu ? "Преломление фона в доке" : "Live backdrop refraction"}
                              hint={isRu ? "Сначала укажи экран, на котором расположен док. В окне Windows выбери этот экран целиком, не приложение." : "Choose the current Dock display here, then choose that entire display in the Windows picker."}
                            >
                              <select className="select-control" aria-label={isRu ? "Экран для линзы" : "Lens display"} value={lensDisplay}
                                disabled={lensCommandBusy || canStopLens}
                                onChange={event => setLensDisplay(event.target.value)}>
                                <option value="">{isRu ? "Выбрать экран" : "Select display"}</option>
                                {displays.map(display => (
                                  <option key={display.id} value={display.id}>
                                    {display.primary ? (isRu ? "Основной" : "Primary") : display.name} · {display.width}×{display.height}
                                  </option>
                                ))}
                              </select>
                              <button type="button" className="push lens-picker"
                                disabled={lensCommandBusy || (!canStopLens && (lensState !== "ready" || !expectedLensDisplay))}
                                onClick={() => void runLensCommand(canStopLens)}>
                                {canStopLens
                                  ? (lensState === "active" ? (isRu ? "Остановить" : "Stop") : (isRu ? "Отменить" : "Cancel"))
                                  : (isRu ? "Открыть выбор экрана" : "Open display picker")}
                              </button>
                            </Row>
                            <p className="card-note row-hint" role="status">{(isRu ? {
                              disconnected: "Нет связи с запущенным доком.",
                              unsupported: "Преломление экрана недоступно в этой сборке или на этом устройстве.",
                              ready: "Запустится только после твоего выбора и подтверждения. Без записи и передачи кадров.",
                              choosing: "Выбери экран в окне Windows.",
                              confirming: "Подтверди выбранный экран. Захват ещё не начался.",
                              starting: "Покажи док, чтобы применить преломление.",
                              active: "Преломление работает на выбранном экране.",
                              stopping: "Останавливаю захват…",
                            } : {
                              disconnected: "The running Dock is not connected.",
                              unsupported: "Display refraction is unavailable on this build or device.",
                              ready: "Starts only after you choose and confirm a display. No frames saved or sent.",
                              choosing: "Choose a display in the Windows picker.",
                              confirming: "Confirm the display. Capture has not started.",
                              starting: "Show the Dock to see refraction.",
                              active: "Refraction is active on the selected display.",
                              stopping: "Stopping capture…",
                            })[lensState]}</p>
                            {lensCommandError ? <p className="card-note" role="alert">{isRu ? "Не удалось выполнить команду. Проверь, что док запущен." : "The command failed. Check that the Dock is running."}</p> : null}
                            <SubRow label={isRu ? "Сила преломления" : "Refraction strength"} open={lensState === "active" || lensState === "ready" || lensState === "starting"}>
                              <Slider label={isRu ? "Сила преломления" : "Refraction strength"} value={lens.strength} min={0} max={100} unit="%" onChange={strength => updateLens({ strength })} />
                            </SubRow>
                            <SubRow label={isRu ? "Ширина преломления" : "Refraction width"} open={lensState === "active" || lensState === "ready" || lensState === "starting"}>
                              <Slider label={isRu ? "Ширина преломления" : "Refraction width"} value={lens.widthTenths} min={80} max={240} formatValue={formatLensWidth} onChange={widthTenths => updateLens({ widthTenths })} />
                            </SubRow>
                            <SubRow label={isRu ? "Дисперсия фона" : "Backdrop dispersion"} open={lensState === "active" || lensState === "ready" || lensState === "starting"}>
                              <Slider label={isRu ? "Дисперсия фона" : "Backdrop dispersion"} value={lens.dispersion} min={0} max={100} unit="%" onChange={dispersion => updateLens({ dispersion })} />
                            </SubRow>
                          </>
                        ) : null}
                      </Card>
                    ) : null}
                    <Card title={isRu ? "Обводка" : "Border"}>
                      <Row
                        label={isRu ? "Показывать обводку стекла" : "Show glass border"}
                        hint={isRu ? "Контурная обводка вокруг дока, контекстных меню, поиска и островов" : "Outline rim around dock, menus, search, and islands"}
                      >
                        <Toggle
                          label="Show glass border"
                          checked={glass.borderEnabled}
                          onChange={(borderEnabled) => updateGlass({ borderEnabled })}
                        />
                      </Row>
                      <SubRow
                        label={isRu ? "Толщина обводки" : "Border thickness"}
                        open={glass.borderEnabled}
                      >
                        <Slider
                          label="Border thickness"
                          value={glass.borderWidth}
                          min={5}
                          max={30}
                          formatValue={formatLensWidth}
                          onChange={(borderWidth) => updateGlass({ borderWidth })}
                        />
                      </SubRow>
                      <SubRow label={isRu ? "Яркость обводки" : "Border brightness"} open={glass.borderEnabled}>
                        <Slider
                          label="Border brightness"
                          value={glass.borderOpacity}
                          min={0}
                          max={200}
                          unit="%"
                          onChange={(borderOpacity) => updateGlass({ borderOpacity })}
                        />
                      </SubRow>
                      <SubRow label={isRu ? "Свой цвет обводки" : "Custom border color"} open={glass.borderEnabled}>
                        <div className="push-group" style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <Toggle
                            label="Custom border color"
                            checked={glass.borderColor != null}
                            onChange={(on) => updateGlass({ borderColor: on ? "#ffffff" : null })}
                          />
                          {glass.borderColor != null ? (
                            <>
                              <input
                                type="color"
                                aria-label="Unified border color"
                                value={glass.borderColor}
                                onChange={(e) => updateGlass({ borderColor: e.target.value })}
                                style={{ width: 32, height: 26, border: "none", background: "transparent", cursor: "pointer", padding: 0 }}
                              />
                              <button type="button" className="push" onClick={() => updateGlass({ borderColor: null })}>
                                {isRu ? "Сброс" : "Reset"}
                              </button>
                            </>
                          ) : null}
                        </div>
                      </SubRow>
                      <SubRow
                        label={isRu ? "Объёмный блик канта (Specular Rim)" : "Directional specular rim"}
                        hint={isRu ? "Градиент света от верхнего угла к нижнему, вместо равномерного контура" : "Directional light falloff along the rim instead of flat stroke"}
                        open={glass.borderEnabled}
                      >
                        <Toggle
                          label="Directional specular rim"
                          checked={glass.borderSpecular}
                          onChange={(borderSpecular) => updateGlass({ borderSpecular })}
                        />
                      </SubRow>
                      <Row label={isRu ? "Сбросить настройки стекла и обводки" : "Reset glass & border"}>
                        <button
                          type="button"
                          className="push"
                          onClick={() => update({ glass: { ...DEFAULT_GLASS } })}
                        >
                          {isRu ? "Сбросить" : "Reset"}
                        </button>
                      </Row>
                    </Card>
                  </>
                );
              })()}
            </>
          ) : section === "start" ? (
            <>
              <Card>
                <Row
                  stacked
                  label={isRu ? "Что открывать по Win и кнопке «Пуск»" : "Win key & Start button action"}
                  hint={
                    isRu
                      ? "Сочетания Win+D, Win+E, Win+Shift+S и Win+V работают как обычно."
                      : "Solo Win tap and Dock Start button. Shortcuts like Win+D, Win+E, Win+Shift+S, Win+V keep working natively."
                  }
                >
                  <Segmented<WinKeyMode>
                    label="Win key mode"
                    value={config.winKeyMode ?? "customStart"}
                    options={[
                      { value: "customStart", label: isRu ? "Меню Muelle" : "Muelle Menu" },
                      { value: "launchpad", label: "Launchpad" },
                      { value: "search", label: isRu ? "Поиск" : "Search" },
                      { value: "windows", label: "Windows" },
                    ]}
                    onChange={(winKeyMode) => update({ winKeyMode })}
                  />
                </Row>
                <SubRow
                  stacked
                  label={isRu ? "Экран для меню" : "Win menu monitor"}
                  hint={isRu ? "На каком экране открывать стеклянное Win-меню" : "Which display opens the custom Win menu"}
                  open={(config.winKeyMode ?? "customStart") !== "windows"}
                >
                  <Segmented<SearchMonitor>
                    label="Win menu monitor"
                    value={config.winMenuMonitor ?? "mouse"}
                    options={[
                      { value: "mouse", label: isRu ? "Под курсором" : "Under cursor" },
                      { value: "active", label: isRu ? "Активное окно" : "Active window" },
                      { value: "primary", label: isRu ? "Основной" : "Primary" },
                    ]}
                    onChange={(winMenuMonitor) => update({ winMenuMonitor })}
                  />
                </SubRow>
                {config.winKeyMode === "windows" && (displays.length > 1 || config.startOnPointerDisplay) && (
                  <Row label={t.startOnPointerDisplay} hint={t.startOnPointerDisplayHint}>
                    <Toggle label={t.startOnPointerDisplay} checked={config.startOnPointerDisplay ?? false}
                      onChange={(startOnPointerDisplay) => update({ startOnPointerDisplay })} />
                  </Row>
                )}
              </Card>
              {(config.winKeyMode ?? "customStart") === "customStart" && (
                <Card title={isRu ? "Размер и оформление" : "Layout and appearance"}>
                  <Row label={isRu ? "Сетка приложений" : "App grid"}
                    hint={isRu ? "Щёлкните правой кнопкой по приложению в меню, чтобы закрепить его. Колесо мыши листает страницы." : "Right-click an app to pin it. Scroll to turn pages."}>
                    <button className="push" type="button" onClick={() => void previewMenu()}>
                      {isRu ? "Открыть меню" : "Open menu"}
                    </button>
                  </Row>
                  {previewError && <p className="card-note" role="alert">{isRu ? "Меню ещё не запущено. Повторите через секунду." : "Menu is starting. Try again in a moment."}</p>}
                  <Row label={isRu ? "Столбцы" : "Columns"}>
                    <Slider label="Start columns" min={4} max={8} unit="" value={winMenu.columns} onChange={columns => updateMenu({ columns })} />
                  </Row>
                  <Row label={isRu ? "Строки" : "Rows"}>
                    <Slider label="Start rows" min={3} max={6} unit="" value={winMenu.rows} onChange={rows => updateMenu({ rows })} />
                  </Row>
                  <Row label={isRu ? "Скругление углов" : "Corner radius"}>
                    <Slider label="Start corners" min={0} max={48} value={winMenu.corners} onChange={corners => updateMenu({ corners })} />
                  </Row>
                  <Row label={isRu ? "Непрозрачность фона" : "Tint opacity"}>
                    <Slider label="Start opacity" min={0} max={100} unit="%" value={winMenu.opacity} onChange={opacity => updateMenu({ opacity })} />
                  </Row>
                  <Row label={isRu ? "Размытие, цвет и обводка" : "Blur, tint and rim"}>
                    <button className="push" type="button" onClick={() => setSection("glass")}>{sectionTitle(t, "glass", isRu)} →</button>
                  </Row>
                </Card>
              )}
            </>
          ) : section === "dock" ? (
            <>
              <Card title={t.groupAppearance}>
                <VisualChoices<DockPosition>
                  label={t.dockPosition}
                  value={config.dockPosition}
                  options={[
                    { value: "left", label: t.dockPositionLeft, preview: <DockPreview position="left" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                    { value: "bottom", label: t.dockPositionBottom, preview: <DockPreview position="bottom" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                    { value: "right", label: t.dockPositionRight, preview: <DockPreview position="right" iconSize={config.iconSize} wallpaper={wallpaper} /> },
                  ]}
                  onChange={(dockPosition) => update({ dockPosition })}
                />
                <Row label={t.dockMonitor}>
                  <Select label={t.dockMonitor} value={config.dockAllDisplays ? allDisplaysValue : selectedDisplay?.id ?? config.dockMonitor ?? ""}
                    options={monitorChoices} onChange={(dockMonitor) => update(dockMonitor === allDisplaysValue
                      ? { dockAllDisplays: true }
                      : { dockAllDisplays: false, dockMonitor: dockMonitor || null })} />
                </Row>
                {(displays.length !== 1 || config.dockApps === "display") && (
                  <Row label={t.dockApps} hint={t.dockAppsHint}>
                    <Select<DockApps> label={t.dockApps} value={config.dockApps ?? "all"}
                      options={[{ value: "all", label: t.dockAppsAll }, { value: "display", label: t.dockAppsDisplay }]}
                      onChange={(dockApps) => update({ dockApps })} />
                  </Row>
                )}
                <SubRow
                  label={t.dockPositionByDisplay}
                  hint={t.dockPositionByDisplayHint}
                  stacked
                  open={Boolean(config.dockAllDisplays && displays.length > 1)}
                >
                  <div className="display-positions">
                    {displays.map((display, index) => {
                      const title = `${index + 1} · ${display.name}`;
                      const meta = `${display.width} × ${display.height}${display.primary ? ` · ${t.dockMonitorPrimary}` : ""}`;
                      const dockEnabledOnThis = display.primary
                        ? true
                        : Boolean(config.dockAllDisplays) && !(config.dockDisabledDisplays ?? []).some(id => id.toLowerCase() === display.id.toLowerCase());
                      const barEnabledOnThis = display.primary
                        ? Boolean(config.menuBar)
                        : Boolean(config.menuBar && (config.menuBarAllDisplays ?? true)) && !(config.menuBarDisabledDisplays ?? []).some(id => id.toLowerCase() === display.id.toLowerCase());
                      const customIcon = displayMapGet(config.dockIconSizeByDisplay, display.id);
                      const customMag = displayMapGet(config.dockMagnifiedSizeByDisplay, display.id);
                      const hasCustomSize = customIcon !== undefined || customMag !== undefined;
                      const effIcon = customIcon ?? config.iconSize;
                      const effMag = Math.max(effIcon, customMag ?? config.magnifiedSize);
                      const displayContent = displayMapGet(config.dockContentByDisplay, display.id) ?? "default";
                      return (
                        <div className="display-position-row" key={`multi-${display.id}`} style={{ flexDirection: "column", alignItems: "stretch", gap: 10 }}>
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
                            <div className="display-position-info">
                              <span className="display-position-name">{title}</span>
                              <span className="display-position-meta">{meta}</span>
                            </div>
                            <Segmented<DisplayPositionChoice>
                              label={`${t.dockPositionByDisplay}: ${title}`}
                              value={displayPositionOf(config.dockPositionByDisplay, display.id)}
                              options={[
                                { value: "default", label: t.dockPositionDefault },
                                { value: "left", label: t.dockPositionLeft },
                                { value: "bottom", label: t.dockPositionBottom },
                                { value: "right", label: t.dockPositionRight },
                              ]}
                              onChange={(choice) => update({
                                dockPositionByDisplay: withDisplayPosition(
                                  config.dockPositionByDisplay,
                                  display.id,
                                  choice,
                                ),
                              })}
                            />
                          </div>
                          {!display.primary ? (
                            <div style={{ display: "flex", gap: 20, alignItems: "center", flexWrap: "wrap" }}>
                              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                                <span className="row-hint">{isRu ? "Док:" : "Dock:"}</span>
                                <Toggle
                                  label={`Dock on ${title}`}
                                  checked={dockEnabledOnThis}
                                  onChange={(enabled) => update({
                                    dockDisabledDisplays: toggleDisplayDisabled(config.dockDisabledDisplays, display.id, enabled),
                                  })}
                                />
                              </div>
                              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                                <span className="row-hint">{isRu ? "Верхняя панель:" : "Menu bar:"}</span>
                                <Toggle
                                  label={`Menu bar on ${title}`}
                                  disabled={!config.menuBar}
                                  checked={barEnabledOnThis}
                                  onChange={(enabled) => update({
                                    menuBarAllDisplays: enabled ? true : config.menuBarAllDisplays,
                                    menuBarDisabledDisplays: toggleDisplayDisabled(config.menuBarDisabledDisplays, display.id, enabled),
                                  })}
                                />
                              </div>
                            </div>
                          ) : null}
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
                            <span className="row-hint">{isRu ? "Что показывать в доке:" : "Dock content:"}</span>
                            <Select<DockDisplayContent>
                              label={`Dock content on ${title}`}
                              value={displayContent}
                              options={[
                                { value: "default", label: isRu ? "Как в общих настройках" : "Global default" },
                                { value: "all", label: isRu ? "Все приложения и закреплённые" : "All apps & pinned" },
                                { value: "pinnedAndDisplay", label: isRu ? "Закреплённые + окна этого экрана" : "Pinned + display windows" },
                                { value: "onlyDisplayApps", label: isRu ? "Только приложения этого монитора" : "Only this monitor's apps" },
                              ]}
                              onChange={(choice) => update({
                                dockContentByDisplay: withDisplayMapValue(
                                  config.dockContentByDisplay,
                                  display.id,
                                  choice === "default" ? undefined : choice,
                                ),
                              })}
                            />
                          </div>
                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
                            <span className="row-hint">{isRu ? "Свой размер иконок на этом мониторе:" : "Custom icon size on this display:"}</span>
                            <Toggle
                              label={`Custom size on ${title}`}
                              checked={hasCustomSize}
                              onChange={(enabled) => update(
                                enabled
                                  ? {
                                      dockIconSizeByDisplay: withDisplayMapValue(config.dockIconSizeByDisplay, display.id, effIcon),
                                      dockMagnifiedSizeByDisplay: withDisplayMapValue(config.dockMagnifiedSizeByDisplay, display.id, effMag),
                                    }
                                  : {
                                      dockIconSizeByDisplay: withDisplayMapValue(config.dockIconSizeByDisplay, display.id, undefined),
                                      dockMagnifiedSizeByDisplay: withDisplayMapValue(config.dockMagnifiedSizeByDisplay, display.id, undefined),
                                    },
                              )}
                            />
                          </div>
                          {hasCustomSize ? (
                            <div style={{ display: "flex", flexDirection: "column", gap: 8, paddingTop: 4 }}>
                              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
                                <span className="row-hint">{isRu ? "Размер иконок" : "Icon size"}</span>
                                <Slider
                                  label={`Icon size on ${title}`}
                                  value={effIcon}
                                  min={ICON_SIZE.min}
                                  max={ICON_SIZE.max}
                                  onChange={(val) => update({
                                    dockIconSizeByDisplay: withDisplayMapValue(config.dockIconSizeByDisplay, display.id, val),
                                    dockMagnifiedSizeByDisplay: effMag < val
                                      ? withDisplayMapValue(config.dockMagnifiedSizeByDisplay, display.id, val)
                                      : config.dockMagnifiedSizeByDisplay,
                                  })}
                                />
                              </div>
                              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 12 }}>
                                <span className="row-hint">{isRu ? "Размер при увеличении" : "Magnified size"}</span>
                                <Slider
                                  label={`Magnified size on ${title}`}
                                  value={effMag}
                                  min={effIcon}
                                  max={MAX_MAGNIFIED_SIZE}
                                  onChange={(val) => update({
                                    dockMagnifiedSizeByDisplay: withDisplayMapValue(config.dockMagnifiedSizeByDisplay, display.id, val),
                                  })}
                                />
                              </div>
                            </div>
                          ) : null}
                        </div>
                      );
                    })}
                  </div>
                </SubRow>
                <Row label={t.dockEdgeGap}>
                  <Slider label={t.dockEdgeGap} value={config.dockEdgeGap ?? 8}
                    min={DOCK_EDGE_GAP.min} max={DOCK_EDGE_GAP.max}
                    onChange={(dockEdgeGap) => update({ dockEdgeGap })} />
                </Row>
                <Row label={t.size}>
                  <Slider
                    label={t.size}
                    value={config.iconSize}
                    min={ICON_SIZE.min}
                    max={ICON_SIZE.max}
                    onChange={(iconSize) => update({ iconSize })}
                  />
                </Row>
                <VisualChoices<DockDensity>
                  label={t.dockDensity}
                  value={config.dockDensity ?? "normal"}
                  options={[
                    { value: "compact", label: t.dockDensityCompact, preview: <DockDensityPreview density="compact" /> },
                    { value: "normal", label: t.dockDensityNormal, preview: <DockDensityPreview density="normal" /> },
                    { value: "spacious", label: t.dockDensitySpacious, preview: <DockDensityPreview density="spacious" /> },
                  ]}
                  onChange={(dockDensity) => update({ dockDensity })}
                />
                <VisualChoices<IconStyle>
                  label={t.iconStyle}
                  columns={2}
                  value={config.iconTiles ? config.iconTileStyle ?? "light" : "original"}
                  options={(
                    [
                      ["original", t.iconStyleOriginal, undefined],
                      ["light", t.iconStyleLight, t.iconStyleLightHint],
                      ["dark", t.iconStyleDark, undefined],
                      ["tinted", t.iconStyleTinted, undefined],
                    ] as const
                  ).map(([value, label, hint]) => ({ value, label, hint, preview: <IconStylePreview style={value} tint={config.iconTint ?? ""} /> }))}
                  onChange={(style) => update(style === "original" ? { iconTiles: false } : { iconTiles: true, iconTileStyle: style })}
                />
                <SubRow label={t.iconTint} open={Boolean(config.iconTiles) && config.iconTileStyle === "tinted"}>
                  <TintSwatches
                    value={config.iconTint ?? ""}
                    auto={t.iconTintAuto}
                    custom={t.iconTintCustom}
                    onChange={(iconTint) => update({ iconTint })}
                  />
                </SubRow>
                <SubRow label={t.iconTileColors} hint={t.iconTileColorsHint} open={Boolean(config.iconTiles)}>
                  {tileColorCount > 0 ? (
                    <button type="button" className="push" onClick={() => update({ iconTileColors: {} })}>
                      {t.iconTileColorsReset.replace("{count}", String(tileColorCount))}
                    </button>
                  ) : null}
                </SubRow>
              </Card>
              <Card title={isRu ? "Увеличение и волна" : "Magnification and wave"}>
                <Row icon={<SettingIcon name="magnification" />} label={t.magnification} hint={t.magnificationHint}>
                  <Toggle
                    label={t.magnification}
                    checked={config.magnification}
                    onChange={(magnification) => update({ magnification })}
                  />
                </Row>
                <SubRow label={t.magnifiedSize} open={config.magnification}>
                  <Slider
                    label={t.magnifiedSize}
                    value={config.magnifiedSize}
                    min={config.iconSize}
                    max={MAX_MAGNIFIED_SIZE}
                    onChange={(magnifiedSize) => update({ magnifiedSize })}
                  />
                </SubRow>
                <Row
                  label={isRu ? "Жидкий фон за иконками" : "Stretch background behind icons"}
                  hint={
                    isRu
                      ? "Стеклянный фон плавно вытягивается волной вверх, повторяя увеличение иконок при наведении"
                      : "Smoothly stretches the glass dock contour along the icon magnification wave"
                  }
                >
                  <Toggle
                    label="Liquid wave dock background"
                    disabled={!config.magnification}
                    checked={config.dockWaveBackground ?? true}
                    onChange={(dockWaveBackground) => update({ dockWaveBackground })}
                  />
                </Row>
                <SubRow
                  label={isRu ? "Зазор над значками" : "Clearance above icons"}
                  hint={isRu ? "При 0% стекло уже обводит увеличенные значки. Слайдер добавляет зазор, не меняя размер значков." : "At 0%, the glass still fits around enlarged icons. Increase to add clearance without changing icon size."}
                  open={config.magnification && (config.dockWaveBackground ?? true)}
                >
                  <Slider
                    label={isRu ? "Зазор над значками" : "Clearance above icons"}
                    value={config.dockWaveStrength ?? 100}
                    min={0}
                    max={150}
                    unit="%"
                    onChange={(dockWaveStrength) => update({ dockWaveStrength })}
                  />
                </SubRow>
                <SubRow
                  label={isRu ? "Плавность и ширина волны" : "Wave spread & smoothness"}
                  hint={isRu ? "Ширина плавного плеча волны по соседним иконкам" : "Width of the smooth wave shoulders across neighboring icons"}
                  open={config.magnification && (config.dockWaveBackground ?? true)}
                >
                  <Slider
                    label="Wave spread"
                    value={config.dockWaveSpread ?? 115}
                    min={50}
                    max={180}
                    unit="%"
                    onChange={(dockWaveSpread) => update({ dockWaveSpread })}
                  />
                </SubRow>
                <Row
                  label={isRu ? "Охват волны увеличения" : "Magnification wave span"}
                  hint={
                    isRu
                      ? "Радиус увеличения в ширинах значка"
                      : "Magnification radius in icon widths"
                  }
                >
                  <Slider
                    label="Magnification wave span"
                    disabled={!config.magnification}
                    formatValue={value => (value / 10).toLocaleString(language, { minimumFractionDigits: 1 })}
                    value={config.dockMagnifyRange ?? 30}
                    min={15}
                    max={60}
                    unit=""
                    onChange={(dockMagnifyRange) => update({ dockMagnifyRange })}
                  />
                </Row>
              </Card>
              <Card title={t.groupBehavior}>
                <VisualChoices<DockHidingMode>
                  label={t.dockHidingMode}
                  value={config.autoHide ? "automatic" : config.smartHide ? "intelligent" : "visible"}
                  options={[
                    { value: "visible", label: t.dockHidingVisible, hint: t.dockHidingVisibleHint, preview: <HidingPreview mode="visible" target="dock" wallpaper={wallpaper} /> },
                    { value: "automatic", label: t.dockHidingAutomatic, hint: t.dockHidingAutomaticHint, preview: <HidingPreview mode="automatic" target="dock" wallpaper={wallpaper} /> },
                    { value: "intelligent", label: t.dockHidingIntelligent, hint: t.dockHidingIntelligentHint, preview: <HidingPreview mode="intelligent" target="dock" wallpaper={wallpaper} /> },
                  ]}
                  onChange={(mode) => update({ autoHide: mode === "automatic", smartHide: mode === "intelligent" })}
                />
                <SubRow label={t.dockWindowGap} open={!config.autoHide && !(config.smartHide ?? false)}>
                  <Slider
                    label={t.dockWindowGap}
                    value={config.dockWindowGap ?? 8}
                    min={DOCK_WINDOW_GAP.min}
                    max={DOCK_WINDOW_GAP.max}
                    onChange={(dockWindowGap) => update({ dockWindowGap })}
                  />
                </SubRow>
                <SubRow label={t.dockAutoHideSpeed} open={config.autoHide || (config.smartHide ?? false)}>
                  <Segmented<DockAutoHideSpeed>
                    label={t.dockAutoHideSpeed}
                    value={config.dockAutoHideSpeed ?? "fast"}
                    options={[
                      { value: "smooth", label: t.dockAutoHideSmooth },
                      { value: "normal", label: t.dockDensityNormal },
                      { value: "fast", label: t.genieSpeedFast },
                    ]}
                    onChange={(dockAutoHideSpeed) => update({ dockAutoHideSpeed })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="bounce" />} label={t.bounceOnOpen}>
                  <Toggle
                    label={t.bounceOnOpen}
                    checked={config.bounceOnOpen}
                    onChange={(bounceOnOpen) => update({ bounceOnOpen })}
                  />
                </Row>
                <Row icon={<SettingIcon name="mascot" />} label={t.mascot} hint={t.mascotHint}>
                  <Toggle
                    label={t.mascot}
                    checked={config.mascot}
                    onChange={(mascot) => update({ mascot })}
                  />
                </Row>
                <SubRow label={t.mascotCharacter} stacked open={config.mascot}>
                  <VisualChoices<MascotCharacter>
                    label={t.mascotCharacter}
                    hideLabel
                    columns={4}
                    value={config.mascotCharacter ?? "santa"}
                    options={[
                      { value: "santa", label: t.mascotSanta, preview: <MascotPreview character="santa" enabled={animations && config.mascot} /> },
                      { value: "crab", label: t.mascotCrab, preview: <MascotPreview character="crab" enabled={animations && config.mascot} /> },
                      { value: "cat", label: t.mascotCat, preview: <MascotPreview character="cat" enabled={animations && config.mascot} /> },
                      { value: "fox", label: t.mascotFox, preview: <MascotPreview character="fox" enabled={animations && config.mascot} /> },
                      { value: "capybara", label: t.mascotCapybara, preview: <MascotPreview character="capybara" enabled={animations && config.mascot} /> },
                      { value: "mochi", label: t.mascotMochi, preview: <MascotPreview character="mochi" enabled={animations && config.mascot} /> },
                      { value: "girl", label: t.mascotGirl, preview: <MascotPreview character="girl" enabled={animations && config.mascot} /> },
                    ]}
                    onChange={(mascotCharacter) => update({ mascotCharacter }, true)}
                    onReselect={(mascotCharacter) => update({ mascotCharacter }, true)}
                  />
                </SubRow>
                <SubRow label={t.mascotAlwaysVisible} hint={t.mascotAlwaysVisibleHint} open={config.mascot}>
                  <Toggle
                    label={t.mascotAlwaysVisible}
                    checked={config.mascotAlwaysVisible ?? true}
                    onChange={(mascotAlwaysVisible) => update({ mascotAlwaysVisible })}
                  />
                </SubRow>
                <SubRow label={t.mascotBreak} hint={t.mascotBreakHint} open={config.mascot}>
                  <Toggle
                    label={t.mascotBreak}
                    checked={config.mascotBreakReminder ?? false}
                    onChange={(mascotBreakReminder) => update({ mascotBreakReminder })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="indicators" />} label={t.showIndicators}>
                  <Toggle
                    label={t.showIndicators}
                    checked={config.showIndicators}
                    onChange={(showIndicators) => update({ showIndicators })}
                  />
                </Row>
                <Row
                  icon={<SettingIcon name="indicators" />}
                  label={(config.language === "ru" || (config.language === "auto" && navigator.language.toLowerCase().startsWith("ru"))) ? "Подписи при наведении" : "Hover labels"}
                  hint={(config.language === "ru" || (config.language === "auto" && navigator.language.toLowerCase().startsWith("ru"))) ? "Показывать название приложения над иконкой при наведении курсора" : "Show app name tooltip above the icon on hover"}
                >
                  <Toggle
                    label="Hover labels"
                    checked={config.showLabels ?? false}
                    onChange={(showLabels) => update({ showLabels })}
                  />
                </Row>
                <Row icon={<SettingIcon name="recents" />} label={t.showRecents} hint={t.showRecentsHint}>
                  <Toggle
                    label={t.showRecents}
                    checked={config.showRecents}
                    onChange={(showRecents) => update({ showRecents })}
                  />
                </Row>
                <Row icon={<SettingIcon name="divider" />} label={t.separatePinned} hint={t.separatePinnedHint}>
                  <Toggle
                    label={t.separatePinned}
                    checked={config.separatePinned ?? true}
                    onChange={(separatePinned) => update({ separatePinned })}
                  />
                </Row>
                <Row icon={<SettingIcon name="jumpList" />} label={t.jumpLists} hint={t.jumpListsHint}>
                  <Toggle
                    label={t.jumpLists}
                    checked={config.jumpLists}
                    onChange={(jumpLists) => update({ jumpLists })}
                  />
                </Row>
              </Card>
              <div id="weather-settings">
                <WeatherSettings config={config} texts={t} onChange={update} wallpaper={wallpaper} />
              </div>
              <Card>
                <DockClockPreview
                  on={config.dockClock ?? false}
                  weather={config.weather ?? true}
                  weatherStyle={config.weatherStyle ?? "sky"}
                  order={dockWidgets(config.dockWidgetOrder)}
                  locale={config.language === "auto" ? navigator.language : config.language}
                  wallpaper={wallpaper}
                />
                <Row label={t.dockClock} hint={t.dockClockHint}>
                  <Toggle
                    label={t.dockClock}
                    checked={config.dockClock ?? false}
                    onChange={(dockClock) => update({ dockClock })}
                  />
                </Row>
              </Card>
              <Card>
                <FeatureTiles
                  label={t.dockItems}
                  columns={4}
                >
                  <FeatureTile key="start" label={t.showStart} preview={<DockItemPreview item="start" />} checked={config.showStart ?? true} onChange={(showStart) => update({ showStart })} />
                  <FeatureTile key="explorer" label={t.pinExplorer} hint={t.pinExplorerHint} preview={<DockItemPreview item="explorer" />} checked={config.pinExplorer ?? true} onChange={(pinExplorer) => update({ pinExplorer })} />
                  <FeatureTile key="downloads" label={t.showDownloads} preview={<DockItemPreview item="downloads" />} checked={config.showDownloads ?? true} onChange={(showDownloads) => update({ showDownloads })} />
                  <FeatureTile key="trash" label={t.showTrash} preview={<DockItemPreview item="trash" />} checked={config.showTrash ?? true} onChange={(showTrash) => update({ showTrash })} />
                </FeatureTiles>
                <SubRow
                  label={(config.language === "ru" || (config.language === "auto" && navigator.language.toLowerCase().startsWith("ru"))) ? "Иконка «Пуск»" : "Start icon"}
                  hint={(config.language === "ru" || (config.language === "auto" && navigator.language.toLowerCase().startsWith("ru"))) ? "Стандартный логотип Windows 11 или плитка Muelle" : "Standard Windows 11 logo or Muelle tile"}
                  open={config.showStart ?? true}
                >
                  <Segmented<StartIconStyle>
                    label="Start icon"
                    value={config.startIconStyle ?? "windows11"}
                    options={[
                      { value: "windows11", label: "Windows 11" },
                      { value: "muelle", label: "Muelle" },
                    ]}
                    onChange={(startIconStyle) => update({ startIconStyle })}
                  />
                </SubRow>
              </Card>
              <Card>
                <Row icon={<SettingIcon name="folder" />} label={t.shortcutsFolder} hint={config.shortcutsFolder ?? t.shortcutsFolderHint}>
                  <div className="push-group">
                    {config.shortcutsFolder ? (
                      <button type="button" className="push" onClick={() => update({ shortcutsFolder: null })}>
                        {t.shortcutsFolderRemove}
                      </button>
                    ) : null}
                    <button type="button" className="push" onClick={chooseFolder}>
                      {t.shortcutsFolderChoose}
                    </button>
                  </div>
                </Row>
              </Card>
            </>
          ) : section === "windows" ? (
            <>
              <Card title={t.groupMinimize}>
                <Row icon={<SettingIcon name="genie" />} label={t.genie} hint={t.genieHint}>
                  <Toggle
                    label={t.genie}
                    checked={config.genie}
                    onChange={(genie) => update({ genie })}
                  />
                </Row>
                <SubRow label={t.genieSpeed} open={config.genie} stacked>
                  <VisualChoices<GenieSpeed>
                    label={t.genieSpeed}
                    hideLabel
                    value={config.genieSpeed}
                    options={[
                      { value: "normal", label: t.genieSpeedNormal, preview: <SpeedPreview speed="normal" />, detail: `${durationFormat.format(0.5)} s` },
                      { value: "fast", label: t.genieSpeedFast, preview: <SpeedPreview speed="fast" />, detail: `${durationFormat.format(0.35)} s` },
                      { value: "faster", label: t.genieSpeedFaster, preview: <SpeedPreview speed="faster" />, detail: `${durationFormat.format(0.25)} s` },
                    ]}
                    onChange={(genieSpeed) => update({ genieSpeed })}
                  />
                </SubRow>
                <SubRow label={t.genieOff} hint={t.genieOffHint} open={config.genie && !animations}>
                  <button type="button" className="push" onClick={() => void openAnimationSettings()}>
                    {t.genieOffAction}
                  </button>
                </SubRow>
                <Row icon={<SettingIcon name="windows" />} label={t.showMinimized} hint={t.showMinimizedHint}>
                  <Toggle
                    label={t.showMinimized}
                    checked={config.showMinimized}
                    onChange={(showMinimized) => update({ showMinimized })}
                  />
                </Row>
              </Card>
              <Card title={t.windowPreviews}>
                <VisualChoices<WindowPreviews>
                  label={t.windowPreviews}
                  hideLabel
                  value={config.windowPreviews ?? "multiple"}
                  options={[
                    { value: "always", label: t.windowPreviewsAlways, detail: t.windowPreviewsAlwaysHint, preview: <HoverPreview mode="always" wallpaper={wallpaper} /> },
                    { value: "multiple", label: t.windowPreviewsMultiple, detail: t.windowPreviewsMultipleHint, preview: <HoverPreview mode="multiple" wallpaper={wallpaper} /> },
                    { value: "never", label: t.windowPreviewsNever, detail: t.windowPreviewsNeverHint, preview: <HoverPreview mode="never" wallpaper={wallpaper} /> },
                  ]}
                  onChange={(windowPreviews) => update({ windowPreviews })}
                />
              </Card>
              <Card>
                <Row label={t.clickShowsWindows} hint={t.clickShowsWindowsHint}>
                  <Toggle
                    label={t.clickShowsWindows}
                    checked={config.clickShowsWindows ?? true}
                    onChange={(clickShowsWindows) => update({ clickShowsWindows })}
                  />
                </Row>
                <Row label={t.showOtherWorkspaces} hint={t.showOtherWorkspacesHint}>
                  <Toggle
                    label={t.showOtherWorkspaces}
                    checked={config.showOtherWorkspaces ?? false}
                    onChange={(showOtherWorkspaces) => update({ showOtherWorkspaces })}
                  />
                </Row>
              </Card>
            </>
          ) : section === "menubar" ? (
            <>
              <Card>
                <Row icon={<SettingIcon name="menu" />} label={t.menuBarShow} hint={t.menuBarHint}>
                  <Toggle
                    label={t.menuBarShow}
                    checked={config.menuBar}
                    onChange={(menuBar) => update({ menuBar })}
                  />
                </Row>
                <SubRow label={t.menuBarHidingMode} stacked open={config.menuBar}>
                  <VisualChoices<DockHidingMode>
                    label={t.menuBarHidingMode}
                    hideLabel
                    value={config.menuBarAutoHide ? "automatic" : config.menuBarSmartHide ? "intelligent" : "visible"}
                    options={[
                      { value: "visible", label: t.dockHidingVisible, hint: t.menuBarHidingVisibleHint, preview: <HidingPreview mode="visible" target="bar" wallpaper={wallpaper} /> },
                      { value: "automatic", label: t.dockHidingAutomatic, hint: t.menuBarAutoHideHint, preview: <HidingPreview mode="automatic" target="bar" wallpaper={wallpaper} /> },
                      { value: "intelligent", label: t.dockHidingIntelligent, hint: t.menuBarHidingIntelligentHint, preview: <HidingPreview mode="intelligent" target="bar" wallpaper={wallpaper} /> },
                    ]}
                    onChange={(mode) => update({ menuBarAutoHide: mode === "automatic", menuBarSmartHide: mode === "intelligent" })}
                  />
                </SubRow>
                <SubRow label={t.menuBarContent} stacked open={config.menuBar}>
                  <FeatureTiles label={t.menuBarContent} hideLabel>
                    <FeatureTile key="music" label={t.menuBarMusic} hint={t.menuBarMusicHint} preview={<MusicTilePreview />} checked={config.menuBarMusic} onChange={(menuBarMusic) => update({ menuBarMusic })} />
                    <FeatureTile key="ai" label={t.aiUsage} hint={t.aiUsageHint} preview={<UsageTilePreview />} checked={config.aiUsage} onChange={(aiUsage) => update({ aiUsage })} />
                    <FeatureTile key="accessories" label={t.accessoryBattery} hint={t.accessoryBatteryHint} preview={<AccessoriesTilePreview />} checked={config.accessoryBattery} onChange={(accessoryBattery) => update({ accessoryBattery })} />
                    <FeatureTile key="monitor" label={t.menuBarSystemMonitor} hint={t.menuBarSystemMonitorHint} preview={<MonitorTilePreview />} checked={config.menuBarSystemMonitor ?? false} onChange={(menuBarSystemMonitor) => update({ menuBarSystemMonitor })} />
                    <FeatureTile key="notifications" label={t.menuBarNotifications} hint={t.menuBarNotificationsHint} preview={<NotificationsTilePreview />} checked={config.menuBarNotifications ?? false} onChange={(menuBarNotifications) => update({ menuBarNotifications })} />
                    <FeatureTile key="displays" label={t.menuBarAllDisplays} hint={t.menuBarAllDisplaysHint} preview={<DisplaysTilePreview />} checked={config.menuBarAllDisplays ?? true} onChange={(menuBarAllDisplays) => update({ menuBarAllDisplays })} />
                  </FeatureTiles>
                </SubRow>
                <SubRow label={t.menuBarDimInactive} hint={t.menuBarDimInactiveHint} open={config.menuBar && (config.menuBarAllDisplays ?? true)}>
                  <Toggle
                    label={t.menuBarDimInactive}
                    checked={config.menuBarDimInactive ?? false}
                    onChange={(menuBarDimInactive) => update({ menuBarDimInactive })}
                  />
                </SubRow>
                <SubRow
                  label={t.menuBarLocalMusic}
                  hint={t.menuBarLocalMusicHint}
                  open={config.menuBar && config.menuBarMusic}
                >
                  <Toggle
                    label={t.menuBarLocalMusic}
                    checked={config.menuBarLocalMusic ?? true}
                    onChange={(menuBarLocalMusic) => update({ menuBarLocalMusic })}
                  />
                </SubRow>
                <SubRow
                  label={t.menuBarMusicFolder}
                  hint={config.menuBarMusicFolder ?? t.menuBarMusicFolderDefault}
                  open={config.menuBar && config.menuBarMusic}
                >
                  <div className="push-group">
                    {config.menuBarMusicFolder ? (
                      <button type="button" className="push" onClick={() => update({ menuBarMusicFolder: null })}>
                        {t.menuBarMusicFolderReset}
                      </button>
                    ) : null}
                    <button type="button" className="push" onClick={chooseMusicFolder}>
                      {t.menuBarMusicFolderChoose}
                    </button>
                  </div>
                </SubRow>
                <SubRow label={t.clockTarget} hint={config.menuBarClockTarget ?? t.clockTargetDefault} open={config.menuBar}>
                  <div className="push-group">
                    {config.menuBarClockTarget ? (
                      <button type="button" className="push" onClick={() => update({ menuBarClockTarget: null })}>
                        {t.clockTargetReset}
                      </button>
                    ) : null}
                    <button type="button" className="push" onClick={chooseClockTarget}>
                      {t.clockTargetChoose}
                    </button>
                  </div>
                </SubRow>
              </Card>
              {config.menuBar ? (
                <>
                  <Card title={t.menuBarLook}>
                    <Row label={t.menuBarIconSize}>
                      <Slider
                        label={t.menuBarIconSize}
                        value={config.menuBarIconSize ?? 15}
                        min={12}
                        max={18}
                        onChange={(menuBarIconSize) => update({ menuBarIconSize })}
                      />
                    </Row>
                    <Row label={t.menuBarIconSpacing}>
                      <Slider
                        label={t.menuBarIconSpacing}
                        value={config.menuBarIconSpacing ?? 16}
                        min={4}
                        max={32}
                        onChange={(menuBarIconSpacing) => update({ menuBarIconSpacing })}
                      />
                    </Row>
                    <Row label={t.menuBarClockFormat}>
                      <Segmented<ClockFormat>
                        label={t.menuBarClockFormat}
                        value={config.menuBarClockFormat ?? "full"}
                        options={[
                          { value: "full", label: t.menuBarClockFull },
                          { value: "day", label: t.menuBarClockDay },
                          { value: "time", label: t.menuBarClockTime },
                        ]}
                        onChange={(menuBarClockFormat) => update({ menuBarClockFormat })}
                      />
                    </Row>
                    <Row label={t.menuBarClockSize}>
                      <Slider
                        label={t.menuBarClockSize}
                        value={config.menuBarClockSize ?? 13}
                        min={11}
                        max={16}
                        onChange={(menuBarClockSize) => update({ menuBarClockSize })}
                      />
                    </Row>
                  </Card>
                  <Card title={t.menuBarExtras}>
                    <Row label={t.menuBarCircle}>
                      <Toggle
                        label={t.menuBarCircle}
                        checked={config.menuBarCircle ?? true}
                        onChange={(menuBarCircle) => update({ menuBarCircle })}
                      />
                    </Row>
                    <SubRow label={t.menuBarIconStyle} stacked open={iconShown}>
                      <VisualChoices<MenuBarIcon>
                        label={t.menuBarIconStyle}
                        hideLabel
                        columns={4}
                        value={menuIcon}
                        options={[
                          { value: "ring", label: t.menuBarIconRing, preview: <MenuIconPreview icon="ring" /> },
                          { value: "windows", label: t.menuBarIconWindows, preview: <MenuIconPreview icon="windows" /> },
                          { value: "macos", label: t.menuBarIconMacos, preview: <MenuIconPreview icon="macos" /> },
                          { value: "custom", label: t.menuBarIconCustom, preview: <MenuIconPreview icon="custom" picture={iconPreview} /> },
                        ]}
                        onChange={(menuBarIcon) => { setIconProblem(null); update({ menuBarIcon }); }}
                      />
                    </SubRow>
                    <SubRow
                      label={t.menuBarIconFile}
                      hint={iconProblem ? `${t[ICON_PROBLEM_TEXTS[iconProblem]]} ${t.menuBarIconRules}` : t.menuBarIconRules}
                      open={iconShown && menuIcon === "custom"}
                    >
                      <div className="push-group">
                        {config.menuBarIconFile ? (
                          <button type="button" className="push" onClick={() => { setIconProblem(null); update({ menuBarIconFile: null }); }}>
                            {t.menuBarIconRemove}
                          </button>
                        ) : null}
                        <button type="button" className="push" onClick={chooseMenuIcon}>
                          {t.menuBarIconChoose}
                        </button>
                      </div>
                    </SubRow>
                    <SubRow label={t.menuBarCircleMenu} hint={t.menuBarCircleMenuHint} open={config.menuBarCircle ?? true}>
                      <Toggle
                        label={t.menuBarCircleMenu}
                        checked={config.menuBarCircleMenu ?? true}
                        onChange={(menuBarCircleMenu) => update({ menuBarCircleMenu })}
                      />
                    </SubRow>
                  </Card>
                  <Card title={isRu ? "Фон и стекло" : "Background & Glass"}>
                    <Row
                      label={isRu ? "Сила размытия (Blur)" : "Backdrop blur"}
                      hint={isRu ? "Интенсивность размытия фона под верхней панелью (0% отключает блюр)" : "Intensity of background blur behind the menu bar (0% disables blur)"}
                    >
                      <Slider
                        label="Menu bar blur"
                        value={config.menuBarBlur ?? 100}
                        min={0}
                        max={100}
                        unit="%"
                        onChange={(menuBarBlur) => update({ menuBarBlur })}
                      />
                    </Row>
                    <Row
                      label={isRu ? "Своя прозрачность фона" : "Custom background opacity"}
                      hint={isRu ? "Переопределяет плотность подложки текущей темы (0% — полностью прозрачная)" : "Overrides theme background opacity (0% is completely transparent)"}
                    >
                      <Toggle
                        label="Custom background opacity"
                        checked={config.menuBarOpacity != null}
                        onChange={(custom) => update({ menuBarOpacity: custom ? 45 : null })}
                      />
                    </Row>
                    <SubRow label={isRu ? "Непрозрачность подложки" : "Background opacity"} open={config.menuBarOpacity != null}>
                      <Slider
                        label="Background opacity"
                        value={config.menuBarOpacity ?? 45}
                        min={0}
                        max={100}
                        unit="%"
                        onChange={(menuBarOpacity) => update({ menuBarOpacity })}
                      />
                    </SubRow>
                    <Row
                      label={isRu ? "Свой цвет фона" : "Custom background color"}
                      hint={isRu ? "Задать собственный оттенок панели вместо цвета темы" : "Use a custom tint color instead of the theme color"}
                    >
                      <Toggle
                        label="Custom background color"
                        checked={config.menuBarCustomColor != null}
                        onChange={(custom) => update({ menuBarCustomColor: custom ? "#141418" : null })}
                      />
                    </Row>
                    <SubRow label={isRu ? "Цвет" : "Color"} open={config.menuBarCustomColor != null}>
                      <div className="push-group" style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <input
                          type="color"
                          aria-label="Menu bar color"
                          value={config.menuBarCustomColor ?? "#141418"}
                          onChange={(e) => update({ menuBarCustomColor: e.target.value })}
                          style={{ width: 32, height: 26, border: "none", background: "transparent", cursor: "pointer", padding: 0 }}
                        />
                        <span className="row-hint" style={{ fontFamily: "monospace" }}>
                          {config.menuBarCustomColor ?? "#141418"}
                        </span>
                        <button type="button" className="push" onClick={() => update({ menuBarCustomColor: null })}>
                          {isRu ? "Сброс" : "Reset"}
                        </button>
                      </div>
                    </SubRow>
                    <Row
                      label={isRu ? "Цвет текста и значков" : "Text & icon color"}
                      hint={isRu ? "Автоматически по теме или принудительно светлые/тёмные" : "Automatic from theme, or force light/dark"}
                    >
                      <Segmented<MenuBarInk>
                        label="Text & icon color"
                        value={config.menuBarInk ?? "auto"}
                        options={[
                          { value: "auto", label: isRu ? "Авто" : "Auto" },
                          { value: "light", label: isRu ? "Светлые" : "Light" },
                          { value: "dark", label: isRu ? "Тёмные" : "Dark" },
                        ]}
                        onChange={(menuBarInk) => update({ menuBarInk })}
                      />
                    </Row>
                    <Row
                      label={isRu ? "Нижняя граница панели" : "Bottom hairline border"}
                      hint={isRu ? "Тонкая разделительная линия по нижнему краю панели" : "Subtle divider line along the bottom edge"}
                    >
                      <Toggle
                        label="Bottom hairline border"
                        checked={config.menuBarBorder ?? false}
                        onChange={(menuBarBorder) => update({ menuBarBorder })}
                      />
                    </Row>
                  </Card>
                  <Card title={isRu ? "Размеры и отступы" : "Layout & Typography"}>
                    <Row label={isRu ? "Высота панели" : "Bar height"}>
                      <Slider
                        label="Bar height"
                        value={config.menuBarHeight ?? 28}
                        min={22}
                        max={44}
                        onChange={(menuBarHeight) => update({ menuBarHeight })}
                      />
                    </Row>
                    <Row label={isRu ? "Размер шрифта" : "Font size"}>
                      <Slider
                        label="Font size"
                        value={config.menuBarFontSize ?? 13}
                        min={10}
                        max={18}
                        onChange={(menuBarFontSize) => update({ menuBarFontSize })}
                      />
                    </Row>
                    <Row label={isRu ? "Боковые отступы" : "Side margin"}>
                      <Slider
                        label="Side margin"
                        value={config.menuBarSideMargin ?? 14}
                        min={4}
                        max={32}
                        onChange={(menuBarSideMargin) => update({ menuBarSideMargin })}
                      />
                    </Row>
                    <Row label={isRu ? "Расстояние между значками" : "Item spacing"}>
                      <Slider
                        label="Item spacing"
                        value={config.menuBarItemGap ?? 16}
                        min={6}
                        max={28}
                        onChange={(menuBarItemGap) => update({ menuBarItemGap })}
                      />
                    </Row>
                  </Card>
                  <Card title={isRu ? "Видимость значков" : "Visible Items"}>
                    <Row label={isRu ? "Название активного приложения" : "Active app name"}>
                      <Toggle label="Active app name" checked={config.menuBarShowAppName ?? true} onChange={(menuBarShowAppName) => update({ menuBarShowAppName })} />
                    </Row>
                    <Row label={isRu ? "Часы" : "Clock"}>
                      <Toggle label="Clock" checked={config.menuBarShowClock ?? true} onChange={(menuBarShowClock) => update({ menuBarShowClock })} />
                    </Row>
                    <SubRow label={isRu ? "Показывать дату рядом с часами" : "Show date next to clock"} open={config.menuBarShowClock ?? true}>
                      <Toggle label="Show date" checked={config.menuBarShowDate ?? true} onChange={(menuBarShowDate) => update({ menuBarShowDate })} />
                    </SubRow>
                    <Row label={isRu ? "Центр управления" : "Control Center"}>
                      <Toggle label="Control Center" checked={config.menuBarShowControlCenter ?? true} onChange={(menuBarShowControlCenter) => update({ menuBarShowControlCenter })} />
                    </Row>
                    <Row label={isRu ? "Поиск (лупа)" : "Search"}>
                      <Toggle label="Search" checked={config.menuBarShowSearch ?? true} onChange={(menuBarShowSearch) => update({ menuBarShowSearch })} />
                    </Row>
                    <Row label={isRu ? "Сеть (Wi-Fi / Ethernet)" : "Network"}>
                      <Toggle label="Network" checked={config.menuBarShowNetwork ?? true} onChange={(menuBarShowNetwork) => update({ menuBarShowNetwork })} />
                    </Row>
                    <Row label={isRu ? "Звук" : "Volume"}>
                      <Toggle label="Volume" checked={config.menuBarShowVolume ?? true} onChange={(menuBarShowVolume) => update({ menuBarShowVolume })} />
                    </Row>
                    <Row label="Bluetooth">
                      <Toggle label="Bluetooth" checked={config.menuBarShowBluetooth ?? true} onChange={(menuBarShowBluetooth) => update({ menuBarShowBluetooth })} />
                    </Row>
                    <Row label={isRu ? "Батарея" : "Battery"}>
                      <Toggle label="Battery" checked={config.menuBarShowBattery ?? true} onChange={(menuBarShowBattery) => update({ menuBarShowBattery })} />
                    </Row>
                    <Row label={isRu ? "Язык ввода (раскладка)" : "Input language"}>
                      <Toggle label="Input language" checked={config.menuBarShowInput ?? true} onChange={(menuBarShowInput) => update({ menuBarShowInput })} />
                    </Row>
                    <Row label={isRu ? "Системный трей (иконки приложений)" : "System tray icons"}>
                      <Toggle label="System tray icons" checked={config.menuBarShowTray ?? true} onChange={(menuBarShowTray) => update({ menuBarShowTray })} />
                    </Row>
                    <Row label={isRu ? "Стрелка скрытых значков" : "Hidden icons chevron"}>
                      <Toggle label="Hidden icons chevron" checked={config.menuBarShowHiddenIcons ?? true} onChange={(menuBarShowHiddenIcons) => update({ menuBarShowHiddenIcons })} />
                    </Row>
                    <Row label={isRu ? "Представление задач" : "Task View"}>
                      <Toggle label="Task View" checked={config.menuBarShowTaskView ?? true} onChange={(menuBarShowTaskView) => update({ menuBarShowTaskView })} />
                    </Row>
                    <Row label={isRu ? "Виджеты Windows" : "Windows Widgets"}>
                      <Toggle label="Windows Widgets" checked={config.menuBarShowWidgets ?? true} onChange={(menuBarShowWidgets) => update({ menuBarShowWidgets })} />
                    </Row>
                  </Card>
                </>
              ) : null}
            </>
          ) : section === "island" ? (
            <>
              <Card title={t.groupBehavior}>
                {islandAvailable ? null : <p className="card-note row-hint">{t.islandNeeds}</p>}
                <SubRow label={t.islandShow} hint={t.islandShowHint} open={islandAvailable}>
                  <Toggle
                    label={t.islandShow}
                    checked={config.menuBarIsland ?? true}
                    onChange={(menuBarIsland) => update({ menuBarIsland })}
                  />
                </SubRow>
                <SubRow label={t.islandPosition} open={islandShown}>
                  <Segmented<IslandPosition>
                    label={t.islandPosition}
                    value={islandPosition}
                    options={[
                      { value: "left", label: t.islandPositionLeft },
                      { value: "center", label: t.islandPositionCenter },
                      { value: "right", label: t.islandPositionRight },
                    ]}
                    onChange={(menuBarIslandPosition) => update({ menuBarIslandPosition })}
                  />
                </SubRow>
                <SubRow label={t.menuBarIslandAiNotices} hint={t.menuBarIslandAiNoticesHint} open={config.menuBar}>
                  <Toggle
                    label={t.menuBarIslandAiNotices}
                    checked={config.menuBarIslandAiNotices ?? false}
                    onChange={(menuBarIslandAiNotices) => update({ menuBarIslandAiNotices })}
                  />
                </SubRow>
                <SubRow label={t.menuBarUsageSeparate} hint={t.menuBarUsageSeparateHint} open={usageAvailable}>
                  <Toggle
                    label={t.menuBarUsageSeparate}
                    checked={config.menuBarUsageSeparate ?? false}
                    onChange={(menuBarUsageSeparate) => update({ menuBarUsageSeparate })}
                  />
                </SubRow>
                <SubRow label={t.menuBarUsagePosition} open={usageSeparate}>
                  <Segmented<IslandPosition>
                    label={t.menuBarUsagePosition}
                    value={usagePosition}
                    options={[
                      { value: "left", label: t.islandPositionLeft },
                      { value: "center", label: t.islandPositionCenter },
                      { value: "right", label: t.islandPositionRight },
                    ]}
                    onChange={(menuBarUsagePosition) => update({ menuBarUsagePosition })}
                  />
                </SubRow>
                <SubRow
                  label={t.islandHoverExpand}
                  hint={t.islandHoverExpandHint}
                  open={islandShown || usageSeparate}
                >
                  <Toggle
                    label={t.islandHoverExpand}
                    checked={config.menuBarIslandHoverExpand ?? false}
                    onChange={(menuBarIslandHoverExpand) => update({ menuBarIslandHoverExpand })}
                  />
                </SubRow>
                <SubRow
                  label={t.musicVisualizer}
                  hint={t.musicVisualizerHint}
                  open={playerShown}
                  preview={
                    <MusicVisualizerPreview on={config.menuBarMusicVisualizer ?? false} />
                  }
                >
                  <Toggle
                    label={t.musicVisualizer}
                    checked={config.menuBarMusicVisualizer ?? false}
                    onChange={(menuBarMusicVisualizer) => update({ menuBarMusicVisualizer })}
                  />
                </SubRow>
              </Card>
              {islandShown || usageSeparate ? (
                <Card title={t.appearance}>
                  <SubRow
                    label={t.islandStyle}
                    stacked
                    open={islandShown}
                  >
                    <VisualChoices<IslandStyle>
                      label={t.islandStyle}
                      hideLabel
                      value={config.menuBarIslandStyle}
                      options={[
                        { value: "notch", label: t.islandStyleNotch, preview: <IslandPreview style="notch" wallpaper={wallpaper} /> },
                        { value: "bubble", label: t.islandStyleBubble, preview: <IslandPreview style="bubble" wallpaper={wallpaper} /> },
                      ]}
                      onChange={(menuBarIslandStyle) => update({ menuBarIslandStyle })}
                    />
                  </SubRow>
                  <SubRow
                    label={t.menuBarIslandMerged}
                    hint={t.menuBarIslandMergedHint}
                    open={islandShown && config.menuBarIslandStyle !== "bubble"}
                  >
                    <Toggle
                      label={t.menuBarIslandMerged}
                      checked={config.menuBarIslandMerged ?? false}
                      onChange={(menuBarIslandMerged) => update({ menuBarIslandMerged })}
                    />
                  </SubRow>
                  <SubRow
                    label={t.menuBarIslandCoverTint}
                    hint={t.menuBarIslandCoverTintHint}
                    open={islandShown}
                  >
                    <Toggle
                      label={t.menuBarIslandCoverTint}
                      checked={config.menuBarIslandCoverTint ?? false}
                      onChange={(menuBarIslandCoverTint) => update({ menuBarIslandCoverTint })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarPlayerStyle} stacked open={playerShown}>
                    <VisualChoices<PlayerStyle>
                      label={t.menuBarPlayerStyle}
                      hideLabel
                      value={config.menuBarPlayerStyle ?? "classic"}
                      options={[
                        { value: "classic", label: t.menuBarPlayerStyleClassic, preview: <PlayerStylePreview style="classic" wallpaper={wallpaper} /> },
                        { value: "card", label: t.menuBarPlayerStyleCard, preview: <PlayerStylePreview style="card" wallpaper={wallpaper} /> },
                      ]}
                      onChange={(menuBarPlayerStyle) => update({ menuBarPlayerStyle })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsageGrouping} open={usageSeparate}>
                    <Segmented<UsageGrouping>
                      label={t.menuBarUsageGrouping}
                      value={usageGrouping}
                      options={[
                        { value: "together", label: t.menuBarUsageGroupingTogether },
                        { value: "capsules", label: t.menuBarUsageGroupingCapsules },
                      ]}
                      onChange={(menuBarUsageGrouping) => update({ menuBarUsageGrouping })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsageGauge} stacked open={usageShown}>
                    <VisualChoices<UsageGauge>
                      label={t.menuBarUsageGauge}
                      hideLabel
                      value={usageGauge}
                      options={gaugeChoices.map((gauge) => ({
                        value: gauge,
                        label: gaugeName(t, gauge),
                        preview: <UsageGaugePreview gauge={gauge} notch={usageInNotch} wallpaper={wallpaper} />,
                      }))}
                      onChange={(menuBarUsageGauge) => update({ menuBarUsageGauge })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsagePercent} open={usageShown}>
                    <Toggle
                      label={t.menuBarUsagePercent}
                      checked={config.menuBarUsagePercent ?? true}
                      onChange={(menuBarUsagePercent) => update({ menuBarUsagePercent })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsageWeekly} hint={t.menuBarUsageWeeklyHint} open={usageShown && (config.menuBarUsagePercent ?? true)}>
                    <Toggle
                      label={t.menuBarUsageWeekly}
                      checked={config.menuBarUsageWeekly ?? false}
                      onChange={(menuBarUsageWeekly) => update({ menuBarUsageWeekly })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsageManualSpacing} open={usageShown}>
                    <Toggle
                      label={t.menuBarUsageManualSpacing}
                      checked={usageManualSpacing}
                      onChange={(menuBarUsageManualSpacing) => update({ menuBarUsageManualSpacing })}
                    />
                  </SubRow>
                  <SubRow label={t.menuBarUsageSpacing} open={usageShown && usageManualSpacing}>
                    <Slider
                      label={t.menuBarUsageSpacing}
                      value={config.menuBarUsageSpacing ?? 16}
                      min={USAGE_SPACING.min}
                      max={USAGE_SPACING.max}
                      onChange={(menuBarUsageSpacing) => update({ menuBarUsageSpacing })}
                    />
                  </SubRow>
                  <SubRow
                    label={t.menuBarUsageInnerSpacing}
                    hint={t.menuBarUsageInnerSpacingHint}
                    open={usageShown && usageManualSpacing}
                  >
                    <Slider
                      label={t.menuBarUsageInnerSpacing}
                      value={config.menuBarUsageInnerSpacing ?? 6}
                      min={USAGE_INNER_SPACING.min}
                      max={USAGE_INNER_SPACING.max}
                      onChange={(menuBarUsageInnerSpacing) => update({ menuBarUsageInnerSpacing })}
                    />
                  </SubRow>
                </Card>
              ) : null}
            </>
          ) : section === "search" ? (
            <SearchSection
              t={t}
              search={config.search}
              onChange={(patch) => {
                const search = { ...config.search, ...patch };
                // A deliberate launcher choice also updates the single Win action.
                const action = patch.style === "both" || patch.style === "launchpad"
                  ? "launchpad" : patch.style === "spotlight" && config.winKeyMode === "launchpad" ? "search" : undefined;
                update(action ? { search, winKeyMode: action } : { search });
              }}
              flush={flushSettings}
            />
          ) : (
            <>
              <Card>
                <Row icon={<SettingIcon name="start" />} label={t.autostart}>
                  <Toggle label={t.autostart} checked={autostart} onChange={changeAutostart} />
                </Row>
                <Row icon={<SettingIcon name="language" />} label={t.language}>
                  <Select<Language>
                    label={t.language}
                    value={config.language}
                    options={[
                      { value: "auto", label: t.languageAuto },
                      ...LANGUAGE_OPTIONS,
                    ]}
                    onChange={(language) => update({ language })}
                  />
                </Row>
              </Card>
              <Card title={t.updates}>
                {!showBanner && <p className="card-note">{upstreamNotice}</p>}
                <Row icon={<SettingIcon name="updates" />} label={t.checkUpdates} hint={t.checkUpdatesHint}>
                  <Toggle
                    label={t.checkUpdates}
                    checked={config.checkUpdates}
                    onChange={(checkUpdates) => update({ checkUpdates })}
                  />
                </Row>
                <SubRow label={t.autoUpdate} hint={t.autoUpdateHint} open={config.checkUpdates}>
                  <Toggle
                    label={t.autoUpdate}
                    checked={config.autoUpdate}
                    onChange={(autoUpdate) => update({ autoUpdate })}
                  />
                </SubRow>
                <Row icon={<SettingIcon name="updates" />} label={t.updatesNow} hint={updateHint(t, updateState, version)}>
                  {waiting && updateState.kind !== "installing" ? (
                    <button type="button" className="push push-primary" onClick={() => install(waiting)}>
                      {t.updatesInstall}
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="push"
                      disabled={updateState.kind === "checking" || updateState.kind === "installing"}
                      onClick={recheck}
                    >
                      {t.updatesCheck}
                    </button>
                  )}
                </Row>
              </Card>
              <Card>
                <Row
                  icon={<SettingIcon name="clipboard" />}
                  label={t.diagnostics}
                  hint={diagnosticsState === "copied" ? t.diagnosticsCopied
                    : diagnosticsState === "error" ? t.diagnosticsError : t.diagnosticsHint}
                >
                  <button type="button" className="push" onClick={copyDiagnostics}>
                    {t.diagnosticsCopy}
                  </button>
                </Row>
                <Row
                  icon={<SettingIcon name="clipboard" />}
                  label={t.importSettings}
                  hint={importState === "done" ? t.importSettingsDone
                    : importState === "empty" ? t.importSettingsEmpty
                    : importState === "invalid" ? t.importSettingsInvalid
                    : importState === "error" ? t.importSettingsError : t.importSettingsHint}
                >
                  <button type="button" className="push" onClick={() => { setImportOpen(!importOpen); setImportState(""); }}>
                    {importOpen ? t.importSettingsCancel : t.importSettingsOpen}
                  </button>
                </Row>
                <SubRow label={t.importSettingsPaste} open={importOpen} stacked>
                  <div className="import-settings">
                    <textarea
                      className="text-input"
                      rows={6}
                      dir="ltr"
                      spellCheck={false}
                      aria-label={t.importSettingsPaste}
                      value={importText}
                      onChange={(event) => setImportText(event.target.value)}
                    />
                    <button type="button" className="push push-primary" disabled={!importText.trim()} onClick={runImport}>
                      {t.importSettingsApply}
                    </button>
                  </div>
                </SubRow>
              </Card>
              <Card>
                <Row icon={<SettingIcon name="reset" />} label={t.reset} hint={confirmingReset ? t.resetConfirmHint : t.resetHint}>
                  <button
                    type="button"
                    className={confirmingReset ? "push push-danger" : "push"}
                    onClick={reset}
                  >
                    {confirmingReset ? t.resetConfirm : t.resetButton}
                  </button>
                </Row>
              </Card>
            </>
          )}
          {failed ? (
            <div className="error" role="alert">
              <p>{t.saveError}</p>
              <details>
                <summary>{t.saveErrorDetails}</summary>
                <pre>{failed}</pre>
              </details>
              {pending.current ? <button type="button" className="push" onClick={() => void flushSettings()}>{t.saveRetry}</button> : null}
            </div>
          ) : null}
        </div>
      </main>
    </div>
  );
}

function updateHint(t: Texts, state: UpdateState, version: string): string {
  switch (state.kind) {
    case "off":
      return t.updatesOff;
    case "checking":
      return t.updatesChecking;
    case "current":
      return t.updatesCurrent.replace("{version}", version);
    case "available":
      return t.updatesAvailable.replace("{version}", state.info.version);
    case "installing":
      return t.updatesInstalling;
    case "installFailed":
      return t.updateInstallError;
    case "error":
      return t.updatesError;
  }
}

const SECTIONS: readonly SectionId[] = ["dock", "start", "search", "appearance", "glass", "menubar", "island", "windows", "system"];

const ICON_PROBLEMS: readonly IconProblem[] = ["format", "size", "square", "dimensions", "save"];
/** What each refusal says. */
const ICON_PROBLEM_TEXTS = {
  format: "menuBarIconBadFormat",
  size: "menuBarIconTooBig",
  square: "menuBarIconNotSquare",
  dimensions: "menuBarIconBadSize",
  save: "menuBarIconSaveFailed",
} as const satisfies Record<IconProblem, keyof Texts>;

const THEMES: readonly Appearance[] = ["auto", "light", "dark", "frosted", "clear", "liquidGlass"];

function themeName(t: Texts, theme: Appearance): string {
  switch (theme) {
    case "auto":
      return t.themeAuto;
    case "light":
      return t.themeLight;
    case "dark":
      return t.themeDark;
    case "frosted":
      return t.themeFrosted;
    case "clear":
      return t.themeClear;
    case "liquidGlass":
      return t.themeLiquidGlass;
  }
}

type DisplayPositionChoice = "default" | DockPosition;

function displayPositionOf(
  overrides: Record<string, DockPosition> | undefined,
  displayId: string,
): DisplayPositionChoice {
  if (!overrides) return "default";
  const target = displayId.toLowerCase();
  const match = Object.entries(overrides).find(([id]) => id.toLowerCase() === target);
  return match ? match[1] : "default";
}

function withDisplayPosition(
  overrides: Record<string, DockPosition> | undefined,
  displayId: string,
  choice: DisplayPositionChoice,
): Record<string, DockPosition> {
  const target = displayId.toLowerCase();
  const next: Record<string, DockPosition> = {};
  for (const [id, position] of Object.entries(overrides ?? {})) {
    if (id.toLowerCase() !== target) next[id] = position;
  }
  if (choice !== "default") next[displayId] = choice;
  return next;
}

function gaugeName(t: Texts, gauge: UsageGauge): string {
  switch (gauge) {
    case "classic":
      return t.menuBarUsageGaugeClassic;
    case "ring":
      return t.menuBarUsageGaugeRing;
    case "border":
      return t.menuBarUsageGaugeBorder;
  }
}

/** Material presets style the shell; only explicit light/dark override Windows' app theme. */
const windowTheme = (theme: Appearance) =>
  theme === "light" || theme === "dark" ? theme : null;

function sectionTitle(t: Texts, section: SectionId, isRu: boolean): string {
  switch (section) {
    case "start":
      return isRu ? "Пуск и клавиша Win" : "Start & Win key";
    case "glass":
      return isRu ? "Стекло и эффекты" : "Glass & effects";
    case "appearance":
      return t.appearance;
    case "dock":
      return t.dock;
    case "windows":
      return t.windows;
    case "menubar":
      return t.menuBar;
    case "island":
      return t.island;
    case "search":
      return t.search;
    case "system":
      return t.system;
  }
}

interface NavItemProps {
  section: SectionId;
  active: boolean;
  onSelect: () => void;
  /** Accessible text of a red badge, as macOS shows for a pending update. */
  badge?: string;
  children: string;
}

function NavItem({ section, active, onSelect, badge, children }: NavItemProps) {
  return (
    <button
      type="button"
      className="nav-item"
      aria-current={active ? "page" : undefined}
      onClick={onSelect}
    >
      <SectionIcon section={section} />
      {children}
      {badge ? (
        <span className="nav-badge" role="img" aria-label={badge}>
          1
        </span>
      ) : null}
    </button>
  );
}
