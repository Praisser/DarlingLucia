import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { getVersion } from '@tauri-apps/api/app';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { CheckCircle2, Clapperboard, Download, ImagePlus, Play, ShieldAlert, ShieldCheck, Square, X } from 'lucide-react';
import type {
  AppPaths,
  F10MenuConfig,
  F10SchemaItem,
  GraphicsConfig,
  HostHardware,
  LauncherSettings,
  LogEntry,
  PreflightReport,
  ReleaseInfo,
} from './types';
import { useDebouncedSave } from './hooks/useAutoSave';
import { BackdropLayer } from './components/BackdropLayer';
import { Sidebar, type NavTab } from './components/Sidebar';
import { PlayView, type HelpTipData } from './components/PlayView';
import { GraphicsView } from './components/GraphicsView';
import { ControlsView } from './components/ControlsView';
import { SettingsView, type SettingsSubTab } from './components/SettingsView';
import { Terminal } from './components/Terminal';
import { TelemetryCharts } from './components/TelemetryCharts';
import { autoProfile } from './lib/autoProfile';
import { MANAGED_ENV_KEYS } from './lib/envVars';

const DEFAULT_F10_MENU: F10MenuConfig = {
  language: 'default',
  upscalerSharpening: 'default',
  exposure: 'default',
  fovThirdOnFoot: 'default',
  fovThirdVehicle: 'default',
  fovFirstOnFoot: 'default',
  fovFirstVehicle: 'default',
  drawScale: 'default',
  crowdDensity: 'default',
  trafficDensity: 'default',
  weatherFix: false,
  reflexSleep: true,
  fgBackend: 'auto',
  fsrVersion: 'auto',
  fsrFgVersion: 'auto',
  perfOverlay: false,
  advisor: true,
  stretch: false,
  prompts: 'auto',
  dsTriggers: 'auto',
  dsTriggerStrength: 'strong',
  dsLightbar: 'dynamic',
  dsHaptics: 'auto',
  hapticsGain: '8',
  sensitivity: '1',
  invertY: false,
  wheelInvert: false,
  scrollScopeZoom: true,
  keyboardLayout: 'auto',
  vehicleAutoCenter: 'auto',
  mouseCamera: 'direct',
};

const RES_TO_DIMS: Record<string, string> = {
  '720p': '1280x720',
  '936p': '1664x936',
  '1080p': '1920x1080',
  '1440p': '2560x1440',
  '3440x1440': '3440x1440',
  '4k': '3840x2160',
};

const DIMS_TO_RES: Record<string, string> = {
  '1280x720': '720p',
  '1664x936': '936p',
  '1920x1080': '1080p',
  '2560x1440': '1440p',
  '3440x1440': '3440x1440',
  '3840x2160': '4k',
};

function upscalerToF10(u: string): { upscaler: string; upscaler_mode: string } {
  switch (u) {
    case 'off':
      return { upscaler: 'off', upscaler_mode: 'default' };
    case 'dlaa':
      return { upscaler: 'dlss', upscaler_mode: 'native' };
    case 'ultra-quality':
      return { upscaler: 'dlss', upscaler_mode: 'ultra quality' };
    case 'quality':
      return { upscaler: 'dlss', upscaler_mode: 'quality' };
    case 'balanced':
      return { upscaler: 'dlss', upscaler_mode: 'balanced' };
    case 'performance':
      return { upscaler: 'dlss', upscaler_mode: 'performance' };
    case 'ultra-performance':
      return { upscaler: 'dlss', upscaler_mode: 'ultra performance' };
    case 'fsr-quality':
      return { upscaler: 'fsr', upscaler_mode: 'quality' };
    case 'fsr-balanced':
      return { upscaler: 'fsr', upscaler_mode: 'balanced' };
    case 'fsr-performance':
      return { upscaler: 'fsr', upscaler_mode: 'performance' };
    default:
      return { upscaler: 'dlss', upscaler_mode: 'quality' };
  }
}

function f10ToUpscaler(family: string | undefined, mode: string | undefined, fallback: string): string {
  const f = (family && family !== 'default' ? family : fallback === 'off' ? 'dlss' : fallback.startsWith('fsr-') ? 'fsr' : 'dlss').toLowerCase();
  if (f === 'off') return 'off';
  const defaultMode =
    fallback === 'dlaa'
      ? 'native'
      : fallback === 'ultra-quality'
      ? 'ultra quality'
      : fallback === 'balanced' || fallback === 'fsr-balanced'
      ? 'balanced'
      : fallback === 'performance' || fallback === 'fsr-performance'
      ? 'performance'
      : fallback === 'ultra-performance'
      ? 'ultra performance'
      : 'quality';
  const m = (mode && mode !== 'default' ? mode : defaultMode).toLowerCase();
  if (f === 'dlss') {
    if (m === 'native') return 'dlaa';
    if (m === 'ultra quality') return 'ultra-quality';
    if (m === 'quality') return 'quality';
    if (m === 'balanced') return 'balanced';
    if (m === 'performance') return 'performance';
    if (m === 'ultra performance') return 'ultra-performance';
  } else if (f === 'fsr') {
    if (m === 'quality') return 'fsr-quality';
    if (m === 'balanced') return 'fsr-balanced';
    if (m === 'performance') return 'fsr-performance';
  }
  return fallback;
}

function mirrorGraphicsToF10(
  patch: Partial<GraphicsConfig>,
  nextG: GraphicsConfig,
  prevF10: Record<string, string>,
): Record<string, string> {
  const next = { ...prevF10 };
  if ('frameCap' in patch) {
    next.frame_rate = !nextG.frameCap || nextG.frameCap === '0' ? 'default' : nextG.frameCap;
  }
  if ('resolution' in patch) {
    next.resolution = RES_TO_DIMS[nextG.resolution] ?? nextG.resolution;
  }
  if ('upscaler' in patch) {
    const mapped = upscalerToF10(nextG.upscaler);
    next.upscaler = mapped.upscaler;
    next.upscaler_mode = mapped.upscaler_mode;
  }
  if ('consoleProfile' in patch) {
    next.console = nextG.consoleProfile;
  }
  if ('windowMode' in patch) {
    next.display_mode = nextG.windowMode === 'windowed' ? 'windowed' : 'borderless';
  }
  if ('fgEnabled' in patch || 'fgMode' in patch) {
    next.frame_generation = nextG.fgEnabled ? nextG.fgMode || '2x' : 'off';
  }
  if ('streamBudgetMb' in patch) {
    next.stream_budget = nextG.streamBudgetMb > 0 ? String(nextG.streamBudgetMb) : 'default';
  }
  if ('lodScale' in patch) {
    next.lod_scale = nextG.lodScale || 'default';
  }
  if ('textureDetail' in patch) {
    next.texture_detail = nextG.textureDetail || 'default';
  }
  if ('recordingWorkers' in patch) {
    next.LARP_SUBRENDER_WORKERS = nextG.recordingWorkers || 'default';
  }
  if ('reverb' in patch) {
    next.LARP_DSP_CONVOLVE = nextG.reverb || 'default';
  }
  if ('nvapiCvv' in patch) {
    next.nvapi_cvv = nextG.nvapiCvv ? '1' : '0';
  }
  if ('dlssRayReconstruction' in patch) {
    next.dlss_rr = nextG.dlssRayReconstruction ? 'on' : 'off';
  }
  return next;
}

