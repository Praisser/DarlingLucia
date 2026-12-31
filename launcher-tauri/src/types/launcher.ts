export type MainTabId = 'play' | 'tuning' | 'mods' | 'sdks' | 'performance' | 'virage'

export type TuningSubTabId = 'visuals' | 'advanced-f10' | 'input'

export type PerformanceSubTabId = 'recap' | 'benchmark' | 'diagnostics'

export type SettingsSubTabId =
  | 'appearance'
  | 'builds'
  | 'device'
  | 'storage'
  | 'env'

export type ThemePresetId = 'pitch-black' | 'twilight-plum' | 'coastal-teal'
export type BackdropPresetId = 'studio-matte' | 'vice-twilight' | 'coastal-night' | 'custom'

export type SpecPresetId = 'auto' | 'low-spec' | 'balanced' | 'high-1440p' | 'testing' | 'custom'
export type ResolutionQuickId = '720p' | '936p' | '1080p' | '1440p' | '3440x1440' | '4k'
export type UpscalerQuickId =
  | 'dlss-perf'
  | 'dlss-balanced'
  | 'dlss-quality'
  | 'dlaa'
  | 'fsr3-perf'
  | 'fsr3-balanced'
  | 'fsr3-quality'
  | 'off'
export type ConsoleProfileId = 'series-s' | 'series-x'
export type DisplayModeId = 'borderless' | 'windowed' | 'fullscreen'
export type FpsCapQuickId = 0 | 30 | 40 | 60 | 90 | 120 | 144 | 1000

export type DlssPresetLetter = 'K' | 'J' | 'E' | 'D' | 'C' | 'A'
export type FgBackendId = 'auto' | 'dlss' | 'fsr' | 'mvfg' | 'ditto' | 'xess'
export type SdkId = 'd3d12' | 'dlss' | 'fsr' | 'mfg' | 'xess' | 'latewarp' | 'sdl3'

export interface AppPaths {
  titleFolder: string
  runtimeExe: string
  dataFolder: string
  savesFolder: string
  cacheFolder: string
  logsFolder: string
}

export interface LauncherSettings {
  // Active build & paths
  activeBuildVersion: string
  githubOwner: string
  githubRepo: string
  paths: AppPaths

  // Quick Settings Dock (synced with F10)
  specPreset: SpecPresetId
  presetRevision: number
  resolution: ResolutionQuickId
  upscaler: UpscalerQuickId
  consoleProfile: ConsoleProfileId
  displayMode: DisplayModeId
  fpsCap: FpsCapQuickId
  rayTracing: boolean
  skipIntro: boolean

  // Appearance & Backdrop
  theme: ThemePresetId
  backdropPreset: BackdropPresetId
  backdropPlaying: boolean
  customBackdropUrl: string | null
  customBackdropType: 'image' | 'video' | null
  customBackdropName: string | null
  backdropBlur: number // 0..24
  backdropDim: number // 20..80
  pauseMediaInGame: boolean
  sidebarPinned: boolean
  destroyWebviewOnLaunch: boolean

  // Device & Low-Latency / Shader Controls
  dynamicWeatherFix: boolean
  nvidiaReflexSleep: boolean
  nvapiCpuVisibleVram: boolean
  dlssPreset: DlssPresetLetter
  dlssRayReconstruction: boolean
  fgBackend: FgBackendId

  // Developer Mode & Child-Process Environment Overrides
  developerMode: boolean
  envOverrides: Record<string, string>
  envRemoved: string[]
}

export interface HardwareInfo {
  gpuName: string
  gpuVendor: 'nvidia' | 'amd' | 'intel'
  vramTotalGb: number
  cpuName: string
  cpuCores: number
  cpuThreads: number
  systemRamGb: number
  commitFreeGb: number
  osVersion: string
  dx12Ultimate: boolean
  freeDiskGb: number
  nvShaderHeapMib: 512 | 1024 | 2048
  dlssdDllPresent: boolean
  pageFileSmall: boolean
  cppRuntime: boolean
  recommendedTier: 'Low Spec' | 'Balanced' | 'High 1440p'
}

export type Sha256State = 'idle' | 'verifying' | 'verified' | 'mismatch'

export type ReadinessStatus = 'pass' | 'warn' | 'fail'

export interface ReadinessCheckItem {
  id: string
  label: string
  detail: string
  status: ReadinessStatus
  actionLabel?: string
  actionId?: string
}

export interface SdkStatus {
  id: SdkId
  name: string
  toolCmd:
    | 'get-d3d12'
    | 'get-dlss'
    | 'get-fsr'
    | 'get-mfg'
    | 'install-xess'
    | 'open-latewarp-folder'
    | 'open-sdl3-folder'
  version: string
  installed: boolean
  sizeMb: number
  description: string
  detectedPath?: string | null
  folderPath?: string | null
}

