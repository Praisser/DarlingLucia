export interface HostHardware {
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

export interface GraphicsConfig {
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
  nvapiCvv?: boolean;
  dlssRayReconstruction?: boolean;
  skipPipelinePrebuild?: boolean;
}

export interface AppearanceConfig {
  backdropMode: string;
  customMediaPath: string;
  blurPx: number;
  dimPercent: number;
  pauseOnMinimize: boolean;
  theme?: string;
}

export interface LastRunStats {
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
  avgCpuPct?: number;
  avgGpuPct?: number;
}

export interface LauncherSettings {
  runtimeExe: string;
  gameDir: string;
  dataDir?: string;
  savesDir?: string;
  cacheDir?: string;
  logsDir?: string;
  allowNativeMods: boolean;
  skipNvHeapPrompt: boolean;
  specProfile: string;
  lastKnownGood: string;
  lastRun?: LastRunStats | null;
  graphics: GraphicsConfig;
  appearance: AppearanceConfig;
  f10Overrides: Record<string, string>;
  envVars?: Record<string, string>;
}

export interface ModEntry {
  file: string;
  sizeKb: number;
  enabled: boolean;
}

export interface PreflightReport {
  runtimeExists: boolean;
  runtimeVersion: string | null;
  gameValid: boolean;
  gameExeFound: string | null;
  defenderLocked: boolean;
  d3d12Installed: boolean;
  dlssInstalled: boolean;
  dlssRrInstalled?: boolean;
  fsrInstalled: boolean;
  mfgInstalled: boolean;
  sdl3Installed: boolean;
  pipelineCacheMb: number | null;
  dstorageCacheMb: number | null;
  savesDir: string;
  logsDir: string;
  mods: ModEntry[];
  issues: string[];
}

export interface ReleaseInfo {
  tag: string;
  name: string;
  publishedAt: string;
  prerelease: boolean;
  body: string;
  htmlUrl: string;
  installerUrl: string | null;
  exeUrl: string | null;
}

export interface InstalledBuild {
  tag: string;
  exePath: string;
}

export interface F10MenuConfig {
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

export interface F10SchemaItem {
  key: string;
  page: string;
  group: string;
  label: string;
  about: string;
  choices: string[];
  when: 'now' | 'reset' | 'start';
  whenNote?: string | null;
  env?: string | null;
  keyLever: boolean;
  recommended?: string | null;
  perfHint?: string | null;
}

export interface StorageBucket {
  id: string;
  label: string;
  bytes: number;
  path: string;
  cleanable: boolean;
}

export interface StorageStats {
  totalBytes: number;
  buckets: StorageBucket[];
}

export interface TelemetryRunSummary {
  id: string;
  fileName: string;
  path: string;
  modifiedEpochS: number;
  sizeBytes: number;
  durationSecs: number;
  avgFps: number;
  onePercentLow: number;
  peakVramMb: number;
  avgCpuPct: number | null;
  avgGpuPct: number | null;
  hasHwSamples?: boolean;
}

export interface TelemetrySample {
  tSec: number;
  fps: number;
  cpuPct: number | null;
  gpuPct: number | null;
  vramMb: number;
  commitMb?: number | null;
  gpuWaitMs?: number | null;
}

export interface TelemetryRunDetail {
  summary: TelemetryRunSummary;
  samples: TelemetrySample[];
}

export interface DisplayStatus {
  currentWidth: number;
  currentHeight: number;
  supports4k: boolean;
  is4kActive: boolean;
  presentmonInstalled: boolean;
  capturesDir: string;
}

export interface AppPaths {
  dataRoot: string;
  installDir: string;
  bundledRuntime: string;
  savesDir?: string;
  logsDir: string;
  cacheDir: string;
  modsDir: string;
  backupsDir: string;
}

export interface LogEntry {
  ts: string;
  lvl: string;
  msg: string;
}

export interface DownloadProgressPayload {
  tag: string;
  downloadedBytes: number;
  totalBytes: number;
  downloadedMb: number;
  totalMb: number;
  speedMbps: number;
  percent: number;
}

export interface CaptureValidation {
  valid: boolean;
  fileName: string;
  frames: number;
  durationSecs: number;
  message: string;
}