function mirrorF10ToGraphics(vals: Record<string, string>, base: GraphicsConfig): GraphicsConfig {
  const g = { ...base };
  if ('frame_rate' in vals) {
    const v = vals.frame_rate;
    g.frameCap = !v || v === 'default' ? '0' : v;
  }
  if ('resolution' in vals && vals.resolution && vals.resolution !== 'default') {
    g.resolution = DIMS_TO_RES[vals.resolution] ?? g.resolution;
  }
  if ('upscaler' in vals || 'upscaler_mode' in vals) {
    g.upscaler = f10ToUpscaler(vals.upscaler, vals.upscaler_mode, g.upscaler);
  }
  if ('console' in vals && vals.console && vals.console !== 'default') {
    g.consoleProfile = vals.console;
  }
  if ('display_mode' in vals && (vals.display_mode === 'windowed' || vals.display_mode === 'borderless')) {
    g.windowMode = vals.display_mode;
  }
  if ('frame_generation' in vals) {
    const fg = vals.frame_generation;
    if (!fg || fg === 'off' || fg === 'default') {
      g.fgEnabled = false;
    } else if (fg === '2x' || fg === '3x' || fg === '4x') {
      g.fgEnabled = true;
      g.fgMode = fg;
    }
  }
  if ('stream_budget' in vals) {
    const v = vals.stream_budget;
    const n = parseInt(v, 10);
    g.streamBudgetMb = !v || v === 'default' || Number.isNaN(n) ? 0 : n;
  }
  if ('LARP_SUBRENDER_WORKERS' in vals && vals.LARP_SUBRENDER_WORKERS && vals.LARP_SUBRENDER_WORKERS !== 'default') {
    g.recordingWorkers = vals.LARP_SUBRENDER_WORKERS;
  }
  if ('LARP_DSP_CONVOLVE' in vals && vals.LARP_DSP_CONVOLVE && vals.LARP_DSP_CONVOLVE !== 'default') {
    g.reverb = vals.LARP_DSP_CONVOLVE;
  }
  if ('nvapi_cvv' in vals) {
    const v = vals.nvapi_cvv;
    g.nvapiCvv = v === '1' || v === 'true' || v === 'on';
  }
  if ('dlss_rr' in vals) {
    const v = vals.dlss_rr;
    g.dlssRayReconstruction = v === '1' || v === 'true' || v === 'on';
  }
  if ('lod_scale' in vals && vals.lod_scale && vals.lod_scale !== 'default') {
    g.lodScale = vals.lod_scale;
  }
  if ('texture_detail' in vals && vals.texture_detail && vals.texture_detail !== 'default') {
    g.textureDetail = vals.texture_detail;
  }
  return g;
}

export default function App() {
  const [version, setVersion] = useState('');
  const [tab, setTab] = useState<NavTab>('PLAY');
  const [settingsSub, setSettingsSub] = useState<SettingsSubTab>('APPEARANCE');
  const [settings, setSettings] = useState<LauncherSettings | null>(null);
  const [f10Menu, setF10Menu] = useState<F10MenuConfig>(DEFAULT_F10_MENU);
  const [f10Schema, setF10Schema] = useState<F10SchemaItem[]>([]);
  const [f10Values, setF10Values] = useState<Record<string, string>>({});
  const [hardware, setHardware] = useState<HostHardware | null>(null);
  const [preflight, setPreflight] = useState<PreflightReport | null>(null);
  const [paths, setPaths] = useState<AppPaths | null>(null);

  const [isRunning, setIsRunning] = useState(false);
  const [elapsedSecs, setElapsedSecs] = useState(0);
  const [pausedByUser, setPausedByUser] = useState(false);
  const [nvBannerDismissed, setNvBannerDismissed] = useState(false);
  const [draggingMedia, setDraggingMedia] = useState(false);
  const [shadersWarm, setShadersWarm] = useState(false);
  const [shaStatus, setShaStatus] = useState<'idle' | 'verified' | 'mismatch'>('idle');
  const [updateRel, setUpdateRel] = useState<ReleaseInfo | null>(null);
  const [updatingSelf, setUpdatingSelf] = useState(false);

  const [uacOpen, setUacOpen] = useState(false);
  const [uacMb, setUacMb] = useState<1024 | 2048>(2048);
  const [uacBusy, setUacBusy] = useState(false);
  const [uacLog, setUacLog] = useState<string[]>([]);

  const [iniOpen, setIniOpen] = useState(false);
  const [toast, setToast] = useState('');
  const [liveLogs, setLiveLogs] = useState<LogEntry[]>([]);
  const [busyTool, setBusyTool] = useState<string | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key === '`') {
        e.preventDefault();
        setTab((t) => (t === 'CONSOLE' ? 'PLAY' : 'CONSOLE'));
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
  const pushLog = useCallback((lvl: string, msg: string) => {
    const ts = new Date().toTimeString().slice(0, 8);
    setLiveLogs((prev) => [...prev.slice(-999), { ts, lvl, msg }]);
  }, []);
  const [tip, setTip] = useState<{ data: HelpTipData; left: number; top: number } | null>(null);
  const toastTimer = useRef<number | null>(null);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimer.current !== null) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(''), 2600);
  }, []);
