import React, { useState, useEffect, useMemo, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open } from '@tauri-apps/plugin-dialog';
import {
  Play,
  Square,
  RefreshCw,
  FolderOpen,
  Download,
  Check,
  AlertTriangle,
  KeyRound,
  Copy,
  Trash2,
  X,
  Monitor,
  Timer,
  FileCheck2,
} from 'lucide-react';

interface HostHardware {
  gpu: string;
  vendor: string;
  vramGb: number;
  usableVramGb: number;
  ramGb: number;
  commitHeadroomGb: number;
  cpu: string;
  logicalCores: number;
  os: string;
  dx12_2: boolean;
  storageFreeGb: number;
  nvHeapMb: number | null;
  nvHeapUnset: boolean;
}

interface GraphicsConfig {
  resolution: string;
  windowMode: string;
  upscaler: string;
  dlssPreset: string;
  frameCap: string;
  controlMode: string;
  consoleProfile: string;
  streamBudgetMb: number;
  lodScale: string;
  textureDetail: string;
  recordingWorkers: string;
  reverb: string;
  rayTracing: boolean;
  fgEnabled: boolean;
  fgMode: string;
  fgBackend: string;
  skipIntro: boolean;
  dynamicRes: boolean;
  hdrOutput: boolean;
}

interface LastRunStats {
  date: string;
  durationSecs: number;
  buildVersion: string;
  presetSummary: string;
  avgFps: number;
  onePercentLowFps: number;
  medianP99Ms: number;
  peakCommitGib: number;
  peakVramMb: number;
  avgDraws: number;
  samples: number;
  coldCache: boolean;
  exitCode: number;
}

interface LauncherSettings {
  runtimeExe: string;
  gameDir: string;
  allowNativeMods: boolean;
  skipNvHeapPrompt: boolean;
  specProfile: string;
  lastKnownGood: string;
  lastRun?: LastRunStats | null;
  graphics: GraphicsConfig;
}

interface ModEntry {
  file: string;
  sizeKb: number;
  enabled: boolean;
}

interface PreflightReport {
  runtimeExists: boolean;
  runtimeVersion: string | null;
  gameValid: boolean;
  gameExeFound: string | null;
  defenderLocked: boolean;
  d3d12Installed: boolean;
  dlssInstalled: boolean;
  fsrInstalled: boolean;
  mfgInstalled: boolean;
  sdl3Installed: boolean;
  pipelineCacheMb: number;
  dstorageCacheMb: number;
  savesDir: string;
  logsDir: string;
  mods: ModEntry[];
  issues: string[];
}

interface ReleaseInfo {
  tag: string;
  name: string;
  publishedAt: string;
  prerelease: boolean;
  body: string;
  htmlUrl: string;
  installerUrl: string | null;
  exeUrl: string | null;
}

interface InstalledBuild {
  tag: string;
  exePath: string;
}

interface DownloadProgress {
  tag: string;
  downloadedBytes: number;
  totalBytes: number;
  percent: number;
}

interface DownloadResult {
  kind: string;
  path: string;
  message: string;
}

interface DisplayStatus {
  currentWidth: number;
  currentHeight: number;
  supports4k: boolean;
  is4kActive: boolean;
  presentmonInstalled: boolean;
  capturesDir: string;
}

interface CaptureValidation {
  valid: boolean;
  fileName: string;
  frames: number;
  durationSecs: number;
  message: string;
}

interface LogEntry {
  ts: string;
  lvl: string;
  msg: string;
}

interface SessionEndedPayload {
  exitCode: number;
  elapsedSecs: number;
  deviceRemoved: boolean;
  nvHeapWarned: boolean;
  logPath: string;
  lastRun?: LastRunStats | null;
}

interface AppPaths {
  dataRoot: string;
  installDir: string;
  bundledRuntime: string;
  logsDir: string;
  cacheDir: string;
  modsDir: string;
  backupsDir: string;
}

interface F10MenuConfig {
  language: string;
  upscalerSharpening: string;
  exposure: string;
  fovThirdOnFoot: string;
  fovThirdVehicle: string;
  fovFirstOnFoot: string;
  fovFirstVehicle: string;
  drawScale: string;
  crowdDensity: string;
  trafficDensity: string;
  weatherFix: boolean;
  reflexSleep: boolean;
  fgBackend: string;
  fsrVersion: string;
  fsrFgVersion: string;
  perfOverlay: boolean;
  advisor: boolean;
  stretch: boolean;
  prompts: string;
  dsTriggers: string;
  dsTriggerStrength: string;
  dsLightbar: string;
  dsHaptics: string;
  hapticsGain: string;
  sensitivity: string;
  invertY: boolean;
  wheelInvert: boolean;
  scrollScopeZoom: boolean;
  keyboardLayout: string;
  vehicleAutoCenter: string;
  mouseCamera: string;
}

const LAUNCHER_VERSION = '2.4.1';

function isNewerSemver(tag: string, current: string): boolean {
  const parse = (s: string) =>
    s
      .replace(/^v/i, '')
      .split('-')[0]
      .split('.')
      .map((n) => parseInt(n, 10) || 0);
  const a = parse(tag);
  const b = parse(current);
  for (let i = 0; i < 3; i++) {
    if ((a[i] || 0) > (b[i] || 0)) return true;
    if ((a[i] || 0) < (b[i] || 0)) return false;
  }
  return false;
}

const DEFAULT_GRAPHICS: GraphicsConfig = {
  resolution: '720p',
  windowMode: 'borderless',
  upscaler: 'performance',
  dlssPreset: 'K',
  frameCap: '60',
  controlMode: 'auto',
  consoleProfile: 'series-s',
  streamBudgetMb: 2048,
  lodScale: '0.5',
  textureDetail: '1 level down',
  recordingWorkers: '6',
  reverb: 'dry',
  rayTracing: false,
  fgEnabled: false,
  fgMode: '2x',
  fgBackend: 'auto',
  skipIntro: true,
  dynamicRes: false,
  hdrOutput: false,
};

function nowStamp(): string {
  return new Date().toTimeString().slice(0, 8);
}

function fmtMb(bytes: number): string {
  return (bytes / (1024 * 1024)).toFixed(1);
}

