import pkg from '../../package.json'
import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { open as openDialog } from '@tauri-apps/plugin-dialog'
import {
  F10_SCHEMA,
  applyQuickDockToF10,
  buildDefaultF10Values,
  resolveAutoTier,
} from '@/data/f10Schema'
import type {
  AppPaths,
  ControlsConfig,
  DlssPresetLetter,
  DownloadProgress,
  F10ItemSchema,
  F10Values,
  FgBackendId,
  FpsCapQuickId,
  GithubReleaseItem,
  HardwareInfo,
  InstalledBuild,
  LauncherSettings,
  LogEntry,
  LogLevel,
  ModEntry,
  PortWatchStatus,
  PortWatchValidationReport,
  PreflightReport,
  ReadinessCheckItem,
  SaveBackup,
  ResolutionQuickId,
  SdkId,
  SdkStatus,
  Sha256State,
  SpecPresetId,
  StorageStats,
  TelemetryPoint,
  TelemetryRunDetail,
  TelemetryRunSummary,
  ThemePresetId,
  UpscalerQuickId,
} from '@/types/launcher'

export const LAUNCHER_APP_VERSION = pkg.version
export const FLUXER_INVITE_URL = 'https://fluxer.gg/i0J9ggEM'

const LS_UI_PREFS_KEY = 'dl_launcher_ui_prefs_v2412'

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

// ============================================================================
// Backend Rust Struct Types (matching src-tauri/src/*.rs)
// ============================================================================
interface BackendHostHardware {
  gpu: string
  vendor: string
  vramGb: number
  usableVramGb: number
  ramGb: number
  commitHeadroomGb: number
  cpu: string
  logicalCores: number
  os: string
  dx12_2: boolean
  storageFreeGb: number
  nvHeapMb: number | null
  nvHeapUnset: boolean
  pageFileSmall: boolean
  cppRuntime: boolean
}

interface BackendGraphicsConfig {
  resolution: string
  windowMode: string
  upscaler: string
  dlssPreset: string
  frameCap: string
  controlMode: string
  consoleProfile: string
  streamBudgetMb: number
  lodScale: string
  textureDetail: string
  recordingWorkers: string
  reverb: string
  rayTracing: boolean
  fgEnabled: boolean
  fgMode: string
  fgBackend: string
  skipIntro: boolean
  dynamicRes: boolean
  hdrOutput: boolean
  nvapiCvv?: boolean
  dlssRayReconstruction?: boolean
}

interface BackendAppearanceConfig {
  backdropMode: string
  customMediaPath: string
  blurPx: number
  dimPercent: number
  pauseOnMinimize: boolean
  theme?: string
}

interface BackendLauncherSettings {
  revision: number
  runtimeExe: string
  gameDir: string
  dataDir?: string
  savesDir?: string
  cacheDir?: string
  logsDir?: string
  allowNativeMods: boolean
  skipNvHeapPrompt: boolean
  specProfile: string
  presetRevision?: number
  lastKnownGood: string
  lastRun?: unknown | null
  graphics: BackendGraphicsConfig
  appearance: BackendAppearanceConfig
  f10Overrides: Record<string, string>
  developerMode?: boolean
  envOverrides?: Record<string, string>
  envRemoved?: string[]
}

interface BackendAppPaths {
  dataRoot: string
  installDir: string
  bundledRuntime: string
  savesDir?: string
  logsDir: string
  cacheDir: string
  modsDir: string
  backupsDir: string
}

interface BackendPreflightReport {
  runtimeExists: boolean
  runtimeVersion: string | null
  gameValid: boolean
  gameExeFound: string | null
  defenderLocked: boolean
  d3d12Installed: boolean
  dlssInstalled: boolean
  dlssRrInstalled?: boolean
  fsrInstalled: boolean
  xessInstalled?: boolean
  latewarpInstalled?: boolean
  mfgInstalled: boolean
  sdl3Installed: boolean
  binDir?: string
  dlssPath?: string | null
  fsrPath?: string | null
  xessPath?: string | null
  latewarpPath?: string | null
  mfgPath?: string | null
  sdl3Path?: string | null
  pipelineCacheMb: number | null
  dstorageCacheMb: number | null
  savesDir: string
  logsDir: string
  mods: Array<{ file: string; sizeKb: number; enabled: boolean }>
  issues: string[]
}

interface BackendReleaseInfo {
  tag: string
  name: string
  publishedAt: string
  prerelease: boolean
  body: string
  htmlUrl: string
  installerUrl: string | null
  exeUrl: string | null
}

interface BackendInstalledBuild {
  tag: string
  exePath: string
}

interface BackendF10MenuConfig {
  language: string
  upscalerSharpening: string
  exposure: string
  fovThirdOnFoot: string
  fovThirdVehicle: string
  fovFirstOnFoot: string
  fovFirstVehicle: string
  drawScale: string
  crowdDensity: string
  trafficDensity: string
  weatherFix: boolean
  reflexSleep: boolean
  fgBackend: string
  fsrVersion: string
  fsrFgVersion: string
  perfOverlay: boolean
  perfOverlayCompact: boolean
  advisor: boolean
  stretch: boolean
  controls: string
  prompts: string
  dsTriggers: string
  dsTriggerStrength: string
  dsLightbar: string
  dsHaptics: string
  hapticsGain: string
  sensitivity: string
  invertY: boolean
  wheelInvert: boolean
  scrollScopeZoom: boolean
  keyboardLayout: string
  vehicleAutoCenter: string
  mouseCamera: string
  keyboardDriving: boolean
  menuControls: boolean
  weaponWheelMouse: boolean
  wheelScrollReverse: boolean
  wheelSlotKeys: boolean
  wheelSlotCycle: boolean
  lmbMelee: boolean
  aimToggle: boolean
  sprintToggle: boolean
  walkScale: string
  adsSensitivity: string
  flightMouse: boolean
  stickDragRange: string
  mapMouse: boolean
  mapWheelInvert: boolean
  mapDragInvert: boolean
  mapDragSens: string
  invertYFlight: string
  invertYDrag: string
  vehicleAutoCenterDelay: string
}

interface BackendStorageStats {
  totalBytes: number
  buckets: Array<{
    id: string
    label: string
    bytes: number
    path: string
    cleanable: boolean
  }>
}

interface BackendTelemetryRunSummary {
  id: string
  fileName: string
  path: string
  modifiedEpochS: number
  sizeBytes: number
  durationSecs: number
  avgFps: number
  onePercentLow: number
  peakVramMb: number
  avgCpuPct: number | null
  avgGpuPct: number | null
  hasHwSamples?: boolean
}

interface BackendTelemetryRunDetail {
  summary: BackendTelemetryRunSummary
  samples: Array<{
    tSec: number
    fps: number
    cpuPct: number | null
    gpuPct: number | null
    vramMb: number
  }>
}

interface BackendDisplayStatus {
  currentWidth: number
  currentHeight: number
  supports4k: boolean
  is4kActive: boolean
  presentmonInstalled: boolean
  capturesDir: string
}

interface BackendCaptureValidation {
  valid: boolean
  fileName: string
  frames: number
  durationSecs: number
  message: string
}

interface BackendDownloadProgress {
  tag: string
  downloadedBytes: number
  totalBytes: number
  downloadedMb: number
  totalMb: number
  speedMbps: number
  percent: number
}

interface UiPrefsCache {
  theme: ThemePresetId
  backdropPlaying: boolean
  sidebarPinned: boolean
  destroyWebviewOnLaunch: boolean
  dynamicWeatherFix: boolean
  nvidiaReflexSleep: boolean
  activeBuildVersion: string
}

export const DEFAULT_PATHS: AppPaths = {
  titleFolder: '',
  runtimeExe: '',
  dataFolder: '',
  savesFolder: '',
  cacheFolder: '',
  logsFolder: '',
}

export const DEFAULT_SETTINGS: LauncherSettings = {
  activeBuildVersion: `v${LAUNCHER_APP_VERSION}`,
  githubOwner: 'Praisser',
  githubRepo: 'DarlingLucia',
  paths: DEFAULT_PATHS,

  specPreset: 'balanced',
  presetRevision: 0,
  resolution: '1080p',
  upscaler: 'dlss-balanced',
  consoleProfile: 'series-s',
  displayMode: 'borderless',
  fpsCap: 60,
  rayTracing: false,
  skipIntro: true,

  theme: 'pitch-black',
  backdropPreset: 'vice-twilight',
  backdropPlaying: true,
  customBackdropUrl: null,
  customBackdropType: null,
  customBackdropName: null,
  backdropBlur: 14,
  backdropDim: 72,
  pauseMediaInGame: true,
  sidebarPinned: true,
  destroyWebviewOnLaunch: false,

  dynamicWeatherFix: false,
  nvidiaReflexSleep: false,
  nvapiCpuVisibleVram: false,
  dlssPreset: 'K',
  dlssRayReconstruction: false,
  fgBackend: 'auto',

  developerMode: false,
  envOverrides: {},
  envRemoved: [],
}

export const DEFAULT_CONTROLS: ControlsConfig = {
  inputPriority: 'Auto',
  mouseSensitivity: 1.0,
  adsSensitivity: 1.0,
  walkScale: 0.4,
  keyboardLayout: 'Auto',
  mouseCameraMode: 'Direct (1:1)',
  scrollWheelScopeZoom: true,
  invertMouseY: false,
  invertMouseWheel: false,
  aimToggle: false,
  sprintToggle: false,
  lmbMelee: false,

  keyboardDriving: false,
  vehicleAutoCenter: 'Auto (1.5s hold)',
  vehicleAutoCenterDelay: 1.5,
  flightMouse: false,
  invertYFlight: 'Auto',
  invertYDrag: 'Auto',
  stickDragRange: 400,
  mapMouse: true,
  mapWheelInvert: false,
  mapDragInvert: false,
  mapDragSens: 2.5,

  menuControls: true,
  weaponWheelMouse: true,
  wheelScrollReverse: false,
  wheelSlotKeys: true,
  wheelSlotCycle: true,

  buttonPrompts: 'Auto',
  adaptiveTriggers: 'Auto',
  triggerStrength: 'Strong',
  lightbarMode: 'Dynamic',
  dualsenseHaptics: 'Auto',
  hapticsGainDb: 8,
  performanceOverlayF3: false,
  performanceOverlayCompact: false,
  startupAdvisor: true,
  stretchToFill: false,
}

// ============================================================================
// Runtime Bridge Cache
// ============================================================================
let cachedBackendSettings: BackendLauncherSettings | null = null
let cachedBackendPaths: BackendAppPaths | null = null
let cachedHardware: HardwareInfo | null = null
let cachedF10Menu: BackendF10MenuConfig | null = null
let cachedBuilds: BackendInstalledBuild[] = []
let cachedReleases: BackendReleaseInfo[] = []
const cachedRunPaths = new Map<string, string>()
const cachedRunSummaries = new Map<string, TelemetryRunSummary>()
let cachedSha256State: Sha256State = 'idle'
let cachedSha256Hash = ''
let cachedOriginalRes = ''
let pmRecording = false
let pmElapsed = 0
let pmTarget: 60 | 120 | 180 = 120
let pmTimer: ReturnType<typeof setInterval> | null = null

