import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import { Cpu, RotateCcw } from 'lucide-react'
import BackdropLayer from '@/components/BackdropLayer'
import CommandPalette, {
  PALETTE_ICONS,
  type CommandItem,
} from '@/components/CommandPalette'
import GlobalModals from '@/components/GlobalModals'
import LauncherSettingsModal from '@/components/LauncherSettingsModal'
import TopBar, { type RevampTabId } from '@/components/TopBar'
import PlayView from '@/components/views/PlayView'
import SystemHubView, { type SystemSectionId } from '@/components/views/SystemHubView'
import TuningView from '@/components/views/TuningView'
import VirageView from '@/components/views/VirageView'
import {
  applyQuickDockToF10,
  buildDefaultF10Values,
  FULL_PICTURE_VRAM_GB,
  PRESET_REVISION,
  buildPresetF10Values,
  countModifiedF10,
  deriveQuickDockPatchFromF10,
  oldPresetRows,
  resolveAutoTier,
  upgradePresetRows,
  readPresetFile,
  serializeSettingsIni,
  writePresetFile,
} from '@/data/f10Schema'
import {
  DEFAULT_CONTROLS,
  DEFAULT_SETTINGS,
  FLUXER_INVITE_URL,
  applyNvShaderHeap,
  cancelDownload,
  cleanPipelineCache,
  moveShaderCache,
  clearBufferedLogs,
  clearOldLogs,
  deleteCachedBuild,
  downloadPresentMon,
  downloadRelease,
  exportPreset,
  fetchGithubReleases,
  getBufferedLogs,
  getPortWatchStatus,
  isFirstRun,
  getStorageStats,
  importBackdrop,
  importBackdropFromPath,
  importPreset,
  launchGame,
  listInstalledBuilds,
  listTelemetryRuns,
  loadF10All,
  loadF10Menu,
  loadSettings,
  minimizeToTray,
  openExternalUrl,
  openFolder,
  parseRunTelemetry,
  quitLauncher,
  readRawLog,
  restoreFromTrayPreview,
  runPreflight,
  runRuntimeTool,
  saveF10Menu,
  saveSettings,
  repairPageFile,
  scanHardware,
  selfUpdateLauncher,
  setWindowsResolution,
  startPresentMonCapture,
  stopGame,
  stopPresentMonCapture,
  subscribeDownloadProgress,
  subscribeGameExited,
  subscribeSettingsSynced,
  applySyncedF10,
  subscribeRuntimeLogs,
  subscribeTrayPreview,
  switchActiveBuild,
  toggleMod,
  importLatewarpDll,
  installXessSdk,
  openLatewarpFolder,
  uninstallSdk,
  validateFrametimeLog,
  verifyOrCacheSha256,
} from '@/lib/tauriBridge'
import type {
  ControlsConfig,
  DownloadProgress,
  F10Values,
  GithubReleaseItem,
  HardwareInfo,
  HelpPopoverData,
  InstalledBuild,
  LauncherSettings,
  LogEntry,
  MainTabId,
  PerformanceSubTabId,
  PortWatchStatus,
  PortWatchValidationReport,
  PreflightReport,
  SdkStatus,
  SettingsSubTabId,
  SpecPresetId,
  StorageStats,
  TelemetryRunDetail,
  TelemetryRunSummary,
  ToastItem,
  TuningSubTabId,
} from '@/types/launcher'

const INITIAL_HARDWARE: HardwareInfo = {
  gpuName: 'Detecting GPU...',
  gpuVendor: 'nvidia',
  vramTotalGb: 8,
  cpuName: 'Detecting CPU...',
  cpuCores: 8,
  cpuThreads: 16,
  systemRamGb: 16,
  commitFreeGb: 16,
  osVersion: 'Windows',
  dx12Ultimate: true,
  freeDiskGb: 0,
  nvShaderHeapMib: 1024,
  dlssdDllPresent: true,
  pageFileSmall: false,
  cppRuntime: true,
  recommendedTier: 'Balanced',
}

const INITIAL_PREFLIGHT: PreflightReport = {
  checks: [],
  sdks: [],
  mods: [],
  shadersWarm: false,
  shaderCacheMb: 42,
  runtimeLocked: false,
  sha256State: 'verified',
  sha256Short: '8e4a92c1f703...e19c5b08',
}