function fmtClock(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function buildAutoTuneProfile(hw: HostHardware): GraphicsConfig {
  const isNvidia = hw.vendor === 'NVIDIA';
  const lowSpec = hw.ramGb <= 18 || hw.vramGb <= 8.5;
  if (lowSpec) {
    return {
      ...DEFAULT_GRAPHICS,
      resolution: '720p',
      upscaler: isNvidia ? 'performance' : 'fsr-performance',
      dlssPreset: 'K',
      consoleProfile: 'series-s',
      streamBudgetMb: 2048,
      lodScale: '0.5',
      textureDetail: '1 level down',
      recordingWorkers: hw.logicalCores <= 16 ? '6' : 'default',
      reverb: 'dry',
      rayTracing: false,
    };
  }
  return {
    ...DEFAULT_GRAPHICS,
    resolution: hw.vramGb >= 15.5 ? '1440p' : '1080p',
    upscaler: isNvidia ? 'quality' : 'fsr-quality',
    dlssPreset: 'K',
    consoleProfile: hw.vramGb >= 15.5 ? 'series-x' : 'series-s',
    streamBudgetMb: 0,
    lodScale: 'default',
    textureDetail: 'default',
    recordingWorkers: 'default',
    reverb: 'default',
    rayTracing: hw.vramGb >= 11.5,
  };
}

type TabId = 'LAUNCH' | 'GRAPHICS' | 'F10' | 'SETUP' | 'TELEMETRY' | 'PORTWATCH';

export default function App() {
  const [activeTab, setActiveTab] = useState<TabId>('LAUNCH');
  const [hw, setHw] = useState<HostHardware | null>(null);
  const [settings, setSettings] = useState<LauncherSettings | null>(null);
  const [f10Menu, setF10Menu] = useState<F10MenuConfig | null>(null);
  const [preflight, setPreflight] = useState<PreflightReport | null>(null);
  const [paths, setPaths] = useState<AppPaths | null>(null);
  const [releases, setReleases] = useState<ReleaseInfo[]>([]);
  const [installedBuilds, setInstalledBuilds] = useState<InstalledBuild[]>([]);
  const [isScanning, setIsScanning] = useState(false);
  const [isRunning, setIsRunning] = useState(false);
  const [busyTool, setBusyTool] = useState<string | null>(null);
  const [downloadProg, setDownloadProg] = useState<DownloadProgress | null>(null);
  const [uacModalOpen, setUacModalOpen] = useState(false);
  const [pendingPlayAfterUac, setPendingPlayAfterUac] = useState(false);
  const [pendingHeapMb, setPendingHeapMb] = useState(1024);
  const [uninstallModal, setUninstallModal] = useState<{ id: string; label: string } | null>(null);
  const [crashAlert, setCrashAlert] = useState<SessionEndedPayload | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [logFilter, setLogFilter] = useState<'ALL' | 'INFO' | 'WARN' | 'ERROR'>('ALL');
  const [logs, setLogs] = useState<LogEntry[]>([
    { ts: nowStamp(), lvl: 'INFO', msg: 'DarlingLucia Launcher v2.2.0 ready.' },
  ]);

  // PortWatch state
  const [portwatchEnabled, setPortwatchEnabled] = useState(false);
  const [pwStatus, setPwStatus] = useState<DisplayStatus | null>(null);
  const [origRes, setOrigRes] = useState<{ w: number; h: number } | null>(null);
  const [captureSecs, setCaptureSecs] = useState(120);
  const [capturing, setCapturing] = useState(false);
  const [captureRemaining, setCaptureRemaining] = useState(0);
  const [activeCaptureFile, setActiveCaptureFile] = useState<string | null>(null);
  const [validation, setValidation] = useState<CaptureValidation | null>(null);

  const logEndRef = useRef<HTMLDivElement | null>(null);
  const captureHandlerRef = useRef<() => void>(() => {});

  const pushLog = (lvl: string, msg: string) => {
    setLogs((prev) => [...prev.slice(-199), { ts: nowStamp(), lvl, msg }]);
  };

  const showToast = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3400);
  };

  const refreshAll = async (currentSettings?: LauncherSettings) => {
    setIsScanning(true);
    try {
      const s = currentSettings ?? (await invoke<LauncherSettings>('load_settings'));
      setSettings(s);
      // Fast local state (<5ms) so Launch UI renders immediately on open
      const [p, builds, pw, f10] = await Promise.all([
        invoke<AppPaths>('get_app_paths'),
        invoke<InstalledBuild[]>('list_installed_builds'),
        invoke<DisplayStatus>('get_portwatch_status'),
        invoke<F10MenuConfig>('load_f10_menu'),
      ]);
      setPaths(p);
      setInstalledBuilds(builds);
      setPwStatus(pw);
      setF10Menu(f10);

      // Background probes update independently without blocking initial paint
      const hwTask = invoke<HostHardware>('scan_hardware', {
        runtimeExe: s.runtimeExe || null,
        checkDir: s.gameDir || s.runtimeExe || null,
      })
        .then((h) => {
          setHw(h);
          setPendingHeapMb(h.ramGb >= 24 ? 2048 : 1024);
        })
        .catch(() => {});

      const pfTask = invoke<PreflightReport>('run_preflight', {
        runtimeExe: s.runtimeExe,
        gameDir: s.gameDir,
      })
        .then((pf) => setPreflight(pf))
        .catch(() => {});

      await Promise.all([hwTask, pfTask]);
    } catch (e) {
      pushLog('ERROR', String(e));
    } finally {
      setIsScanning(false);
    }
  };

  useEffect(() => {
    refreshAll();
    invoke<ReleaseInfo[]>('fetch_github_releases')
      .then((list) => setReleases(list))
      .catch(() => {});

    let unLog: (() => void) | null = null;
    let unEnd: (() => void) | null = null;
    let unProg: (() => void) | null = null;
    let unHotkey: (() => void) | null = null;
    let unSync: (() => void) | null = null;

    listen<{ settings: LauncherSettings; applied: string[]; skipped: string[] }>('settings-synced', (ev) => {
      const p = ev.payload;
      setSettings(p.settings);
      invoke<F10MenuConfig>('load_f10_menu')
        .then((f10) => setF10Menu(f10))
        .catch(() => {});
      for (const line of p.applied) pushLog('INFO', `F10 sync: ${line}`);
      for (const line of p.skipped) pushLog('INFO', `F10 sync: ${line} (synced in F10 Menu tab)`);
      if (p.applied.length > 0 || p.skipped.length > 0) showToast('Synced in-game F10 changes');
    }).then((fn) => {
      unSync = fn;
    });

    listen('portwatch-hotkey', () => {
      captureHandlerRef.current();
    }).then((fn) => {
      unHotkey = fn;
    });

    listen<{ lvl: string; msg: string }>('session-log', (ev) => {
      pushLog(ev.payload.lvl, ev.payload.msg);
    }).then((fn) => {
      unLog = fn;
    });

    listen<DownloadProgress>('download-progress', (ev) => {
      setDownloadProg(ev.payload);
    }).then((fn) => {
      unProg = fn;
    });

    listen<SessionEndedPayload>('session-ended', (ev) => {
      setIsRunning(false);
      getCurrentWindow().unminimize().catch(() => {});
      const p = ev.payload;
      pushLog(
        p.deviceRemoved || p.exitCode !== 0 ? 'ERROR' : 'INFO',
        `Session exited (code ${p.exitCode}, ${p.elapsedSecs}s) — ${p.logPath}`,
      );
      if (p.lastRun) {
        setSettings((cur) => (cur ? { ...cur, lastRun: p.lastRun } : cur));
      }
      if (p.deviceRemoved || (p.exitCode !== 0 && p.elapsedSecs < 30)) {
        setCrashAlert(p);
      }
      refreshAll();
    }).then((fn) => {
      unEnd = fn;
    });

    return () => {
      if (unLog) unLog();
      if (unEnd) unEnd();
      if (unProg) unProg();
      if (unHotkey) unHotkey();
      if (unSync) unSync();
    };
  }, []);

  useEffect(() => {
    if (!capturing) return;
    if (captureRemaining <= 0) {
      setCapturing(false);
      if (activeCaptureFile) {
        setTimeout(async () => {
          const res = await invoke<CaptureValidation>('validate_frametime_log', {
            path: activeCaptureFile,
          });
          setValidation(res);
          showToast(res.valid ? 'PortWatch 120s capture ready!' : res.message);
        }, 1200);
      }
      return;
    }
    const id = setTimeout(() => setCaptureRemaining((r) => Math.max(0, r - 1)), 1000);
    return () => clearTimeout(id);
  }, [capturing, captureRemaining, activeCaptureFile]);

  useEffect(() => {
    if (activeTab === 'TELEMETRY') {
      logEndRef.current?.scrollIntoView({ behavior: 'smooth' });
    }
  }, [logs, activeTab]);

  const persistSettings = async (next: LauncherSettings) => {
    setSettings(next);
    try {
      await invoke('save_settings', { settings: next });
    } catch (e) {
      pushLog('ERROR', `Save failed: ${String(e)}`);
    }
  };

  const updateGraphics = (patch: Partial<GraphicsConfig>, profileName = 'Custom') => {
    if (!settings) return;
    persistSettings({
      ...settings,
      specProfile: profileName,
      graphics: { ...settings.graphics, ...patch },
    });
  };

  const applySpecPreset = (preset: string) => {
    if (!settings || !hw) return;
    const isNvidia = hw.vendor === 'NVIDIA';
    let g: GraphicsConfig = settings.graphics;
    if (preset === 'Auto') {
      g = buildAutoTuneProfile(hw);
    } else if (preset === 'Low Spec') {
      g = {
        ...DEFAULT_GRAPHICS,
        resolution: '720p',
        upscaler: isNvidia ? 'performance' : 'fsr-performance',
        dlssPreset: 'K',
        consoleProfile: 'series-s',
        streamBudgetMb: 2048,
        lodScale: '0.5',
        textureDetail: '1 level down',
        recordingWorkers: hw.logicalCores <= 16 ? '6' : 'default',
        reverb: 'dry',
        rayTracing: false,
      };
    } else if (preset === 'Balanced') {
      g = {
        ...DEFAULT_GRAPHICS,
        resolution: '1080p',
        upscaler: isNvidia ? 'quality' : 'fsr-quality',
        dlssPreset: 'K',
        consoleProfile: 'series-s',
        streamBudgetMb: 0,
        lodScale: 'default',
        textureDetail: 'default',
        recordingWorkers: 'default',
        reverb: 'default',
        rayTracing: false,
      };
    } else if (preset === 'High 1440p') {
      g = {
        ...DEFAULT_GRAPHICS,
        resolution: '1440p',
        upscaler: isNvidia ? 'quality' : 'fsr-quality',
        dlssPreset: 'K',
        consoleProfile: 'series-x',
        streamBudgetMb: 0,
        lodScale: 'default',
        textureDetail: 'default',
        recordingWorkers: 'default',
        reverb: 'default',
        rayTracing: true,
      };
    }
    persistSettings({ ...settings, specProfile: preset, graphics: g });
    showToast(`Preset: ${preset}`);
  };

  const effectiveLaunchSettings = (base: LauncherSettings): LauncherSettings => {
    if (!portwatchEnabled) return base;
    const isNvidia = hw?.vendor === 'NVIDIA';
    return {
      ...base,
      graphics: {
        ...base.graphics,
        resolution: '4k',
        upscaler: isNvidia ? 'quality' : 'fsr-quality',
        fgEnabled: false,
      },
    };
  };

  const doLaunch = async (preloadOnly: boolean) => {
    if (!settings) return;
    const launchCfg = effectiveLaunchSettings(settings);
    setCrashAlert(null);
    setIsRunning(true);
    pushLog(
      'INFO',
      `Launching ${preloadOnly ? 'shader warmup' : `${launchCfg.graphics.resolution} · ${launchCfg.graphics.upscaler}${portwatchEnabled ? ' [PortWatch 4K]' : ''}`}`,
    );
    try {
      const res = await invoke<string>('launch_game', { settings: launchCfg, preloadOnly });
      pushLog('INFO', res);
      if (!preloadOnly) {
        getCurrentWindow().minimize().catch(() => {});
      }
    } catch (e) {
      setIsRunning(false);
      pushLog('ERROR', String(e));
      showToast(String(e));
    }
  };

  const handlePrimaryPlay = async (preloadOnly = false) => {
    if (!settings) return;
    if (isRunning) {
      await invoke('stop_game');
      setIsRunning(false);
      pushLog('WARN', 'Session stopped.');
      return;
    }
    if (preflight && (!preflight.runtimeExists || !preflight.gameValid || !preflight.d3d12Installed)) {
      setActiveTab('SETUP');
      showToast('Complete Setup before launching.');
      return;
    }
    if (!preloadOnly && hw?.vendor === 'NVIDIA' && hw.nvHeapUnset && !settings.skipNvHeapPrompt) {
      setPendingPlayAfterUac(true);
      setUacModalOpen(true);
      return;
    }
    await doLaunch(preloadOnly);
  };

  const handleConfirmUacHeap = async () => {
    if (!settings) return;
    setUacModalOpen(false);
    setBusyTool('NVIDIA Shader Heap');
    try {
      const msg = await invoke<string>('apply_nv_shader_heap', {
        runtimeExe: settings.runtimeExe,
        heapMb: pendingHeapMb,
      });
      pushLog('INFO', msg);
      showToast(msg);
      setCrashAlert(null);
      await refreshAll(settings);
      if (pendingPlayAfterUac) {
        setPendingPlayAfterUac(false);
        await doLaunch(false);
      }
    } catch (e) {
      pushLog('WARN', String(e));
      showToast(String(e));
      setPendingPlayAfterUac(false);
    } finally {
      setBusyTool(null);
    }
  };

  const handleRunTool = async (label: string, args: string[]) => {
    if (!settings || busyTool) return;
    setBusyTool(label);
    pushLog('INFO', `Running ${label}...`);
    try {
      await invoke<string>('run_runtime_tool', { runtimeExe: settings.runtimeExe, args });
      showToast(`${label} installed`);
      await refreshAll(settings);
    } catch (e) {
      pushLog('ERROR', `${label} failed: ${String(e)}`);
      showToast(`${label} failed`);
    } finally {
      setBusyTool(null);
    }
  };

  const handleConfirmUninstallSdk = async () => {
    if (!uninstallModal || !settings) return;
    const { id, label } = uninstallModal;
    setUninstallModal(null);
    try {
      const msg = await invoke<string>('uninstall_sdk', {
        sdkId: id,
        runtimeExe: settings.runtimeExe,
      });
      pushLog('INFO', msg);
      showToast(`${label} removed`);
      await refreshAll(settings);
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleDownloadRelease = async (rel: ReleaseInfo) => {
    if (!settings || downloadProg) return;
    const url = rel.exeUrl || rel.installerUrl;
    const kind = rel.exeUrl ? 'exe' : 'installer';
    if (!url) {
      showToast(`No binary asset on ${rel.tag}`);
      return;
    }
    setDownloadProg({ tag: rel.tag, downloadedBytes: 0, totalBytes: 0, percent: 0 });
    pushLog('INFO', `Downloading ${rel.tag}...`);
    try {
      const res = await invoke<DownloadResult>('download_release', {
        tag: rel.tag,
        url,
        kind,
        currentRuntime: settings.runtimeExe || null,
      });
      pushLog('INFO', res.message);
      showToast(res.message);
      if (res.kind === 'exe') {
        const next = { ...settings, runtimeExe: res.path, lastKnownGood: rel.tag };
        await persistSettings(next);
        await refreshAll(next);
      }
    } catch (e) {
      pushLog('ERROR', `Download failed: ${String(e)}`);
      showToast(`Download failed`);
    } finally {
      setDownloadProg(null);
    }
  };

  const handleSwitchBuild = (build: InstalledBuild) => {
    if (!settings) return;
    const next = { ...settings, runtimeExe: build.exePath, lastKnownGood: build.tag };
    setSettings(next);
    showToast(`Switched to ${build.tag}`);
    invoke('save_settings', { settings: next }).catch(() => {});
    invoke<PreflightReport>('run_preflight', {
      runtimeExe: next.runtimeExe,
      gameDir: next.gameDir,
    })
      .then((pf) => setPreflight(pf))
      .catch(() => {});
  };

  const handleSwitch4k = async () => {
    if (!pwStatus) return;
    if (!pwStatus.is4kActive && !origRes) {
      setOrigRes({ w: pwStatus.currentWidth, h: pwStatus.currentHeight });
    }
    try {
      const next = await invoke<DisplayStatus>('set_windows_resolution', { width: 3840, height: 2160 });
      setPwStatus(next);
      showToast('Windows display set to 3840×2160');
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleRestoreRes = async () => {
    const target = origRes ?? { w: 1920, h: 1080 };
    try {
      const next = await invoke<DisplayStatus>('set_windows_resolution', {
        width: target.w,
        height: target.h,
      });
      setPwStatus(next);
      showToast(`Restored display to ${target.w}×${target.h}`);
    } catch (e) {
      showToast(String(e));
    }
  };

  const handleInstallPresentMon = async () => {
    setBusyTool('PresentMon');
    try {
      await invoke<string>('download_presentmon');
      const pw = await invoke<DisplayStatus>('get_portwatch_status');
      setPwStatus(pw);
      showToast('PresentMon installed');
    } catch (e) {
      showToast(String(e));
    } finally {
      setBusyTool(null);
    }
  };

  const handleStartCapture = async () => {
    if (capturing) {
      await invoke('stop_presentmon_capture');
      setCapturing(false);
      setCaptureRemaining(0);
      showToast('Capture stopped');
      return;
    }
    setValidation(null);
    try {
      const csvPath = await invoke<string>('start_presentmon_capture', { durationSecs: captureSecs });
      setActiveCaptureFile(csvPath);
      setCaptureRemaining(captureSecs);
      setCapturing(true);
      pushLog('INFO', `PortWatch PresentMon capture started (${captureSecs}s) -> ${csvPath}`);
    } catch (e) {
      showToast(String(e));
    }
  };
  captureHandlerRef.current = () => {
    if (pwStatus?.presentmonInstalled) {
      handleStartCapture();
    } else {
      showToast('Install PresentMon in PortWatch tab first (F11 hotkey)');
    }
  };

  const handleValidateLogFile = async () => {
    const picked = await open({
      multiple: false,
      filters: [{ name: 'Frame-time Logs', extensions: ['csv', 'json', 'txt'] }],
      title: 'Select PresentMon (.csv), CapFrameX (.json), or OCAT (.csv)',
    });
    if (typeof picked === 'string' && picked) {
      const res = await invoke<CaptureValidation>('validate_frametime_log', { path: picked });
      setValidation(res);
    }
  };

  const handleCopyBenchmarkReport = () => {
    if (!hw || !settings) return;
    const fpsLines = logs.filter((l) => l.msg.includes('draws/frame')).slice(-5);
    const report = [
      `DarlingLucia ${preflight?.runtimeVersion ?? 'v2.2.0'}`,
      `Hardware: ${hw.cpu} · ${hw.gpu} (${hw.vramGb} GB) · ${hw.ramGb} GB RAM`,
      `Settings: ${settings.graphics.resolution} · ${settings.graphics.upscaler} (${settings.graphics.dlssPreset}) · ${settings.graphics.consoleProfile} · RT ${settings.graphics.rayTracing ? 'ON' : 'OFF'}`,
      fpsLines.length ? fpsLines.map((l) => l.msg).join('\n') : 'No FPS samples yet.',
    ].join('\n');
    navigator.clipboard.writeText(report);
    showToast('Benchmark report copied');
  };

  const cloudLauncherUpdate = useMemo(() => {
    return releases.find((r) => r.installerUrl && isNewerSemver(r.tag, LAUNCHER_VERSION)) ?? null;
  }, [releases]);

  const checklist = useMemo(() => {
    if (!settings || !preflight) return [];
    const items: {
      id: string;
      label: string;
      detail: string;
      ok: boolean;
      actionLabel?: string;
      onAction?: () => void;
    }[] = [];

    items.push({
      id: 'game',
      label: 'Title Folder',
      detail: preflight.gameValid ? 'Title executable detected' : 'Select your local title folder',
      ok: preflight.gameValid,
      actionLabel: preflight.gameValid ? undefined : 'Select',
      onAction: () => setActiveTab('SETUP'),
    });

    items.push({
      id: 'd3d12',
      label: 'D3D12 Agility SDK',
      detail: preflight.d3d12Installed ? 'D3D12Core.dll ready' : 'Required to launch',
      ok: preflight.d3d12Installed,
      actionLabel: preflight.d3d12Installed ? undefined : 'Install',
      onAction: () => handleRunTool('D3D12 Agility SDK', ['get-d3d12']),
    });

    if (hw?.vendor === 'NVIDIA') {
      items.push({
        id: 'dlss',
        label: 'NVIDIA DLSS',
        detail: preflight.dlssInstalled ? 'Streamline DLLs ready' : 'Recommended for NVIDIA GPUs',
        ok: preflight.dlssInstalled,
        actionLabel: preflight.dlssInstalled ? undefined : 'Install',
        onAction: () => handleRunTool('NVIDIA DLSS (Streamline)', ['get-dlss']),
      });
      const nvHeapReady = !hw.nvHeapUnset && (hw.nvHeapMb ?? 0) >= 1024;
      items.push({
        id: 'nvheap',
        label: 'NVIDIA Shader Heap',
        detail: !nvHeapReady
          ? `Default 512 MiB — elevate once to ${pendingHeapMb} MiB to prevent 0x887A0005`
          : `${hw.nvHeapMb ?? pendingHeapMb} MiB configured`,
        ok: nvHeapReady,
        actionLabel: !nvHeapReady ? `Fix (${pendingHeapMb} MiB)` : undefined,
        onAction: () => {
          setPendingPlayAfterUac(false);
          setUacModalOpen(true);
        },
      });
    } else if (hw) {
      items.push({
        id: 'fsr',
        label: 'AMD FidelityFX FSR 3',
        detail: preflight.fsrInstalled ? 'FSR 3 DLLs ready' : 'Recommended upscaler for AMD / Intel',
        ok: preflight.fsrInstalled,
        actionLabel: preflight.fsrInstalled ? undefined : 'Install',
        onAction: () => handleRunTool('AMD FidelityFX FSR 3', ['get-fsr']),
      });
    }

    if (hw && (hw.ramGb <= 18 || hw.vramGb <= 8.5)) {
      const safeLowSpec =
        !settings.graphics.rayTracing &&
        settings.graphics.consoleProfile === 'series-s' &&
        (settings.graphics.streamBudgetMb === 0 || settings.graphics.streamBudgetMb <= 2500);
      items.push({
        id: 'tuning',
        label: '16 GB RAM / 8 GB VRAM Tuning',
        detail: safeLowSpec
          ? 'Series S · RT off · safe memory budget'
          : 'RT or high budget may stutter on 8 GB VRAM / 16 GB RAM',
        ok: safeLowSpec,
        actionLabel: safeLowSpec ? undefined : 'Apply Low Spec',
        onAction: () => applySpecPreset('Low Spec'),
      });
    }

    items.push({
      id: 'cache',
      label: 'Shader Cache',
      detail:
        preflight.pipelineCacheMb > 0
          ? `Warm (${preflight.pipelineCacheMb} MB pipelines)`
          : 'Cold — 1st launch compiles shaders; 2nd launch is fast',
      ok: preflight.pipelineCacheMb > 0,
    });

    return items;
  }, [settings, preflight, hw, pendingHeapMb]);

  const installedByTag = useMemo(() => {
    const m = new Map<string, InstalledBuild>();
    for (const b of installedBuilds) m.set(b.tag.toLowerCase(), b);
    if (paths?.bundledRuntime) {
      const bundledTag = `v${LAUNCHER_VERSION}`;
      if (!m.has(bundledTag.toLowerCase())) {
        m.set(bundledTag.toLowerCase(), { tag: bundledTag, exePath: paths.bundledRuntime });
      }
    }
    return m;
  }, [installedBuilds, paths]);

  const filteredLogs = useMemo(
    () => (logFilter === 'ALL' ? logs : logs.filter((l) => l.lvl === logFilter)),
    [logs, logFilter],
  );

  const updateF10 = async (patch: Partial<F10MenuConfig>) => {
    if (!f10Menu) return;
    const next = { ...f10Menu, ...patch };
    setF10Menu(next);
    try {
      await invoke('save_f10_menu', { cfg: next });
    } catch (e) {
      showToast(`Failed to save F10 setting: ${String(e)}`);
    }
  };

  const navItems: { id: TabId; label: string }[] = [
    { id: 'LAUNCH', label: 'Launch' },
    { id: 'GRAPHICS', label: 'Graphics' },
    { id: 'F10', label: 'F10 Menu' },
    { id: 'SETUP', label: 'Setup' },
    { id: 'TELEMETRY', label: 'Telemetry' },
    { id: 'PORTWATCH', label: 'PortWatch' },
  ];

  const isPathEqual = (a: string, b: string) =>
    a.replace(/\//g, '\\').toLowerCase() === b.replace(/\//g, '\\').toLowerCase();

  return (
    <div className="min-h-screen bg-[#0a0a0c] text-zinc-100 flex flex-col">
      {/* Minimal Header */}
      <header className="border-b border-white/[0.06] bg-[#0d0d10] px-6 h-14 flex items-center justify-between">
        <div className="flex items-center gap-3">
          <div className="w-7 h-7 rounded-lg bg-rose-600 flex items-center justify-center text-xs font-bold tracking-tight">
            DL
          </div>
          <span className="text-sm font-medium tracking-tight">DarlingLucia</span>
          {preflight?.runtimeVersion && (
            <span className="text-[11px] text-zinc-500 font-mono">{preflight.runtimeVersion}</span>
          )}
          {portwatchEnabled && (
            <span className="text-[11px] px-2 py-0.5 rounded bg-rose-500/15 text-rose-300 font-medium">
              PortWatch 4K
            </span>
          )}
        </div>

        <nav className="flex items-center gap-1">
          {navItems.map((tab) => {
            const active = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                onClick={() => setActiveTab(tab.id)}
                className={`px-3 py-1.5 rounded-md text-xs font-medium transition ${
                  active ? 'bg-white/[0.09] text-white' : 'text-zinc-400 hover:text-zinc-200'
                }`}
              >
                {tab.label}
              </button>
            );
          })}
        </nav>
      </header>

      {/* Subtle Toast */}
      {toast && (
        <div className="fixed bottom-5 right-5 z-50 bg-[#16161c] border border-white/10 text-zinc-200 px-3.5 py-2 rounded-lg shadow-xl text-xs">
          {toast}
        </div>
      )}

      <main className="flex-1 overflow-y-auto px-6 py-6 max-w-5xl w-full mx-auto space-y-5">
        {/* Cloud Launcher Update Banner */}
        {cloudLauncherUpdate && (
          <div className="rounded-xl border border-rose-500/25 bg-rose-950/15 px-4 py-3 flex items-center justify-between gap-4">
            <div className="text-xs">
              <span className="font-medium text-rose-200">Launcher update available: {cloudLauncherUpdate.tag}</span>
              <span className="text-zinc-400 ml-2">Downloads and updates in-place with zero UAC.</span>
            </div>
            <button
              onClick={() => handleDownloadRelease(cloudLauncherUpdate)}
              disabled={!!downloadProg}
              className="px-3 py-1.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium shrink-0 disabled:opacity-40"
            >
              {downloadProg?.tag === cloudLauncherUpdate.tag ? `Updating ${downloadProg.percent}%` : 'Update Launcher'}
            </button>
          </div>
        )}

        {/* Crash Banner */}
        {crashAlert && (
          <div className="rounded-xl border border-red-500/30 bg-red-950/20 px-4 py-3 flex items-center justify-between gap-4">
            <div className="text-xs space-y-0.5">
              <p className="font-medium text-red-200">
                {crashAlert.deviceRemoved
                  ? 'GPU Device Removed (0x887A0005)'
                  : `Session exited early (code ${crashAlert.exitCode})`}
              </p>
              <p className="text-red-200/70">
                {crashAlert.nvHeapWarned
                  ? 'NVIDIA shader heap was at 512 MiB default. Raise it once to prevent 0x887A0005 crashes.'
                  : 'Check GPU drivers, disable overlays/overclocks, or try Ray Tracing off.'}
              </p>
            </div>
            <div className="flex items-center gap-2">
              {crashAlert.nvHeapWarned && (
                <button
                  onClick={() => {
                    setPendingPlayAfterUac(false);
                    setUacModalOpen(true);
                  }}
                  className="px-3 py-1.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white text-xs font-medium"
                >
                  Fix NVIDIA Heap
                </button>
              )}
              <button onClick={() => setCrashAlert(null)} className="text-zinc-400 hover:text-white p-1">
                <X className="w-4 h-4" />
              </button>
            </div>
          </div>
        )}

        {/* NVIDIA 512 MiB Notice */}
        {hw?.vendor === 'NVIDIA' && hw.nvHeapUnset && !crashAlert && (
          <div className="rounded-xl border border-amber-500/25 bg-amber-950/15 px-4 py-3 flex items-center justify-between gap-4">
            <div className="flex items-center gap-2.5 text-xs">
              <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0" />
              <span className="text-amber-200/90">
                NVIDIA shader heap is at 512 MiB default — raising to {pendingHeapMb} MiB prevents 0x887A0005 crashes.
              </span>
            </div>
            <button
              onClick={() => {
                setPendingPlayAfterUac(false);
                setUacModalOpen(true);
              }}
              className="px-3 py-1.5 rounded-md bg-amber-500/20 hover:bg-amber-500/30 border border-amber-500/30 text-amber-200 text-xs font-medium shrink-0"
            >
              Fix ({pendingHeapMb} MiB)
            </button>
          </div>
        )}

        {/* TAB: LAUNCH */}
        {activeTab === 'LAUNCH' && settings && (
          <div className="space-y-5">
            <div className="grid grid-cols-1 lg:grid-cols-3 gap-4">
              {/* Main Play Card */}
              <div className="lg:col-span-2 rounded-xl border border-white/[0.07] bg-[#111115] p-6 flex flex-col justify-between gap-6">
                <div className="space-y-4">
                  <div className="flex items-center justify-between">
                    <div>
                      <h2 className="text-lg font-semibold tracking-tight">Play</h2>
                      <p className="text-xs text-zinc-400 mt-0.5 leading-relaxed">
                        First launch compiles shaders cold — don&apos;t use it for a report or to judge the build. Your{' '}
                        <span className="text-zinc-200">2nd launch</span> loads pipelines much faster and shows real FPS &amp; 1% lows.
                      </p>
                    </div>
                    <button
                      onClick={() => refreshAll(settings)}
                      disabled={isScanning}
                      className="text-xs text-zinc-400 hover:text-zinc-100 flex items-center gap-1.5"
                    >
                      <RefreshCw className={`w-3.5 h-3.5 ${isScanning ? 'animate-spin' : ''}`} />
                      Refresh
                    </button>
                  </div>

                  {/* Presets */}
                  <div className="flex flex-wrap gap-1.5">
                    {['Auto', 'Low Spec', 'Balanced', 'High 1440p'].map((preset) => (
                      <button
                        key={preset}
                        onClick={() => applySpecPreset(preset)}
                        className={`px-3 py-1.5 rounded-md text-xs border transition ${
                          settings.specProfile === preset
                            ? 'bg-white/[0.09] border-white/20 text-white'
                            : 'bg-transparent border-white/[0.06] text-zinc-400 hover:text-zinc-200'
                        }`}
                      >
                        {preset}
                      </button>
                    ))}
                  </div>

                  {/* Active Config Summary */}
                  <div className="text-xs text-zinc-400 font-mono flex flex-wrap gap-x-4 gap-y-1">
                    <span>{portwatchEnabled ? '4k (PortWatch)' : settings.graphics.resolution}</span>
                    <span>{portwatchEnabled ? 'Quality' : settings.graphics.upscaler}</span>
                    <span>{settings.graphics.consoleProfile}</span>
                    <span>RT {settings.graphics.rayTracing ? 'on' : 'off'}</span>
                    <span>LOD {settings.graphics.lodScale}</span>
                    <span>{settings.graphics.streamBudgetMb || 'auto'} MiB</span>
                  </div>
                </div>

                <div className="flex items-center gap-2.5 pt-4 border-t border-white/[0.06]">
                  <button
                    onClick={() => handlePrimaryPlay(false)}
                    disabled={!!busyTool}
                    className={`px-5 py-2.5 rounded-lg text-xs font-semibold flex items-center gap-2 transition ${
                      isRunning
                        ? 'bg-red-600 hover:bg-red-500 text-white'
                        : 'bg-rose-600 hover:bg-rose-500 text-white'
                    }`}
                  >
                    {isRunning ? <Square className="w-3.5 h-3.5" /> : <Play className="w-3.5 h-3.5" />}
                    {isRunning ? 'Stop' : portwatchEnabled ? 'Launch (PortWatch 4K)' : 'Launch'}
                  </button>
                  <button
                    onClick={() => handlePrimaryPlay(true)}
                    disabled={isRunning || !!busyTool}
                    className="px-4 py-2.5 rounded-lg bg-white/[0.05] hover:bg-white/[0.09] text-xs font-medium text-zinc-200 disabled:opacity-40"
                  >
                    Warm Shaders
                  </button>
                </div>
              </div>

              {/* System Info Card */}
              <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3 text-xs">
                <div className="flex items-center justify-between">
                  <span className="font-medium text-zinc-200">System</span>
                  {(() => {
                    const nvNeedsHeap =
                      hw?.vendor === 'NVIDIA' && (hw.nvHeapUnset || (hw.nvHeapMb ?? 0) < 1024);
                    const systemReady = (preflight?.issues.length ?? 0) === 0 && !nvNeedsHeap;
                    return (
                      <span className={systemReady ? 'text-emerald-400' : 'text-amber-400'}>
                        {systemReady ? 'Ready' : 'Setup required'}
                      </span>
                    );
                  })()}
                </div>
                {hw && (
                  <div className="space-y-2 text-zinc-400">
                    <div className="flex justify-between gap-2">
                      <span>GPU</span>
                      <span className="text-zinc-200 text-right truncate">{hw.gpu}</span>
                    </div>
                    <div className="flex justify-between">
                      <span>VRAM</span>
                      <span className="font-mono text-zinc-200">{hw.vramGb} GB</span>
                    </div>
                    <div className="flex justify-between">
                      <span>RAM</span>
                      <span className="font-mono text-zinc-200">{hw.ramGb} GB</span>
                    </div>
                    <div className="flex justify-between">
                      <span>Free disk</span>
                      <span className="font-mono text-zinc-200">{hw.storageFreeGb} GB</span>
                    </div>
                    {hw.vendor === 'NVIDIA' && (
                      <div className="flex justify-between">
                        <span>Shader heap</span>
                        <span className={`font-mono ${hw.nvHeapUnset ? 'text-amber-400' : 'text-emerald-400'}`}>
                          {hw.nvHeapMb ?? 512} MiB
                        </span>
                      </div>
                    )}
                  </div>
                )}
                {preflight && preflight.issues.length > 0 && (
                  <div className="pt-2 border-t border-white/[0.06] space-y-1">
                    {preflight.issues.map((iss, i) => (
                      <p key={i} className="text-[11px] text-amber-300/90">
                        {iss}
                      </p>
                    ))}
                  </div>
                )}
              </div>
            </div>

            {/* Hardware-Aware Readiness Checklist */}
            {checklist.length > 0 && (
              <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-medium">Readiness Checklist</h3>
                  <span className="text-xs font-mono text-zinc-400">
                    {checklist.filter((c) => c.ok).length}/{checklist.length} ready
                  </span>
                </div>
                <div className="grid grid-cols-1 md:grid-cols-2 gap-2.5 text-xs">
                  {checklist.map((item) => (
                    <div
                      key={item.id}
                      className="rounded-lg border border-white/[0.06] bg-[#0a0a0c] px-3.5 py-2.5 flex items-center justify-between gap-3"
                    >
                      <div className="flex items-start gap-2.5 min-w-0">
                        <span
                          className={`mt-0.5 w-4 h-4 rounded-full flex items-center justify-center shrink-0 ${
                            item.ok
                              ? 'bg-emerald-500/15 text-emerald-400'
                              : 'bg-amber-500/15 text-amber-400'
                          }`}
                        >
                          {item.ok ? <Check className="w-3 h-3" /> : <AlertTriangle className="w-3 h-3" />}
                        </span>
                        <div className="min-w-0">
                          <p className="text-zinc-200 font-medium">{item.label}</p>
                          <p className="text-[11px] text-zinc-500 truncate">{item.detail}</p>
                        </div>
                      </div>
                      {item.actionLabel && item.onAction && (
                        <button
                          onClick={item.onAction}
                          disabled={!!busyTool}
                          className="px-2.5 py-1 rounded-md bg-white/[0.07] hover:bg-rose-600 text-zinc-200 hover:text-white text-[11px] font-medium shrink-0 transition disabled:opacity-40"
                        >
                          {item.actionLabel}
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            )}

            {/* Last Run Stats Card */}
            {settings.lastRun && (
              <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2.5">
                    <h3 className="text-sm font-medium">Last Run</h3>
                    <span className="text-[11px] font-mono text-zinc-500">{settings.lastRun.buildVersion}</span>
                    <span
                      className={`text-[10px] px-2 py-0.5 rounded font-medium ${
                        settings.lastRun.coldCache
                          ? 'bg-amber-500/15 text-amber-300'
                          : 'bg-emerald-500/15 text-emerald-300'
                      }`}
                    >
                      {settings.lastRun.coldCache ? 'Cold Cache (1st Run)' : 'Warm Cache'}
                    </span>
                  </div>
                  <div className="flex items-center gap-3 text-xs text-zinc-400">
                    <span className="font-mono">{fmtClock(settings.lastRun.durationSecs)}</span>
                    <span>{settings.lastRun.presetSummary}</span>
                    <button
                      onClick={() => {
                        const r = settings.lastRun!;
                        const text = [
                          `${r.buildVersion} (${r.coldCache ? 'Cold 1st run' : 'Warm cache'})`,
                          hw ? `Hardware: ${hw.cpu} · ${hw.gpu} (${hw.vramGb} GB) · ${hw.ramGb} GB RAM` : '',
                          `Settings: ${r.presetSummary}`,
                          `Result: ${r.avgFps} FPS avg · ${r.onePercentLowFps} FPS 1% low (p99 ${r.medianP99Ms} ms) · ${r.avgDraws} draws/frame · Peak ${r.peakCommitGib} GiB commit / ${r.peakVramMb} MB VRAM`,
                        ]
                          .filter(Boolean)
                          .join('\n');
                        navigator.clipboard.writeText(text);
                        showToast('Last-run report copied');
                      }}
                      className="px-2.5 py-1 rounded-md bg-white/[0.06] hover:bg-white/[0.12] text-zinc-200 inline-flex items-center gap-1"
                    >
                      <Copy className="w-3 h-3" /> Copy Report
                    </button>
                  </div>
                </div>

                <div className="grid grid-cols-2 md:grid-cols-4 gap-3">
                  <div className="rounded-lg bg-[#0a0a0c] border border-white/[0.05] px-3.5 py-2.5">
                    <p className="text-[11px] text-zinc-500">Avg FPS</p>
                    <p className="text-lg font-semibold font-mono text-zinc-100 mt-0.5">{settings.lastRun.avgFps}</p>
                  </div>
                  <div className="rounded-lg bg-[#0a0a0c] border border-white/[0.05] px-3.5 py-2.5">
                    <p className="text-[11px] text-zinc-500">1% Low</p>
                    <p className="text-lg font-semibold font-mono text-rose-400 mt-0.5">
                      {settings.lastRun.onePercentLowFps} <span className="text-xs font-normal text-zinc-500">fps</span>
                    </p>
                  </div>
                  <div className="rounded-lg bg-[#0a0a0c] border border-white/[0.05] px-3.5 py-2.5">
                    <p className="text-[11px] text-zinc-500">p99 Frame Time</p>
                    <p className="text-lg font-semibold font-mono text-zinc-100 mt-0.5">
                      {settings.lastRun.medianP99Ms} <span className="text-xs font-normal text-zinc-500">ms</span>
                    </p>
                  </div>
                  <div className="rounded-lg bg-[#0a0a0c] border border-white/[0.05] px-3.5 py-2.5">
                    <p className="text-[11px] text-zinc-500">Peak Commit / VRAM</p>
                    <p className="text-sm font-semibold font-mono text-zinc-100 mt-1.5">
                      {settings.lastRun.peakCommitGib} GiB · {settings.lastRun.peakVramMb} MB
                    </p>
                  </div>
                </div>
              </div>
            )}

            {/* Builds & GitHub Releases */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
              <div className="flex items-center justify-between">
                <div>
                  <h3 className="text-sm font-medium">Builds</h3>
                  <p className="text-xs text-zinc-500">
                    Downloaded versions are stored in <span className="font-mono">builds\</span> so you can switch anytime.
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  {paths && (
                    <button
                      onClick={() => invoke('open_folder', { path: `${paths.dataRoot}\\builds` })}
                      className="px-2.5 py-1.5 rounded-md bg-white/[0.04] hover:bg-white/[0.08] text-xs text-zinc-300 flex items-center gap-1.5"
                    >
                      <FolderOpen className="w-3.5 h-3.5" /> Builds Folder
                    </button>
                  )}
                  <button
                    onClick={() =>
                      invoke<ReleaseInfo[]>('fetch_github_releases')
                        .then((list) => setReleases(list))
                        .catch((e) => showToast(String(e)))
                    }
                    className="px-2.5 py-1.5 rounded-md bg-white/[0.04] hover:bg-white/[0.08] text-xs text-zinc-300"
                  >
                    Refresh
                  </button>
                </div>
              </div>

              {/* Download Progress Bar */}
              {downloadProg && (
                <div className="rounded-lg border border-white/10 bg-black/40 p-3 space-y-1.5">
                  <div className="flex justify-between text-xs font-mono">
                    <span className="text-zinc-200">Downloading {downloadProg.tag}</span>
                    <span className="text-zinc-400">
                      {fmtMb(downloadProg.downloadedBytes)}
                      {downloadProg.totalBytes > 0 ? ` / ${fmtMb(downloadProg.totalBytes)} MB (${downloadProg.percent}%)` : ' MB'}
                    </span>
                  </div>
                  <div className="w-full h-1.5 rounded-full bg-white/10 overflow-hidden">
                    <div
                      className="h-full bg-rose-500 transition-all duration-150"
                      style={{ width: `${downloadProg.percent}%` }}
                    />
                  </div>
                </div>
              )}

              <div className="divide-y divide-white/[0.05]">
                {releases.slice(0, 6).map((rel) => {
                  const local = installedByTag.get(rel.tag.toLowerCase());
                  const isActive =
                    (local && isPathEqual(local.exePath, settings.runtimeExe)) ||
                    (settings.lastKnownGood.toLowerCase() === rel.tag.toLowerCase() && !local);
                  const isDownloading = downloadProg?.tag === rel.tag;
                  const canDownload = Boolean(rel.exeUrl || rel.installerUrl);

                  return (
                    <div key={rel.tag} className="py-2.5 flex items-center justify-between gap-4 text-xs">
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span className="font-mono font-medium text-zinc-100">{rel.tag}</span>
                          <span className="text-zinc-500">{rel.publishedAt}</span>
                          {local && (
                            <span className="text-[10px] px-1.5 py-0.5 rounded bg-emerald-500/10 text-emerald-400">
                              Installed
                            </span>
                          )}
                        </div>
                        <p className="text-zinc-400 truncate mt-0.5">{rel.name || rel.tag}</p>
                      </div>

                      <div className="shrink-0">
                        {isActive ? (
                          <span className="px-3 py-1 rounded-md bg-white/[0.06] text-zinc-300 font-medium inline-flex items-center gap-1">
                            <Check className="w-3.5 h-3.5 text-emerald-400" /> Active
                          </span>
                        ) : local ? (
                          <button
                            onClick={() => handleSwitchBuild(local)}
                            className="px-3 py-1 rounded-md bg-white/[0.07] hover:bg-white/[0.14] text-zinc-100 font-medium"
                          >
                            Switch
                          </button>
                        ) : (
                          <button
                            onClick={() => handleDownloadRelease(rel)}
                            disabled={!canDownload || !!downloadProg}
                            className="px-3 py-1 rounded-md bg-white/[0.06] hover:bg-rose-600 text-zinc-200 hover:text-white font-medium inline-flex items-center gap-1.5 disabled:opacity-40"
                          >
                            <Download className="w-3.5 h-3.5" />
                            {isDownloading ? `${downloadProg?.percent ?? 0}%` : 'Download'}
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          </div>
        )}

        {/* TAB: GRAPHICS */}
        {activeTab === 'GRAPHICS' && settings && (
          <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-6 space-y-5">
            <h2 className="text-sm font-medium">Graphics & Engine</h2>
            <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
              <label className="space-y-1.5">
                <span className="text-zinc-400">Resolution</span>
                <select
                  value={settings.graphics.resolution}
                  onChange={(e) => updateGraphics({ resolution: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="720p">720p (1280×720)</option>
                  <option value="936p">936p (1664×936)</option>
                  <option value="1080p">1080p (1920×1080)</option>
                  <option value="1440p">1440p (2560×1440)</option>
                  <option value="3440x1440">Ultrawide (3440×1440)</option>
                  <option value="4k">4K (3840×2160)</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Upscaler</span>
                <select
                  value={settings.graphics.upscaler}
                  onChange={(e) => updateGraphics({ upscaler: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="quality">DLSS Quality</option>
                  <option value="balanced">DLSS Balanced</option>
                  <option value="performance">DLSS Performance</option>
                  <option value="ultra-performance">DLSS Ultra Performance</option>
                  <option value="ultra-quality">DLSS Ultra Quality</option>
                  <option value="dlaa">DLAA (Native)</option>
                  <option value="fsr-quality">FSR 3 Quality</option>
                  <option value="fsr-balanced">FSR 3 Balanced</option>
                  <option value="fsr-performance">FSR 3 Performance</option>
                  <option value="off">Off</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">DLSS Preset</span>
                <select
                  value={settings.graphics.dlssPreset}
                  onChange={(e) => updateGraphics({ dlssPreset: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="K">Preset K</option>
                  <option value="E">Preset E</option>
                  <option value="M">Preset M</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Console Profile</span>
                <select
                  value={settings.graphics.consoleProfile}
                  onChange={(e) => updateGraphics({ consoleProfile: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="series-s">Xbox Series S</option>
                  <option value="series-x">Xbox Series X</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Display Mode</span>
                <select
                  value={settings.graphics.windowMode}
                  onChange={(e) => updateGraphics({ windowMode: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="borderless">Borderless</option>
                  <option value="windowed">Windowed</option>
                  <option value="fullscreen">Fullscreen</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Frame Cap</span>
                <select
                  value={settings.graphics.frameCap}
                  onChange={(e) => updateGraphics({ frameCap: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="0">Default</option>
                  <option value="30">30 FPS</option>
                  <option value="40">40 FPS</option>
                  <option value="60">60 FPS</option>
                  <option value="90">90 FPS</option>
                  <option value="120">120 FPS</option>
                  <option value="144">144 FPS</option>
                  <option value="1000">Uncapped</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Stream Budget</span>
                <select
                  value={String(settings.graphics.streamBudgetMb)}
                  onChange={(e) => updateGraphics({ streamBudgetMb: Number(e.target.value) })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="0">Auto</option>
                  <option value="2048">2048 MiB</option>
                  <option value="2500">2500 MiB</option>
                  <option value="3072">3072 MiB</option>
                  <option value="4096">4096 MiB</option>
                  <option value="6144">6144 MiB</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">LOD Scale</span>
                <select
                  value={settings.graphics.lodScale}
                  onChange={(e) => updateGraphics({ lodScale: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="default">100%</option>
                  <option value="0.75">75%</option>
                  <option value="0.5">50%</option>
                  <option value="0.25">25%</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Texture Detail</span>
                <select
                  value={settings.graphics.textureDetail}
                  onChange={(e) => updateGraphics({ textureDetail: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="default">Default</option>
                  <option value="full">Full</option>
                  <option value="1 level down">1 level down</option>
                  <option value="2 levels down">2 levels down</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Recording Workers</span>
                <select
                  value={settings.graphics.recordingWorkers}
                  onChange={(e) => updateGraphics({ recordingWorkers: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="default">Default</option>
                  <option value="5">5</option>
                  <option value="6">6</option>
                  <option value="7">7</option>
                  <option value="8">8</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Audio Reverb</span>
                <select
                  value={settings.graphics.reverb}
                  onChange={(e) => updateGraphics({ reverb: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="default">On</option>
                  <option value="dry">Off (dry, saves CPU)</option>
                </select>
              </label>

              <label className="space-y-1.5">
                <span className="text-zinc-400">Prompts</span>
                <select
                  value={settings.graphics.controlMode}
                  onChange={(e) => updateGraphics({ controlMode: e.target.value })}
                  className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                >
                  <option value="auto">Auto</option>
                  <option value="mnk">Mouse & Keyboard</option>
                  <option value="gamepad">Controller</option>
                </select>
              </label>
            </div>

            <div className="pt-4 border-t border-white/[0.06] flex flex-wrap gap-3 text-xs">
              {[
                { key: 'rayTracing', label: 'Ray Tracing' },
                { key: 'skipIntro', label: 'Skip Intro' },
                { key: 'dynamicRes', label: 'Dynamic Resolution' },
                { key: 'hdrOutput', label: 'HDR' },
                { key: 'fgEnabled', label: 'Frame Generation' },
              ].map((item) => (
                <label
                  key={item.key}
                  className="flex items-center gap-2 px-3 py-2 rounded-md border border-white/[0.07] bg-[#0a0a0c] cursor-pointer"
                >
                  <input
                    type="checkbox"
                    checked={Boolean((settings.graphics as unknown as Record<string, boolean>)[item.key])}
                    onChange={(e) =>
                      updateGraphics({ [item.key]: e.target.checked } as Partial<GraphicsConfig>)
                    }
                    className="accent-rose-500"
                  />
                  <span>{item.label}</span>
                </label>
              ))}
            </div>

            {settings.graphics.fgEnabled && (
              <div className="grid grid-cols-1 md:grid-cols-2 gap-4 text-xs">
                <label className="space-y-1.5">
                  <span className="text-zinc-400">Frame Gen Multiplier</span>
                  <select
                    value={settings.graphics.fgMode}
                    onChange={(e) => updateGraphics({ fgMode: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="2x">2×</option>
                    <option value="3x">3× (MVFG)</option>
                    <option value="4x">4× (MVFG)</option>
                  </select>
                </label>
                <label className="space-y-1.5">
                  <span className="text-zinc-400">Frame Gen Backend</span>
                  <select
                    value={settings.graphics.fgBackend}
                    onChange={(e) => updateGraphics({ fgBackend: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="dlss">NVIDIA DLSS FG</option>
                    <option value="fsr">AMD FSR 3 FG</option>
                    <option value="mvfg">MVFG (Unlocker)</option>
                  </select>
                </label>
              </div>
            )}
          </div>
        )}

        {/* TAB: F10 MENU (Two-Way Synced with In-Game F1/F10 Overlay) */}
        {activeTab === 'F10' && f10Menu && (
          <div className="space-y-4">
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 flex flex-wrap items-center justify-between gap-3">
              <div>
                <h2 className="text-sm font-medium">In-Game F1 / F10 Menu</h2>
                <p className="text-xs text-zinc-500 mt-0.5">
                  Two-way synced with <span className="font-mono text-zinc-400">settings.ini</span>,{' '}
                  <span className="font-mono text-zinc-400">menu_style.ini</span>, and{' '}
                  <span className="font-mono text-zinc-400">controls.ini</span> — changes here appear in-game, and in-game F10 edits sync back automatically.
                </p>
              </div>
              <button
                onClick={() =>
                  invoke<F10MenuConfig>('load_f10_menu')
                    .then((f) => {
                      setF10Menu(f);
                      showToast('Reloaded F10 settings from disk');
                    })
                    .catch(() => {})
                }
                className="px-3 py-1.5 rounded-md bg-white/[0.06] hover:bg-white/[0.11] text-xs flex items-center gap-1.5 text-zinc-200"
              >
                <RefreshCw className="w-3.5 h-3.5" /> Reload
              </button>
            </div>

            {/* Display, FOV & Visual Fixes */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-zinc-400">
                Display, Field of View & Fixes
              </h3>
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
                <label className="space-y-1.5">
                  <span className="text-zinc-400">Menu Language</span>
                  <select
                    value={f10Menu.language}
                    onChange={(e) => updateF10({ language: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="default">Auto</option>
                    <option value="en">English</option>
                    <option value="de">Deutsch</option>
                    <option value="es">Español</option>
                    <option value="fr">Français</option>
                    <option value="pl">Polski</option>
                    <option value="pt-BR">Português (BR)</option>
                    <option value="tr">Türkçe</option>
                    <option value="zh-CN">简体中文</option>
                    <option value="zh-TW">繁體中文</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Upscaler Sharpening</span>
                  <select
                    value={f10Menu.upscalerSharpening}
                    onChange={(e) => updateF10({ upscalerSharpening: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="default">Default</option>
                    <option value="off">Off</option>
                    {['0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1'].map((v) => (
                      <option key={v} value={v}>
                        {v}
                      </option>
                    ))}
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Exposure (EV)</span>
                  <select
                    value={f10Menu.exposure}
                    onChange={(e) => updateF10({ exposure: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="default">Default</option>
                    {['-2.0', '-1.5', '-1.0', '-0.75', '-0.5', '-0.25', '0.0', '+0.25', '+0.5', '+0.75', '+1.0', '+1.5', '+2.0'].map((v) => (
                      <option key={v} value={v}>
                        {v} EV
                      </option>
                    ))}
                  </select>
                </label>

                {(
                  [
                    ['fovThirdOnFoot', 'FOV: 3rd Person (On Foot)'],
                    ['fovThirdVehicle', 'FOV: 3rd Person (Vehicle)'],
                    ['fovFirstOnFoot', 'FOV: 1st Person (On Foot)'],
                    ['fovFirstVehicle', 'FOV: 1st Person (Vehicle)'],
                  ] as const
                ).map(([key, label]) => (
                  <label key={key} className="space-y-1.5">
                    <span className="text-zinc-400">{label}</span>
                    <select
                      value={f10Menu[key]}
                      onChange={(e) => updateF10({ [key]: e.target.value } as Partial<F10MenuConfig>)}
                      className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                    >
                      <option value="default">Default</option>
                      {['80', '85', '90', '95', '100', '105', '110', '115', '120'].map((deg) => (
                        <option key={deg} value={deg}>
                          {deg}°
                        </option>
                      ))}
                    </select>
                  </label>
                ))}

                {(
                  [
                    ['drawScale', 'Draw Distance', ['20%', '30%', '40%', '50%', '60%', '70%', '80%', '90%', '100%', '125%', '150%']],
                    ['crowdDensity', 'Crowd Density', ['0%', '10%', '25%', '40%', '50%', '65%', '75%', '85%', '100%', '125%', '150%']],
                    ['trafficDensity', 'Traffic Density', ['0%', '10%', '25%', '40%', '50%', '65%', '75%', '85%', '100%', '125%', '150%']],
                  ] as const
                ).map(([key, label, choices]) => (
                  <label key={key} className="space-y-1.5">
                    <span className="text-zinc-400">{label}</span>
                    <select
                      value={f10Menu[key]}
                      onChange={(e) => updateF10({ [key]: e.target.value } as Partial<F10MenuConfig>)}
                      className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                    >
                      <option value="default">Default (100%)</option>
                      {choices.map((v) => (
                        <option key={v} value={v}>
                          {v}
                        </option>
                      ))}
                    </select>
                  </label>
                ))}
              </div>

              <div className="pt-3 border-t border-white/[0.06] flex flex-wrap gap-3 text-xs">
                {(
                  [
                    ['weatherFix', 'Dynamic Weather Fix'],
                    ['reflexSleep', 'NVIDIA Reflex Sleep'],
                    ['perfOverlay', 'Performance Overlay (F3)'],
                    ['advisor', 'Startup Advisor'],
                    ['stretch', 'Stretch to Fill'],
                  ] as const
                ).map(([key, label]) => (
                  <label
                    key={key}
                    className="flex items-center gap-2 px-3 py-2 rounded-md border border-white/[0.07] bg-[#0a0a0c] cursor-pointer"
                  >
                    <input
                      type="checkbox"
                      checked={f10Menu[key]}
                      onChange={(e) => updateF10({ [key]: e.target.checked } as Partial<F10MenuConfig>)}
                      className="accent-rose-500"
                    />
                    <span>{label}</span>
                  </label>
                ))}
              </div>
            </div>

            {/* Upscaler & Frame Gen Backends */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-zinc-400">
                Upscaler & Frame Gen Backends
              </h3>
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
                <label className="space-y-1.5">
                  <span className="text-zinc-400">DLSS FG Backend</span>
                  <select
                    value={f10Menu.fgBackend}
                    onChange={(e) => updateF10({ fgBackend: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="ngx">NGX</option>
                    <option value="streamline">Streamline</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">FSR Upscaler Version</span>
                  <select
                    value={f10Menu.fsrVersion}
                    onChange={(e) => updateF10({ fsrVersion: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="3.1">FSR 3.1</option>
                    <option value="4.0">FSR 4.0</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">FSR Frame Gen Version</span>
                  <select
                    value={f10Menu.fsrFgVersion}
                    onChange={(e) => updateF10({ fsrFgVersion: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="3.1">FSR 3.1</option>
                    <option value="4.0">FSR 4.0</option>
                  </select>
                </label>
              </div>
            </div>

            {/* Controls, Mouse & Controller */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
              <h3 className="text-xs font-semibold uppercase tracking-wider text-zinc-400">
                Controls, Mouse & DualSense
              </h3>
              <div className="grid grid-cols-1 md:grid-cols-3 gap-4 text-xs">
                <label className="space-y-1.5">
                  <span className="text-zinc-400">Mouse Sensitivity</span>
                  <select
                    value={f10Menu.sensitivity}
                    onChange={(e) => updateF10({ sensitivity: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    {['0.25', '0.5', '0.75', '1', '1.25', '1.5', '2', '3'].map((v) => (
                      <option key={v} value={v}>
                        {v}×
                      </option>
                    ))}
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Keyboard Layout</span>
                  <select
                    value={f10Menu.keyboardLayout}
                    onChange={(e) => updateF10({ keyboardLayout: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto (Physical Scancodes)</option>
                    <option value="qwerty">QWERTY</option>
                    <option value="azerty">AZERTY</option>
                    <option value="qwertz">QWERTZ</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Mouse Camera Mode</span>
                  <select
                    value={f10Menu.mouseCamera}
                    onChange={(e) => updateF10({ mouseCamera: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="direct">Direct (1:1)</option>
                    <option value="stick">Right-Stick Emulation</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Vehicle Camera Auto-Center</span>
                  <select
                    value={f10Menu.vehicleAutoCenter}
                    onChange={(e) => updateF10({ vehicleAutoCenter: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto (1.5s hold)</option>
                    <option value="1">On (Stock)</option>
                    <option value="0">Off</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Button Prompts</span>
                  <select
                    value={f10Menu.prompts}
                    onChange={(e) => updateF10({ prompts: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="keys">Keyboard & Mouse</option>
                    <option value="xbox">Xbox</option>
                    <option value="playstation">PlayStation</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">DualSense Adaptive Triggers</span>
                  <select
                    value={f10Menu.dsTriggers}
                    onChange={(e) => updateF10({ dsTriggers: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="auto">Auto</option>
                    <option value="1">On</option>
                    <option value="0">Off</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">Trigger Strength</span>
                  <select
                    value={f10Menu.dsTriggerStrength}
                    onChange={(e) => updateF10({ dsTriggerStrength: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="strong">Strong</option>
                    <option value="medium">Medium</option>
                    <option value="weak">Weak</option>
                    <option value="off">Off</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">DualSense Lightbar</span>
                  <select
                    value={f10Menu.dsLightbar}
                    onChange={(e) => updateF10({ dsLightbar: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    <option value="dynamic">Dynamic</option>
                    <option value="off">Off</option>
                    <option value="blue">Blue</option>
                    <option value="red">Red</option>
                    <option value="amber">Amber</option>
                    <option value="magenta">Magenta</option>
                    <option value="white">White</option>
                  </select>
                </label>

                <label className="space-y-1.5">
                  <span className="text-zinc-400">DualSense Haptics Gain</span>
                  <select
                    value={f10Menu.hapticsGain}
                    onChange={(e) => updateF10({ hapticsGain: e.target.value })}
                    className="w-full rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-2 text-zinc-100"
                  >
                    {['0', '4', '6', '8', '10', '12', '14'].map((db) => (
                      <option key={db} value={db}>
                        +{db} dB
                      </option>
                    ))}
                  </select>
                </label>
              </div>

              <div className="pt-3 border-t border-white/[0.06] flex flex-wrap gap-3 text-xs">
                {(
                  [
                    ['scrollScopeZoom', 'Scroll-Wheel Scope Zoom'],
                    ['invertY', 'Invert Mouse Y'],
                    ['wheelInvert', 'Invert Mouse Wheel'],
                  ] as const
                ).map(([key, label]) => (
                  <label
                    key={key}
                    className="flex items-center gap-2 px-3 py-2 rounded-md border border-white/[0.07] bg-[#0a0a0c] cursor-pointer"
                  >
                    <input
                      type="checkbox"
                      checked={f10Menu[key]}
                      onChange={(e) => updateF10({ [key]: e.target.checked } as Partial<F10MenuConfig>)}
                      className="accent-rose-500"
                    />
                    <span>{label}</span>
                  </label>
                ))}
              </div>
            </div>
          </div>
        )}

        {/* TAB: SETUP */}
        {activeTab === 'SETUP' && settings && (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            {/* Paths */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3.5 text-xs">
              <h2 className="text-sm font-medium">Folders & Paths</h2>

              <div className="space-y-1">
                <span className="text-zinc-400">Title Folder</span>
                <div className="flex gap-2">
                  <input
                    value={settings.gameDir}
                    onChange={(e) => persistSettings({ ...settings, gameDir: e.target.value })}
                    className="flex-1 rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-1.5 font-mono text-zinc-200"
                  />
                  <button
                    onClick={async () => {
                      const p = await open({ directory: true, title: 'Select title folder' });
                      if (typeof p === 'string' && p) {
                        const next = { ...settings, gameDir: p };
                        await persistSettings(next);
                        await refreshAll(next);
                      }
                    }}
                    className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12]"
                  >
                    Browse
                  </button>
                </div>
              </div>

              <div className="space-y-1">
                <span className="text-zinc-400">Active Runtime</span>
                <div className="flex gap-2">
                  <input
                    value={settings.runtimeExe}
                    onChange={(e) => persistSettings({ ...settings, runtimeExe: e.target.value })}
                    className="flex-1 rounded-md bg-[#0a0a0c] border border-white/10 px-3 py-1.5 font-mono text-zinc-200"
                  />
                  <button
                    onClick={async () => {
                      const p = await open({
                        multiple: false,
                        filters: [{ name: 'Executable', extensions: ['exe'] }],
                      });
                      if (typeof p === 'string' && p) {
                        const next = { ...settings, runtimeExe: p };
                        await persistSettings(next);
                        await refreshAll(next);
                      }
                    }}
                    className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12]"
                  >
                    Browse
                  </button>
                </div>
              </div>

              <div className="space-y-1">
                <span className="text-zinc-400">Saves Folder</span>
                <div className="flex gap-2">
                  <input
                    readOnly
                    value={preflight?.savesDir ?? ''}
                    className="flex-1 rounded-md bg-[#0a0a0c] border border-white/[0.06] px-3 py-1.5 font-mono text-zinc-400"
                  />
                  <button
                    onClick={() => preflight?.savesDir && invoke('open_folder', { path: preflight.savesDir })}
                    className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12]"
                  >
                    Open
                  </button>
                </div>
                <p className="text-[11px] text-zinc-500">
                  Isolated to DarlingLucia and shared across all launcher builds. To bring over saves from another build, copy them from <span className="font-mono text-zinc-400">%LOCALAPPDATA%\larp\data</span> here.
                </p>
              </div>

              <div className="space-y-1">
                <span className="text-zinc-400">Shader Cache Folder</span>
                <div className="flex gap-2">
                  <input
                    readOnly
                    value={paths?.cacheDir ?? ''}
                    className="flex-1 rounded-md bg-[#0a0a0c] border border-white/[0.06] px-3 py-1.5 font-mono text-zinc-400"
                  />
                  <button
                    onClick={() => paths?.cacheDir && invoke('open_folder', { path: paths.cacheDir })}
                    className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12]"
                  >
                    Open
                  </button>
                </div>
                <p className="text-[11px] text-zinc-500">
                  Isolated to DarlingLucia and preserved across build switches and setting changes. To reuse an existing warm cache, copy or link its contents into this folder.
                </p>
              </div>

              <div className="space-y-1">
                <span className="text-zinc-400">Logs Folder</span>
                <div className="flex gap-2">
                  <input
                    readOnly
                    value={preflight?.logsDir ?? paths?.logsDir ?? ''}
                    className="flex-1 rounded-md bg-[#0a0a0c] border border-white/[0.06] px-3 py-1.5 font-mono text-zinc-400"
                  />
                  <button
                    onClick={() =>
                      (preflight?.logsDir || paths?.logsDir) &&
                      invoke('open_folder', { path: preflight?.logsDir || paths?.logsDir })
                    }
                    className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12]"
                  >
                    Open
                  </button>
                </div>
              </div>

              <div className="pt-2 flex flex-wrap gap-2">
                {paths && (
                  <>
                    <button
                      onClick={() => invoke('open_folder', { path: paths.installDir })}
                      className="px-2.5 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-300"
                    >
                      Install Folder
                    </button>
                    <button
                      onClick={() => invoke('open_folder', { path: paths.modsDir })}
                      className="px-2.5 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-300"
                    >
                      Mods Folder
                    </button>
                  </>
                )}
              </div>
            </div>

            {/* SDK & Driver Setup */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3.5 text-xs">
              <div className="flex items-center justify-between">
                <h2 className="text-sm font-medium">SDK & Drivers</h2>
                {busyTool && (
                  <span className="text-zinc-400 flex items-center gap-1.5 font-mono">
                    <RefreshCw className="w-3 h-3 animate-spin" /> {busyTool}...
                  </span>
                )}
              </div>

              <div className="divide-y divide-white/[0.05]">
                {[
                  { id: 'd3d12', label: 'D3D12 Agility SDK', cmd: 'get-d3d12', installed: Boolean(preflight?.d3d12Installed) },
                  { id: 'dlss', label: 'NVIDIA DLSS (Streamline)', cmd: 'get-dlss', installed: Boolean(preflight?.dlssInstalled) },
                  { id: 'fsr', label: 'AMD FidelityFX FSR 3', cmd: 'get-fsr', installed: Boolean(preflight?.fsrInstalled) },
                  { id: 'mfg', label: 'MVFG / MFG Unlocker', cmd: 'get-mfg', installed: Boolean(preflight?.mfgInstalled) },
                ].map((sdk) => {
                  const isBusy = busyTool === sdk.label;
                  return (
                    <div key={sdk.id} className="py-2.5 flex items-center justify-between gap-3">
                      <div>
                        <p className="text-zinc-200 font-medium">{sdk.label}</p>
                        <p className={`text-[11px] ${sdk.installed ? 'text-emerald-400' : 'text-zinc-500'}`}>
                          {isBusy ? 'Installing...' : sdk.installed ? 'Installed' : 'Not installed'}
                        </p>
                      </div>
                      {sdk.installed ? (
                        <button
                          onClick={() => setUninstallModal({ id: sdk.id, label: sdk.label })}
                          disabled={!!busyTool}
                          className="px-3 py-1 rounded-md border border-white/10 hover:border-red-500/40 hover:text-red-300 text-zinc-400 transition disabled:opacity-40"
                        >
                          Uninstall
                        </button>
                      ) : (
                        <button
                          onClick={() => handleRunTool(sdk.label, [sdk.cmd])}
                          disabled={!!busyTool}
                          className="px-3 py-1 rounded-md bg-white/[0.07] hover:bg-white/[0.14] text-zinc-100 font-medium disabled:opacity-40"
                        >
                          {isBusy ? 'Installing...' : 'Install'}
                        </button>
                      )}
                    </div>
                  );
                })}
              </div>

              <div className="pt-2 border-t border-white/[0.06] flex flex-wrap gap-2">
                <button
                  onClick={() => {
                    setPendingPlayAfterUac(false);
                    setUacModalOpen(true);
                  }}
                  disabled={!!busyTool}
                  className="px-3 py-1.5 rounded-md bg-amber-500/15 hover:bg-amber-500/25 border border-amber-500/25 text-amber-200 flex items-center gap-1.5"
                >
                  <KeyRound className="w-3.5 h-3.5" /> NVIDIA Shader Heap ({hw?.nvHeapMb ?? 512} MiB)
                </button>
                <button
                  onClick={async () => {
                    const freed = await invoke<number>('clean_pipeline_cache');
                    showToast(`Cleaned pipeline cache (${freed} MB freed)`);
                    await refreshAll(settings);
                  }}
                  className="px-3 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-300 flex items-center gap-1.5"
                >
                  <Trash2 className="w-3.5 h-3.5" /> Clean Pipelines ({preflight?.pipelineCacheMb ?? 0} MB)
                </button>
                <button
                  onClick={() => handleRunTool('Zip Logs', ['zip-logs'])}
                  disabled={!!busyTool}
                  className="px-3 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-300"
                >
                  Zip Logs
                </button>
              </div>
            </div>
          </div>
        )}

        {/* TAB: TELEMETRY */}
        {activeTab === 'TELEMETRY' && (
          <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-3">
            <div className="flex items-center justify-between">
              <div className="flex items-center gap-1.5">
                {(['ALL', 'INFO', 'WARN', 'ERROR'] as const).map((lvl) => (
                  <button
                    key={lvl}
                    onClick={() => setLogFilter(lvl)}
                    className={`px-2.5 py-1 rounded text-xs font-mono ${
                      logFilter === lvl ? 'bg-white/[0.12] text-white' : 'text-zinc-500 hover:text-zinc-300'
                    }`}
                  >
                    {lvl}
                  </button>
                ))}
              </div>
              <div className="flex items-center gap-2 text-xs">
                <button
                  onClick={handleCopyBenchmarkReport}
                  className="px-3 py-1.5 rounded-md bg-white/[0.06] hover:bg-white/[0.11] text-zinc-200 flex items-center gap-1.5"
                >
                  <Copy className="w-3.5 h-3.5" /> Copy Benchmark
                </button>
                <button
                  onClick={() => setLogs([])}
                  className="px-2.5 py-1.5 rounded-md text-zinc-400 hover:text-zinc-200"
                >
                  Clear
                </button>
              </div>
            </div>

            <div className="h-[460px] overflow-y-auto rounded-lg bg-[#08080a] border border-white/[0.05] p-3 font-mono text-[11px] space-y-1">
              {filteredLogs.map((l, idx) => (
                <div key={idx} className="flex gap-2 leading-relaxed">
                  <span className="text-zinc-600 shrink-0">{l.ts}</span>
                  <span
                    className={`shrink-0 w-11 ${
                      l.lvl === 'ERROR'
                        ? 'text-red-400'
                        : l.lvl === 'WARN'
                        ? 'text-amber-400'
                        : 'text-zinc-500'
                    }`}
                  >
                    {l.lvl}
                  </span>
                  <span className="text-zinc-300 break-all">{l.msg}</span>
                </div>
              ))}
              <div ref={logEndRef} />
            </div>
          </div>
        )}

        {/* TAB: PORTWATCH */}
        {activeTab === 'PORTWATCH' && (
          <div className="space-y-4 text-xs">
            {/* Enable PortWatch Mode */}
            <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 flex items-center justify-between gap-4">
              <div>
                <h2 className="text-sm font-medium">PortWatch Mode</h2>
                <p className="text-zinc-400 mt-0.5">
                  Locks launch to 1440p → 4K (3840×2160 output, Quality upscaler, Frame Gen OFF, no RSR/NIS).
                </p>
              </div>
              <label className="flex items-center gap-2 cursor-pointer">
                <input
                  type="checkbox"
                  checked={portwatchEnabled}
                  onChange={(e) => {
                    setPortwatchEnabled(e.target.checked);
                    showToast(e.target.checked ? 'PortWatch 4K rules locked for launch' : 'PortWatch mode disabled');
                  }}
                  className="accent-rose-500 w-4 h-4"
                />
                <span className="font-medium">{portwatchEnabled ? 'Enabled' : 'Disabled'}</span>
              </label>
            </div>

            <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
              {/* Display & DSR/VSR Check */}
              <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-medium flex items-center gap-2">
                    <Monitor className="w-4 h-4 text-zinc-400" /> Windows 4K Display (DSR / VSR)
                  </h3>
                  <button
                    onClick={async () => setPwStatus(await invoke<DisplayStatus>('get_portwatch_status'))}
                    className="text-zinc-400 hover:text-zinc-200"
                  >
                    Recheck
                  </button>
                </div>

                {pwStatus && (
                  <div className="space-y-2.5">
                    <div className="flex justify-between">
                      <span className="text-zinc-400">Current Windows Desktop</span>
                      <span className={`font-mono ${pwStatus.is4kActive ? 'text-emerald-400' : 'text-zinc-200'}`}>
                        {pwStatus.currentWidth}×{pwStatus.currentHeight}
                      </span>
                    </div>
                    <div className="flex justify-between">
                      <span className="text-zinc-400">3840×2160 Mode Available</span>
                      <span className={pwStatus.supports4k ? 'text-emerald-400' : 'text-amber-400'}>
                        {pwStatus.supports4k ? 'Yes' : 'Enable DSR / VSR first'}
                      </span>
                    </div>

                    <div className="flex flex-wrap gap-2 pt-1">
                      <button
                        onClick={handleSwitch4k}
                        disabled={!pwStatus.supports4k || pwStatus.is4kActive}
                        className="px-3 py-1.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white font-medium disabled:opacity-40"
                      >
                        Switch Windows to 3840×2160
                      </button>
                      {(pwStatus.is4kActive || origRes) && (
                        <button
                          onClick={handleRestoreRes}
                          className="px-3 py-1.5 rounded-md bg-white/[0.07] hover:bg-white/[0.12] text-zinc-200"
                        >
                          Restore {origRes ? `${origRes.w}×${origRes.h}` : '1920×1080'}
                        </button>
                      )}
                    </div>
                  </div>
                )}

                <div className="pt-3 border-t border-white/[0.06] space-y-1.5 text-[11px] text-zinc-400 leading-relaxed">
                  <p>
                    <span className="text-zinc-200 font-medium">NVIDIA:</span> NVIDIA App → Graphics → Global → DSR Factors
                    (tick <span className="font-mono text-zinc-300">2.25x DL</span> on 1440p or{' '}
                    <span className="font-mono text-zinc-300">4.00x</span> on 1080p).
                  </p>
                  <p>
                    <span className="text-zinc-200 font-medium">AMD:</span> AMD Software → Gaming → Display → Virtual Super Resolution.
                  </p>
                  <p>
                    <span className="text-zinc-200 font-medium">Intel Arc:</span> Requires a native 4K display on Windows.
                  </p>
                </div>
              </div>

              {/* 120s Per-Frame Frame-Time Log Recorder */}
              <div className="rounded-xl border border-white/[0.07] bg-[#111115] p-5 space-y-4">
                <div className="flex items-center justify-between">
                  <h3 className="text-sm font-medium flex items-center gap-2">
                    <Timer className="w-4 h-4 text-zinc-400" /> Frame-Time Log Recorder
                  </h3>
                  <span className={pwStatus?.presentmonInstalled ? 'text-emerald-400' : 'text-zinc-500'}>
                    {pwStatus?.presentmonInstalled ? 'PresentMon Ready' : 'Not installed'}
                  </span>
                </div>

                <p className="text-zinc-400 leading-relaxed">
                  Records per-frame timestamps from <span className="font-mono text-zinc-300">DarlingLucia.exe</span>{' '}
                  via PresentMon (default 120s, min 60s). Press <span className="font-mono text-zinc-200 px-1.5 py-0.5 rounded bg-white/[0.08]">F11</span>{' '}
                  anytime in-game to start or stop. Rejects MSI Afterburner <span className="font-mono">Benchmark.txt</span>.
                </p>

                <div className="flex items-center gap-3">
                  <label className="flex items-center gap-2 text-zinc-400">
                    Duration
                    <select
                      value={captureSecs}
                      onChange={(e) => setCaptureSecs(Number(e.target.value))}
                      disabled={capturing}
                      className="rounded-md bg-[#0a0a0c] border border-white/10 px-2.5 py-1 text-zinc-100"
                    >
                      <option value={60}>60s</option>
                      <option value={120}>120s (Default)</option>
                      <option value={180}>180s</option>
                    </select>
                  </label>

                  {!pwStatus?.presentmonInstalled ? (
                    <button
                      onClick={handleInstallPresentMon}
                      disabled={!!busyTool}
                      className="px-3.5 py-1.5 rounded-md bg-white/[0.08] hover:bg-white/[0.14] text-zinc-100 font-medium"
                    >
                      {busyTool === 'PresentMon' ? 'Downloading...' : 'Install PresentMon'}
                    </button>
                  ) : (
                    <button
                      onClick={handleStartCapture}
                      className={`px-3.5 py-1.5 rounded-md font-medium ${
                        capturing
                          ? 'bg-red-600 hover:bg-red-500 text-white'
                          : 'bg-rose-600 hover:bg-rose-500 text-white'
                      }`}
                    >
                      {capturing ? `Stop (${fmtClock(captureRemaining)})` : `Record ${captureSecs}s`}
                    </button>
                  )}
                </div>

                {capturing && (
                  <div className="space-y-1.5 pt-1">
                    <div className="flex justify-between font-mono text-[11px] text-zinc-300">
                      <span>Recording DarlingLucia.exe...</span>
                      <span>
                        {fmtClock(captureSecs - captureRemaining)} / {fmtClock(captureSecs)}
                      </span>
                    </div>
                    <div className="w-full h-1.5 rounded-full bg-white/10 overflow-hidden">
                      <div
                        className="h-full bg-rose-500 transition-all duration-1000"
                        style={{ width: `${((captureSecs - captureRemaining) / captureSecs) * 100}%` }}
                      />
                    </div>
                  </div>
                )}

                <div className="flex flex-wrap gap-2 pt-2 border-t border-white/[0.06]">
                  <button
                    onClick={handleValidateLogFile}
                    className="px-3 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-200 flex items-center gap-1.5"
                  >
                    <FileCheck2 className="w-3.5 h-3.5" /> Validate Log (.csv / .json)
                  </button>
                  {pwStatus && (
                    <button
                      onClick={() => invoke('open_folder', { path: pwStatus.capturesDir })}
                      className="px-3 py-1.5 rounded-md bg-white/[0.05] hover:bg-white/[0.09] text-zinc-300 flex items-center gap-1.5"
                    >
                      <FolderOpen className="w-3.5 h-3.5" /> Open Captures
                    </button>
                  )}
                </div>

                {validation && (
                  <div
                    className={`rounded-lg border px-3 py-2 text-[11px] ${
                      validation.valid
                        ? 'border-emerald-500/30 bg-emerald-950/20 text-emerald-300'
                        : 'border-red-500/30 bg-red-950/20 text-red-300'
                    }`}
                  >
                    <p className="font-mono">{validation.fileName}</p>
                    <p>{validation.message}</p>
                  </div>
                )}
              </div>
            </div>
          </div>
        )}
      </main>

      {/* UAC Modal (NVIDIA Shader Heap) */}
      {uacModalOpen && (
        <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
          <div className="max-w-md w-full rounded-xl border border-white/10 bg-[#131318] p-5 space-y-4 shadow-2xl text-xs">
            <h3 className="text-sm font-semibold">Raise NVIDIA Shader Heap</h3>
            <p className="text-zinc-400 leading-relaxed">
              Runs <span className="font-mono text-zinc-200">DarlingLucia.exe nv-profile --mb {pendingHeapMb}</span> with
              one-time Administrator permission to fix 0x887A0005 crashes.
            </p>
            <div className="flex gap-2">
              {[1024, 2048].map((mb) => (
                <button
                  key={mb}
                  onClick={() => setPendingHeapMb(mb)}
                  className={`px-3 py-1.5 rounded-md border font-mono ${
                    pendingHeapMb === mb
                      ? 'bg-white/10 border-white/25 text-white'
                      : 'border-white/[0.07] text-zinc-400'
                  }`}
                >
                  {mb} MiB
                </button>
              ))}
            </div>
            <div className="flex justify-end gap-2 pt-2">
              {pendingPlayAfterUac && (
                <button
                  onClick={async () => {
                    setUacModalOpen(false);
                    setPendingPlayAfterUac(false);
                    if (settings) {
                      await persistSettings({ ...settings, skipNvHeapPrompt: true });
                      await doLaunch(false);
                    }
                  }}
                  className="px-3 py-1.5 text-zinc-400 hover:text-zinc-200"
                >
                  Skip
                </button>
              )}
              <button
                onClick={() => {
                  setUacModalOpen(false);
                  setPendingPlayAfterUac(false);
                }}
                className="px-3 py-1.5 rounded-md bg-white/[0.06] hover:bg-white/[0.1]"
              >
                Cancel
              </button>
              <button
                onClick={handleConfirmUacHeap}
                className="px-3.5 py-1.5 rounded-md bg-rose-600 hover:bg-rose-500 text-white font-medium"
              >
                Approve & Apply
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Uninstall SDK Confirmation Modal */}
      {uninstallModal && (
        <div className="fixed inset-0 z-50 bg-black/70 flex items-center justify-center p-4">
          <div className="max-w-sm w-full rounded-xl border border-white/10 bg-[#131318] p-5 space-y-4 shadow-2xl text-xs">
            <h3 className="text-sm font-semibold">Uninstall {uninstallModal.label}?</h3>
            <p className="text-zinc-400">
              This removes the downloaded SDK files from disk. You can reinstall it anytime from Setup.
            </p>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setUninstallModal(null)}
                className="px-3 py-1.5 rounded-md bg-white/[0.06] hover:bg-white/[0.1]"
              >
                Cancel
              </button>
              <button
                onClick={handleConfirmUninstallSdk}
                className="px-3.5 py-1.5 rounded-md bg-red-600 hover:bg-red-500 text-white font-medium"
              >
                Uninstall
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