type LogCb = (e: LogEntry) => void
type TrayCb = (destroyed: boolean) => void
const logSubs = new Set<LogCb>()
const traySubs = new Set<TrayCb>()

let logSeq = 0
function nowStamp(): string {
  const d = new Date()
  const p = (n: number, l = 2) => String(n).padStart(l, '0')
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}.${p(
    d.getMilliseconds(),
    3,
  )}`
}

const logBuffer: LogEntry[] = [
  {
    id: ++logSeq,
    timestamp: nowStamp(),
    level: 'INFO',
    scope: 'BOOT',
    message: `DarlingLucia Launcher v${LAUNCHER_APP_VERSION} initialized`,
  },
]

export function emitLog(level: LogLevel, scope: string, message: string): LogEntry {
  const entry: LogEntry = {
    id: ++logSeq,
    timestamp: nowStamp(),
    level,
    scope,
    message,
  }
  logBuffer.push(entry)
  if (logBuffer.length > 600) logBuffer.shift()
  logSubs.forEach((cb) => cb(entry))
  return entry
}

export function getBufferedLogs(): LogEntry[] {
  return [...logBuffer]
}

export function clearBufferedLogs(): void {
  logBuffer.length = 0
}

function loadUiPrefs(): Partial<UiPrefsCache> {
  try {
    const raw = localStorage.getItem(LS_UI_PREFS_KEY)
    return raw ? (JSON.parse(raw) as Partial<UiPrefsCache>) : {}
  } catch {
    return {}
  }
}

function saveUiPrefs(patch: Partial<UiPrefsCache>): void {
  try {
    const prev = loadUiPrefs()
    localStorage.setItem(LS_UI_PREFS_KEY, JSON.stringify({ ...prev, ...patch }))
  } catch {
    // ignore
  }
}

// ============================================================================
// Mapping Helpers (Backend <-> Figma UI)
// ============================================================================
function backendToUiUpscaler(u: string): UpscalerQuickId {
  switch (u.toLowerCase()) {
    case 'performance':
    case 'dlss-perf':
      return 'dlss-perf'
    case 'balanced':
    case 'dlss-balanced':
      return 'dlss-balanced'
    case 'quality':
    case 'dlss-quality':
      return 'dlss-quality'
    case 'dlaa':
      return 'dlaa'
    case 'fsr-performance':
    case 'fsr3-perf':
      return 'fsr3-perf'
    case 'fsr-balanced':
    case 'fsr3-balanced':
      return 'fsr3-balanced'
    case 'fsr-quality':
    case 'fsr3-quality':
      return 'fsr3-quality'
    case 'none':
    case 'off':
      return 'off'
    default:
      return 'dlss-balanced'
  }
}

function uiToBackendUpscaler(u: UpscalerQuickId): string {
  switch (u) {
    case 'dlss-perf':
      return 'performance'
    case 'dlss-balanced':
      return 'balanced'
    case 'dlss-quality':
      return 'quality'
    case 'dlaa':
      return 'dlaa'
    case 'fsr3-perf':
      return 'fsr-performance'
    case 'fsr3-balanced':
      return 'fsr-balanced'
    case 'fsr3-quality':
      return 'fsr-quality'
    case 'off':
      return 'off'
  }
}

function backendToUiResolution(r: string): ResolutionQuickId {
  const s = r.toLowerCase()
  if (s === '720p' || s === '1280x720') return '720p'
  if (s === '936p' || s === '1664x936') return '936p'
  if (s === '1440p' || s === '2560x1440') return '1440p'
  if (s === '3440x1440') return '3440x1440'
  if (s === '4k' || s === '2160p' || s === '3840x2160') return '4k'
  return '1080p'
}

function backendToUiFpsCap(cap: string): FpsCapQuickId {
  const n = Number(cap)
  if (n === 0 || n === 30 || n === 40 || n === 60 || n === 90 || n === 120 || n === 144 || n === 1000) {
    return n
  }
  return cap === 'uncapped' ? 1000 : 0
}

function backendToUiSpecPreset(p: string): SpecPresetId {
  switch (p.toLowerCase()) {
    case 'auto':
      return 'auto'
    case 'low':
    case 'low-spec':
      return 'low-spec'
    case 'balanced':
      return 'balanced'
    case 'high':
    case 'high-1440p':
      return 'high-1440p'
    case 'testing':
      return 'testing'
    default:
      return 'custom'
  }
}

function uiToBackendSpecPreset(p: SpecPresetId): string {
  switch (p) {
    case 'low-spec':
      return 'low'
    case 'high-1440p':
      return 'high'
    default:
      return p
  }
}

function backendToUiTheme(t?: string): ThemePresetId {
  if (t === 'twilight-plum' || t === 'twilight') return 'twilight-plum'
  if (t === 'coastal-teal' || t === 'coastal') return 'coastal-teal'
  return 'pitch-black'
}

function mapBackendHardware(hw: BackendHostHardware): HardwareInfo {
  const v = hw.vendor.toLowerCase()
  const gpuVendor: 'nvidia' | 'amd' | 'intel' = v.includes('nvidia')
    ? 'nvidia'
    : v.includes('amd') || v.includes('ati')
      ? 'amd'
      : 'intel'
  const rawHeap = hw.nvHeapMb ?? 512
  const nvShaderHeapMib: 512 | 1024 | 2048 =
    rawHeap >= 2048 ? 2048 : rawHeap >= 1024 ? 1024 : 512
  const recommendedTier = (
    { 'low-spec': 'Low Spec', balanced: 'Balanced', 'high-1440p': 'High 1440p' } as const
  )[
    resolveAutoTier({
      vramTotalGb: hw.vramGb,
      systemRamGb: hw.ramGb,
      gpuVendor,
      cpuThreads: hw.logicalCores || 8,
    })
  ]
  return {
    gpuName: hw.gpu || 'Unknown GPU',
    gpuVendor,
    vramTotalGb: Math.round(hw.vramGb * 10) / 10,
    cpuName: hw.cpu || 'Unknown CPU',
    cpuCores: Math.max(1, Math.floor((hw.logicalCores || 8) / 2)),
    cpuThreads: hw.logicalCores || 8,
    systemRamGb: Math.round(hw.ramGb),
    commitFreeGb: Math.round(hw.commitHeadroomGb * 10) / 10,
    osVersion: hw.os || 'Windows',
    dx12Ultimate: hw.dx12_2,
    freeDiskGb: Math.round(hw.storageFreeGb * 10) / 10,
    nvShaderHeapMib,
    dlssdDllPresent: true,
    pageFileSmall: hw.pageFileSmall,
    cppRuntime: hw.cppRuntime,
    recommendedTier,
  }
}

function mapBackendSettingsToUi(
  s: BackendLauncherSettings,
  paths: BackendAppPaths | null,
): LauncherSettings {
  const uiPrefs = loadUiPrefs()
  const ap = s.appearance ?? {
    backdropMode: 'preset:twilight',
    customMediaPath: '',
    blurPx: 14,
    dimPercent: 72,
    pauseOnMinimize: true,
    theme: 'pitch-black',
  }
  const g = s.graphics
  const backdropPreset =
    ap.backdropMode === 'preset:coastal'
      ? 'coastal-night'
      : ap.backdropMode === 'preset:matte'
        ? 'studio-matte'
        : ap.backdropMode === 'image' || ap.backdropMode === 'video'
          ? 'custom'
          : 'vice-twilight'

  const customUrl =
    ap.customMediaPath && isTauriRuntime()
      ? convertFileSrc(ap.customMediaPath)
      : ap.customMediaPath || null

  const runtimeLower = (s.runtimeExe || '').toLowerCase()
  const bundledLower = (paths?.bundledRuntime || '').toLowerCase()
  const isBundled = !runtimeLower || (bundledLower && runtimeLower === bundledLower)
  const matchedBuild = cachedBuilds.find(
    (b) => b.exePath.toLowerCase() === runtimeLower,
  )
  const activeVer = isBundled
    ? `v${LAUNCHER_APP_VERSION}`
    : matchedBuild?.tag || `v${LAUNCHER_APP_VERSION}`

  return {
    activeBuildVersion: activeVer,
    githubOwner: 'Praisser',
    githubRepo: 'DarlingLucia',
    paths: {
      titleFolder: s.gameDir || '',
      runtimeExe: s.runtimeExe || paths?.bundledRuntime || '',
      dataFolder: s.dataDir || paths?.dataRoot || '',
      savesFolder: s.savesDir || paths?.savesDir || '',
      cacheFolder: s.cacheDir || paths?.cacheDir || '',
      logsFolder: s.logsDir || paths?.logsDir || '',
    },
    specPreset: backendToUiSpecPreset(s.specProfile || 'balanced'),
    presetRevision: s.presetRevision ?? 0,
    resolution: backendToUiResolution(g.resolution || '1080p'),
    upscaler: backendToUiUpscaler(g.upscaler || 'balanced'),
    consoleProfile: g.consoleProfile === 'series-x' ? 'series-x' : 'series-s',
    displayMode:
      g.windowMode === 'windowed' || g.windowMode === 'fullscreen'
        ? g.windowMode
        : 'borderless',
    fpsCap: backendToUiFpsCap(g.frameCap || '60'),
    rayTracing: !!g.rayTracing,
    skipIntro: !!g.skipIntro,

    theme: uiPrefs.theme ?? backendToUiTheme(ap.theme),
    backdropPreset,
    backdropPlaying: uiPrefs.backdropPlaying ?? true,
    customBackdropUrl: customUrl,
    customBackdropType:
      ap.backdropMode === 'video' ? 'video' : ap.backdropMode === 'image' ? 'image' : null,
    customBackdropName: ap.customMediaPath
      ? ap.customMediaPath.split(/[\\/]/).pop() ?? null
      : null,
    backdropBlur: ap.blurPx ?? 14,
    backdropDim: ap.dimPercent ?? 72,
    pauseMediaInGame: ap.pauseOnMinimize ?? true,
    sidebarPinned: uiPrefs.sidebarPinned ?? true,
    destroyWebviewOnLaunch: uiPrefs.destroyWebviewOnLaunch ?? false,

    dynamicWeatherFix: uiPrefs.dynamicWeatherFix ?? false,
    nvidiaReflexSleep: uiPrefs.nvidiaReflexSleep ?? false,
    nvapiCpuVisibleVram: !!g.nvapiCvv,
    dlssPreset: (['K', 'J', 'E', 'D', 'C', 'A'].includes(g.dlssPreset)
      ? g.dlssPreset
      : 'K') as DlssPresetLetter,
    dlssRayReconstruction: !!g.dlssRayReconstruction,
    fgBackend: (['auto', 'dlss', 'fsr', 'mvfg', 'ditto', 'xess'].includes(g.fgBackend)
      ? g.fgBackend
      : 'auto') as FgBackendId,
    developerMode: !!s.developerMode,
    envOverrides: s.envOverrides ?? {},
    envRemoved: s.envRemoved ?? [],
  }
}

function mergeUiSettingsIntoBackend(
  ui: LauncherSettings,
  base: BackendLauncherSettings,
): BackendLauncherSettings {
  const backdropMode =
    ui.backdropPreset === 'coastal-night'
      ? 'preset:coastal'
      : ui.backdropPreset === 'studio-matte'
        ? 'preset:matte'
        : ui.backdropPreset === 'custom'
          ? ui.customBackdropType === 'video'
            ? 'video'
            : 'image'
          : 'preset:twilight'

  return {
    ...base,
    developerMode: ui.developerMode,
    envOverrides: ui.envOverrides,
    envRemoved: ui.envRemoved,
    runtimeExe: ui.paths.runtimeExe || base.runtimeExe,
    gameDir: ui.paths.titleFolder || base.gameDir,
    dataDir: ui.paths.dataFolder || base.dataDir,
    savesDir: ui.paths.savesFolder || base.savesDir,
    cacheDir: ui.paths.cacheFolder || base.cacheDir,
    logsDir: ui.paths.logsFolder || base.logsDir,
    specProfile: uiToBackendSpecPreset(ui.specPreset),
    presetRevision: ui.presetRevision,
    graphics: {
      ...base.graphics,
      resolution: ui.resolution,
      windowMode: ui.displayMode,
      upscaler: uiToBackendUpscaler(ui.upscaler),
      dlssPreset: ui.dlssPreset,
      frameCap: String(ui.fpsCap),
      consoleProfile: ui.consoleProfile,
      rayTracing: ui.rayTracing,
      fgBackend: ui.fgBackend,
      skipIntro: ui.skipIntro,
      nvapiCvv: ui.nvapiCpuVisibleVram,
      dlssRayReconstruction: ui.dlssRayReconstruction,
    },
    appearance: {
      ...base.appearance,
      backdropMode,
      blurPx: ui.backdropBlur,
      dimPercent: ui.backdropDim,
      pauseOnMinimize: ui.pauseMediaInGame,
      theme: ui.theme,
    },
  }
}

// ============================================================================
// 1. Config & Hardware Commands
// ============================================================================
export async function scanHardware(): Promise<HardwareInfo> {
  if (isTauriRuntime()) {
    const raw = await invoke<BackendHostHardware>('scan_hardware', {
      runtimeExe: cachedBackendSettings?.runtimeExe ?? null,
      checkDir: cachedBackendSettings?.gameDir ?? null,
    })
    const mapped = mapBackendHardware(raw)
    cachedHardware = mapped
    return mapped
  }
  return (
    cachedHardware ?? {
      gpuName: 'NVIDIA GeForce RTX',
      gpuVendor: 'nvidia',
      vramTotalGb: 8,
      cpuName: 'CPU',
      cpuCores: 8,
      cpuThreads: 16,
      systemRamGb: 16,
      commitFreeGb: 16,
      osVersion: 'Windows 11',
      dx12Ultimate: true,
      freeDiskGb: 100,
      nvShaderHeapMib: 1024,
      dlssdDllPresent: true,
      pageFileSmall: false,
      cppRuntime: true,
      recommendedTier: 'Balanced',
    }
  )
}

// Nothing saved yet: the settings are the backend's start values, not a preset's.
export function isFirstRun(): boolean {
  const s = cachedBackendSettings
  return (
    !!s &&
    s.revision === 0 &&
    s.specProfile.toLowerCase() === 'auto' &&
    Object.keys(s.f10Overrides ?? {}).length === 0
  )
}

export async function loadSettings(): Promise<LauncherSettings> {
  if (isTauriRuntime()) {
    const [raw, paths] = await Promise.all([
      invoke<BackendLauncherSettings>('load_settings'),
      invoke<BackendAppPaths>('get_app_paths').catch(() => null),
    ])
    acknowledge(raw)
    cachedBackendPaths = paths
    return mapBackendSettingsToUi(cachedBackendSettings ?? raw, paths)
  }
  return DEFAULT_SETTINGS
}

// Keep a quick-setting edit and its F10 projection in the same write queue.
let writes = Promise.resolve()
let latestWrite = writes

function enqueueWrite(action: () => Promise<void>, selection = false): Promise<void> {
  const next = writes.then(action)
  // A rejected runtime selection leaves the prior runtime launchable.
  // A failed settings edit still needs a successful save before launch.
  if (!selection) latestWrite = next
  writes = next.catch((e) => { emitLog('WARN', 'SETTINGS', String(e)) })
  return next
}

function acknowledge(saved: BackendLauncherSettings): boolean {
  if (cachedBackendSettings && saved.revision < cachedBackendSettings.revision) return false
  cachedBackendSettings = saved
  return true
}

export function saveSettings(
  settings: LauncherSettings,
  f10?: F10Values,
  previous?: LauncherSettings,
  previousF10?: F10Values,
): Promise<void> {
  return enqueueWrite(async () => {
    if (!isTauriRuntime()) return
    const raw = cachedBackendSettings ?? await invoke<BackendLauncherSettings>('load_settings')
    // Compare the two UI snapshots on the same backend revision. Unchanged
    // fields must not undo an exit event received while this edit was queued.
    const base = previous ? mergeUiSettingsIntoBackend(previous, raw) : raw
    const merged = mergeUiSettingsIntoBackend(settings, raw)
    const values = f10 && cleanF10(f10)
    if (values && previousF10) {
      const old = cleanF10(previousF10)
      for (const key of Object.keys(values)) {
        if (values[key] === old[key]) delete values[key]
      }
    }
    const saved = await invoke<BackendLauncherSettings>(values ? 'save_f10_all' : 'save_settings', {
      base, settings: merged, ...(values ? { values } : {}),
    })
    if (acknowledge(saved)) saveUiPrefs({
      theme: settings.theme,
      backdropPlaying: settings.backdropPlaying,
      sidebarPinned: settings.sidebarPinned,
      destroyWebviewOnLaunch: settings.destroyWebviewOnLaunch,
      dynamicWeatherFix: settings.dynamicWeatherFix,
      nvidiaReflexSleep: settings.nvidiaReflexSleep,
    })
  })
}

export async function getAppPaths(): Promise<AppPaths> {
  if (isTauriRuntime()) {
    const p = await invoke<BackendAppPaths>('get_app_paths')
    cachedBackendPaths = p
    return {
      titleFolder: cachedBackendSettings?.gameDir || '',
      runtimeExe: cachedBackendSettings?.runtimeExe || p.bundledRuntime || '',
      dataFolder: p.dataRoot || '',
      savesFolder: p.savesDir || '',
      cacheFolder: p.cacheDir || '',
      logsFolder: p.logsDir || '',
    }
  }
  return DEFAULT_PATHS
}

export async function pickPathDialog(options: {
  title: string
  directory: boolean
  defaultPath?: string
  filters?: { name: string; extensions: string[] }[]
}): Promise<string | null> {
  if (!isTauriRuntime()) return null
  const picked = await openDialog({
    title: options.title,
    directory: options.directory,
    multiple: false,
    defaultPath: options.defaultPath || undefined,
    filters: options.filters,
  })
  if (typeof picked === 'string' && picked.trim()) return picked
  return null
}

export async function importBackdropFromPath(filePath: string): Promise<{
  url: string
  mediaType: 'image' | 'video'
  name: string
}> {
  const name = filePath.split(/[\\/]/).pop() || filePath
  const isVideo = /\.(mp4|webm)$/i.test(name)
  if (isTauriRuntime()) {
    const copied = await invoke<string>('import_backdrop', { path: filePath })
    if (cachedBackendSettings) {
      cachedBackendSettings.appearance.customMediaPath = copied
    }
    emitLog('INFO', 'MEDIA', `Imported backdrop "${name}"`)
    return {
      url: convertFileSrc(copied),
      mediaType: isVideo ? 'video' : 'image',
      name,
    }
  }
  return {
    url: filePath,
    mediaType: isVideo ? 'video' : 'image',
    name,
  }
}

export async function importBackdrop(file: File): Promise<{
  url: string
  mediaType: 'image' | 'video'
  name: string
}> {
  const isVideo =
    file.type.startsWith('video/') || /\.(mp4|webm)$/i.test(file.name)
  const filePath = (file as File & { path?: string }).path
  if (isTauriRuntime() && filePath) {
    return importBackdropFromPath(filePath)
  }
  const objectUrl = URL.createObjectURL(file)
  emitLog('INFO', 'MEDIA', `Loaded backdrop "${file.name}"`)
  return {
    url: objectUrl,
    mediaType: isVideo ? 'video' : 'image',
    name: file.name,
  }
}

export async function applyNvShaderHeap(
  targetMib: 1024 | 2048,
  onStepLog?: (line: string) => void,
): Promise<HardwareInfo> {
  if (isTauriRuntime()) {
    onStepLog?.(`> Elevating DarlingLucia.exe nv-profile --mb ${targetMib} (UAC)...`)
    const runtimeExe =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
    const out = await invoke<string>('apply_nv_shader_heap', {
      runtimeExe,
      heapMb: targetMib,
    })
    onStepLog?.(`> ${out}`)
    emitLog('INFO', 'NVAPI', out)
    return scanHardware()
  }
  return scanHardware()
}

// ============================================================================
// 2. F10 & Controls Sync Commands
// ============================================================================
export async function getF10Schema(): Promise<F10ItemSchema[]> {
  return F10_SCHEMA
}

function projectF10(values: F10Values, settings?: LauncherSettings): F10Values {
  const base = buildDefaultF10Values()
  const merged = { ...(settings ? applyQuickDockToF10(base, settings) : base), ...values }
  if (settings) merged.display_mode = settings.displayMode
  if (merged.upscaler === 'fsr') merged.upscaler = 'fsr3'
  if (merged.upscaler_mode === 'native') merged.upscaler_mode = 'dlaa'
  return merged
}

export async function loadF10All(settings?: LauncherSettings): Promise<F10Values> {
  const base = buildDefaultF10Values()
  if (isTauriRuntime()) {
    try {
      const vals = await invoke<Record<string, string>>('load_f10_all')
      return projectF10(vals, settings)
    } catch {
      return settings ? applyQuickDockToF10(base, settings) : base
    }
  }
  return settings ? applyQuickDockToF10(base, settings) : base
}

const ALWAYS_PERSIST_F10_KEYS = new Set([
  'frame_generation',
  'frame_generator',
  'console',
  'resolution',
  'display_mode',
  'frame_rate',
  'upscaler',
  'upscaler_mode',
  'stream_budget',
])

function cleanF10(values: F10Values): F10Values {
  // desired_fps is a secondary runtime hint, distinct from the visible cap.
  const cleaned: F10Values = { desired_fps: values.desired_fps ?? 'default' }
  for (const item of F10_SCHEMA) {
    const val = values[item.key]
    if (val === undefined) continue
    if (!ALWAYS_PERSIST_F10_KEYS.has(item.key) && val === item.defaultValue) {
      cleaned[item.key] = 'default'
    } else {
      cleaned[item.key] = val
    }
  }
  return cleaned
}

export async function loadF10Menu(): Promise<ControlsConfig> {
  if (isTauriRuntime()) {
    try {
      const m = await invoke<BackendF10MenuConfig>('load_f10_menu')
      cachedF10Menu = m
      const parseAutoOffOn = (v?: string): ControlsConfig['invertYFlight'] =>
        v === '1' || v?.toLowerCase() === 'on'
          ? 'On'
          : v === '0' || v?.toLowerCase() === 'off'
            ? 'Off'
            : 'Auto'
      const parseKb = (v?: string): ControlsConfig['keyboardLayout'] => {
        const l = (v ?? '').toLowerCase()
        if (l === 'qwerty') return 'QWERTY'
        if (l === 'azerty') return 'AZERTY'
        if (l === 'qwertz') return 'QWERTZ'
        return 'Auto'
      }
      const parseStrength = (v?: string): ControlsConfig['triggerStrength'] => {
        const l = (v ?? '').toLowerCase()
        if (l === 'medium') return 'Medium'
        if (l === 'weak') return 'Weak'
        if (l === 'off') return 'Off'
        return 'Strong'
      }
      const parseLightbar = (v?: string): ControlsConfig['lightbarMode'] => {
        const map: Record<string, ControlsConfig['lightbarMode']> = {
          dynamic: 'Dynamic',
          off: 'Off',
          blue: 'Blue',
          red: 'Red',
          amber: 'Amber',
          magenta: 'Magenta',
          white: 'White',
        }
        return map[(v ?? '').toLowerCase()] ?? 'Dynamic'
      }
      return {
        inputPriority:
          m.controls === 'mnk'
            ? 'Mouse & Keyboard'
            : m.controls === 'pad'
              ? 'Controller'
              : 'Auto',
        mouseSensitivity: Number(m.sensitivity) || 1.0,
        adsSensitivity: Number(m.adsSensitivity) || 1.0,
        walkScale: Number(m.walkScale) || 0.4,
        keyboardLayout: parseKb(m.keyboardLayout),
        mouseCameraMode:
          m.mouseCamera === 'stick' || m.mouseCamera === 'right_stick'
            ? 'Right-Stick'
            : 'Direct (1:1)',
        scrollWheelScopeZoom: !!m.scrollScopeZoom,
        invertMouseY: !!m.invertY,
        invertMouseWheel: !!m.wheelInvert,
        aimToggle: !!m.aimToggle,
        sprintToggle: !!m.sprintToggle,
        lmbMelee: !!m.lmbMelee,

        keyboardDriving: !!m.keyboardDriving,
        vehicleAutoCenter:
          m.vehicleAutoCenter === '0' || m.vehicleAutoCenter === 'off'
            ? 'Off'
            : m.vehicleAutoCenter === '1' || m.vehicleAutoCenter === 'on'
              ? 'On'
              : 'Auto (1.5s hold)',
        vehicleAutoCenterDelay: Number(m.vehicleAutoCenterDelay) || 1.5,
        flightMouse: !!m.flightMouse,
        invertYFlight: parseAutoOffOn(m.invertYFlight),
        invertYDrag: parseAutoOffOn(m.invertYDrag),
        stickDragRange: Number(m.stickDragRange) || 400,
        mapMouse: m.mapMouse ?? true,
        mapWheelInvert: !!m.mapWheelInvert,
        mapDragInvert: !!m.mapDragInvert,
        mapDragSens: Number(m.mapDragSens) || 2.5,

        menuControls: m.menuControls ?? true,
        weaponWheelMouse: m.weaponWheelMouse ?? true,
        wheelScrollReverse: !!m.wheelScrollReverse,
        wheelSlotKeys: m.wheelSlotKeys ?? true,
        wheelSlotCycle: m.wheelSlotCycle ?? true,

        buttonPrompts:
          m.prompts === 'keys' || m.prompts === 'kbm'
            ? 'Keyboard & Mouse'
            : m.prompts === 'xbox'
              ? 'Xbox'
              : m.prompts === 'playstation' || m.prompts === 'ps'
                ? 'PlayStation'
                : 'Auto',
        adaptiveTriggers:
          m.dsTriggers === '1' || m.dsTriggers === 'on'
            ? 'On'
            : m.dsTriggers === '0' || m.dsTriggers === 'off'
              ? 'Off'
              : 'Auto',
        triggerStrength: parseStrength(m.dsTriggerStrength),
        lightbarMode: parseLightbar(m.dsLightbar),
        dualsenseHaptics:
          m.dsHaptics === '1' || m.dsHaptics === 'on'
            ? 'On'
            : m.dsHaptics === '0' || m.dsHaptics === 'off'
              ? 'Off'
              : 'Auto',
        hapticsGainDb:
          m.hapticsGain === '' || Number.isNaN(Number(m.hapticsGain))
            ? 8
            : Number(m.hapticsGain),
        performanceOverlayF3: !!m.perfOverlay,
        performanceOverlayCompact: !!m.perfOverlayCompact,
        startupAdvisor: m.advisor ?? true,
        stretchToFill: !!m.stretch,
      }
    } catch {
      return DEFAULT_CONTROLS
    }
  }
  return DEFAULT_CONTROLS
}

export async function saveF10Menu(controls: ControlsConfig): Promise<void> {
  if (isTauriRuntime()) {
    const base: BackendF10MenuConfig = cachedF10Menu ?? {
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
      perfOverlayCompact: false,
      advisor: true,
      stretch: false,
      controls: 'auto',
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
      keyboardDriving: false,
      menuControls: true,
      weaponWheelMouse: true,
      wheelScrollReverse: false,
      wheelSlotKeys: true,
      wheelSlotCycle: true,
      lmbMelee: false,
      aimToggle: false,
      sprintToggle: false,
      walkScale: '0.4',
      adsSensitivity: '1',
      flightMouse: false,
      stickDragRange: '400',
      mapMouse: true,
      mapWheelInvert: false,
      mapDragInvert: false,
      mapDragSens: '2.5',
      invertYFlight: '-1',
      invertYDrag: '-1',
      vehicleAutoCenterDelay: '1.5',
    }
    const toAutoOffOn = (v: ControlsConfig['invertYFlight']) =>
      v === 'On' ? '1' : v === 'Off' ? '0' : '-1'
    const next: BackendF10MenuConfig = {
      ...base,
      controls:
        controls.inputPriority === 'Mouse & Keyboard'
          ? 'mnk'
          : controls.inputPriority === 'Controller'
            ? 'pad'
            : 'auto',
      sensitivity: String(controls.mouseSensitivity),
      adsSensitivity: String(controls.adsSensitivity),
      walkScale: String(controls.walkScale),
      keyboardLayout: controls.keyboardLayout.toLowerCase(),
      mouseCamera: controls.mouseCameraMode === 'Right-Stick' ? 'stick' : 'direct',
      vehicleAutoCenter:
        controls.vehicleAutoCenter === 'Off'
          ? '0'
          : controls.vehicleAutoCenter === 'On'
            ? '1'
            : 'auto',
      vehicleAutoCenterDelay: String(controls.vehicleAutoCenterDelay),
      scrollScopeZoom: controls.scrollWheelScopeZoom,
      invertY: controls.invertMouseY,
      wheelInvert: controls.invertMouseWheel,
      aimToggle: controls.aimToggle,
      sprintToggle: controls.sprintToggle,
      lmbMelee: controls.lmbMelee,
      keyboardDriving: controls.keyboardDriving,
      flightMouse: controls.flightMouse,
      invertYFlight: toAutoOffOn(controls.invertYFlight),
      invertYDrag: toAutoOffOn(controls.invertYDrag),
      stickDragRange: String(controls.stickDragRange),
      mapMouse: controls.mapMouse,
      mapWheelInvert: controls.mapWheelInvert,
      mapDragInvert: controls.mapDragInvert,
      mapDragSens: String(controls.mapDragSens),
      menuControls: controls.menuControls,
      weaponWheelMouse: controls.weaponWheelMouse,
      wheelScrollReverse: controls.wheelScrollReverse,
      wheelSlotKeys: controls.wheelSlotKeys,
      wheelSlotCycle: controls.wheelSlotCycle,
      prompts:
        controls.buttonPrompts === 'Keyboard & Mouse'
          ? 'keys'
          : controls.buttonPrompts === 'Xbox'
            ? 'xbox'
            : controls.buttonPrompts === 'PlayStation'
              ? 'playstation'
              : 'auto',
      dsTriggers:
        controls.adaptiveTriggers === 'On'
          ? '1'
          : controls.adaptiveTriggers === 'Off'
            ? '0'
            : 'auto',
      dsTriggerStrength: controls.triggerStrength.toLowerCase(),
      dsLightbar: controls.lightbarMode.toLowerCase(),
      dsHaptics:
        controls.dualsenseHaptics === 'On'
          ? '1'
          : controls.dualsenseHaptics === 'Off'
            ? '0'
            : 'auto',
      hapticsGain: String(controls.hapticsGainDb),
      perfOverlay: controls.performanceOverlayF3,
      perfOverlayCompact: controls.performanceOverlayCompact,
      advisor: controls.startupAdvisor,
      stretch: controls.stretchToFill,
    }
    cachedF10Menu = next
    await invoke('save_f10_menu', { cfg: next }).catch((e) => {
      emitLog('WARN', 'INPUT', String(e))
    })
  }
}

// ============================================================================
// 3. Preflight & Maintenance Commands
// ============================================================================
function parentFolderOf(filePath: string | null | undefined, fallback: string): string {
  if (!filePath) return fallback
  const trimmed = filePath.replace(/[\\/]+$/, '')
  if (!trimmed.toLowerCase().endsWith('.dll')) return trimmed
  const idx = Math.max(trimmed.lastIndexOf('\\'), trimmed.lastIndexOf('/'))
  return idx > 0 ? trimmed.slice(0, idx) : fallback
}

function buildSdkListFromPreflight(pf: BackendPreflightReport): SdkStatus[] {
  const binDir = pf.binDir || ''
  return [
    {
      id: 'd3d12',
      name: 'D3D12 Agility SDK',
      toolCmd: 'get-d3d12',
      version: '1.614+',
      installed: pf.d3d12Installed,
      sizeMb: 18.4,
      description: 'D3D12Core.dll enhanced barriers and shader model runtime.',
      detectedPath: pf.d3d12Installed && binDir ? `${binDir}\\D3D12\\D3D12Core.dll` : null,
      folderPath: binDir ? `${binDir}\\D3D12` : binDir,
    },
    {
      id: 'dlss',
      name: 'NVIDIA DLSS (Streamline)',
      toolCmd: 'get-dlss',
      version: 'Streamline',
      installed: pf.dlssInstalled,
      sizeMb: 64.2,
      description: 'DLSS Super Resolution, DLAA, DLSS-RR, and Frame Generation.',
      detectedPath: pf.dlssPath ?? null,
      folderPath: parentFolderOf(pf.dlssPath, binDir ? `${binDir}\\dlss` : binDir),
    },
    {
      id: 'fsr',
      name: 'AMD FidelityFX FSR 3.1.6',
      toolCmd: 'get-fsr',
      version: '3.1.6',
      installed: pf.fsrInstalled,
      sizeMb: 22.8,
      description: 'AMD FSR 3.1.6 upscaling and optical-flow frame generation.',
      detectedPath: pf.fsrPath ?? null,
      folderPath: parentFolderOf(pf.fsrPath, binDir ? `${binDir}\\fsr` : binDir),
    },
    {
      id: 'xess',
      name: 'Intel XeSS 3.0.2 SDK',
      toolCmd: 'install-xess',
      version: '3.0.2 + XeLL 1.3.2.10',
      installed: Boolean(pf.xessInstalled),
      sizeMb: 42.0,
      description: 'libxess.dll, libxess_fg.dll (2x–4x), and libxell.dll 1.3.2.10.',
      detectedPath: pf.xessPath ?? null,
      folderPath: parentFolderOf(pf.xessPath, binDir ? `${binDir}\\xess` : binDir),
    },
    {
      id: 'latewarp',
      name: 'Reflex 2 Frame Warp (Experimental)',
      toolCmd: 'open-latewarp-folder',
      version: 'Local DLL',
      installed: Boolean(pf.latewarpInstalled),
      sizeMb: 1.5,
      description: 'Checks bin/ and nvidia-sdk/Streamline/bin/x64/ for nvngx_latewarp.dll.',
      detectedPath: pf.latewarpPath ?? null,
      folderPath: parentFolderOf(pf.latewarpPath, binDir),
    },
    {
      id: 'sdl3',
      name: 'SDL3 Controller Runtime',
      toolCmd: 'open-sdl3-folder',
      version: 'SDL3',
      installed: pf.sdl3Installed,
      sizeMb: 4.2,
      description: 'SDL3.dll in bin/ for native PlayStation DualSense & SDL pad support (falls back to XInput when missing).',
      detectedPath: pf.sdl3Path ?? null,
      folderPath: binDir,
    },
    {
      id: 'mfg',
      name: 'MFG Unlocker',
      toolCmd: 'get-mfg',
      version: 'v1.8.0',
      installed: pf.mfgInstalled,
      sizeMb: 17.2,
      description: 'Unlocks NVIDIA DLSS Frame Generation (2×–4×) on RTX 20/30/40 via Streamline.',
      detectedPath: pf.mfgPath ?? null,
      folderPath: binDir ? `${binDir}\\mfg` : binDir,
    },
  ]
}

export async function runPreflight(
  settings: LauncherSettings,
  f10: F10Values,
): Promise<PreflightReport> {
  if (!isTauriRuntime()) {
    return {
      checks: [],
      sdks: [],
      mods: [],
      shadersWarm: false,
      shaderCacheMb: 0,
      runtimeLocked: false,
      sha256State: 'idle',
      sha256Short: '',
    }
  }

  const runtimeExe =
    settings.paths.runtimeExe ||
    cachedBackendSettings?.runtimeExe ||
    cachedBackendPaths?.bundledRuntime ||
    ''
  const gameDir = settings.paths.titleFolder || cachedBackendSettings?.gameDir || ''

  const [pf, warm] = await Promise.all([
    invoke<BackendPreflightReport>('run_preflight', { runtimeExe, gameDir }),
    invoke<boolean>('check_shaders_warm').catch(() => false),
  ])

  if (pf.runtimeExists && runtimeExe && cachedSha256State === 'idle') {
    const hash = await invoke<string>('sha256_runtime', { path: runtimeExe }).catch(() => '')
    if (hash) {
      cachedSha256Hash = hash
      cachedSha256State = 'verified'
    }
  }

  const hw = cachedHardware ?? (await scanHardware())
  if (pf.dlssRrInstalled !== undefined) {
    hw.dlssdDllPresent = pf.dlssRrInstalled
  }

  const sdks = buildSdkListFromPreflight(pf)
  const mods: ModEntry[] = pf.mods.map((m) => ({
    id: m.file,
    name: m.file.replace(/\.(asi|dll|pak|lua)$/i, ''),
    version: 'Local',
    author: 'Local Mod',
    category: /\.asi|\.dll$/i.test(m.file)
      ? 'ASI / DLL'
      : /\.pak$/i.test(m.file)
        ? 'Asset Pack'
        : 'Script',
    description: `Mod file in Mods folder (${m.file})`,
    fileName: m.file,
    sizeMb: Math.round((m.sizeKb / 1024) * 100) / 100,
    enabled: m.enabled,
  }))

  const streamOverBudget =
    f10.stream_budget !== 'auto' &&
    f10.stream_budget !== 'default' &&
    Number(f10.stream_budget) > hw.vramTotalGb * 512

  const checks: ReadinessCheckItem[] = [
    {
      id: 'runtime-exe',
      label: 'DarlingLucia runtime',
      detail: pf.runtimeExists
        ? `${pf.runtimeVersion || settings.activeBuildVersion} · ${runtimeExe}`
        : 'Executable missing — select or download build',
      status: pf.runtimeExists ? 'pass' : 'fail',
      actionLabel: pf.runtimeExists ? undefined : 'Set path',
      actionId: 'set-runtime-path',
    },
    {
      id: 'runtime-sha256',
      label: 'Runtime integrity',
      detail:
        cachedSha256State === 'verified'
          ? `SHA-256 verified (${cachedSha256Hash.slice(0, 12)}...)`
          : 'Click Verify to check/cache SHA-256',
      status: cachedSha256State === 'verified' ? 'pass' : 'warn',
      actionLabel: cachedSha256State === 'verified' ? undefined : 'Verify',
      actionId: 'verify-sha256',
    },
    {
      id: 'title-folder',
      label: 'Title folder',
      detail: pf.gameValid
        ? `${pf.gameExeFound || 'Title exe'} detected in ${gameDir}`
        : 'No valid title folder selected',
      status: pf.gameValid ? 'pass' : 'fail',
      actionLabel: pf.gameValid ? undefined : 'Select',
      actionId: 'select-title-folder',
    },
    {
      id: 'agility-sdk',
      label: 'D3D12 Agility SDK',
      detail: pf.d3d12Installed ? 'D3D12Core.dll ready' : 'D3D12Core.dll missing',
      status: pf.d3d12Installed ? 'pass' : 'fail',
      actionLabel: pf.d3d12Installed ? undefined : 'Install',
      actionId: 'install-d3d12',
    },
    {
      id: 'upscaler-sdk',
      label: hw.gpuVendor === 'nvidia' ? 'NVIDIA DLSS' : 'AMD FSR 3',
      detail:
        hw.gpuVendor === 'nvidia'
          ? pf.dlssInstalled
            ? 'Streamline DLLs ready'
            : 'DLSS DLLs not installed'
          : pf.fsrInstalled
            ? 'FSR 3 DLLs ready'
            : 'FSR 3 DLLs not installed',
      status:
        (hw.gpuVendor === 'nvidia' ? pf.dlssInstalled : pf.fsrInstalled)
          ? 'pass'
          : 'warn',
      actionLabel:
        (hw.gpuVendor === 'nvidia' ? pf.dlssInstalled : pf.fsrInstalled)
          ? undefined
          : 'Install',
      actionId: hw.gpuVendor === 'nvidia' ? 'install-dlss' : 'install-fsr',
    },
    ...(hw.gpuVendor === 'nvidia'
      ? [
          {
            id: 'nv-shader-heap',
            label: 'NVIDIA shader heap',
            detail:
              hw.nvShaderHeapMib >= 1024
                ? `${hw.nvShaderHeapMib} MiB configured`
                : '512 MiB default — raise to 1024 MiB to prevent 0x887A0005',
            status: (hw.nvShaderHeapMib >= 1024 ? 'pass' : 'warn') as ReadinessCheckItem['status'],
            actionLabel: hw.nvShaderHeapMib >= 1024 ? undefined : 'Fix',
            actionId: 'fix-nv-heap',
          },
        ]
      : []),
    {
      id: 'ram-vram-tuning',
      label: 'RAM / VRAM tuning',
      detail: `${hw.systemRamGb} GB RAM · ${hw.vramTotalGb} GB VRAM (${settings.consoleProfile.toUpperCase()})`,
      status:
        settings.consoleProfile === 'series-x' && hw.vramTotalGb <= 8 ? 'warn' : 'pass',
      actionLabel:
        settings.consoleProfile === 'series-x' && hw.vramTotalGb <= 8
          ? 'Apply Low Spec'
          : undefined,
      actionId: 'apply-low-spec',
    },
    {
      id: 'stream-budget',
      label: 'Stream budget',
      detail: streamOverBudget
        ? `${f10.stream_budget} MiB exceeds safe VRAM pool`
        : f10.stream_budget === 'auto' || f10.stream_budget === 'default'
          ? 'Auto residency budget'
          : `Manual ${f10.stream_budget} MiB cap`,
      status: streamOverBudget ? 'warn' : 'pass',
      actionLabel: streamOverBudget ? 'Use auto' : undefined,
      actionId: 'stream-budget-auto',
    },
    {
      id: 'commit-disk',
      label: 'Commit & disk headroom',
      detail: `${hw.commitFreeGb} GB commit free · ${hw.freeDiskGb} GB disk free`,
      status: hw.commitFreeGb < 4 ? 'warn' : 'pass',
    },
    {
      id: 'page-file',
      label: 'Page file',
      detail: hw.pageFileSmall
        ? 'Off or too small: the game can run out of memory and close'
        : 'Large enough',
      status: hw.pageFileSmall ? 'warn' : 'pass',
      actionLabel: hw.pageFileSmall ? 'Let Windows manage it' : undefined,
      actionId: 'repair-page-file',
    },
    {
      id: 'cpp-runtime',
      label: 'Microsoft C++ runtime',
      detail: hw.cppRuntime ? 'Installed' : 'Missing: the game cannot start without it',
      status: hw.cppRuntime ? 'pass' : 'fail',
      actionLabel: hw.cppRuntime ? undefined : 'Download from Microsoft',
      actionId: 'get-cpp-runtime',
    },
    {
      id: 'shader-cache',
      label: 'Shader cache',
      detail: warm
        ? pf.pipelineCacheMb != null
          ? `Warm (${Math.round(pf.pipelineCacheMb)} MB pipelines)`
          : 'Warm (pipelines ready)'
        : pf.pipelineCacheMb != null
          ? `Cold (${Math.round(pf.pipelineCacheMb)} MB — recommend pre-warming)`
          : 'Cold — recommend pre-warming',
      status: warm ? 'pass' : 'warn',
      actionLabel: warm ? undefined : 'Warm now',
      actionId: 'warm-shaders',
    },
  ]

  return {
    checks,
    sdks,
    mods,
    shadersWarm: warm,
    shaderCacheMb: Math.round(pf.pipelineCacheMb ?? 0),
    runtimeLocked: pf.defenderLocked,
    sha256State: cachedSha256State,
    sha256Short: cachedSha256Hash ? `${cachedSha256Hash.slice(0, 12)}...${cachedSha256Hash.slice(-8)}` : '',
  }
}

export async function toggleMod(modId: string, _enabled: boolean): Promise<ModEntry[]> {
  if (isTauriRuntime()) {
    await invoke<boolean>('toggle_mod', { file: modId })
    const s = await loadSettings()
    const pf = await runPreflight(s, buildDefaultF10Values())
    return pf.mods
  }
  return []
}

export async function listModSets(): Promise<string[]> {
  return isTauriRuntime() ? invoke<string[]>('list_mod_sets') : []
}

export async function saveModSet(name: string): Promise<void> {
  if (isTauriRuntime()) await invoke('save_mod_set', { name })
}

/** The names of the set's add-ons that are not installed any more. */
export async function applyModSet(name: string): Promise<string[]> {
  return isTauriRuntime() ? invoke<string[]>('apply_mod_set', { name }) : []
}

export async function deleteModSet(name: string): Promise<void> {
  if (isTauriRuntime()) await invoke('delete_mod_set', { name })
}

export async function cleanPipelineCache(): Promise<StorageStats> {
  if (isTauriRuntime()) {
    const freed = await invoke<number>('clean_pipeline_cache')
    emitLog('INFO', 'CACHE', `Cleaned pipeline cache (${formatBytes(freed)} freed)`)
    return getStorageStats()
  }
  return getStorageStats()
}

/** What to tell the player; null when no folder was picked. */
export async function moveShaderCache(): Promise<string | null> {
  const path = await pickPathDialog({
    title: 'Pick a folder for the shader cache',
    directory: true,
  })
  if (!path) return null
  await latestWrite
  return invoke<string>('move_shader_cache', { path })
}

export async function uninstallSdk(sdkId: SdkId): Promise<SdkStatus[]> {
  if (isTauriRuntime()) {
    const runtimeExe =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
    const msg = await invoke<string>('uninstall_sdk', { sdkId, runtimeExe })
    emitLog('WARN', 'SDK', msg)
    const s = await loadSettings()
    const pf = await runPreflight(s, buildDefaultF10Values())
    return pf.sdks
  }
  return []
}

export async function openFolder(path: string): Promise<void> {
  if (isTauriRuntime() && path) {
    await invoke('open_folder', { path })
  }
}

export async function openExternalUrl(url: string): Promise<void> {
  if (!url) return
  if (isTauriRuntime()) {
    await invoke('open_external_url', { url })
    return
  }
  window.open(url, '_blank', 'noopener,noreferrer')
}

export async function installXessSdk(): Promise<string> {
  if (!isTauriRuntime()) {
    return 'Skipped outside Tauri runtime'
  }
  const runtimeExe =
    cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
  const msg = await invoke<string>('install_xess_sdk', { runtimeExe })
  emitLog('INFO', 'SDK', msg)
  return msg
}

export async function openLatewarpFolder(): Promise<void> {
  if (!isTauriRuntime()) {
    return
  }
  const runtimeExe =
    cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
  const binDir = runtimeExe.replace(/[\\/][^\\/]+$/, '')
  if (binDir) {
    await invoke('open_folder', { path: binDir })
  }
}

export async function importLatewarpDll(): Promise<string | null> {
  if (!isTauriRuntime()) {
    return null
  }
  const selected = await openDialog({
    multiple: false,
    title: 'Select nvngx_latewarp.dll',
    filters: [{ name: 'NVIDIA Reflex 2 Latewarp DLL', extensions: ['dll'] }],
  })
  if (!selected || Array.isArray(selected)) {
    return null
  }
  const runtimeExe =
    cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
  const msg = await invoke<string>('import_latewarp_dll', {
    sourcePath: selected,
    runtimeExe,
  })
  emitLog('INFO', 'SDK', msg)
  return msg
}

export async function getStorageStats(): Promise<StorageStats> {
  if (isTauriRuntime()) {
    const raw = await invoke<BackendStorageStats>('get_storage_stats')
    return {
      totalBytes: raw.totalBytes,
      buckets: raw.buckets.map((b) => ({
        id: (['cache', 'logs', 'builds', 'saves', 'mods'].includes(b.id)
          ? b.id
          : 'cache') as StorageStats['buckets'][number]['id'],
        label: b.label,
        path: b.path,
        bytes: b.bytes,
        fileCount: 0,
      })),
    }
  }
  return { totalBytes: 0, buckets: [] }
}

export async function clearOldLogs(): Promise<StorageStats> {
  if (isTauriRuntime()) {
    const freed = await invoke<number>('clear_old_logs', { keepLatest: 5 })
    emitLog('INFO', 'LOGS', `Pruned older logs (${formatBytes(freed)} freed)`)
    return getStorageStats()
  }
  return getStorageStats()
}

export async function repairPageFile(): Promise<string> {
  return isTauriRuntime() ? invoke<string>('repair_page_file') : ''
}

/** Whether a file was written; not when the dialog was closed. */
export async function exportPreset(text: string): Promise<boolean> {
  return isTauriRuntime() ? invoke<boolean>('export_preset', { text }) : false
}

export async function importPreset(): Promise<string | null> {
  return isTauriRuntime() ? invoke<string | null>('import_preset') : null
}

export async function listSaveBackups(): Promise<SaveBackup[]> {
  return isTauriRuntime() ? invoke<SaveBackup[]>('list_save_backups') : []
}

export async function createSaveBackup(): Promise<void> {
  if (isTauriRuntime()) await invoke('create_save_backup')
}

export async function restoreSaveBackup(id: string): Promise<void> {
  if (isTauriRuntime()) await invoke('restore_save_backup', { id })
}

/** How many saves were taken over; null when no folder was picked. */
export async function importSaves(): Promise<number | null> {
  const path = await pickPathDialog({
    title: "Pick the other build's data or saves folder",
    directory: true,
  })
  return path ? invoke<number>('import_saves', { path }) : null
}

// ============================================================================
// 4. Runner & Logs Commands
// ============================================================================
export async function launchGame(): Promise<{ pid: number }> {
  await Promise.all([latestWrite, writes])

  if (isTauriRuntime()) {
    await invoke('launch_game', { preloadOnly: false })
    await invoke('trim_working_set').catch(() => {})
    return { pid: 0 }
  }
  return { pid: 0 }
}

export async function stopGame(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke('stop_game')
  }
}

export async function runRuntimeTool(
  tool: 'get-d3d12' | 'get-dlss' | 'get-fsr' | 'get-mfg' | 'warm-shaders' | 'zip-logs',
): Promise<string> {
  if (isTauriRuntime()) {
    if (tool === 'warm-shaders') {
      await Promise.all([latestWrite, writes])
      await invoke('launch_game', { preloadOnly: true })
      return 'Shader pre-warm started'
    }
    if (tool === 'zip-logs') {
      return invoke<string>('export_support_zip')
    }
    const runtimeExe =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
    const args: string[] = [tool]
    const code = await invoke<number>('run_runtime_tool', { runtimeExe, args })
    return code === 0 ? `${tool} completed successfully` : `${tool} exited with code ${code}`
  }
  return 'Completed'
}

export async function trimWorkingSet(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke('trim_working_set').catch(() => {})
  }
}

export async function listTelemetryRuns(): Promise<TelemetryRunSummary[]> {
  if (isTauriRuntime()) {
    const raw = await invoke<BackendTelemetryRunSummary[]>('list_telemetry_runs', {
      limit: 12,
    })
    cachedRunPaths.clear()
    cachedRunSummaries.clear()
    return raw.map((r, i) => {
      cachedRunPaths.set(r.id, r.path)
      const dt = r.modifiedEpochS
        ? new Date(r.modifiedEpochS * 1000).toLocaleString()
        : r.fileName
      const cpu = Math.round(r.avgCpuPct ?? 0)
      const gpu = Math.round(r.avgGpuPct ?? 0)
      const summary: TelemetryRunSummary = {
        id: r.id,
        label: i === 0 ? `${r.fileName} (Latest)` : r.fileName,
        startedAt: dt,
        durationSec: Math.round(r.durationSecs),
        buildVersion: cachedBackendSettings?.lastKnownGood || `v${LAUNCHER_APP_VERSION}`,
        resolution: cachedBackendSettings?.graphics.resolution || '1080p',
        upscaler: cachedBackendSettings?.graphics.upscaler || 'balanced',
        avgFps: Math.round(r.avgFps * 10) / 10,
        onePercentLow: Math.round(r.onePercentLow * 10) / 10,
        vramGb: Math.round((r.peakVramMb / 1024) * 10) / 10,
        cpuPct: cpu,
        gpuPct: gpu,
        cacheWarm: true,
        bottleneck:
          gpu >= 92 && cpu < 75
            ? 'GPU-Bound'
            : cpu >= 82
              ? 'CPU-Bound'
              : 'Balanced',
      }
      cachedRunSummaries.set(r.id, summary)
      return summary
    })
  }
  return []
}

export async function parseRunTelemetry(runId: string): Promise<TelemetryRunDetail> {
  const path = cachedRunPaths.get(runId) ?? runId
  const baseSummary = cachedRunSummaries.get(runId)
  if (isTauriRuntime()) {
    const detail = await invoke<BackendTelemetryRunDetail>('parse_run_telemetry', {
      path,
      maxPoints: 180,
    })
    const samples: TelemetryPoint[] = detail.samples.map((s) => ({
      sec: Math.round(s.tSec),
      fps: Math.round(s.fps * 10) / 10,
      onePercentLow: Math.round(detail.summary.onePercentLow * 10) / 10,
      cpuPct: Math.round(s.cpuPct ?? 0),
      gpuPct: Math.round(s.gpuPct ?? 0),
      vramMb: Math.round(s.vramMb),
    }))
    return {
      ...(baseSummary ?? {
        id: detail.summary.id,
        label: detail.summary.fileName,
        startedAt: new Date(detail.summary.modifiedEpochS * 1000).toLocaleString(),
        durationSec: Math.round(detail.summary.durationSecs),
        buildVersion: `v${LAUNCHER_APP_VERSION}`,
        resolution: '1080p',
        upscaler: 'balanced',
        avgFps: Math.round(detail.summary.avgFps * 10) / 10,
        onePercentLow: Math.round(detail.summary.onePercentLow * 10) / 10,
        vramGb: Math.round((detail.summary.peakVramMb / 1024) * 10) / 10,
        cpuPct: Math.round(detail.summary.avgCpuPct ?? 0),
        gpuPct: Math.round(detail.summary.avgGpuPct ?? 0),
        cacheWarm: true,
        bottleneck: 'Balanced',
      }),
      samples,
    }
  }
  return {
    id: runId,
    label: runId,
    startedAt: '',
    durationSec: 0,
    buildVersion: `v${LAUNCHER_APP_VERSION}`,
    resolution: '1080p',
    upscaler: 'balanced',
    avgFps: 0,
    onePercentLow: 0,
    vramGb: 0,
    cpuPct: 0,
    gpuPct: 0,
    cacheWarm: true,
    bottleneck: 'Balanced',
    samples: [],
  }
}

export async function readRawLog(runId: string): Promise<string> {
  const path = cachedRunPaths.get(runId) ?? runId
  if (isTauriRuntime()) {
    return invoke<string>('read_raw_log', { path, maxBytes: 120000 })
  }
  return ''
}

// ============================================================================
// 5. Builds & Updater Commands
// ============================================================================
export async function listInstalledBuilds(): Promise<InstalledBuild[]> {
  if (isTauriRuntime()) {
    const raw = await invoke<BackendInstalledBuild[]>('list_installed_builds')
    cachedBuilds = raw
    const activeExe = (cachedBackendSettings?.runtimeExe || '').toLowerCase()
    return raw.map((b) => ({
      version: b.tag,
      installedAt: 'Installed',
      sizeBytes: 38_000_000,
      path: b.exePath,
      sha256: '',
      active: b.exePath.toLowerCase() === activeExe,
    }))
  }
  return []
}

function cleanMarkdownLine(line: string): string {
  return line
    .replace(/^[-*•]\s+/, '')
    .replace(/\[([^\]]+)\]\([^)]+\)/g, '$1')
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\*([^*]+)\*/g, '$1')
    .replace(/\s+by\s+@[A-Za-z0-9_-]+\s+in\s+https?:\/\/\S+/gi, '')
    .replace(/https?:\/\/\S+/g, '')
    .replace(/^(?:feat|fix|perf|refactor|chore|docs|ci|build)(?:\([^)]+\))?:\s*/i, '')
    .replace(/\s+/g, ' ')
    .trim()
}

function extractReleaseHighlights(body: string): string[] {
  if (!body) return []
  const lines = body.split(/\r?\n/)
  const highlights: string[] = []
  let inQuickStart = false

  for (const rawLine of lines) {
    const line = rawLine.trim()
    if (!line) continue

    if (/^#{1,4}\s*quick start/i.test(line)) {
      inQuickStart = true
      continue
    }
    if (/^#{1,4}\s+/.test(line)) {
      inQuickStart = false
      continue
    }
    if (inQuickStart) {
      if (/^licensed under/i.test(line)) inQuickStart = false
      continue
    }
    if (
      /^>/.test(line) ||
      /^licensed under/i.test(line) ||
      /^\*\*full changelog\*\*/i.test(line) ||
      /^full changelog/i.test(line) ||
      /^new contributors/i.test(line) ||
      /^sha256/i.test(line)
    ) {
      continue
    }

    if (/^[-*•]\s+/.test(line)) {
      // Skip pure version-bump commits
      if (/chore:\s*v?\d+\.\d+/i.test(line) || /runtime stamp and launcher/i.test(line)) {
        continue
      }
      const cleaned = cleanMarkdownLine(line)
      if (cleaned.length >= 6) {
        const capitalized = cleaned.charAt(0).toUpperCase() + cleaned.slice(1)
        highlights.push(capitalized)
      }
    }
  }

  // Fallback: if no bullet points exist, grab the first non-boilerplate prose sentence
  if (highlights.length === 0) {
    for (const rawLine of lines) {
      const line = rawLine.trim()
      if (
        !line ||
        /^#{1,4}\s/.test(line) ||
        /^>/.test(line) ||
        /^\d+\.\s/.test(line) ||
        /^licensed under/i.test(line) ||
        /full changelog/i.test(line) ||
        /sha256sums/i.test(line)
      ) {
        continue
      }
      const cleaned = cleanMarkdownLine(line)
      if (cleaned.length >= 12) {
        highlights.push(cleaned.slice(0, 140))
        break
      }
    }
  }

  return highlights.slice(0, 5)
}

export async function fetchGithubReleases(
  _owner?: string,
  _repo?: string,
): Promise<GithubReleaseItem[]> {
  if (isTauriRuntime()) {
    try {
      const raw = await invoke<BackendReleaseInfo[]>('fetch_github_releases')
      cachedReleases = raw
      return raw.map((r, i) => {
        const highlights = extractReleaseHighlights(r.body || '')
        const summary =
          highlights.length > 0
            ? highlights.slice(0, 2).join(' · ')
            : 'Runtime & launcher build update.'
        return {
          id: i + 1,
          tagName: r.tag,
          name: r.name || r.tag,
          publishedAt: r.publishedAt ? r.publishedAt.slice(0, 10) : '',
          sizeBytes: 42_000_000,
          downloadUrl: r.exeUrl || r.installerUrl || r.htmlUrl,
          notes: summary,
          highlights,
          isSelfUpdate: Boolean(r.installerUrl) && i === 0,
        }
      })
    } catch (e) {
      emitLog('WARN', 'UPDATER', `Failed to fetch releases: ${String(e)}`)
      return []
    }
  }
  return []
}

export async function downloadRelease(release: GithubReleaseItem): Promise<
  | { kind: 'installer' }
  | { kind: 'exe'; path: string; builds: InstalledBuild[] }
> {
  if (isTauriRuntime()) {
    const cached = cachedReleases.find((r) => r.tag === release.tagName)
    const isInstaller =
      !cached?.exeUrl &&
      Boolean(cached?.installerUrl || /-Setup\.exe$/i.test(release.downloadUrl))
    const url = cached?.exeUrl || cached?.installerUrl || release.downloadUrl
    const kind = isInstaller ? 'installer' : 'exe'
    const currentRuntime =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || null
    const result = await invoke<{ kind: string; path: string; message: string }>(
      'download_release',
      {
        tag: release.tagName,
        url,
        kind,
        currentRuntime,
      },
    )
    if (result.kind !== kind) throw new Error('Unexpected update result')
    emitLog('INFO', 'UPDATER', result.message)
    if (result.kind === 'installer') return { kind: 'installer' }
    if (result.kind !== 'exe' || !result.path) throw new Error('Missing downloaded runtime')
    const builds = await listInstalledBuilds()
    const active = builds.find((b) => b.version === release.tagName && b.path.toLowerCase() === result.path.toLowerCase())
    if (!active) throw new Error('Downloaded runtime was not found')
    await selectRuntime(active.version, active.path)
    return { kind: 'exe', path: active.path, builds: builds.map((b) => ({ ...b, active: b === active })) }
  }
  throw new Error('Release downloads require the desktop launcher')
}

export async function cancelDownload(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke('cancel_download')
  }
}

export async function checkShadersWarm(): Promise<{ warm: boolean; sizeMb: number }> {
  if (isTauriRuntime()) {
    const warm = await invoke<boolean>('check_shaders_warm')
    return { warm, sizeMb: 0 }
  }
  return { warm: false, sizeMb: 0 }
}

export async function sha256Runtime(): Promise<string> {
  if (isTauriRuntime()) {
    const path =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
    const hash = await invoke<string>('sha256_runtime', { path })
    cachedSha256Hash = hash
    cachedSha256State = 'verified'
    return hash
  }
  return ''
}

export async function verifyOrCacheSha256(): Promise<{
  state: Sha256State
  hash: string
}> {
  if (isTauriRuntime()) {
    const exePath =
      cachedBackendSettings?.runtimeExe || cachedBackendPaths?.bundledRuntime || ''
    const tag = `v${LAUNCHER_APP_VERSION}`
    try {
      const hash = await invoke<string>('verify_or_cache_sha256', { tag, exePath })
      cachedSha256Hash = hash
      cachedSha256State = 'verified'
      emitLog('INFO', 'SHA256', `Verified ${tag}: ${hash.slice(0, 16)}...`)
      return { state: 'verified', hash }
    } catch (err) {
      const msg = String(err)
      if (/mismatch/i.test(msg)) {
        cachedSha256State = 'mismatch'
        emitLog('ERROR', 'SHA256', msg)
        throw new Error(msg)
      }
      const hash = await invoke<string>('sha256_runtime', { path: exePath })
      cachedSha256Hash = hash
      cachedSha256State = 'verified'
      emitLog('INFO', 'SHA256', `Hashed local runtime (${tag}): ${hash.slice(0, 16)}...`)
      return { state: 'verified', hash }
    }
  }
  return { state: 'verified', hash: '' }
}

async function selectRuntime(version: string, path: string): Promise<void> {
  await enqueueWrite(async () => {
    const base = cachedBackendSettings ?? await invoke<BackendLauncherSettings>('load_settings')
    const saved = await invoke<BackendLauncherSettings>('save_settings', {
      base, settings: { ...base, runtimeExe: path },
    })
    acknowledge(saved)
    if (cachedBackendSettings?.runtimeExe.toLowerCase() !== path.toLowerCase()) {
      throw new Error('The selected runtime changed before activation')
    }
    saveUiPrefs({ activeBuildVersion: version })
  }, true)
}

export async function switchActiveBuild(version: string): Promise<InstalledBuild[]> {
  const match = cachedBuilds.find((b) => b.tag === version)
  if (!isTauriRuntime() || !match) throw new Error('Selected runtime was not found')
  await selectRuntime(version, match.exePath)
  return listInstalledBuilds()
}

export async function deleteCachedBuild(version: string): Promise<InstalledBuild[]> {
  if (isTauriRuntime()) {
    const activeExe = cachedBackendSettings?.runtimeExe || ''
    await invoke<string>('delete_cached_build', { tag: version, activeExe })
    return listInstalledBuilds()
  }
  return []
}

export async function selfUpdateLauncher(tagName: string): Promise<void> {
  if (isTauriRuntime()) {
    const rel = cachedReleases.find((r) => r.tag === tagName)
    const url = rel?.installerUrl
    if (!url) {
      throw new Error(
        `Release ${tagName} does not include a Windows Setup installer asset yet.`,
      )
    }
    await invoke('self_update_launcher', { tag: tagName, url })
  }
}

// ============================================================================
// 6. PortWatch 4K Commands
// ============================================================================
export async function getPortWatchStatus(
  settings: LauncherSettings,
  f10: F10Values,
): Promise<PortWatchStatus> {
  let d: BackendDisplayStatus = {
    currentWidth: 1920,
    currentHeight: 1080,
    supports4k: false,
    is4kActive: false,
    presentmonInstalled: false,
    capturesDir: '',
  }
  if (isTauriRuntime()) {
    d = await invoke<BackendDisplayStatus>('get_portwatch_status')
  }
  const curRes = `${d.currentWidth}x${d.currentHeight}`
  if (!cachedOriginalRes) cachedOriginalRes = curRes
  const gameAt4k = settings.resolution === '4k' || f10.resolution === '3840x2160'
  const qualityUpscaler =
    settings.upscaler === 'dlss-quality' || settings.upscaler === 'fsr3-quality'
  const frameGenOff =
    !f10.frame_generation ||
    f10.frame_generation === 'off' ||
    f10.frame_generation === 'default'

  return {
    mode4kAvailable: d.supports4k,
    desktopResolution: curRes,
    originalResolution: cachedOriginalRes,
    gameAt4k,
    qualityUpscaler,
    frameGenOff,
    presentMonInstalled: d.presentmonInstalled,
    recording: pmRecording,
    recordingElapsedSec: pmElapsed,
    recordingTargetSec: pmTarget,
    capturesDir: d.capturesDir,
    checks: [
      {
        id: 'pw-edid',
        label: '3840×2160 display mode available',
        detail: d.supports4k
          ? '4K mode exposed by Windows / DSR / VSR'
          : 'Enable NVIDIA DSR (2.25×/4×) or AMD VSR first',
        passed: d.supports4k,
      },
      {
        id: 'pw-desktop',
        label: 'Windows desktop at 4K',
        detail: `Current desktop: ${d.currentWidth}×${d.currentHeight}`,
        passed: d.is4kActive,
      },
      {
        id: 'pw-game-res',
        label: 'Game output at 4K (3840×2160)',
        detail: gameAt4k ? 'Output set to 4K' : `Currently set to ${settings.resolution}`,
        passed: gameAt4k,
      },
      {
        id: 'pw-upscaler',
        label: 'Upscaler on Quality (renders at 1440p)',
        detail: qualityUpscaler
          ? `Using ${settings.upscaler.toUpperCase()}`
          : `Switch from ${settings.upscaler} to Quality`,
        passed: qualityUpscaler,
      },
      {
        id: 'pw-rt',
        label: 'Ray tracing on',
        detail: settings.rayTracing ? 'Ray tracing is on' : 'Tests with ray tracing off do not count',
        passed: settings.rayTracing,
      },
      {
        id: 'pw-fg',
        label: 'Frame Generation Off',
        detail: frameGenOff ? 'Frame generation disabled' : `FG is ${f10.frame_generation}`,
        passed: frameGenOff,
      },
      {
        id: 'pw-pm',
        label: 'PresentMon installed',
        detail: d.presentmonInstalled ? 'PresentMon ready' : 'Click Download PresentMon',
        passed: d.presentmonInstalled,
      },
    ],
  }
}

export async function setWindowsResolution(res: string): Promise<string> {
  const [wStr, hStr] = res.toLowerCase().split('x')
  const width = Number(wStr) || 3840
  const height = Number(hStr) || 2160
  if (isTauriRuntime()) {
    const out = await invoke<BackendDisplayStatus>('set_windows_resolution', {
      width,
      height,
    })
    return `${out.currentWidth}x${out.currentHeight}`
  }
  return res
}

export async function downloadPresentMon(): Promise<void> {
  if (isTauriRuntime()) {
    const msg = await invoke<string>('download_presentmon')
    emitLog('INFO', 'PORTWATCH', msg)
  }
}

export async function startPresentMonCapture(
  durationSec: 60 | 120 | 180,
  onTick?: (elapsed: number, done: boolean) => void,
): Promise<void> {
  if (pmTimer) clearInterval(pmTimer)
  pmRecording = true
  pmElapsed = 0
  pmTarget = durationSec
  if (isTauriRuntime()) {
    await invoke<string>('start_presentmon_capture', { durationSecs: durationSec })
  }
  pmTimer = setInterval(() => {
    pmElapsed += 1
    if (pmElapsed >= pmTarget) {
      if (pmTimer) clearInterval(pmTimer)
      pmTimer = null
      pmRecording = false
      onTick?.(pmTarget, true)
    } else {
      onTick?.(pmElapsed, false)
    }
  }, 1000)
}

export async function stopPresentMonCapture(): Promise<void> {
  if (pmTimer) {
    clearInterval(pmTimer)
    pmTimer = null
  }
  pmRecording = false
  if (isTauriRuntime()) {
    await invoke('stop_presentmon_capture')
  }
}

export async function validateFrametimeLog(
  fileName: string,
): Promise<PortWatchValidationReport> {
  if (isTauriRuntime()) {
    const res = await invoke<BackendCaptureValidation>('validate_frametime_log', {
      path: fileName,
    })
    return {
      fileName: res.fileName,
      passed: res.valid,
      sampleCount: res.frames,
      durationSec: res.durationSecs,
      avgFps: res.durationSecs > 0 ? Math.round((res.frames / res.durationSecs) * 10) / 10 : 0,
      onePercentLow: 0,
      p99FrameTimeMs: 0,
      droppedFrames: 0,
      notes: [res.message],
    }
  }
  return {
    fileName,
    passed: false,
    sampleCount: 0,
    durationSec: 0,
    avgFps: 0,
    onePercentLow: 0,
    p99FrameTimeMs: 0,
    droppedFrames: 0,
    notes: ['Not running in Tauri'],
  }
}

// ============================================================================
// 7. Window, Tray & Event Subscriptions
// ============================================================================
export async function minimizeToTray(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke('minimize_to_tray')
    return
  }
  traySubs.forEach((cb) => cb(true))
}

export function restoreFromTrayPreview(): void {
  traySubs.forEach((cb) => cb(false))
}

export async function quitLauncher(): Promise<void> {
  if (isTauriRuntime()) {
    await invoke('quit_launcher')
  }
}

export async function startWindowDrag(): Promise<void> {
  if (isTauriRuntime()) {
    try {
      await getCurrentWindow().startDragging()
    } catch {
      // handled by data-tauri-drag-region
    }
  }
}

export async function subscribeDownloadProgress(
  cb: (p: DownloadProgress) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<BackendDownloadProgress>('download-progress', (ev) => {
      const p = ev.payload
      cb({
        tag: p.tag,
        stage: p.percent >= 100 ? 'complete' : 'downloading',
        downloadedBytes: p.downloadedBytes,
        totalBytes: p.totalBytes,
        progressPct: Math.round(p.percent),
        speedMBps: Math.round(p.speedMbps * 10) / 10,
      })
    })
  }
  return () => {}
}

export async function subscribeRuntimeLogs(cb: LogCb): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<{ ts: string; lvl: string; msg: string }>('session-log', (ev) => {
      const lvl = ev.payload.lvl.toUpperCase()
      const level: LogLevel =
        lvl === 'ERROR' || lvl === 'ERR' ? 'ERROR' : lvl === 'WARN' ? 'WARN' : 'INFO'
      const entry = emitLog(level, 'RUNTIME', ev.payload.msg)
      cb(entry)
    })
  }
  logSubs.add(cb)
  return () => logSubs.delete(cb)
}

export interface SessionEndedEvent {
  exitCode: number
  elapsedSecs: number
  deviceRemoved: boolean
  nvHeapWarned: boolean
  logPath: string
  lastError: string | null
}

export async function subscribeSettingsSynced(
  onSync: (settings: LauncherSettings, overrides: F10Values) => void,
  onError: (message: string) => void,
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {}
  const unsubscribe = await listen<{ settings: BackendLauncherSettings }>('settings-synced', (ev) => {
    const raw = ev.payload.settings
    if (!acknowledge(raw)) return
    onSync(mapBackendSettingsToUi(raw, cachedBackendPaths), raw.f10Overrides)
  })
  const unsubscribeError = await listen<string>('settings-sync-failed', (ev) => onError(ev.payload))
  return () => {
    unsubscribe()
    unsubscribeError()
  }
}

export function applySyncedF10(current: F10Values, overrides: F10Values): F10Values {
  return projectF10({ ...current, ...overrides })
}

export async function subscribeGameExited(
  cb: (ev: SessionEndedEvent) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<Partial<SessionEndedEvent>>('session-ended', (ev) => {
      const p = ev.payload ?? {}
      cb({
        exitCode: p.exitCode ?? 0,
        elapsedSecs: p.elapsedSecs ?? 0,
        deviceRemoved: Boolean(p.deviceRemoved),
        nvHeapWarned: Boolean(p.nvHeapWarned),
        logPath: p.logPath ?? '',
        lastError: p.lastError ?? null,
      })
    })
  }
  return () => {}
}

export function subscribeTrayPreview(cb: TrayCb): () => void {
  traySubs.add(cb)
  return () => traySubs.delete(cb)
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
  const units = ['B', 'KB', 'MB', 'GB']
  const idx = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
  const val = bytes / 1024 ** idx
  return `${val.toFixed(idx === 0 ? 0 : idx === 3 ? 2 : 1)} ${units[idx]}`
}

// --- VIrage Benchmark Integration ---
export async function getVirageStatus(): Promise<import('@/types/launcher').VirageStatus> {
  if (isTauriRuntime()) {
    return invoke('get_virage_status')
  }
  return {
    installed: false,
    version: 'v1.1.2',
    virageDir: '',
    modsDir: '',
    appExe: '',
    outputsDir: '',
    routes: [],
    running: false,
    missingFiles: ['VIrage-App.exe', 'mods/VIrage.asi'],
  }
}

export async function installVirageBundle(): Promise<import('@/types/launcher').VirageStatus> {
  return invoke('install_virage_bundle')
}

export async function checkVirageIdle(): Promise<import('@/types/launcher').VirageIdleReport> {
  return invoke('check_virage_idle')
}

export async function runVirageBenchmark(
  queue: import('@/types/launcher').VirageRunRequest[],
): Promise<string> {
  return invoke('run_virage_benchmark', { queue })
}

export async function stopVirageBenchmark(): Promise<void> {
  return invoke('stop_virage_benchmark')
}

export async function listVirageResults(): Promise<import('@/types/launcher').VirageResultSummary[]> {
  if (isTauriRuntime()) {
    return invoke('list_virage_results')
  }
  return []
}

export async function verifyVirageResult(
  seriesDir: string,
): Promise<import('@/types/launcher').VirageVerifyOutcome> {
  return invoke('verify_virage_result', { seriesDir })
}

export async function openVirageReport(seriesDirs: string[]): Promise<string> {
  return invoke('open_virage_report', { seriesDirs })
}

export async function exportVirageZip(
  seriesDir: string,
  includeScreenshots: boolean,
): Promise<string> {
  return invoke('export_virage_zip', { seriesDir, includeScreenshots })
}

export async function deleteVirageResult(seriesDir: string): Promise<void> {
  return invoke('delete_virage_result', { seriesDir })
}

export async function subscribeVirageProgress(
  cb: (ev: import('@/types/launcher').VirageProgressEvent) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<import('@/types/launcher').VirageProgressEvent>('virage-progress', (ev) =>
      cb(ev.payload),
    )
  }
  return () => {}
}

export async function subscribeVirageLogs(
  cb: (ev: import('@/types/launcher').VirageLogEvent) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<import('@/types/launcher').VirageLogEvent>('virage-log', (ev) =>
      cb(ev.payload),
    )
  }
  return () => {}
}

export async function subscribeVirageFinished(
  cb: (ev: import('@/types/launcher').VirageFinishedEvent) => void,
): Promise<UnlistenFn> {
  if (isTauriRuntime()) {
    return listen<import('@/types/launcher').VirageFinishedEvent>('virage-finished', (ev) =>
      cb(ev.payload),
    )
  }
  return () => {}
}