export default function App() {
  const [activeTab, setActiveTab] = useState<MainTabId>('play')
  const [tuningSubTab, setTuningSubTab] = useState<TuningSubTabId>('visuals')
  const [performanceSubTab, setPerformanceSubTab] =
    useState<PerformanceSubTabId>('recap')

  // Riot / Battle.net Launcher Settings Modal
  const [settingsModalOpen, setSettingsModalOpen] = useState(false)
  const [settingsSubTab, setSettingsSubTab] =
    useState<SettingsSubTabId>('appearance')

  // Global Ctrl+K Command Palette & Patch Notes Modal
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false)
  const [patchNotesOpen, setPatchNotesOpen] = useState(false)

  const [settings, setSettings] = useState<LauncherSettings>(DEFAULT_SETTINGS)
  const [f10Values, setF10Values] = useState<F10Values>(() =>
    buildDefaultF10Values(),
  )
  const [controls, setControls] = useState<ControlsConfig>(DEFAULT_CONTROLS)
  const [hardware, setHardware] = useState<HardwareInfo>(INITIAL_HARDWARE)
  const [preflight, setPreflight] = useState<PreflightReport>(INITIAL_PREFLIGHT)
  const [storage, setStorage] = useState<StorageStats | null>(null)
  const [installedBuilds, setInstalledBuilds] = useState<InstalledBuild[]>([])
  const [releases, setReleases] = useState<GithubReleaseItem[]>([])
  const [firstRun, setFirstRun] = useState(false)
  const [oldPreset, setOldPreset] = useState(false)
  const [portWatch, setPortWatch] = useState<PortWatchStatus | null>(null)
  const [validationReport, setValidationReport] =
    useState<PortWatchValidationReport | null>(null)

  const [telemetryRuns, setTelemetryRuns] = useState<TelemetryRunSummary[]>([])
  const [activeTelemetryRun, setActiveTelemetryRun] =
    useState<TelemetryRunDetail | null>(null)
  const [logs, setLogs] = useState<LogEntry[]>(() => getBufferedLogs())

  // Transient states
  const [saveStatus, setSaveStatus] = useState<'idle' | 'saving' | 'saved'>('saved')
  const [isRefreshingPreflight, setIsRefreshingPreflight] = useState(false)
  const [busyPreflightAction, setBusyPreflightAction] = useState<string | null>(null)
  const [busyToolCmd, setBusyToolCmd] = useState<string | null>(null)
  const [movingCache, setMovingCache] = useState(false)
  const [isWarmingShaders, setIsWarmingShaders] = useState(false)
  const [isZippingLogs, setIsZippingLogs] = useState(false)
  const [isSelfUpdating, setIsSelfUpdating] = useState(false)
  const [downloadingTag, setDownloadingTag] = useState<string | null>(null)
  const [downloadProgress, setDownloadProgress] =
    useState<DownloadProgress | null>(null)

  // Game Session & Launch Stage
  const [launchStage, setLaunchStage] = useState<string | null>(null)
  const [isGameRunning, setIsGameRunning] = useState(false)
  const [sessionSeconds, setSessionSeconds] = useState(0)
  const [destroyedToTray, setDestroyedToTray] = useState(false)
  const [isDragOver, setIsDragOver] = useState(false)

  // Modals & Popovers
  const [helpPopover, setHelpPopover] = useState<HelpPopoverData | null>(null)
  const [iniPreviewText, setIniPreviewText] = useState<string | null>(null)
  const [nvHeapModalOpen, setNvHeapModalOpen] = useState(false)
  const [confirmUninstallSdk, setConfirmUninstallSdk] =
    useState<SdkStatus | null>(null)
  const [confirmDeleteBuild, setConfirmDeleteBuild] =
    useState<InstalledBuild | null>(null)
  const [toasts, setToasts] = useState<ToastItem[]>([])

  const saveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  const pushToast = useCallback(
    (tone: ToastItem['tone'], title: string, detail?: string) => {
      const id = `${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
      setToasts((prev) => [...prev.slice(-3), { id, tone, title, detail }])
      setTimeout(() => {
        setToasts((prev) => prev.filter((t) => t.id !== id))
      }, 3600)
    },
    [],
  )

  const pulseSavedIndicator = useCallback(() => {
    setSaveStatus('saving')
    if (saveTimerRef.current) clearTimeout(saveTimerRef.current)
    saveTimerRef.current = setTimeout(() => {
      setSaveStatus('saved')
    }, 320)
  }, [])

  const refreshAllDiagnostics = useCallback(
    async (cfg: LauncherSettings, f10: F10Values) => {
      setIsRefreshingPreflight(true)
      try {
        const [pf, st, pw] = await Promise.all([
          runPreflight(cfg, f10),
          getStorageStats(),
          getPortWatchStatus(cfg, f10),
        ])
        setPreflight(pf)
        setStorage(st)
        setPortWatch(pw)
      } finally {
        setIsRefreshingPreflight(false)
      }
    },
    [],
  )

  // Bootstrap: Phase 1 (instant local config) + Phase 2 (non-blocking background scans)
  useEffect(() => {
    let mounted = true

    async function init() {
      setIsRefreshingPreflight(true)

      // Phase 1: Fast local config only (<150ms) so UI is immediately interactive
      const [loadedCfg, loadedControls] = await Promise.all([loadSettings(), loadF10Menu()])
      const [loadedF10, builds] = await Promise.all([loadF10All(loadedCfg), listInstalledBuilds()])
      const active = builds.find((b) => b.active)
      if (active) loadedCfg.activeBuildVersion = active.version
      if (!mounted) return

      setSettings(loadedCfg)
      setF10Values(loadedF10)
      setControls(loadedControls)
      setInstalledBuilds(builds)

      // Phase 2: Fire slower hardware, preflight, GitHub, telemetry, and storage scans
      // independently in the background so nothing blocks the launcher.
      void scanHardware()
        .then(async (hw) => {
          if (!mounted) return
          setHardware(hw)
          const pf = await runPreflight(loadedCfg, loadedF10)
          if (!mounted) return
          setPreflight(pf)
          setFirstRun(isFirstRun())
          setOldPreset(!isFirstRun() && loadedCfg.presetRevision < PRESET_REVISION)
        })
        .catch(() => {})
        .finally(() => {
          if (mounted) setIsRefreshingPreflight(false)
        })

      void fetchGithubReleases()
        .then((rels) => {
          if (mounted) setReleases(rels)
        })
        .catch(() => {})

      void listTelemetryRuns()
        .then(async (runs) => {
          if (!mounted) return
          setTelemetryRuns(runs)
          if (runs[0]) {
            const detail = await parseRunTelemetry(runs[0].id).catch(() => null)
            if (mounted && detail) setActiveTelemetryRun(detail)
          }
        })
        .catch(() => {})

      void getPortWatchStatus(loadedCfg, loadedF10)
        .then((pw) => {
          if (mounted) setPortWatch(pw)
        })
        .catch(() => {})

      void getStorageStats()
        .then((st) => {
          if (mounted) setStorage(st)
        })
        .catch(() => {})
    }

    void init().catch((error) => {
      if (mounted) {
        setIsRefreshingPreflight(false)
        pushToast('error', 'Could not load settings', String(error))
      }
    })

    let unsubProg: (() => void) | undefined
    let unsubLogs: (() => void) | undefined
    let unsubExit: (() => void) | undefined
    const sync = subscribeSettingsSynced(
      (saved, overrides) => {
        if (!mounted) return
        setSettings(saved)
        setF10Values((current) => applySyncedF10(current, overrides))
      },
      (message) => pushToast('error', 'Could not save session settings', message),
    )

    void subscribeDownloadProgress((p) => setDownloadProgress(p)).then((u) => {
      unsubProg = u
    })
    void subscribeRuntimeLogs((entry) => {
      setLogs((prev) => [...prev.slice(-599), entry])
    }).then((u) => {
      unsubLogs = u
    })
    void subscribeGameExited((ev) => {
      setIsGameRunning(false)
      if (ev.deviceRemoved) {
        pushToast(
          'error',
          'GPU Device Removed (0x887A0005)',
          ev.nvHeapWarned
            ? 'Raise NVIDIA Shader Heap to 1024+ MiB in Play → Readiness'
            : ev.lastError || 'Check Performance → Logs for crash details',
        )
      } else if (ev.exitCode !== 0) {
        const codeStr =
          ev.exitCode < 0 || ev.exitCode > 0xffff
            ? `0x${(ev.exitCode >>> 0).toString(16).toUpperCase().padStart(8, '0')}`
            : String(ev.exitCode)
        pushToast(
          'error',
          `Session Failed (exit ${codeStr})`,
          ev.lastError
            ? `${ev.lastError} — share your log on Fluxer if this persists`
            : 'Open Performance → Logs and share your session log on Fluxer for help',
        )
      } else if (ev.elapsedSecs < 3 && ev.lastError) {
        pushToast('error', 'Session Exited Immediately', ev.lastError)
      } else {
        pushToast('info', 'Session Ended')
      }
    }).then((u) => {
      unsubExit = u
    })

    const unsubTray = subscribeTrayPreview((destroyed) => {
      setDestroyedToTray(destroyed)
    })

    return () => {
      mounted = false
      unsubProg?.()
      unsubLogs?.()
      unsubExit?.()
      void sync.then((unsubscribe) => unsubscribe())
      unsubTray()
    }
  }, [pushToast])

  // Live MM:SS Timer
  useEffect(() => {
    if (!isGameRunning) {
      setSessionSeconds(0)
      return
    }
    const id = setInterval(() => {
      setSessionSeconds((s) => s + 1)
    }, 1000)
    return () => clearInterval(id)
  }, [isGameRunning])

  // Global Hotkeys: Ctrl+K (Command Palette) & F11 (PresentMon Capture)
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setCommandPaletteOpen((p) => !p)
        return
      }

      if (e.key === 'F11') {
        e.preventDefault()
        if (portWatch?.recording) {
          void stopPresentMonCapture().then(async () => {
            const pw = await getPortWatchStatus(settings, f10Values)
            setPortWatch(pw)
            pushToast('success', 'Frame-Time Capture Saved')
          })
        } else {
          void startPresentMonCapture(60, async (_elapsed, done) => {
            const pw = await getPortWatchStatus(settings, f10Values)
            setPortWatch(pw)
            if (done) {
              pushToast('success', '60s Capture Complete')
            }
          }).then(async () => {
            const pw = await getPortWatchStatus(settings, f10Values)
            setPortWatch(pw)
            pushToast('info', 'Recording 60s Frame Times (Press F11 to stop)')
          })
        }
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [f10Values, portWatch?.recording, pushToast, settings])

  const sessionElapsedFormatted = useMemo(() => {
    const mins = String(Math.floor(sessionSeconds / 60)).padStart(2, '0')
    const secs = String(sessionSeconds % 60).padStart(2, '0')
    return `${mins}:${secs}`
  }, [sessionSeconds])

  const modifiedF10Count = useMemo(
    () => countModifiedF10(f10Values),
    [f10Values],
  )

  const enabledModsCount = useMemo(
    () => preflight.mods.filter((m) => m.enabled).length,
    [preflight.mods],
  )

  const newerReleaseTag = useMemo(() => {
    const latest = releases[0]
    if (!latest) return null
    return latest.tagName !== settings.activeBuildVersion ? latest.tagName : null
  }, [releases, settings.activeBuildVersion])

  const persist = useCallback(async (write: Promise<void>) => {
    try {
      await write
      pulseSavedIndicator()
      return true
    } catch (error) {
      pushToast('error', 'Could not save settings', String(error))
      return false
    }
  }, [pulseSavedIndicator, pushToast])

  // Handlers
  const handleUpdateSettings = useCallback(
    async (patch: Partial<LauncherSettings>) => {
      const next: LauncherSettings = { ...settings, ...patch }
      const nextF10 = applyQuickDockToF10(f10Values, next, settings)
      setSettings(next)
      setF10Values(nextF10)
      if (!(await persist(saveSettings(next, nextF10, settings, f10Values)))) return
      await refreshAllDiagnostics(next, nextF10)
    },
    [f10Values, persist, refreshAllDiagnostics, settings],
  )

  const hwCtx = useMemo(() => {
    const mfgInstalled = preflight.sdks.some((s) => s.id === 'mfg' && s.installed)
    const dlssInstalled = preflight.sdks.some((s) => s.id === 'dlss' && s.installed)
    return {
      vramTotalGb: hardware.vramTotalGb,
      systemRamGb: hardware.systemRamGb,
      gpuVendor: hardware.gpuVendor,
      cpuThreads: hardware.cpuThreads,
      mfgReady: hardware.gpuVendor === 'nvidia' && mfgInstalled && dlssInstalled,
    }
  }, [hardware.cpuThreads, hardware.gpuVendor, hardware.systemRamGb, hardware.vramTotalGb, preflight.sdks])

  const handleSelectSpecPreset = useCallback(
    async (preset: SpecPresetId) => {
      if (preset === 'custom') {
        const nextSettings: LauncherSettings = { ...settings, specPreset: 'custom' }
        setSettings(nextSettings)
        if (!(await persist(saveSettings(nextSettings, f10Values, settings, f10Values)))) return
        await refreshAllDiagnostics(nextSettings, f10Values)
        pushToast('info', 'Profile set to CUSTOM', 'Current graphics settings kept.')
        return
      }
      const effective = preset === 'auto' ? resolveAutoTier(hwCtx) : preset
      const nextF10 = buildPresetF10Values(preset, hwCtx)
      const nextSettings: LauncherSettings = {
        ...settings,
        rayTracing: true,
        dlssRayReconstruction: nextF10.dlss_rr !== 'off' && settings.dlssRayReconstruction,
        fgBackend: nextF10.frame_generator === 'dlss' ? 'dlss' : 'auto',
      }
      for (const key of ['resolution', 'frame_rate', 'upscaler', 'console']) {
        Object.assign(nextSettings, deriveQuickDockPatchFromF10(key, nextF10[key], nextF10))
      }
      nextSettings.specPreset = preset
      nextSettings.presetRevision = PRESET_REVISION
      nextF10.dlss_rr = nextSettings.dlssRayReconstruction ? 'on' : 'off'
      // Presets set quality. Window, language, HUD/overlay, input, backend version,
      // camera, and tone preferences stay as chosen by the user.
      nextF10.display_mode = settings.displayMode
      nextF10.nvapi_cvv = settings.nvapiCpuVisibleVram ? 'on' : 'off'
      for (const keepKey of [
        'language',
        'perf_overlay',
        'perf_overlay_compact',
        'advisor',
        'stretch',
        'ds_trigger_strength',
        'haptics_gain',
        'fg_backend',
        'fsr_version',
        'fsr_fg_version',
      ]) {
        if (f10Values[keepKey] !== undefined) nextF10[keepKey] = f10Values[keepKey]
      }
      if (preset !== 'testing') {
        for (const key of Object.keys(nextF10)) {
          if (/^(fov_|first_person$|gamma$|exposure$)/.test(key)) nextF10[key] = f10Values[key] ?? nextF10[key]
        }
      }
      setSettings(nextSettings)
      setF10Values(nextF10)
      if (!(await persist(saveSettings(nextSettings, nextF10, settings)))) return
      await refreshAllDiagnostics(nextSettings, nextF10)
      const tierNote =
        preset === 'auto'
          ? `AUTO (${effective.toUpperCase()} · ${hardware.vramTotalGb} GB VRAM)`
          : preset.toUpperCase()
      pushToast('info', `Profile switched to ${tierNote}`)
      if (preset === 'testing' && hardware.vramTotalGb < 12) {
        pushToast(
          'warn',
          '4K output wants 12 GB of video memory',
          `This card has ${hardware.vramTotalGb} GB: expect low frame rates.`,
        )
      }
    },
    [f10Values, hardware.vramTotalGb, hwCtx, persist, pushToast, refreshAllDiagnostics, settings],
  )

  const handleExportPreset = useCallback(async () => {
    try {
      if (await exportPreset(writePresetFile(f10Values, settings))) {
        pushToast('success', 'Preset exported')
      }
    } catch (err) {
      pushToast('error', 'Export Failed', String(err))
    }
  }, [f10Values, pushToast, settings])

  const handleImportPreset = useCallback(async () => {
    try {
      const text = await importPreset()
      if (text === null) return
      const preset = readPresetFile(text, f10Values, settings)
      const nextF10 = preset.values
      const nextSettings: LauncherSettings = {
        ...settings,
        rayTracing: preset.rayTracing,
        dlssPreset: preset.dlssPreset,
      }
      for (const key of Object.keys(nextF10)) {
        Object.assign(nextSettings, deriveQuickDockPatchFromF10(key, nextF10[key], nextF10))
      }
      nextSettings.presetRevision = PRESET_REVISION
      setSettings(nextSettings)
      setF10Values(nextF10)
      if (!(await persist(saveSettings(nextSettings, nextF10, settings, f10Values)))) return
      await refreshAllDiagnostics(nextSettings, nextF10)
      pushToast(
        'success',
        'Preset imported',
        preset.left > 0 ? `${preset.left} settings are unknown to this version and were left out.` : undefined,
      )
    } catch (err) {
      pushToast('error', 'Import Failed', err instanceof Error ? err.message : String(err))
    }
  }, [f10Values, persist, pushToast, refreshAllDiagnostics, settings])

  // A preset saved by an older version keeps rows that presets no longer lower.
  // Settings the player tuned are only told about it, once. Smaller cards stay
  // as they are: a fuller picture could run them out of memory.
  useEffect(() => {
    if (!oldPreset) return
    setOldPreset(false)
    const custom = settings.specPreset === 'custom'
    const roomy = hwCtx.vramTotalGb >= FULL_PICTURE_VRAM_GB
    const nextF10 =
      custom || !roomy ? f10Values : upgradePresetRows(f10Values, settings.specPreset, hwCtx)
    const raised = Object.keys(nextF10).filter((key) => nextF10[key] !== f10Values[key]).length
    const next: LauncherSettings = { ...settings, presetRevision: PRESET_REVISION }
    setSettings(next)
    setF10Values(nextF10)
    void persist(saveSettings(next, nextF10, settings, f10Values)).then((saved) => {
      if (!saved) return
      if (raised > 0) {
        pushToast('info', 'Your preset was updated', `${raised} picture settings now use this version's values.`)
      } else if (custom && roomy && oldPresetRows(f10Values).length >= 5) {
        pushToast(
          'info',
          'Some picture settings are low',
          'If they came from an older preset, choose a preset again in Graphics for a fuller picture.',
        )
      }
    })
  }, [f10Values, hwCtx, oldPreset, persist, pushToast, settings])

  // A new install starts on Auto, so give it Auto's settings for this PC.
  useEffect(() => {
    if (!firstRun) return
    setFirstRun(false)
    void handleSelectSpecPreset('auto')
  }, [firstRun, handleSelectSpecPreset])

  const handleChangeF10Value = useCallback(
    async (key: string, value: string) => {
      const nextF10: F10Values = { ...f10Values, [key]: value }
      const dockPatch = deriveQuickDockPatchFromF10(key, value, nextF10)
      const nextSettings: LauncherSettings = { ...settings, ...dockPatch }
      setF10Values(nextF10)
      setSettings(nextSettings)
      if (!(await persist(saveSettings(nextSettings, nextF10, settings, f10Values)))) return
      await refreshAllDiagnostics(nextSettings, nextF10)
    },
    [f10Values, persist, refreshAllDiagnostics, settings],
  )

  const handleUpdateControls = useCallback(
    async (patch: Partial<ControlsConfig>) => {
      const next: ControlsConfig = { ...controls, ...patch }
      setControls(next)
      if (!(await persist(saveF10Menu(next)))) return
    },
    [controls, persist],
  )

  const handlePlayOrStop = useCallback(async () => {
    if (isGameRunning) {
      await stopGame().catch((err) => {
        pushToast('error', 'Stop Failed', String(err))
      })
      setIsGameRunning(false)
      return
    }
    if (!settings.paths.titleFolder?.trim()) {
      setSettingsSubTab('builds')
      setSettingsModalOpen(true)
      pushToast('info', 'Select Game Folder', 'Choose your game folder under Updates & Builds -> Paths first.')
      return
    }
    setLaunchStage('Syncing display profile & launching...')
    try {
      await launchGame()
      setIsGameRunning(true)
    } catch (err) {
      pushToast('error', 'Launch Failed', String(err))
      setIsGameRunning(false)
    } finally {
      setLaunchStage(null)
    }
  }, [isGameRunning, pushToast, settings.paths.titleFolder])

  const handleWarmShaders = useCallback(async () => {
    setIsWarmingShaders(true)
    try {
      const msg = await runRuntimeTool('warm-shaders')
      await refreshAllDiagnostics(settings, f10Values)
      pushToast('success', 'Shaders Pre-warmed', msg)
    } catch (err) {
      pushToast('error', 'Shader Pre-warm Failed', String(err))
    } finally {
      setIsWarmingShaders(false)
    }
  }, [f10Values, pushToast, refreshAllDiagnostics, settings])

  const handleVerifySha256 = useCallback(async () => {
    try {
      await verifyOrCacheSha256()
      await refreshAllDiagnostics(settings, f10Values)
      pushToast('success', 'Game Files Verified', 'SHA-256 checksum matches manifest')
    } catch (err) {
      await refreshAllDiagnostics(settings, f10Values).catch(() => {})
      pushToast('error', 'Verification Failed', String(err))
    }
  }, [f10Values, pushToast, refreshAllDiagnostics, settings])

  const handleRunPreflightAction = useCallback(
    async (actionId: string) => {
      if (actionId === 'fix-nv-heap') {
        setNvHeapModalOpen(true)
        return
      }
      if (
        actionId === 'set-runtime-path' ||
        actionId === 'select-title-folder'
      ) {
        setSettingsSubTab('builds')
        setSettingsModalOpen(true)
        return
      }
      if (actionId === 'use-auto-preset') {
        await handleSelectSpecPreset('auto')
        return
      }
      if (actionId === 'apply-low-spec') {
        await handleSelectSpecPreset('low-spec')
        return
      }
      if (actionId === 'stream-budget-auto') {
        await handleChangeF10Value('stream_budget', 'auto')
        return
      }

      setBusyPreflightAction(actionId)
      try {
        if (actionId === 'get-cpp-runtime') {
          await openExternalUrl('https://aka.ms/vs/17/release/vc_redist.x64.exe')
          pushToast('info', 'Run the file your browser downloads', 'Then start the launcher again.')
          return
        }
        if (actionId === 'repair-page-file') {
          const message = await repairPageFile()
          setHardware(await scanHardware())
          await refreshAllDiagnostics(settings, f10Values)
          pushToast('success', 'Page file repaired', message)
          return
        }
        if (actionId === 'verify-sha256') {
          await verifyOrCacheSha256()
        } else if (actionId === 'warm-shaders') {
          await runRuntimeTool('warm-shaders')
        } else if (actionId === 'install-d3d12') {
          await runRuntimeTool('get-d3d12')
        } else if (actionId === 'install-dlss') {
          await runRuntimeTool('get-dlss')
        } else if (actionId === 'install-fsr') {
          await runRuntimeTool('get-fsr')
        }
        await refreshAllDiagnostics(settings, f10Values)
        pushToast('success', 'Optimization Applied')
      } catch (err) {
        pushToast('error', 'Action Failed', String(err))
      } finally {
        setBusyPreflightAction(null)
      }
    },
    [
      f10Values,
      handleChangeF10Value,
      handleSelectSpecPreset,
      pushToast,
      refreshAllDiagnostics,
      settings,
    ],
  )

  const handleImportBackdropFile = useCallback(
    async (file: File) => {
      if (!/\.(png|jpe?g|webp|mp4|webm)$/i.test(file.name)) {
        pushToast('warn', 'Unsupported Media', 'Use PNG, JPG, WebP, MP4, or WebM')
        return
      }
      const imported = await importBackdrop(file)
      await handleUpdateSettings({
        backdropPreset: 'custom',
        customBackdropUrl: imported.url,
        customBackdropType: imported.mediaType,
        customBackdropName: imported.name,
        backdropPlaying: true,
      })
      pushToast('success', 'Wallpaper Updated', imported.name)
    },
    [handleUpdateSettings, pushToast],
  )

  const handleImportBackdropPath = useCallback(
    async (filePath: string) => {
      try {
        const imported = await importBackdropFromPath(filePath)
        await handleUpdateSettings({
          backdropPreset: 'custom',
          customBackdropUrl: imported.url,
          customBackdropType: imported.mediaType,
          customBackdropName: imported.name,
          backdropPlaying: true,
        })
        pushToast('success', 'Wallpaper Updated', imported.name)
      } catch (err) {
        pushToast('error', 'Wallpaper Import Failed', String(err))
      }
    },
    [handleUpdateSettings, pushToast],
  )

  const handleSelfUpdate = useCallback(async () => {
    if (!newerReleaseTag) return
    setIsSelfUpdating(true)
    setDownloadingTag(newerReleaseTag)
    try {
      await selfUpdateLauncher(newerReleaseTag)
      pushToast('info', 'Update started', 'The installer will run after the launcher closes.')
    } catch (err) {
      const msg = String(err)
      if (/cancel/i.test(msg)) {
        pushToast('warn', 'Update Cancelled')
      } else if (msg.startsWith('Portable copy:')) {
        pushToast('info', 'Get the new ZIP', msg)
      } else {
        pushToast('error', 'Update Failed', msg)
      }
    } finally {
      setIsSelfUpdating(false)
      setDownloadingTag(null)
      setDownloadProgress(null)
    }
  }, [newerReleaseTag, pushToast])

  const handleDownloadReleaseItem = useCallback(
    async (rel: GithubReleaseItem) => {
      setDownloadingTag(rel.tagName)
      try {
        const result = await downloadRelease(rel)
        if (result.kind === 'installer') {
          pushToast('info', 'Installer started', 'Complete setup to use the new version.')
          return
        }
        setSettings((current) => ({
          ...current, activeBuildVersion: rel.tagName,
          paths: { ...current.paths, runtimeExe: result.path },
        }))
        setInstalledBuilds(result.builds)
        pushToast('success', `Installed ${rel.tagName}`)
      } catch (err) {
        const msg = String(err)
        if (/cancel/i.test(msg)) {
          pushToast('warn', 'Download Cancelled')
        } else if (msg.startsWith('Portable copy:')) {
          pushToast('info', 'Get the new ZIP', msg)
        } else {
          pushToast('error', 'Download Failed', msg)
        }
      } finally {
        setDownloadingTag(null)
        setDownloadProgress(null)
      }
    },
    [pushToast],
  )

  const paletteActions = useMemo<CommandItem[]>(
    () => [
      {
        id: 'act-play',
        label: isGameRunning ? 'Stop Current Session' : 'Play Darling Lucia',
        category: 'Action',
        icon: PALETTE_ICONS.Play,
        onSelect: () => void handlePlayOrStop(),
      },
      {
        id: 'act-shaders',
        label: 'Pre-warm Shaders',
        category: 'Optimization',
        icon: PALETTE_ICONS.Flame,
        onSelect: () => void handleWarmShaders(),
      },
      {
        id: 'act-verify',
        label: 'Verify Game Files (SHA-256)',
        category: 'Maintenance',
        icon: PALETTE_ICONS.ShieldCheck,
        onSelect: () => void handleVerifySha256(),
      },
      {
        id: 'act-heap',
        label: 'Configure NVIDIA Driver Shader Cache',
        category: 'Optimization',
        icon: PALETTE_ICONS.Settings,
        onSelect: () => setNvHeapModalOpen(true),
      },
      {
        id: 'act-skip-intro',
        label: settings.skipIntro
          ? 'Disable Skip Startup Intro (Watch Intro)'
          : 'Enable Skip Startup Intro',
        category: 'Visuals & Startup',
        icon: PALETTE_ICONS.SlidersHorizontal,
        onSelect: () => {
          const next = !settings.skipIntro
          void handleUpdateSettings({ skipIntro: next })
          pushToast(
            'info',
            next ? 'Startup Intro Skipped' : 'Startup Intro Restored',
          )
        },
      },
      {
        id: 'nav-visuals',
        label: 'Game Tuning · Visuals & Display',
        category: 'Navigation',
        icon: PALETTE_ICONS.SlidersHorizontal,
        onSelect: () => {
          setActiveTab('tuning')
          setTuningSubTab('visuals')
        },
      },
      {
        id: 'nav-f10',
        label: 'Advanced Engine Parameters',
        category: 'Navigation',
        icon: PALETTE_ICONS.SlidersHorizontal,
        onSelect: () => {
          setActiveTab('tuning')
          setTuningSubTab('advanced-f10')
        },
      },
      {
        id: 'nav-input',
        label: 'Game Tuning · Controller & DualSense',
        category: 'Navigation',
        icon: PALETTE_ICONS.SlidersHorizontal,
        onSelect: () => {
          setActiveTab('tuning')
          setTuningSubTab('input')
        },
      },
      {
        id: 'nav-mods',
        label: 'Manage Add-ons',
        category: 'Navigation',
        icon: PALETTE_ICONS.Boxes,
        onSelect: () => setActiveTab('mods'),
      },
      {
        id: 'nav-perf',
        label: 'Session Performance & 4K Capture',
        category: 'Navigation',
        icon: PALETTE_ICONS.Activity,
        onSelect: () => setActiveTab('performance'),
      },
      {
        id: 'nav-settings',
        label: 'Open Launcher Settings',
        category: 'Settings',
        icon: PALETTE_ICONS.Settings,
        onSelect: () => setSettingsModalOpen(true),
      },
    ],
    [
      handlePlayOrStop,
      handleUpdateSettings,
      handleVerifySha256,
      handleWarmShaders,
      isGameRunning,
      pushToast,
      settings.skipIntro,
    ],
  )

  // Low-RAM System Tray Preview State
  if (destroyedToTray) {
    return (
      <div className="min-h-screen w-full bg-[#0a0a0a] text-[#ededed] flex items-center justify-center p-4">
        <motion.div
          initial={{ opacity: 0, scale: 0.97, y: 6 }}
          animate={{ opacity: 1, scale: 1, y: 0 }}
          className="w-full max-w-md rounded-2xl bg-[#141414] border border-[#242424] p-6 text-center space-y-4 shadow-2xl"
        >
          <div className="mx-auto w-11 h-11 rounded-xl bg-[#0d0d0d] border border-[#262626] flex items-center justify-center">
            <Cpu className="w-5 h-5 text-emerald-400" />
          </div>
          <div className="space-y-1">
            <h2 className="text-[16px] font-semibold text-white">
              Minimized to System Tray
            </h2>
            <p className="text-[12.5px] text-[#888888]">
              {isGameRunning
                ? `In game (${sessionElapsedFormatted}) · UI memory released (~4.8 MB active).`
                : 'Launcher UI window closed to conserve system memory.'}
            </p>
          </div>
          <button
            type="button"
            onClick={restoreFromTrayPreview}
            className="h-9.5 px-4 rounded-xl bg-[#ededed] hover:bg-white text-[#0a0a0a] font-semibold text-[12.5px] inline-flex items-center gap-2 cursor-pointer"
          >
            <RotateCcw className="w-3.5 h-3.5" />
            <span>Reopen Launcher</span>
          </button>
        </motion.div>
      </div>
    )
  }

  return (
    <div
      data-theme={settings.theme}
      onDragOver={(e) => {
        e.preventDefault()
        if (!isDragOver) setIsDragOver(true)
      }}
      onDragLeave={(e) => {
        if (e.currentTarget === e.target) setIsDragOver(false)
      }}
      onDrop={(e) => {
        e.preventDefault()
        setIsDragOver(false)
        const file = e.dataTransfer.files?.[0]
        if (file) void handleImportBackdropFile(file)
      }}
      className="relative h-screen w-screen overflow-hidden bg-[#07080c] text-[#f4f4f5] flex flex-col"
    >
      <BackdropLayer
        activeTabIsPlay={activeTab === 'play'}
        settings={settings}
        isGameRunning={isGameRunning}
        isDragOver={isDragOver}
      />

      <TopBar
        activeTab={
          activeTab === 'play'
            ? 'play'
            : activeTab === 'tuning'
              ? 'graphics'
              : activeTab === 'virage'
                ? 'virage'
                : 'system'
        }
        onSelectTab={(tab: RevampTabId) => {
          if (tab === 'play') setActiveTab('play')
          else if (tab === 'graphics') setActiveTab('tuning')
          else if (tab === 'virage') setActiveTab('virage')
          else setActiveTab('sdks')
        }}
        hardware={hardware}
        versionLabel={settings.activeBuildVersion || 'v2.5.7'}
        actionableChecksCount={preflight.checks.filter((c) => c.status !== 'pass').length}
        newerReleaseTag={newerReleaseTag}
        isSelfUpdating={isSelfUpdating}
        saveStatus={saveStatus}
        isGameRunning={isGameRunning}
        sessionElapsedFormatted={sessionElapsedFormatted}
        onQuickPlayStop={() => void handlePlayOrStop()}
        onSelfUpdate={() => void handleSelfUpdate()}
        onOpenCommandPalette={() => setCommandPaletteOpen(true)}
        onOpenSettingsModal={() => setSettingsModalOpen(true)}
        onMinimizeToTray={() => void minimizeToTray()}
        onClose={() => void quitLauncher()}
      />

      <div className="relative z-10 flex-1 min-h-0 flex overflow-hidden">
        <main className="flex-1 min-w-0 h-full overflow-hidden">
          <AnimatePresence mode="wait">
            <motion.div
              key={
                activeTab === 'play'
                  ? 'play'
                  : activeTab === 'tuning'
                    ? 'graphics'
                    : activeTab === 'virage'
                      ? 'virage'
                      : 'system'
              }
              initial={{ opacity: 0, y: 4 }}
              animate={{ opacity: 1, y: 0 }}
              exit={{ opacity: 0, y: -4 }}
              transition={{ duration: 0.14, ease: 'easeOut' }}
              className="h-full w-full"
            >
              {activeTab === 'play' && (
                <PlayView
                  settings={settings}
                  hardware={hardware}
                  modifiedF10Count={modifiedF10Count}
                  preflight={preflight}
                  latestRelease={releases[0] ?? null}
                  lastRun={telemetryRuns[0] ?? null}
                  lastRunSamples={activeTelemetryRun?.samples ?? []}
                  isRefreshingPreflight={isRefreshingPreflight}
                  busyPreflightAction={busyPreflightAction}
                  isGameRunning={isGameRunning}
                  launchStage={launchStage}
                  isWarmingShaders={isWarmingShaders}
                  sessionElapsedFormatted={sessionElapsedFormatted}
                  onRefreshPreflight={() =>
                    void refreshAllDiagnostics(settings, f10Values)
                  }
                  onRunPreflightAction={(id) => void handleRunPreflightAction(id)}
                  onUpdateQuickDock={(patch) => void handleUpdateSettings(patch)}
                  onSelectSpecPreset={(p) => void handleSelectSpecPreset(p)}
                  onEnableWeatherFix={() => {
                    void handleUpdateSettings({ dynamicWeatherFix: true })
                    pushToast('success', 'Interior Lighting Fix Enabled')
                  }}
                  onOpenHelp={setHelpPopover}
                  onVerifySha256={() => void handleVerifySha256()}
                  onOpenGameFolder={() => {
                    if (!settings.paths.titleFolder?.trim()) {
                      setSettingsSubTab('builds')
                      setSettingsModalOpen(true)
                      pushToast('info', 'Select Game Folder', 'Set your game folder in Updates & Builds -> Paths first.')
                      return
                    }
                    void openFolder(settings.paths.titleFolder)
                    pushToast('info', 'Opened Game Folder', settings.paths.titleFolder)
                  }}
                  onOpenSavesFolder={() => {
                    if (!settings.paths.savesFolder?.trim()) {
                      setSettingsSubTab('builds')
                      setSettingsModalOpen(true)
                      return
                    }
                    void openFolder(settings.paths.savesFolder)
                    pushToast('info', 'Opened Saves Folder', settings.paths.savesFolder)
                  }}
                  onOpenPatchNotes={() => setPatchNotesOpen(true)}
                  onJumpToTuning={() => {
                    setActiveTab('tuning')
                    setTuningSubTab('visuals')
                  }}
                  onJumpToPerformance={() => {
                    setActiveTab('performance')
                    setPerformanceSubTab('recap')
                  }}
                  onJumpToBuilds={() => {
                    setSettingsSubTab('builds')
                    setSettingsModalOpen(true)
                  }}
                  onOpenFluxer={() => {
                    void openExternalUrl(FLUXER_INVITE_URL).catch((err) =>
                      pushToast('error', 'Could not open Fluxer', String(err)),
                    )
                  }}
                  onOpenLogs={() => {
                    void openFolder(settings.paths.logsFolder)
                    pushToast('info', 'Opened Logs Folder', settings.paths.logsFolder)
                  }}
                  onPlayOrStop={() => void handlePlayOrStop()}
                  onWarmShaders={() => void handleWarmShaders()}
                />
              )}

              {activeTab === 'tuning' && (
                <TuningView
                  subTab={tuningSubTab}
                  onSelectSubTab={setTuningSubTab}
                  settings={settings}
                  f10Values={f10Values}
                  controls={controls}
                  hardware={hardware}
                  modifiedF10Count={modifiedF10Count}
                  onSelectSpecPreset={(p) => void handleSelectSpecPreset(p)}
                  onExportPreset={() => void handleExportPreset()}
                  onImportPreset={() => void handleImportPreset()}
                  onUpdateQuickDock={(p) => void handleUpdateSettings(p)}
                  onUpdateSettings={(p) => void handleUpdateSettings(p)}
                  onChangeF10Value={(k, v) => void handleChangeF10Value(k, v)}
                  onUpdateControls={(p) => void handleUpdateControls(p)}
                  onResetControls={() => {
                    void handleUpdateControls(DEFAULT_CONTROLS)
                    pushToast('info', 'Input Defaults Restored')
                  }}
                  onOpenIniPreview={() =>
                    setIniPreviewText(serializeSettingsIni(f10Values, settings))
                  }
                  onOpenHelp={setHelpPopover}
                />
              )}

              {(activeTab === 'mods' || activeTab === 'sdks' || activeTab === 'performance') && (
                <SystemHubView
                  initialSection={
                    (activeTab === 'mods'
                      ? 'addons'
                      : activeTab === 'performance'
                        ? 'diagnostics'
                        : 'sdks') as SystemSectionId
                  }
                  hardware={hardware}
                  settings={settings}
                  sdks={preflight.sdks}
                  mods={preflight.mods}
                  logs={logs}
                  isGameRunning={isGameRunning}
                  isZippingLogs={isZippingLogs}
                  busyToolCmd={busyToolCmd}
                  rescanningSdks={busyPreflightAction === 'rescan-sdks'}
                  telemetryRuns={telemetryRuns}
                  activeTelemetryRun={activeTelemetryRun}
                  performanceSubTab={performanceSubTab}
                  portWatch={portWatch}
                  validationReport={validationReport}
                  onSelectPerformanceSubTab={setPerformanceSubTab}
                  onOpenNvHeapModal={() => setNvHeapModalOpen(true)}
                  onOpenLauncherSettings={() => setSettingsModalOpen(true)}
                  onRescanSdks={() => {
                    setBusyPreflightAction('rescan-sdks')
                    void refreshAllDiagnostics(settings, f10Values)
                      .then(() => pushToast('info', 'SDKs Re-scanned'))
                      .finally(() => setBusyPreflightAction(null))
                  }}
                  onInstallSdk={(sdk) => {
                    setBusyToolCmd(sdk.toolCmd)
                    const run =
                      sdk.toolCmd === 'install-xess'
                        ? installXessSdk().then(async (msg) => {
                            await refreshAllDiagnostics(settings, f10Values)
                            pushToast('success', msg)
                          })
                        : sdk.toolCmd === 'open-latewarp-folder'
                          ? openLatewarpFolder().then(() => {
                              pushToast('info', 'Drop nvngx_latewarp.dll into bin/ then re-scan SDKs')
                            })
                          : sdk.toolCmd === 'open-sdl3-folder'
                            ? openLatewarpFolder().then(() => {
                                pushToast('info', 'Drop SDL3.dll into bin/ then re-scan SDKs')
                              })
                            : runRuntimeTool(sdk.toolCmd).then(async () => {
                                await refreshAllDiagnostics(settings, f10Values)
                                pushToast('success', `Installed ${sdk.name}`)
                              })
                    void run
                      .catch((err) => pushToast('error', String(err)))
                      .finally(() => setBusyToolCmd(null))
                  }}
                  onImportLatewarp={() => {
                    setBusyToolCmd('open-latewarp-folder')
                    void importLatewarpDll()
                      .then(async (msg) => {
                        if (msg) {
                          await refreshAllDiagnostics(settings, f10Values)
                          pushToast('success', msg)
                        }
                      })
                      .catch((err) => pushToast('error', String(err)))
                      .finally(() => setBusyToolCmd(null))
                  }}
                  onRequestUninstallSdk={setConfirmUninstallSdk}
                  onToggleMod={(id, enabled) => {
                    void toggleMod(id, enabled)
                      .catch((e) => pushToast('error', 'Add-on not changed', String(e)))
                      .then(() => refreshAllDiagnostics(settings, f10Values))
                  }}
                  onModsChanged={() => refreshAllDiagnostics(settings, f10Values)}
                  onOpenFolder={(p) => {
                    if (!p?.trim()) {
                      setSettingsSubTab('builds')
                      setSettingsModalOpen(true)
                      pushToast('info', 'Select Folder Path', 'Set your game folder in Updates & Builds -> Paths first.')
                      return
                    }
                    void openFolder(p)
                    pushToast('info', 'Opened Folder', p)
                  }}
                  onSelectTelemetryRun={(runId) => {
                    void parseRunTelemetry(runId).then(setActiveTelemetryRun)
                  }}
                  onRefreshTelemetry={() => {
                    void listTelemetryRuns().then((list) => {
                      setTelemetryRuns(list)
                      pushToast('info', 'Sessions Refreshed')
                    })
                  }}
                  onCopyRawTelemetryLog={async (runId) => {
                    const raw = await readRawLog(runId)
                    await navigator.clipboard.writeText(raw)
                    pushToast('success', 'Copied Raw Telemetry CSV')
                  }}
                  onZipLogs={() => {
                    setIsZippingLogs(true)
                    void runRuntimeTool('zip-logs')
                      .then((archive) => {
                        pushToast('success', 'Support Bundle Created', archive)
                      })
                      .catch((err) => {
                        pushToast('error', 'Export Failed', String(err))
                      })
                      .finally(() => setIsZippingLogs(false))
                  }}
                  onClearLogs={() => {
                    clearBufferedLogs()
                    setLogs([])
                  }}
                  onUseTestingPreset={() => void handleSelectSpecPreset('testing')}
                  onRecheckPortWatch={() => {
                    void getPortWatchStatus(settings, f10Values).then(setPortWatch)
                  }}
                  onSwitchWindowsRes={(res) => {
                    void setWindowsResolution(res).then(async () => {
                      const pw = await getPortWatchStatus(settings, f10Values)
                      setPortWatch(pw)
                      pushToast('success', `Display Set to ${res}`)
                    })
                  }}
                  onInstallPresentMon={() => {
                    void downloadPresentMon().then(async () => {
                      const pw = await getPortWatchStatus(settings, f10Values)
                      setPortWatch(pw)
                      pushToast('success', 'Installed PresentMon')
                    })
                  }}
                  onStartPresentMon={(dur) => {
                    void startPresentMonCapture(dur, async (_el, done) => {
                      const pw = await getPortWatchStatus(settings, f10Values)
                      setPortWatch(pw)
                      if (done) {
                        pushToast('success', `${dur}s Capture Saved`)
                      }
                    }).then(async () => {
                      const pw = await getPortWatchStatus(settings, f10Values)
                      setPortWatch(pw)
                    })
                  }}
                  onStopPresentMon={() => {
                    void stopPresentMonCapture().then(async () => {
                      const pw = await getPortWatchStatus(settings, f10Values)
                      setPortWatch(pw)
                      pushToast('info', 'Stopped Capture')
                    })
                  }}
                  onValidateLog={(fileName) => {
                    void validateFrametimeLog(fileName).then((rep) => {
                      setValidationReport(rep)
                      pushToast(
                        rep.passed ? 'success' : 'warn',
                        `Validation ${rep.passed ? 'Passed' : 'Failed'}`,
                        rep.fileName,
                      )
                    })
                  }}
                />
              )}

              {activeTab === 'virage' && (
                <VirageView
                  settings={settings}
                  hardware={hardware}
                  isGameRunning={isGameRunning}
                  onToast={pushToast}
                />
              )}
            </motion.div>
          </AnimatePresence>
        </main>
      </div>

      {/* Riot / Battle.net Full-Overlay Launcher Settings Modal */}
      <LauncherSettingsModal
        open={settingsModalOpen}
        onClose={() => setSettingsModalOpen(false)}
        subTab={settingsSubTab}
        onSelectSubTab={setSettingsSubTab}
        settings={settings}
        hardware={hardware}
        sdks={preflight.sdks}
        storage={storage}
        installedBuilds={installedBuilds}
        releases={releases}
        downloadProgress={downloadProgress}
        downloadingTag={downloadingTag}
        busyToolCmd={busyToolCmd}
        onUpdateSettings={(p) => void handleUpdateSettings(p)}
        onImportMediaFile={(f) => void handleImportBackdropFile(f)}
        onImportMediaPath={(p) => void handleImportBackdropPath(p)}
        onVerifySha256={() => void handleVerifySha256()}
        onOpenNvHeapModal={() => setNvHeapModalOpen(true)}
        onInstallSdk={(sdk) => {
          setBusyToolCmd(sdk.toolCmd)
          const run =
            sdk.toolCmd === 'install-xess'
              ? installXessSdk().then(async (msg) => {
                  await refreshAllDiagnostics(settings, f10Values)
                  pushToast('success', msg)
                })
              : sdk.toolCmd === 'open-latewarp-folder'
                ? openLatewarpFolder().then(() => {
                    pushToast('info', 'Drop nvngx_latewarp.dll into bin/ then re-run preflight')
                  })
                : sdk.toolCmd === 'open-sdl3-folder'
                  ? openLatewarpFolder().then(() => {
                      pushToast('info', 'Drop SDL3.dll into bin/ then re-run preflight')
                    })
                  : runRuntimeTool(sdk.toolCmd).then(async () => {
                    await refreshAllDiagnostics(settings, f10Values)
                    pushToast('success', `Installed ${sdk.name}`)
                  })
          void run
            .catch((err) => pushToast('error', `Failed to install ${sdk.name}`, String(err)))
            .finally(() => setBusyToolCmd(null))
        }}
        onRequestUninstallSdk={setConfirmUninstallSdk}
        onRescanStorage={() => {
          void getStorageStats().then((st) => {
            setStorage(st)
            pushToast('info', 'Storage Rescanned')
          })
        }}
        onCleanPipelines={() => {
          void cleanPipelineCache().then(async (st) => {
            setStorage(st)
            await refreshAllDiagnostics(settings, f10Values)
            pushToast('success', 'Shader Cache Cleaned')
          })
        }}
        movingCache={movingCache}
        onMoveCache={() => {
          setMovingCache(true)
          void moveShaderCache()
            .then(async (message) => {
              if (message) pushToast('success', 'Shader Cache Moved', message)
              setStorage(await getStorageStats())
            })
            .catch((err) => pushToast('error', 'Shader Cache Not Moved', String(err)))
            .finally(() => setMovingCache(false))
        }}
        onClearOldLogs={() => {
          void clearOldLogs().then((st) => {
            setStorage(st)
            pushToast('success', 'Pruned Old Logs')
          })
        }}
        onOpenFolder={(p) => {
          void openFolder(p)
          pushToast('info', 'Opened Folder', p)
        }}
        onRefreshReleases={() => {
          void fetchGithubReleases(
            settings.githubOwner,
            settings.githubRepo,
          ).then((rels) => {
            setReleases(rels)
            pushToast('info', 'Checked for Updates')
          })
        }}
        onDownloadRelease={(rel) => void handleDownloadReleaseItem(rel)}
        onCancelDownload={() => void cancelDownload()}
        onSwitchBuild={(ver) => {
          void switchActiveBuild(ver).then((builds) => {
            setInstalledBuilds(builds)
            const active = builds.find((b) => b.active)
            if (!active || active.version !== ver) throw new Error('Runtime selection changed')
            setSettings((current) => ({
              ...current, activeBuildVersion: ver, paths: { ...current.paths, runtimeExe: active.path },
            }))
            pushToast('success', `Switched to ${ver}`)
          }).catch((error) => pushToast('error', 'Could not switch runtime', String(error)))
        }}
        onRequestDeleteBuild={setConfirmDeleteBuild}
      />

      {/* Global Ctrl+K Command Palette */}
      <CommandPalette
        open={commandPaletteOpen}
        onClose={() => setCommandPaletteOpen(false)}
        actions={paletteActions}
        onJumpToF10Lever={() => {
          setActiveTab('tuning')
          setTuningSubTab('advanced-f10')
        }}
      />

      {/* Global Modals, Patch Notes, UAC & Toasts */}
      <GlobalModals
        helpPopover={helpPopover}
        onCloseHelpPopover={() => setHelpPopover(null)}
        iniPreviewText={iniPreviewText}
        onCloseIniPreview={() => setIniPreviewText(null)}
        patchNotesOpen={patchNotesOpen}
        releases={releases}
        onClosePatchNotes={() => setPatchNotesOpen(false)}
        nvHeapModalOpen={nvHeapModalOpen}
        currentNvHeapMib={hardware.nvShaderHeapMib}
        systemRamGb={hardware.systemRamGb}
        onCloseNvHeapModal={() => setNvHeapModalOpen(false)}
        onApplyNvHeap={async (mb, onStepLog) => {
          try {
            const updatedHw = await applyNvShaderHeap(mb, onStepLog)
            setHardware(updatedHw)
            await refreshAllDiagnostics(settings, f10Values)
            pushToast('success', `NVIDIA Shader Cache set to ${mb} MiB`)
          } catch (err) {
            const msg = err instanceof Error ? err.message : String(err)
            pushToast('error', 'Shader Heap Update Failed', msg)
            throw err
          }
        }}
        confirmUninstallSdk={confirmUninstallSdk}
        onCloseUninstallSdk={() => setConfirmUninstallSdk(null)}
        onConfirmUninstallSdk={(sdk) => {
          setConfirmUninstallSdk(null)
          void uninstallSdk(sdk.id)
            .then(async () => {
              await refreshAllDiagnostics(settings, f10Values)
              pushToast('warn', `Uninstalled ${sdk.name}`)
            })
            .catch((err) => {
              pushToast('error', `Failed to uninstall ${sdk.name}`, String(err))
            })
        }}
        confirmDeleteBuild={confirmDeleteBuild}
        onCloseDeleteBuild={() => setConfirmDeleteBuild(null)}
        onConfirmDeleteBuild={(build) => {
          setConfirmDeleteBuild(null)
          void deleteCachedBuild(build.version)
            .then(async (builds) => {
              setInstalledBuilds(builds)
              const st = await getStorageStats()
              setStorage(st)
              pushToast('info', `Deleted Build ${build.version}`)
            })
            .catch((err) => {
              pushToast('error', `Failed to delete ${build.version}`, String(err))
            })
        }}
        toasts={toasts}
        onDismissToast={(id) =>
          setToasts((prev) => prev.filter((t) => t.id !== id))
        }
      />
    </div>
  )
}