export interface ModEntry {
  id: string
  name: string
  version: string
  author: string
  category: 'ASI / DLL' | 'Script' | 'Asset Pack' | 'Shader Patch'
  description: string
  fileName: string
  sizeMb: number
  enabled: boolean
}

export interface PreflightReport {
  checks: ReadinessCheckItem[]
  sdks: SdkStatus[]
  mods: ModEntry[]
  shadersWarm: boolean
  shaderCacheMb: number
  runtimeLocked: boolean
  sha256State: Sha256State
  sha256Short: string
}

// --- F10 Graphics Schema (the game's settings table) ---
export type F10Group =
  | 'Display & Picture'
  | 'Upscaling & Frame Gen'
  | 'Camera & FOV'
  | 'World & LOD'
  | 'Shadows & RT'
  | 'Lighting & Volumetrics'
  | 'Textures & Streaming'
  | 'Water, Foliage & Adv.'

export type F10FilterCategory = 'Recommended Levers' | 'All' | F10Group

export type F10ApplyTiming = 'now' | 'reset' | 'start'
export type F10ControlKind = 'toggle' | 'select' | 'slider'

export interface F10Option {
  value: string
  label: string
}

export interface F10ItemSchema {
  key: string
  label: string
  group: F10Group
  kind: F10ControlKind
  defaultValue: string
  recommended?: boolean
  options?: F10Option[]
  min?: number
  max?: number
  step?: number
  unit?: string
  applyTiming: F10ApplyTiming
  perfImpact: 'Low' | 'Medium' | 'High' | 'Extreme'
  iniSection: string
  iniKey: string
  envVar?: string
  description: string
  requiresDlssd?: boolean
}

export type F10Values = Record<string, string>

// --- Controls & Input (controls.ini + menu_style.ini) ---
export type AutoOffOn = 'Auto' | 'Off' | 'On'

export interface ControlsConfig {
  // Mouse & Keyboard (Core)
  inputPriority: 'Auto' | 'Mouse & Keyboard' | 'Controller'
  mouseSensitivity: number // 0.25 .. 3.0
  adsSensitivity: number // 0.25 .. 2.0
  walkScale: number // 0.2 .. 0.8
  keyboardLayout: 'Auto' | 'QWERTY' | 'AZERTY' | 'QWERTZ'
  mouseCameraMode: 'Direct (1:1)' | 'Right-Stick'
  scrollWheelScopeZoom: boolean
  invertMouseY: boolean
  invertMouseWheel: boolean
  aimToggle: boolean
  sprintToggle: boolean
  lmbMelee: boolean

  // Driving, Aircraft & Map
  keyboardDriving: boolean
  vehicleAutoCenter: 'Auto (1.5s hold)' | 'On' | 'Off'
  vehicleAutoCenterDelay: number // 0.5 .. 5.0
  flightMouse: boolean
  invertYFlight: AutoOffOn
  invertYDrag: AutoOffOn
  stickDragRange: number // 100 .. 1200
  mapMouse: boolean
  mapWheelInvert: boolean
  mapDragInvert: boolean
  mapDragSens: number // 0.5 .. 8.0

  // Weapon Wheel & Menus
  menuControls: boolean
  weaponWheelMouse: boolean
  wheelScrollReverse: boolean
  wheelSlotKeys: boolean
  wheelSlotCycle: boolean

  // DualSense & Overlay
  buttonPrompts: 'Auto' | 'Keyboard & Mouse' | 'Xbox' | 'PlayStation'
  adaptiveTriggers: 'Auto' | 'On' | 'Off'
  triggerStrength: 'Strong' | 'Medium' | 'Weak' | 'Off'
  lightbarMode: 'Dynamic' | 'Off' | 'Blue' | 'Red' | 'Amber' | 'Magenta' | 'White'
  dualsenseHaptics: 'Auto' | 'On' | 'Off'
  hapticsGainDb: number // 0 .. 14
  performanceOverlayF3: boolean
  performanceOverlayCompact: boolean
  startupAdvisor: boolean
  stretchToFill: boolean
}

// --- Console, Logs & Telemetry ---
export type LogLevel = 'INFO' | 'WARN' | 'ERROR'

export interface LogEntry {
  id: number
  timestamp: string
  level: LogLevel
  scope: string
  message: string
}

export interface TelemetryPoint {
  sec: number
  fps: number
  onePercentLow: number
  cpuPct: number
  gpuPct: number
  vramMb: number
}

export type BottleneckKind =
  | 'GPU-Bound'
  | 'CPU-Bound'
  | 'Draw/CPU-Bound'
  | 'Balanced'

export interface TelemetryRunSummary {
  id: string
  label: string
  startedAt: string
  durationSec: number
  buildVersion: string
  resolution: string
  upscaler: string
  avgFps: number
  onePercentLow: number
  vramGb: number
  cpuPct: number
  gpuPct: number
  cacheWarm: boolean
  bottleneck: BottleneckKind
}