export default function App() {
  const [version, setVersion] = useState('');
  const [tab, setTab] = useState<NavTab>('PLAY');
  const [settingsSub, setSettingsSub] = useState<SettingsSubTab>('APPEARANCE');
  const [settings, setSettings] = useState<LauncherSettings | null>(null);
  const [f10Menu, setF10Menu] = useState<F10MenuConfig>(DEFAULT_F10_MENU);
  const [f10Schema, setF10Schema] = useState<F10SchemaItem[]>([]);
  const [f10Values, setF10Values] = useState<Record<string, string>>({});
  const [hardware, setHardware] = useState<HostHardware | null>(null);
  const [preflight, setPreflight] = useState<PreflightReport | null>(null);
  const [paths, setPaths] = useState<AppPaths | null>(null);

  const [isRunning, setIsRunning] = useState(false);
  const [elapsedSecs, setElapsedSecs] = useState(0);
  const [pausedByUser, setPausedByUser] = useState(false);
  const [nvBannerDismissed, setNvBannerDismissed] = useState(false);
  const [draggingMedia, setDraggingMedia] = useState(false);
  const [shadersWarm, setShadersWarm] = useState(false);
  const [shaStatus, setShaStatus] = useState<'idle' | 'verified' | 'mismatch'>('idle');
  const [updateRel, setUpdateRel] = useState<ReleaseInfo | null>(null);
  const [updatingSelf, setUpdatingSelf] = useState(false);

  const [uacOpen, setUacOpen] = useState(false);
  const [uacMb, setUacMb] = useState<1024 | 2048>(2048);
  const [uacBusy, setUacBusy] = useState(false);
  const [uacLog, setUacLog] = useState<string[]>([]);

  const [iniOpen, setIniOpen] = useState(false);
  const [toast, setToast] = useState('');
  const [liveLogs, setLiveLogs] = useState<LogEntry[]>([]);
  const [busyTool, setBusyTool] = useState<string | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey && e.key === '`') {
        e.preventDefault();
        setTab((t) => (t === 'CONSOLE' ? 'PLAY' : 'CONSOLE'));
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);
  const pushLog = useCallback((lvl: string, msg: string) => {
    const ts = new Date().toTimeString().slice(0, 8);
    setLiveLogs((prev) => [...prev.slice(-999), { ts, lvl, msg }]);
  }, []);
  const [tip, setTip] = useState<{ data: HelpTipData; left: number; top: number } | null>(null);
  const toastTimer = useRef<number | null>(null);

  const showT
  const refreshHardwareAndPreflight = useCallback((rt?: string, gd?: string) => {
    invoke<HostHardware>('scan_hardware', { runtimeExe: rt ?? null, checkDir: gd ?? null })
      .then((hw) => {
        setHardware(hw);
        setUacMb(hw.ramGb <= 16 ? 1024 : 2048);
      })
      .catch(() => {});
    if (rt !== undefined && gd !== undefined) {
      invoke<PreflightReport>('run_preflight', { runtimeExe: rt, gameDir: gd })
        .then(setPreflight)
        .catch(() => {});
    }
    invoke<boolean>('check_shaders_warm').then(setShadersWarm).catch(() => {});
  }, []);

  // Startup load from real Tauri backend
  useEffect(() => {
    const appVersion = getVersion();
    appVersion.then(setVersion).catch(() => showToast('Could not read launcher version'));
Promise.all([
      invoke<LauncherSettings>('load_settings'),
      invoke<Record<string, string>>('load_f10_all').catch(() => ({} as Record<string, string>)),
    ])
      .then(([s, diskF10]) => {
        const mergedF10: Record<string, string> = { ...(s.f10Overrides ?? {}), ...diskF10 };
        if (!('frame_rate' in mergedF10) && s.graphics.frameCap && s.graphics.frameCap !== '0') {
          mergedF10.frame_rate = s.graphics.frameCap;
        }
        const reconciledGraphics = mirrorF10ToGraphics(mergedF10, s.graphics);
        const reconciled: LauncherSettings = {
          ...s,
          graphics: reconciledGraphics,
          f10Overrides: mergedF10,
        };
        setSettings(reconciled);
        setF10Values(mergedF10);

        // Hydrate hardware, preflight, shader check & HKCU\Environment asynchronously after first paint
        window.setTimeout(() => {
          refreshHardwareAndPreflight(s.runtimeExe, s.gameDir);
        }, 60);

        invoke<Record<string, string>>('read_user_env_vars', { keys: MANAGED_ENV_KEYS })
          .then((hkcu) => {
            setSettings((prev) => (prev ? { ...prev, envVars: { ...(prev.envVars ?? {}), ...hkcu } } : prev));
          })
          .catch(() => {});
      })
      .catch(() => {});
      })
      .catch(() => {});
    invoke<F10MenuConfig>('load_f10_menu').then(setF10Menu).catch(() => {});
    invoke<F10SchemaItem[]>('get_f10_schema').then(setF10Schema).catch(() => {});
    invoke<AppPaths>('get_app_paths').then(setPaths).catch(() => {});

    // Async update check after immediate first paint
    const updTimer = window.setTimeout(() => {
      invoke<ReleaseInfo[]>('fetch_github_releases')
        .then(async (rels) => {
          const latest = rels.find((r) => !r.prerelease && r.installerUrl);
          if (!latest) return;
          const curVer = await appVersion;
          const tagVer = latest.tag.replace(/^v/i, '');
          if (tagVer && tagVer !== curVer && tagVer.localeCompare(curVer, undefined, { numeric: true }) > 0) {
            setUpdateRel(latest);
          }
        })
        .catch(() => {});
    }, 1200);

    const trimTimer = window.setTimeout(() => {
      invoke('trim_working_set').catch(() => {});
    }, 1800);
    return () => {
      window.clearTimeout(trimTimer);
      window.clearTimeout(updTimer);
    };
  }, [refreshHardwareAndPreflight, showToast]);

  // Listen to backend runner events & native file drag-drop
  useEffect(() => {
    const unsubs: Promise<() => void>[] = [];

    unsubs.push(
      listen<{ lvl: string; msg: string }>('session-log', (ev) => {
        pushLog(ev.payload.lvl, ev.payload.msg);
      }),
    );

    unsubs.push(
      listen<{ settings: LauncherSettings; applied: string[] }>('settings-synced', (ev) => {
        setSettings(ev.payload.settings);
        if (ev.payload.settings.f10Overrides) setF10Values(ev.payload.settings.f10Overrides);
        showToast(`Synced ${ev.payload.applied.length} in-game F10 edits`);
      }),
    );

    unsubs.push(
      listen<{ exitCode: number }>('session-ended', async (ev) => {
        setIsRunning(false);
        await getCurrentWindow().unminimize().catch(() => {});
        invoke<LauncherSettings>('load_settings').then((s) => {
          setSettings(s);
          if (s.f10Overrides) setF10Values(s.f10Overrides);
        }).catch(() => {});
        pushLog(ev.payload.exitCode === 0 ? 'INFO' : 'WARN', `launcher: session ended (exit code ${ev.payload.exitCode})`);
        showToast(`Session exited (code ${ev.payload.exitCode})`);
      }),
    );

    unsubs.push(
      getCurrentWindow().onDragDropEvent((ev) => {
        if (ev.payload.type === 'enter' || ev.payload.type === 'over') {
          setDraggingMedia(true);
        } else if (ev.payload.type === 'leave') {
          setDraggingMedia(false);
        } else if (ev.payload.type === 'drop') {
          setDraggingMedia(false);
          const p = ev.payload.paths[0];
          if (!p) return;
          const low = p.toLowerCase();
          const mode = low.endsWith('.mp4') || low.endsWith('.webm') ? 'video' : low.match(/\.(png|jpe?g|webp)$/) ? 'image' : null;
          if (!mode) {
            showToast('Drop a PNG, JPG, WebP, MP4, or WebM file');
            return;
          }
          invoke<string>('import_backdrop', { path: p })
            .then((copied) => {
              setSettings((prev) =>
                prev
                  ? { ...prev, appearance: { ...prev.appearance, backdropMode: mode, customMediaPath: copied } }
                  : prev,
              );
              showToast(`Loaded ${mode} backdrop from disk`);
            })
            .catch((e) => showToast(String(e)));
        }
      }),
    );

    return () => {
      unsubs.forEach((p) => p.then((fn) => fn()).catch(() => {}));
    };
  }, [showToast]);

  // Sync CSS theme attribute
  useEffect(() => {
    const t = settings?.appearance.theme ?? 'twilight';
    document.documentElement.dataset.theme = t;
  }, [settings?.appearance.theme]);

  // Session elapsed timer
  useEffect(() => {
    if (!isRunning) return;
    setElapsedSecs(0);
    const id = window.setInterval(() => setElapsedSecs((s) => s + 1), 1000);
    return () => window.clearInterval(id);
  }, [isRunning]);

  // Global debounced auto-saves (250ms)
  const settingsStatus = useDebouncedSave(settings, async (s) => {
    await invoke('save_settings', { settings: s });
  });
  const menuStatus = useDebouncedSave(f10Menu, async (m) => {
    await invoke('save_f10_menu', { cfg: m }).catch(() => {});
  });
  const f10Status = useDebouncedSave(f10Values, async (vals) => {
    await invoke('save_f10_all', { values: vals }).catch(() => {});
  });

  const saveStatus =
    settingsStatus === 'saving' || menuStatus === 'saving' || f10Status === 'saving' ? 'saving' : 'saved';

  const updateSettings = useCallback((patch: Partial<LauncherSettings>) => {
    setSettings((prev) => (prev ? { ...prev, ...patch } : prev));
  }, []);

  const updateGraphics = useCallback((patch: Partial<GraphicsConfig>) => {
    setSettings((prev) => {
      if (!prev) return prev;
      const nextG = { ...prev.graphics, ...patch };
      const nextF10 = mirrorGraphicsToF10(patch, nextG, prev.f10Overrides ?? {});
      setF10Values((cur) => mirrorGraphicsToF10(patch, nextG, cur));
      return { ...prev, specProfile: 'Custom', graphics: nextG, f10Overrides: nextF10 };
    });
  }, []);

  const applyPreset = useCallback((name: string) => {
    setSettings((prev) => {
      if (!prev) return prev;
      let nextG = { ...prev.graphics };
      let nextF10 = { ...f10Values };
      // Auto: settings from this PC's VRAM and RAM (lib/autoProfile.ts).
      const auto = name === 'Auto' && hardware ? autoProfile(hardware) : null;
      const tier = name === 'Auto' && !auto ? 'Low Spec' : name;
      if (auto) {
        nextG = { ...nextG, ...auto.graphics };
        Object.assign(nextF10, auto.f10);
      } else if (tier === 'Low Spec') {
        nextG = {
          ...nextG,
          resolution: '1080p',
          upscaler: 'performance',
          consoleProfile: 'series-s',
          streamBudgetMb: 2048,
          lodScale: '0.5',
          textureDetail: '1 level down',
          recordingWorkers: '6',
          reverb: 'dry',
          rayTracing: true,
          frameCap: '30',
        };
        Object.assign(nextF10, {
          lod_scale: '0.5',
          texture_detail: '1 level down',
          console: 'series-s',
          stream_budget: '2048',
          LARP_SUBRENDER_WORKERS: '6',
          LARP_DSP_CONVOLVE: 'dry',
          rt_directional_shadows: 'low',
          rt_local_shadows: 'low',
          global_illumination_quality: 'low',
          reflection_quality: 'low',
          volumetrics_quality: 'low',
          grass_lod: '0.5',
          small_cull_threshold: '2',
        });
      } else if (tier === 'Balanced') {
        nextG = {
          ...nextG,
          resolution: '1080p',
          upscaler: 'balanced',
          consoleProfile: 'series-s',
          lodScale: '0.75',
          textureDetail: 'full',
          rayTracing: true,
          frameCap: '40',
          streamBudgetMb: 0,
        };
        Object.assign(nextF10, { lod_scale: '0.75', texture_detail: 'full', console: 'series-s', stream_budget: 'default' });
      } else if (tier === 'High 1440p') {
        nextG = {
          ...nextG,
          resolution: '1440p',
          upscaler: 'quality',
          consoleProfile: 'series-x',
          streamBudgetMb: 4096,
          lodScale: '1',
          textureDetail: 'full',
          frameCap: '60',
        };
        Object.assign(nextF10, { lod_scale: '1', texture_detail: 'full', console: 'series-x', stream_budget: '4096' });
      }
      nextF10 = mirrorGraphicsToF10(
        {
          resolution: nextG.resolution,
          upscaler: nextG.upscaler,
          consoleProfile: nextG.consoleProfile,
          frameCap: nextG.frameCap,
          streamBudgetMb: nextG.streamBudgetMb,
          lodScale: nextG.lodScale,
          textureDetail: nextG.textureDetail,
          recordingWorkers: nextG.recordingWorkers,
          reverb: nextG.reverb,
        },
        nextG,
        nextF10,
      );
      setF10Values(nextF10);
      return { ...prev, specProfile: name, graphics: nextG, f10Overrides: nextF10 };
    });
    showToast(
      name === 'Auto' && hardware ? `Auto profile for ${autoProfile(hardware).tier}` : `Applied ${name} profile`,
    );
  }, [f10Values, hardware, showToast]);

  const doLaunch = async (preloadOnly: boolean) => {
    if (!settings) return;
    if (isRunning && !preloadOnly) {
      await invoke('stop_game').catch((e) => showToast(String(e)));
      return;
    }
    try {
      const nextSettings: LauncherSettings = { ...settings, f10Overrides: f10Values };
      // Flush pending debounced writes synchronously before launch
      await invoke('save_settings', { settings: nextSettings }).catch(() => {});
      await invoke('save_f10_all', { values: f10Values }).catch(() => {});

      const activeTag = preflight?.runtimeVersion ?? settings.lastKnownGood ?? `v${version || await getVersion()}`;
      try {
        await invoke<string>('verify_or_cache_sha256', {
          tag: activeTag,
          exePath: settings.runtimeExe,
        });
        setShaStatus('verified');
      } catch (shaErr) {
        setShaStatus('mismatch');
        showToast(`SHA-256 mismatch detected — attempting 1 auto-repair download...`);
        try {
          const rels = await invoke<ReleaseInfo[]>('fetch_github_releases');
          const match = rels.find((r) => r.exeUrl);
          if (match?.exeUrl) {
            await invoke('download_release', {
              tag: match.tag,
              url: match.exeUrl,
              kind: 'exe',
              currentRuntime: settings.runtimeExe,
            });
            await invoke<string>('verify_or_cache_sha256', {
              tag: match.tag,
              exePath: settings.runtimeExe,
            });
            setShaStatus('verified');
          } else {
            throw shaErr;
          }
        } catch {
          showToast('Launch blocked: SHA-256 check failed after 1 retry. Check Windows Defender exclusions.');
          return;
        }
      }

      const g = nextSettings.graphics;
      pushLog(
        'INFO',
        `launcher: ${preloadOnly ? 'warming shaders' : 'starting'} ${activeTag} · ${g.resolution} · ${g.upscaler} · ${
          g.consoleProfile
        } · stream ${g.streamBudgetMb > 0 ? `${g.streamBudgetMb} MB` : 'auto'} · RT ${g.rayTracing ? 'on' : 'off'}`,
      );
      await invoke<string>('launch_game', { settings: nextSettings, preloadOnly });
      setIsRunning(true);
      if (!preloadOnly) {
        await getCurrentWindow().minimize().catch(() => {});
        await invoke('trim_working_set').catch(() => {});
      } else {
        showToast('Warming shader pipelines...');
      }
    } catch (e) {
      setIsRunning(false);
      showToast(String(e));
    }
  };

  const runTool = async (tool: string) => {
    if (!settings) return;
    setBusyTool(tool);
    pushLog('INFO', `launcher: running ${tool}`);
    try {
      await invoke<string>('run_runtime_tool', { runtimeExe: settings.runtimeExe, args: [tool] });
      showToast(`Completed ${tool}`);
    } catch (e) {
      pushLog('ERROR', `launcher: ${tool} failed: ${String(e)}`);
      showToast(String(e));
    } finally {
      setBusyTool(null);
      refreshHardwareAndPreflight(settings.runtimeExe, settings.gameDir);
    }
  };

  // A new install starts on Auto: apply it once the PC's memory is known,
  // so its first run uses settings that fit this PC rather than the defaults.
  const autoAppliedRef = useRef(false);
  useEffect(() => {
    if (autoAppliedRef.current || !hardware || !settings || hardware.vramGb <= 0) return;
    autoAppliedRef.current = true;
    if (settings.specProfile === 'Auto' && localStorage.getItem('dl.auto.applied') !== '1') {
      localStorage.setItem('dl.auto.applied', '1');
      applyPreset('Auto');
    }
  }, [hardware, settings, applyPreset]);

  const showTip = useCallback((el: HTMLElement, data: HelpTipData) => {
    const r = el.getBoundingClientRect();
    const w = 300;
    const h = 155;
    let left = r.left + r.width / 2 - w / 2;
    let top = r.top - h - 10;
    if (left < 12) left = 12;
    if (left + w > window.innerWidth - 12) left = window.innerWidth - w - 12;
    if (top < 12) top = r.bottom + 10;
    setTip({ data, left, top });
  }, []);

  const hideTip = useCallback(() => setTip(null), []);

  const iniPreview = useMemo(() => {
    const pic: string[] = [];
    const unt: string[] = [];
    const env: string[] = [];
    for (const s of f10Schema) {
      const v = f10Values[s.key];
      if (!v || v === 'default') continue;
      if (s.page === 'picture') pic.push(`${s.key} = ${v}`);
      else if (s.page === 'untested') unt.push(`${s.key} = ${v}`);
      else env.push(`${s.key} = ${v}`);
    }
    return [
      `; Synced by DarlingLucia Launcher v${version}`,
      '[picture]',
      ...(pic.length ? pic : ['; (defaults)']),
      '',
      '[untested]',
      ...(unt.length ? unt : ['; (defaults)']),
      '',
      '[launcher_env]',
      ...(env.length ? env : ['; (defaults)']),
    ].join('\n');
  }, [f10Schema, f10Values, version]);

  const modifiedCount = useMemo(
    () => Object.values(f10Values).filter((v) => v && v !== 'default').length,
    [f10Values],
  );

  if (!settings) {
    return (
      <div className="h-screen w-screen bg-[#100B18] flex flex-col items-center justify-center gap-3 text-xs text-zinc-300">
        <div className="dl-boot-ring" />
        <div className="tracking-wide text-zinc-400">Loading DarlingLucia...</div>
      </div>
    );
  }

  return (
    <div className="h-screen w-screen overflow-hidden relative flex">
      <BackdropLayer appearance={settings.appearance} isRunning={isRunning} pausedByUser={pausedByUser} />

      {draggingMedia && (
        <div className="fixed inset-3 z-[180] rounded-2xl border-2 border-dashed border-[#FFB35C]/70 bg-[#100B18]/80 backdrop-blur-xl flex flex-col items-center justify-center gap-2 pointer-events-none">
          <ImagePlus className="w-9 h-9 text-[#FFB35C]" />
          <div className="text-base font-semibold text-white">Drop Image or Video to Set Live Background</div>
          <div className="text-xs text-zinc-400">Supports PNG, JPG, WebP, MP4, WebM streamed directly from disk</div>
        </div>
      )}

      <Sidebar
        active={tab}
        onSelect={(t) => {
          setTip(null);
          setTab(t);
        }}
        version={preflight?.runtimeVersion ?? settings.lastKnownGood}
        modifiedCount={modifiedCount}
        hardware={hardware}
      />

      <div className="flex-1 min-w-0 h-screen flex flex-col relative overflow-hidden z-10">
        <header className="h-12 px-3 sm:px-6 flex items-center justify-between gap-3 shrink-0 z-20 border-b border-white/[0.06] bg-[#100B18]/45 backdrop-blur-md">
          <div className="flex items-center gap-2.5 min-w-0">
            {tab !== 'PLAY' && (
            <button
              onClick={() => doLaunch(false)}
              className={`h-8 px-4 rounded-lg text-xs flex items-center gap-1.5 shrink-0 ${
                isRunning ? 'btn-stop' : 'btn-play'
              }`}
            >
              {isRunning ? (
                <>
                  <Square className="w-3 h-3 fill-current" />
                  <span>Stop</span>
                </>
              ) : (
                <>
                  <Play className="w-3 h-3 fill-current" />
                  <span>Play</span>
                </>
              )}
            </button>
            )}
            <span className="text-[11px] font-mono-num text-zinc-300 truncate">
              {preflight?.runtimeVersion ?? settings.lastKnownGood ?? (version && `v${version}`)}
            </span>
            {shaStatus === 'verified' && (
              <span className="hidden md:inline-flex items-center gap-1 text-[10.5px] text-[#2DD4BF]">
                <ShieldCheck className="w-3 h-3" /> Verified
              </span>
            )}
            {updateRel && (
              <button
                disabled={updatingSelf}
                onClick={() => {
                  if (!updateRel.installerUrl) return;
                  setUpdatingSelf(true);
                  showToast(`Downloading launcher update ${updateRel.tag}...`);
                  invoke('self_update_launcher', {
                    tag: updateRel.tag,
                    url: updateRel.installerUrl,
                  }).catch((e) => {
                    showToast(String(e));
                    setUpdatingSelf(false);
                  });
                }}
                className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[#2DD4BF]/15 hover:bg-[#2DD4BF]/25 border border-[#2DD4BF]/35 text-[11px] text-[#2DD4BF] font-medium transition"
              >
                <Download className="w-3 h-3" />
                <span>{updatingSelf ? 'Updating...' : `Update ${updateRel.tag}`}</span>
              </button>
            )}
            {hardware?.vendor === 'NVIDIA' && hardware.nvHeapUnset && !nvBannerDismissed && (
              <div className="hidden xl:flex items-center gap-2 px-2.5 py-1 rounded-md bg-amber-500/10 border border-amber-500/30 text-[11px]">
                <span className="text-amber-200">NVIDIA Heap 512 MiB</span>
                <button
                  onClick={() => setUacOpen(true)}
                  className="text-amber-300 underline font-medium"
                >
                  Fix
                </button>
                <button onClick={() => setNvBannerDismissed(true)} className="text-zinc-400 hover:text-white">
                  <X className="w-3 h-3" />
                </button>
              </div>
            )}
          </div>

          <div className="flex items-center gap-2 shrink-0">
            <div className="flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-white/[0.04] border border-white/[0.08] text-[11px] text-zinc-300">
              <CheckCircle2 className="w-3 h-3 text-[#2DD4BF]" />
              <span>{saveStatus === 'saving' ? 'Saving...' : 'Saved'}</span>
            </div>
            <button
              onClick={() => {
                setTab('SETTINGS');
                setSettingsSub('APPEARANCE');
              }}
              className="h-7 px-2.5 rounded-md bg-white/[0.04] hover:bg-white/[0.10] border border-white/[0.08] text-[11px] text-zinc-300 hover:text-white flex items-center gap-1.5 transition"
            >
              <Clapperboard className="w-3 h-3 text-zinc-300" />
              <span className="hidden sm:inline">Backdrop</span>
            </button>
          </div>
        </header>

        <main className="flex-1 min-h-0 relative overflow-hidden">
          {tab === 'PLAY' && (
            <PlayView
              settings={settings}
              f10Values={f10Values}
              hardware={hardware}
              preflight={preflight}
              activeBuild={preflight?.runtimeVersion ?? settings.lastKnownGood}
              shadersWarm={shadersWarm}
              weatherFix={f10Menu.weatherFix}
              shaStatus={shaStatus}
              isRunning={isRunning}
              elapsedSecs={elapsedSecs}
              saveStatus={saveStatus}
              onPreset={applyPreset}
              onUpdateGraphics={updateGraphics}
              onEnableWeatherFix={() => {
                setF10Menu((prev) => ({ ...prev, weatherFix: true }));
                showToast('Weather Fix enabled');
              }}
              onOpenUacModal={() => {
                setUacLog([]);
                setUacOpen(true);
              }}
              onLaunch={doLaunch}
              busyTool={busyTool}
              onRunTool={runTool}
              onOpenPaths={() => {
                setTab('SETTINGS');
                setSettingsSub('PATHS');
              }}
              onStreamAuto={() => {
                setF10Values((prev) => ({ ...prev, stream_budget: 'default' }));
                setSettings((prev) =>
                  prev
                    ? { ...prev, graphics: { ...prev.graphics, streamBudgetMb: 0 }, f10Overrides: { ...prev.f10Overrides, stream_budget: 'default' } }
                    : prev,
                );
                showToast('Stream budget set to auto');
              }}
              onRefresh={() => {
                refreshHardwareAndPreflight(settings.runtimeExe, settings.gameDir);
                invoke<boolean>('check_shaders_warm').then(setShadersWarm).catch(() => {});
              }}
              onOpenTelemetry={() => setTab('CONSOLE')}
              onShowTip={showTip}
              onHideTip={hideTip}
            />
          )}

          {tab === 'GRAPHICS' && (
            <GraphicsView
              schema={f10Schema}
              f10Values={f10Values}
              rayTracing={settings.graphics.rayTracing}
              upscaler={settings.graphics.upscaler}
              dlssRrInstalled={preflight?.dlssRrInstalled}
              skipIntro={settings.graphics.skipIntro}
              skipPipelinePrebuild={settings.graphics.skipPipelinePrebuild ?? false}
              onToggleSkipIntro={() => {
                setSettings((prev) =>
                  prev ? { ...prev, graphics: { ...prev.graphics, skipIntro: !prev.graphics.skipIntro } } : prev,
                );
              }}
              onToggleSkipPipelinePrebuild={() => {
                const next = !(settings.graphics.skipPipelinePrebuild ?? false);
                setSettings((prev) =>
                  prev ? { ...prev, graphics: { ...prev.graphics, skipPipelinePrebuild: next } } : prev,
                );
                invoke('set_skip_pipeline_prebuild_flag', { enabled: next }).catch((e) => showToast(String(e)));
              }}
              onChangeF10={(k, v) => {
                // `default` is kept (not deleted) so the save drops the line from
                // settings.ini; a deleted key let the old ini line come back on load.
                const nextF10 = { ...f10Values, [k]: v };
                setF10Values(nextF10);
                // Synchronously mirror engine levers into settings.graphics so Play never uses stale values
                setSettings((prev) => {
                  if (!prev) return prev;
                  const g = mirrorF10ToGraphics(nextF10, prev.graphics);
                  return { ...prev, specProfile: 'Custom', graphics: g, f10Overrides: nextF10 };
                });
              }}
              onApplyRecommended={() => applyPreset('Low Spec')}
              onViewIni={() => setIniOpen(true)}
              onShowTip={showTip}
              onHideTip={hideTip}
            />
          )}

          {tab === 'CONTROLS' && (
            <ControlsView
              menu={f10Menu}
              onChange={(patch) => setF10Menu((prev) => ({ ...prev, ...patch }))}
              onShowTip={showTip}
              onHideTip={hideTip}
            />
          )}

          {tab === 'CONSOLE' && (
            <div className="h-full flex flex-col px-3 sm:px-6 pb-3 pt-1 gap-3 overflow-y-auto">
              <div className="flex items-center justify-between gap-3 flex-wrap shrink-0">
                <div>
                  <h1 className="text-lg font-semibold tracking-tight text-white">Console &amp; Logs</h1>
                  <p className="text-xs text-zinc-400">
                    The game&apos;s output while it runs, launcher messages and SDK installs. Past runs and their logs are below.
                  </p>
                </div>
                <button
                  disabled={busyTool !== null}
                  onClick={() => runTool('zip-logs')}
                  className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] border border-white/[0.10] text-xs text-zinc-200 disabled:opacity-50"
                >
                  Zip Logs
                </button>
              </div>
              <div className="flex flex-col shrink-0" style={{ height: 'max(320px, 58vh)' }}>
                <Terminal
                  page
                  logs={liveLogs}
                  open
                  height={0}
                  isRunning={isRunning}
                  logsDir={paths?.logsDir}
                  onToggle={() => {}}
                  onResize={() => {}}
                  onClear={() => setLiveLogs([])}
                  onToast={showToast}
                  onOpenFolder={(p) => invoke('open_folder', { path: p }).catch((e) => showToast(String(e)))}
                />
              </div>
              <TelemetryCharts onToast={showToast} />
            </div>
          )}

          {tab === 'SETTINGS' && (
            <SettingsView
              subtab={settingsSub}
              onSelectSubtab={setSettingsSub}
              settings={settings}
              f10Menu={f10Menu}
              hardware={hardware}
              preflight={preflight}
              paths={paths}
              liveLogs={liveLogs}
              pausedByUser={pausedByUser}
              onTogglePauseBg={() => setPausedByUser((p) => !p)}
              onUpdateSettings={updateSettings}
              onUpdateMenu={(patch) => setF10Menu((prev) => ({ ...prev, ...patch }))}
              onOpenUacModal={() => {
                setUacLog([]);
                setUacOpen(true);
              }}
              onRefreshHardwareAndPreflight={() =>
                refreshHardwareAndPreflight(settings.runtimeExe, settings.gameDir)
              }
              onChangeEnvVar={(key, val) => {
                setSettings((prev) => {
                  if (!prev) return prev;
                  const next = { ...(prev.envVars ?? {}) };
                  if (val === 'default' || val === '') {
                    delete next[key];
                  } else {
                    next[key] = val;
                  }
                  return { ...prev, envVars: next };
                });
                invoke('set_user_env_var', {
                  key,
                  value: val === 'default' ? null : val,
                }).catch((e) => showToast(String(e)));
              }}
              onResetEnvVars={() => {
                setSettings((prev) => (prev ? { ...prev, envVars: {} } : prev));
                invoke('reset_user_env_vars', { keys: MANAGED_ENV_KEYS })
                  .then(() => showToast('Reset all managed LARP_* variables to Default'))
                  .catch((e) => showToast(String(e)));
              }}
              onToast={showToast}
            />
          )}
        </main>

      </div>

      {/* Single Portal-Style Fixed Hover Popover */}
      {tip && (
        <div
          className="fixed z-[200] w-[300px] acrylic rounded-xl p-3.5 shadow-2xl border border-white/[0.14] pointer-events-none"
          style={{ left: tip.left, top: tip.top }}
        >
          <div className="text-[12px] text-zinc-100 leading-relaxed">{tip.data.about}</div>
          {(tip.data.rec || tip.data.impact) && (
            <div className="mt-2.5 p-2 rounded-lg bg-[#2DD4BF]/10 border border-[#2DD4BF]/25 text-[11px] space-y-0.5">
              {tip.data.rec && (
                <div className="text-[#2DD4BF] font-medium">
                  Recommended: <span className="font-mono-num">{tip.data.rec}</span>
                </div>
              )}
              {tip.data.impact && <div className="text-zinc-200">{tip.data.impact}</div>}
            </div>
          )}
          {(tip.data.key || tip.data.env) && (
            <div className="mt-2.5 pt-2 border-t border-white/[0.08] flex flex-wrap gap-2 text-[10.5px] font-mono-num text-zinc-400">
              {tip.data.key && <span>key: {tip.data.key}</span>}
              {tip.data.env && <span>env: {tip.data.env}</span>}
            </div>
          )}
          {tip.data.when && (
            <div className={`mt-1.5 text-[11px] ${tip.data.when === 'now' ? 'text-[#2DD4BF]' : 'text-[#F59E0B]'}`}>
              {tip.data.when === 'reset'
                ? 'Applies on launch / renderer reset — avoid toggling mid-world.'
                : tip.data.when === 'start'
                  ? 'Requires restart to take effect.'
                  : 'Applies live in-game.'}
            </div>
          )}
        </div>
      )}

      {/* settings.ini Preview Modal */}
      {iniOpen && (
        <div className="fixed inset-0 z-[140] bg-black/65 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="acrylic rounded-2xl w-full max-w-xl max-h-[82vh] flex flex-col overflow-hidden">
            <div className="px-5 py-3.5 border-b border-white/[0.08] flex items-center justify-between">
              <div>
                <div className="text-sm font-semibold font-mono-num text-white">settings.ini</div>
                <div className="text-[11px] text-zinc-400">Auto-synced before launching DarlingLucia.exe</div>
              </div>
              <button onClick={() => setIniOpen(false)} className="p-1.5 rounded-lg hover:bg-white/[0.08] text-zinc-400 hover:text-white">
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="p-4 overflow-y-auto">
              <pre className="p-3.5 rounded-xl bg-[#0B0712]/90 border border-white/[0.08] font-mono-num text-[11.5px] leading-relaxed text-zinc-200 overflow-x-auto select-text">
                {iniPreview}
              </pre>
            </div>
            <div className="px-5 py-3 border-t border-white/[0.08] flex justify-end gap-2 bg-black/20">
              <button
                onClick={() => {
                  navigator.clipboard.writeText(iniPreview);
                  showToast('Copied settings.ini');
                }}
                className="px-3.5 py-1.5 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] text-xs font-medium text-white"
              >
                Copy INI
              </button>
              <button onClick={() => setIniOpen(false)} className="px-3.5 py-1.5 rounded-lg btn-play text-xs">
                Done
              </button>
            </div>
          </div>
        </div>
      )}

      {/* 3-Step NVIDIA Shader Heap Administrator (UAC) Modal */}
      {uacOpen && (
        <div className="fixed inset-0 z-[150] bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="acrylic rounded-2xl w-full max-w-lg flex flex-col overflow-hidden">
            <div className="px-5 py-4 border-b border-white/[0.08] flex items-center justify-between">
              <div className="flex items-center gap-2.5">
                <div className="w-8 h-8 rounded-lg bg-amber-500/15 border border-amber-500/30 flex items-center justify-center text-amber-300">
                  <ShieldAlert className="w-4 h-4" />
                </div>
                <div>
                  <div className="text-sm font-semibold text-white">NVIDIA Shader Heap (Administrator)</div>
                  <div className="text-[11px] text-zinc-400">One-time UAC elevation to prevent 0x887A0005 crashes</div>
                </div>
              </div>
              <button
                disabled={uacBusy}
                onClick={() => setUacOpen(false)}
                className="p-1.5 rounded-lg hover:bg-white/[0.08] text-zinc-400 hover:text-white"
              >
                <X className="w-4 h-4" />
              </button>
            </div>

            <div className="p-5 space-y-4">
              <div className="p-3.5 rounded-xl bg-white/[0.03] border border-white/[0.08] space-y-2.5">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-white">1. Select Target Heap Size</span>
                  <span className="text-[10.5px] font-mono-num text-zinc-400">
                    Current: {hardware?.nvHeapMb ?? 512} MiB
                  </span>
                </div>
                <div className="flex gap-2">
                  {([1024, 2048] as const).map((mb) => (
                    <button
                      key={mb}
                      disabled={uacBusy}
                      onClick={() => setUacMb(mb)}
                      className={`flex-1 py-1.5 rounded-lg border text-xs font-mono-num ${
                        uacMb === mb
                          ? 'border-[#FFB35C]/50 bg-[#FF5E62]/15 text-white'
                          : 'border-white/[0.10] bg-white/[0.04] text-zinc-300'
                      }`}
                    >
                      {mb} MiB <span className="text-zinc-400">{mb === 1024 ? '(16 GB)' : '(24+ GB)'}</span>
                    </button>
                  ))}
                </div>
                <div className="px-3 py-1.5 rounded-lg bg-[#0B0712] border border-white/[0.06] font-mono-num text-[11px] text-[#FFB35C]">
                  DarlingLucia.exe nv-profile --mb {uacMb}
                </div>
              </div>

              <div className="p-3.5 rounded-xl bg-white/[0.03] border border-white/[0.08]">
                <div className="text-xs font-semibold text-white mb-1">2. Windows UAC Elevation</div>
                <div className="text-[11.5px] text-zinc-400 leading-relaxed">
                  Windows User Account Control will prompt for Administrator permission to update the NVIDIA shader
                  heap profile and prevent <span className="font-mono-num text-zinc-200">0x887A0005</span> faults.
                </div>
              </div>

              {uacLog.length > 0 && (
                <div className="p-3 rounded-xl bg-[#0B0712] border border-white/[0.08] font-mono-num text-[11px] text-zinc-300 space-y-1">
                  {uacLog.map((line, i) => (
                    <div key={i} className={line.includes('OK') ? 'text-[#2DD4BF]' : ''}>
                      {line}
                    </div>
                  ))}
                </div>
              )}
            </div>

            <div className="px-5 py-3.5 border-t border-white/[0.08] flex justify-end gap-2 bg-black/20">
              <button
                disabled={uacBusy}
                onClick={() => setUacOpen(false)}
                className="px-3.5 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-xs text-zinc-200"
              >
                Cancel
              </button>
              <button
                disabled={uacBusy}
                onClick={() => {
                  setUacBusy(true);
                  setUacLog([`[UAC] Requesting elevation: DarlingLucia.exe nv-profile --mb ${uacMb}`]);
                  invoke<string>('apply_nv_shader_heap', {
                    runtimeExe: settings.runtimeExe,
                    heapMb: uacMb,
                  })
                    .then((msg) => {
                      setUacLog((l) => [...l, `[OK] ${msg}`]);
                      refreshHardwareAndPreflight(settings.runtimeExe, settings.gameDir);
                      showToast(msg);
                      window.setTimeout(() => setUacOpen(false), 900);
                    })
                    .catch((e) => setUacLog((l) => [...l, `[ERROR] ${String(e)}`]))
                    .finally(() => setUacBusy(false));
                }}
                className="px-4 py-1.5 rounded-lg btn-play text-xs flex items-center gap-1.5"
              >
                <ShieldCheck className="w-3.5 h-3.5" />
                <span>{uacBusy ? 'Applying...' : 'Approve & Run as Administrator'}</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {toast && (
        <div className="fixed bottom-5 right-6 z-[220] px-3.5 py-2 rounded-xl acrylic border border-white/[0.16] text-xs text-white shadow-2xl">
          {toast}
        </div>
      )}
    </div>
  );
}