export interface TelemetryRunDetail extends TelemetryRunSummary {
  samples: TelemetryPoint[]
}

// --- Storage, Builds & Releases ---
export type StorageBucketId = 'cache' | 'logs' | 'builds' | 'saves' | 'mods'

export interface StorageBucket {
  id: StorageBucketId
  label: string
  path: string
  bytes: number
  fileCount: number
}

export interface StorageStats {
  totalBytes: number
  buckets: StorageBucket[]
}

export interface SaveBackup {
  id: string
  epochS: number
  /** The player's own, before a session, or before saves were replaced. */
  kind: 'manual' | 'automatic' | 'replaced'
  bytes: number
}

export interface InstalledBuild {
  version: string
  installedAt: string
  sizeBytes: number
  path: string
  sha256: string
  active: boolean
}

export interface GithubReleaseItem {
  id: number
  tagName: string
  name: string
  publishedAt: string
  sizeBytes: number
  downloadUrl: string
  notes: string
  highlights?: string[]
  isSelfUpdate?: boolean
}

export interface DownloadProgress {
  tag: string
  stage: 'downloading' | 'verifying' | 'extracting' | 'complete'
  downloadedBytes: number
  totalBytes: number
  progressPct: number
  speedMBps: number
}

// --- PortWatch 4K ---
export interface PortWatchCheck {
  id: string
  label: string
  detail: string
  passed: boolean
}

export interface PortWatchStatus {
  mode4kAvailable: boolean
  desktopResolution: string
  originalResolution: string
  gameAt4k: boolean
  qualityUpscaler: boolean
  frameGenOff: boolean
  presentMonInstalled: boolean
  recording: boolean
  recordingElapsedSec: number
  recordingTargetSec: 60 | 120 | 180
  capturesDir: string
  checks: PortWatchCheck[]
}

export interface PortWatchValidationReport {
  fileName: string
  passed: boolean
  sampleCount: number
  durationSec: number
  avgFps: number
  onePercentLow: number
  p99FrameTimeMs: number
  droppedFrames: number
  notes: string[]
}

// --- UI Overlays & Modals ---
export interface HelpPopoverData {
  title: string
  description: string
  recommended?: string
  perfImpact?: string
  iniKey?: string
  envVar?: string
  applyTiming?: F10ApplyTiming
  anchorRect: { top: number; left: number; width: number; height: number }
}

export interface ToastItem {
  id: string
  tone: 'info' | 'success' | 'warn' | 'error'
  title: string
  detail?: string
}

// --- VIrage Benchmark Integration ---
export interface VirageRouteInfo {
  relPath: string
  name: string
  kind: 'flight' | 'track' | string
}

export interface VirageStatus {
  installed: boolean
  version: string
  virageDir: string
  modsDir: string
  appExe: string
  outputsDir: string
  routes: VirageRouteInfo[]
  running: boolean
  missingFiles: string[]
}

export interface VirageIdleReport {
  idle: boolean
  exitCode: number
  summary: string
}

export type VirageRunMode = 'same_session' | 'restart_after_prewarm' | 'fresh_process_per_run'

export interface VirageRunRequest {
  route: string
  preset: string
  measuredRuns: number
  warmupRuns: 'auto' | '0' | '1'
  betweenRunsPauseS: number
  runMode: VirageRunMode
  label: string
  proofScreenshots: boolean
  strictSysPause: boolean
  maxStreamingPauseMs: number
  waitForIdle: boolean
}

export interface VirageProgressEvent {
  running: boolean
  queueIndex: number
  queueTotal: number
  stepIndex: number
  stepTotal: number
  stage: string
  route: string
  preset: string
  seriesDir: string
}

export interface VirageLogEvent {
  level: string
  message: string
}

export interface VirageFinishedEvent {
  cancelled: boolean
  completed: number
  failed: number
  lastSeriesDir: string
  summary: string
}

export interface VirageVerifyOutcome {
  passed: boolean
  exitCode: number
  output: string
}

export interface VirageResultSummary {
  id: string
  name: string
  dir: string
  timestamp: string
  route: string
  preset: string
  label: string
  passCount: number
  validRuns: number
  measuredRuns: number
  hasPrewarm: boolean
  valid: boolean
  invalidReason: string | null
  avgFps: number | null
  low1pctFps: number | null
  low01pctFps: number | null
  p50Ms: number | null
  p95Ms: number | null
  p99Ms: number | null
  worstMs: number | null
  stutterPct: number | null
  hitches50: number
  hitches100: number
  hitches250: number
  peakVramMb: number | null
  seal: string
  rated: boolean
  fgStatus: string
  bgVerdict: string
  upscalers: string[]
  baseProfile: string
  renderSize: string
  outputSize: string
  hasReportHtml: boolean
  reportPath: string
  screenshotsCount: number
}
