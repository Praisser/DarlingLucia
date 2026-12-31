import { useCallback, useEffect, useMemo, useState } from 'react'
import {
  Activity,
  Archive,
  BarChart3,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Download,
  ExternalLink,
  FileBarChart2,
  FolderOpen,
  Gauge,
  GitCompare,
  Layers,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  ShieldCheck,
  Square,
  Trash2,
  XCircle,
} from 'lucide-react'
import {
  checkVirageIdle,
  deleteVirageResult,
  exportVirageZip,
  getVirageStatus,
  installVirageBundle,
  listVirageResults,
  openExternalUrl,
  openFolder,
  openVirageReport,
  runVirageBenchmark,
  stopVirageBenchmark,
  subscribeVirageFinished,
  subscribeVirageLogs,
  subscribeVirageProgress,
  verifyVirageResult,
} from '@/lib/tauriBridge'
import type {
  HardwareInfo,
  LauncherSettings,
  VirageIdleReport,
  VirageLogEvent,
  VirageProgressEvent,
  VirageResultSummary,
  VirageRunMode,
  VirageRunRequest,
  VirageStatus,
  VirageVerifyOutcome,
} from '@/types/launcher'

type VirageSection = 'benchmark' | 'results' | 'compare'

interface VirageViewProps {
  settings: LauncherSettings
  hardware: HardwareInfo
  isGameRunning: boolean
  onToast: (tone: 'info' | 'success' | 'warn' | 'error', title: string, detail?: string) => void
}

interface PresetCard {
  id: string
  title: string
  subtitle: string
  eta: string
  badge?: string
  route: string
  preset: string
  measuredRuns: number
  warmupRuns: 'auto' | '0' | '1'
  proofScreenshots: boolean
}

const PRESET_CARDS: PresetCard[] = [
  {
    id: 'smoke',
    title: 'Quick Smoke',
    subtitle: '30s city flight sanity check',
    eta: '~1 min',
    route: 'routes/city_30s_smoke.flight',
    preset: 'custom',
    measuredRuns: 1,
    warmupRuns: '0',
    proofScreenshots: false,
  },
  {
    id: 'city60',
    title: 'City 60s',
    subtitle: 'Standard 60s streaming flight',
    eta: '~1.5 min',
    route: 'routes/city_60s.flight',
    preset: 'custom',
    measuredRuns: 1,
    warmupRuns: 'auto',
    proofScreenshots: false,
  },
  {
    id: '1080p-std',
    title: '1080p Standard',
    subtitle: 'Series S · 1080p · Verified Seal',
    eta: '~3 min',
    badge: 'SEALED',
    route: 'routes/city_60s.flight',
    preset: '1080p-standard',
    measuredRuns: 1,
    warmupRuns: '1',
    proofScreenshots: false,
  },
  {
    id: '1440p-high',
    title: '1440p High',
    subtitle: 'Series X · 1440p · Verified Seal',
    eta: '~3 min',
    badge: 'SEALED',
    route: 'routes/city_60s.flight',
    preset: '1440p-high',
    measuredRuns: 1,
    warmupRuns: '1',
    proofScreenshots: false,
  },
  {
    id: 'pw-s',
    title: 'PortWatch Series S',
    subtitle: '7-pass Reference · 720p→1080p · Low RT',
    eta: '~25 min',
    badge: 'PORTWATCH',
    route: 'tracks/virage-reference.toml',
    preset: 'portwatch-series-s',
    measuredRuns: 1,
    warmupRuns: '1',
    proofScreenshots: true,
  },
  {
    id: 'pw-x',
    title: 'PortWatch Series X',
    subtitle: '7-pass Reference · 1440p→4K · Ultra RT',
    eta: '~25 min',
    badge: 'PORTWATCH',
    route: 'tracks/virage-reference.toml',
    preset: 'portwatch-series-x',
    measuredRuns: 1,
    warmupRuns: '1',
    proofScreenshots: true,
  },
]

function fmtNum(v: number | null | undefined, digits = 1): string {
  return v != null && Number.isFinite(v) ? v.toFixed(digits) : '—'
}

function pctDelta(val: number | null, base: number | null, lowerIsBetter = false): { text: string; tone: string } {
  if (val == null || base == null || base === 0) return { text: '—', tone: 'text-white/45' }
  const pct = ((val - base) / base) * 100
  const good = lowerIsBetter ? pct < -0.5 : pct > 0.5
  const bad = lowerIsBetter ? pct > 0.5 : pct < -0.5
  const sign = pct > 0 ? '+' : ''
  return {
    text: `${sign}${pct.toFixed(1)}%`,
    tone: good ? 'text-emerald-400' : bad ? 'text-rose-400' : 'text-white/60',
  }
}

export default function VirageView({
  settings,
  hardware,
  isGameRunning,
  onToast,
}: VirageViewProps) {
  const [section, setSection] = useState<VirageSection>('benchmark')
  const [status, setStatus] = useState<VirageStatus | null>(null)
  const [results, setResults] = useState<VirageResultSummary[]>([])
  const [loadingStatus, setLoadingStatus] = useState(true)
  const [installing, setInstalling] = useState(false)
  const [checkingIdle, setCheckingIdle] = useState(false)
  const [idleReport, setIdleReport] = useState<VirageIdleReport | null>(null)

  // Benchmark builder state
  const [selectedPresetId, setSelectedPresetId] = useState<string>('city60')
  const [route, setRoute] = useState<string>('routes/city_60s.flight')
  const [preset, setPreset] = useState<string>('custom')
  const [measuredRuns, setMeasuredRuns] = useState<number>(1)
  const [warmupRuns, setWarmupRuns] = useState<'auto' | '0' | '1'>('auto')
  const [betweenRunsPauseS, setBetweenRunsPauseS] = useState<number>(5)
  const [runMode, setRunMode] = useState<VirageRunMode>('same_session')
  const [label, setLabel] = useState<string>(() =>
    `darlinglucia-${(settings.activeBuildVersion || 'v2.5.9').replace(/^v/, '')}`,
  )
  const [proofScreenshots, setProofScreenshots] = useState<boolean>(false)
  const [strictSysPause, setStrictSysPause] = useState<boolean>(false)
  const [maxStreamingPauseMs, setMaxStreamingPauseMs] = useState<number>(2000)
  const [waitForIdle, setWaitForIdle] = useState<boolean>(false)
  const [showAdvanced, setShowAdvanced] = useState<boolean>(false)
  const [queue, setQueue] = useState<VirageRunRequest[]>([])

  // Live run state
  const [progress, setProgress] = useState<VirageProgressEvent | null>(null)
  const [logs, setLogs] = useState<VirageLogEvent[]>([])

  // Results & Compare state
  const [filterText, setFilterText] = useState<string>('')
  const [selectedResultId, setSelectedResultId] = useState<string | null>(null)
  const [compareIds, setCompareIds] = useState<string[]>([])
  const [baselineId, setBaselineId] = useState<string | null>(null)
  const [verifyMap, setVerifyMap] = useState<Record<string, VirageVerifyOutcome>>({})
  const [busyAction, setBusyAction] = useState<string | null>(null)
  const [includeZipScreenshots, setIncludeZipScreenshots] = useState<boolean>(false)

  const refreshAll = useCallback(async () => {
    setLoadingStatus(true)
    try {
      const [st, res] = await Promise.all([getVirageStatus(), listVirageResults()])
      setStatus(st)
      setResults(res)
      if (res.length > 0 && !selectedResultId) {
        setSelectedResultId(res[0].id)
      }
    } catch (err) {
      onToast('error', 'VIrage Status Error', String(err))
    } finally {
      setLoadingStatus(false)
    }
  }, [onToast, selectedResultId])

  useEffect(() => {
    void refreshAll()
  }, [refreshAll])

  useEffect(() => {
    let unProg: (() => void) | null = null
    let unLog: (() => void) | null = null
    let unFin: (() => void) | null = null

    void subscribeVirageProgress((ev) => setProgress(ev)).then((u) => {
      unProg = u
    })
    void subscribeVirageLogs((ev) => {
      setLogs((prev) => [...prev.slice(-199), ev])
    }).then((u) => {
      unLog = u
    })
    void subscribeVirageFinished((ev) => {
      setProgress(null)
      onToast(
        ev.cancelled ? 'warn' : ev.failed > 0 ? 'warn' : 'success',
        ev.cancelled ? 'VIrage Benchmark Cancelled' : 'VIrage Benchmark Complete',
        ev.summary,
      )
      void refreshAll()
    }).then((u) => {
      unFin = u
    })

    return () => {
      unProg?.()
      unLog?.()
      unFin?.()
    }
  }, [onToast, refreshAll])

  const isRunning = Boolean(status?.running || progress?.running)

  const applyPresetCard = (card: PresetCard) => {
    setSelectedPresetId(card.id)
    setRoute(card.route)
    setPreset(card.preset)
    setMeasuredRuns(card.measuredRuns)
    setWarmupRuns(card.warmupRuns)
    setProofScreenshots(card.proofScreenshots)
  }

  const buildCurrentRequest = (): VirageRunRequest => ({
    route,
    preset,
    measuredRuns,
    warmupRuns,
    betweenRunsPauseS,
    runMode,
    label: label.trim(),
    proofScreenshots,
    strictSysPause,
    maxStreamingPauseMs,
    waitForIdle,
  })

  const handleInstall = async () => {
    setInstalling(true)
    setLogs((prev) => [
      ...prev,
      { level: 'INFO', message: 'Installing official VIrage v1.1.1 headless bundle (SHA-256 verified)...' },
    ])
    try {
      const st = await installVirageBundle()
      setStatus(st)
      onToast('success', 'VIrage Installed', `VIrage ${st.version} is ready at ${st.virageDir}`)
    } catch (err) {
      onToast('error', 'VIrage Install Failed', String(err))
    } finally {
      setInstalling(false)
    }
  }

  const handleCheckIdle = async () => {
    setCheckingIdle(true)
    try {
      const rep = await checkVirageIdle()
      setIdleReport(rep)
      onToast(rep.idle ? 'success' : 'warn', rep.idle ? 'Host Idle' : 'Host Busy', rep.summary)
    } catch (err) {
      onToast('error', 'Idle Check Failed', String(err))
    } finally {
      setCheckingIdle(false)
    }
  }

  const handleStart = async () => {
    const items = queue.length > 0 ? queue : [buildCurrentRequest()]
    setLogs([])
    try {
      await runVirageBenchmark(items)
      onToast('info', 'VIrage Benchmark Started', `Running ${items.length} queued item(s). Do not touch mouse/keyboard during flights.`)
    } catch (err) {
      onToast('error', 'Could Not Start VIrage', String(err))
    }
  }

  const handleStop = async () => {
    try {
      await stopVirageBenchmark()
      onToast('warn', 'Stopping VIrage Benchmark', 'Cancelling active flight and queue...')
    } catch (err) {
      onToast('error', 'Stop Failed', String(err))
    }
  }

  const handleOpenOutputs = () => {
    if (!status?.outputsDir) return
    void openFolder(status.outputsDir)
  }

  const handleVerify = async (res: VirageResultSummary) => {
    setBusyAction(`verify:${res.id}`)
    try {
      const out = await verifyVirageResult(res.dir)
      setVerifyMap((prev) => ({ ...prev, [res.id]: out }))
      onToast(
        out.passed ? 'success' : 'warn',
        out.passed ? 'VIrage Verify Passed' : 'VIrage Verify Flagged Issues',
        out.output.slice(0, 180),
      )
    } catch (err) {
      onToast('error', 'Verify Error', String(err))
    } finally {
      setBusyAction(null)
    }
  }

  const handleOpenReport = async (dirs: string[]) => {
    setBusyAction(`report:${dirs.join(',')}`)
    try {
      const path = await openVirageReport(dirs)
      onToast('success', 'Opened VIrage Report', path)
    } catch (err) {
      onToast('error', 'Report Error', String(err))
    } finally {
      setBusyAction(null)
    }
  }

  const handleExportZip = async (res: VirageResultSummary) => {
    setBusyAction(`zip:${res.id}`)
    try {
      const zipPath = await exportVirageZip(res.dir, includeZipScreenshots)
      onToast('success', 'Share ZIP Exported', zipPath)
    } catch (err) {
      onToast('error', 'Export ZIP Failed', String(err))
    } finally {
      setBusyAction(null)
    }
  }

  const handleDelete = async (res: VirageResultSummary) => {
    setBusyAction(`del:${res.id}`)
    try {
      await deleteVirageResult(res.dir)
      setCompareIds((prev) => prev.filter((id) => id !== res.id))
      if (selectedResultId === res.id) setSelectedResultId(null)
      onToast('info', 'Result Deleted', res.name)
      await refreshAll()
    } catch (err) {
      onToast('error', 'Delete Failed', String(err))
    } finally {
      setBusyAction(null)
    }
  }

  const toggleCompare = (id: string) => {
    setCompareIds((prev) => {
      if (prev.includes(id)) return prev.filter((x) => x !== id)
      if (prev.length >= 10) return prev
      return [...prev, id]
    })
  }

  const filteredResults = useMemo(() => {
    const q = filterText.trim().toLowerCase()
    if (!q) return results
    return results.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.route.toLowerCase().includes(q) ||
        r.preset.toLowerCase().includes(q) ||
        r.label.toLowerCase().includes(q),
    )
  }, [results, filterText])

  const selectedResult = useMemo(
    () => results.find((r) => r.id === selectedResultId) ?? filteredResults[0] ?? null,
    [results, filteredResults, selectedResultId],
  )

  const compareRows = useMemo(
    () => compareIds.map((id) => results.find((r) => r.id === id)).filter(Boolean) as VirageResultSummary[],
    [compareIds, results],
  )

  const baselineRow = useMemo(
    () => compareRows.find((r) => r.id === baselineId) ?? compareRows[0] ?? null,
    [compareRows, baselineId],
  )

  const maxCompareFps = useMemo(
    () => Math.max(1, ...compareRows.map((r) => r.avgFps ?? 0)),
    [compareRows],
  )

  return (
    <div className="h-full w-full flex flex-col bg-[#08090e]/88 backdrop-blur-md">
      {/* Sub-Header */}
      <div className="px-8 pt-5 pb-4 border-b border-white/[0.09] flex flex-wrap items-center justify-between gap-4 shrink-0">
        <div
          role="tablist"
          aria-label="VIrage sections"
          className="flex items-center gap-1 p-1 bg-[#0c0e14] border border-white/[0.1]"
        >
          {[
            { id: 'benchmark' as const, label: 'Benchmark', icon: Gauge },
            { id: 'results' as const, label: `Results (${results.length})`, icon: BarChart3 },
            { id: 'compare' as const, label: `Compare (${compareRows.length})`, icon: GitCompare },
          ].map((item) => {
            const Icon = item.icon
            const active = section === item.id
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setSection(item.id)}
                className={`h-8 px-3.5 inline-flex items-center gap-2 text-[12px] font-semibold uppercase tracking-wide transition-colors cursor-pointer ${
                  active
                    ? 'bg-white/[0.12] text-white border-b-2 border-[var(--dl-accent)]'
                    : 'text-white/60 hover:text-white'
                }`}
              >
                <Icon className="w-3.5 h-3.5" />
                <span>{item.label}</span>
              </button>
            )
          })}
        </div>

        <div className="flex items-center gap-2 flex-wrap">
          <span
            className={`h-8 px-2.5 inline-flex items-center gap-1.5 text-[11.5px] font-mono border ${
              status?.installed
                ? 'bg-emerald-500/10 border-emerald-400/30 text-emerald-300'
                : 'bg-amber-500/10 border-amber-400/30 text-amber-300'
            }`}
          >
            {status?.installed ? (
              <CheckCircle2 className="w-3.5 h-3.5" />
            ) : (
              <Download className="w-3.5 h-3.5" />
            )}
            <span>
              {loadingStatus
                ? 'Checking VIrage...'
                : status?.installed
                  ? `VIrage ${status.version} Ready`
                  : 'VIrage Not Installed'}
            </span>
          </span>

          <button
            type="button"
            onClick={handleOpenOutputs}
            disabled={!status?.outputsDir}
            title={status?.outputsDir || 'virage-outputs'}
            className="dl-chamfer-sm h-8 px-3 bg-white/[0.08] hover:bg-white/[0.15] border border-white/[0.14] text-[12px] font-semibold text-white inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
          >
            <FolderOpen className="w-3.5 h-3.5 text-[var(--dl-accent)]" />
            <span>Open Outputs Folder</span>
          </button>

          <button
            type="button"
            onClick={() => void refreshAll()}
            title="Refresh VIrage status & results"
            className="dl-chamfer-sm h-8 px-2.5 bg-white/[0.05] hover:bg-white/[0.12] border border-white/[0.1] text-white/75 inline-flex items-center cursor-pointer"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${loadingStatus ? 'animate-spin' : ''}`} />
          </button>
        </div>
      </div>

      {/* Main Content */}
      <div className="flex-1 min-h-0 overflow-y-auto px-8 py-6">
        <div className="max-w-6xl space-y-5">
          {/* Install / Repair Banner if missing */}
          {status && !status.installed && (
            <div className="dl-glass dl-accent-bar p-4 flex flex-wrap items-center justify-between gap-4 border border-amber-400/30">
              <div>
                <div className="text-[14px] font-semibold text-white">
                  Install Bundled VIrage {status.version} Benchmark Engine
                </div>
                <div className="text-[12px] text-white/70 mt-0.5">
                  Downloads the official SHA-256 verified headless VIrage bundle (<code className="font-mono text-white/90">VIrage-App.exe</code>, <code className="font-mono text-white/90">VIrage.asi</code>, routes &amp; PortWatch reference tracks) directly into DarlingLucia&apos;s <code className="font-mono text-white/90">bin/virage</code> folder.
                </div>
              </div>
              <button
                type="button"
                disabled={installing}
                onClick={() => void handleInstall()}
                className="dl-chamfer-sm h-9 px-4 bg-white hover:bg-white/90 text-[#09090b] text-[12px] font-bold uppercase tracking-wide inline-flex items-center gap-2 cursor-pointer disabled:opacity-60"
              >
                {installing ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Download className="w-3.5 h-3.5" />}
                <span>{installing ? 'Installing...' : `Install VIrage ${status.version}`}</span>
              </button>
            </div>
          )}

          {/* SECTION 1: BENCHMARK */}
          {section === 'benchmark' && (
            <div className="space-y-5">
              {/* Active Launch Context + Host Idle */}
              <div className="dl-glass p-4 flex flex-wrap items-center justify-between gap-4 border border-white/[0.08]">
                <div className="space-y-1">
                  <div className="text-[11px] uppercase tracking-wider text-white/50 font-semibold">
                    {preset === 'portwatch-series-s' || preset === 'portwatch-series-x'
                      ? 'PortWatch Compliance Auto-Enforced (Your Settings Restored After Run)'
                      : preset === '1080p-standard' || preset === '1440p-high'
                        ? 'Sealed Preset Auto-Enforced (Your Settings Restored After Run)'
                        : 'Active Benchmark Target (Auto-Hooked · Mods Isolated)'}
                  </div>
                  <div className="text-[13px] text-white font-medium flex flex-wrap items-center gap-2">
                    {preset === 'portwatch-series-s' ? (
                      <>
                        <span className="text-emerald-300 font-semibold">Series S</span>
                        <span className="text-white/30">·</span>
                        <span>1280×720 → 1920×1080 (67% Quality)</span>
                        <span className="text-white/30">·</span>
                        <span>RT Shadows Low</span>
                        <span className="text-white/30">·</span>
                        <span>MB Off · FG Off · DRS Off · Uncapped</span>
                      </>
                    ) : preset === 'portwatch-series-x' ? (
                      <>
                        <span className="text-emerald-300 font-semibold">Series X</span>
                        <span className="text-white/30">·</span>
                        <span>2560×1440 → 3840×2160 (67% Quality)</span>
                        <span className="text-white/30">·</span>
                        <span>RT Shadows Ultra</span>
                        <span className="text-white/30">·</span>
                        <span>MB Off · FG Off · DRS Off · Uncapped</span>
                      </>
                    ) : preset === '1080p-standard' ? (
                      <>
                        <span className="text-emerald-300 font-semibold">Series S</span>
                        <span className="text-white/30">·</span>
                        <span>1920×1080</span>
                        <span className="text-white/30">·</span>
                        <span>MB Off · FG Off · DRS Off · Uncapped</span>
                      </>
                    ) : preset === '1440p-high' ? (
                      <>
                        <span className="text-emerald-300 font-semibold">Series X</span>
                        <span className="text-white/30">·</span>
                        <span>2560×1440</span>
                        <span className="text-white/30">·</span>
                        <span>MB Off · FG Off · DRS Off · Uncapped</span>
                      </>
                    ) : (
                      <>
                        <span>{settings.resolution.toUpperCase()}</span>
                        <span className="text-white/30">·</span>
                        <span>{settings.upscaler}</span>
                        <span className="text-white/30">·</span>
                        <span>{settings.consoleProfile === 'series-x' ? 'Series X' : 'Series S'}</span>
                        <span className="text-white/30">·</span>
                        <span>RT {settings.rayTracing ? 'ON' : 'OFF'}</span>
                        <span className="text-white/30">·</span>
                        <span>{settings.displayMode}</span>
                      </>
                    )}
                    <span className="text-white/30">·</span>
                    <span className="text-white/70 font-mono text-[12px]">{hardware.gpuName}</span>
                  </div>
                  <div className="text-[11.5px] text-white/55 font-mono truncate max-w-2xl">
                    Outputs → {status?.outputsDir || 'virage-outputs'}
                  </div>
                </div>

                <div className="flex items-center gap-2">
                  {idleReport && (
                    <span
                      className={`text-[11.5px] px-2.5 py-1 border font-mono ${
                        idleReport.idle
                          ? 'bg-emerald-500/10 border-emerald-400/30 text-emerald-300'
                          : 'bg-amber-500/10 border-amber-400/30 text-amber-300'
                      }`}
                    >
                      {idleReport.idle ? 'Host Idle' : 'Host Busy'}
                    </span>
                  )}
                  <button
                    type="button"
                    disabled={!status?.installed || checkingIdle}
                    onClick={() => void handleCheckIdle()}
                    className="dl-chamfer-sm h-8 px-3 bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.12] text-[12px] font-medium text-white/85 inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                  >
                    {checkingIdle ? <Loader2 className="w-3.5 h-3.5 animate-spin" /> : <Activity className="w-3.5 h-3.5" />}
                    <span>Check Idle</span>
                  </button>
                </div>
              </div>

              {/* Preset Cards */}
              <div>
                <div className="text-[11.5px] uppercase tracking-wider text-white/55 font-semibold mb-2.5">
                  Benchmark Presets
                </div>
                <div className="grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-3 gap-3">
                  {PRESET_CARDS.map((card) => {
                    const active = selectedPresetId === card.id
                    return (
                      <button
                        key={card.id}
                        type="button"
                        onClick={() => applyPresetCard(card)}
                        className={`text-left p-3.5 border transition-colors cursor-pointer ${
                          active
                            ? 'bg-white/[0.1] border-[var(--dl-accent)]'
                            : 'bg-[#0c0e14]/80 border-white/[0.09] hover:border-white/[0.22]'
                        }`}
                      >
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-[13.5px] font-semibold text-white">{card.title}</span>
                          <div className="flex items-center gap-1.5">
                            {card.badge && (
                              <span className="text-[10px] font-mono font-bold px-1.5 py-0.5 bg-[var(--dl-accent)]/20 text-[var(--dl-accent)] border border-[var(--dl-accent)]/40">
                                {card.badge}
                              </span>
                            )}
                            <span className="text-[11px] font-mono text-white/50">{card.eta}</span>
                          </div>
                        </div>
                        <div className="text-[11.5px] text-white/65 mt-1">{card.subtitle}</div>
                      </button>
                    )
                  })}
                </div>
              </div>

              {/* Run Controls + Queue Actions */}
              <div className="dl-glass p-4 border border-white/[0.09] space-y-4">
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex flex-wrap items-center gap-3">
                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Route / Track
                      </label>
                      <select
                        value={route}
                        onChange={(e) => {
                          setRoute(e.target.value)
                          setSelectedPresetId('custom')
                        }}
                        className="h-8 px-2.5 bg-[#0a0c12] border border-white/[0.14] text-[12px] text-white font-mono"
                      >
                        {(status?.routes?.length
                          ? status.routes
                          : [
                              { relPath: 'routes/city_60s.flight', name: 'city_60s', kind: 'flight' },
                              { relPath: 'routes/city_30s_smoke.flight', name: 'city_30s_smoke', kind: 'flight' },
                              { relPath: 'tracks/virage-reference.toml', name: 'virage-reference', kind: 'track' },
                            ]
                        ).map((r) => (
                          <option key={r.relPath} value={r.relPath}>
                            [{r.kind}] {r.name}
                          </option>
                        ))}
                      </select>
                    </div>

                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Measured Runs
                      </label>
                      <input
                        type="number"
                        min={0}
                        max={20}
                        value={measuredRuns}
                        onChange={(e) => setMeasuredRuns(Math.max(0, Math.min(20, Number(e.target.value) || 0)))}
                        className="h-8 w-20 px-2 bg-[#0a0c12] border border-white/[0.14] text-[12px] text-white font-mono"
                      />
                    </div>

                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Warmup
                      </label>
                      <select
                        value={warmupRuns}
                        onChange={(e) => setWarmupRuns(e.target.value as 'auto' | '0' | '1')}
                        className="h-8 px-2.5 bg-[#0a0c12] border border-white/[0.14] text-[12px] text-white font-mono"
                      >
                        <option value="auto">Auto</option>
                        <option value="0">None (0)</option>
                        <option value="1">1 Prewarm</option>
                      </select>
                    </div>

                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Series Label
                      </label>
                      <input
                        type="text"
                        value={label}
                        onChange={(e) => setLabel(e.target.value)}
                        placeholder="darlinglucia-v2.5.9"
                        className="h-8 w-44 px-2.5 bg-[#0a0c12] border border-white/[0.14] text-[12px] text-white font-mono"
                      />
                    </div>
                  </div>

                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      onClick={() => setShowAdvanced((v) => !v)}
                      className="h-8 px-3 bg-white/[0.05] hover:bg-white/[0.1] border border-white/[0.12] text-[11.5px] text-white/80 inline-flex items-center gap-1.5 cursor-pointer"
                    >
                      <span>Advanced</span>
                      {showAdvanced ? <ChevronUp className="w-3.5 h-3.5" /> : <ChevronDown className="w-3.5 h-3.5" />}
                    </button>

                    <button
                      type="button"
                      disabled={isRunning}
                      onClick={() => {
                        setQueue((prev) => [...prev, buildCurrentRequest()])
                        onToast('info', 'Added to Queue', `${route} (${preset})`)
                      }}
                      className="dl-chamfer-sm h-9 px-3.5 bg-white/[0.08] hover:bg-white/[0.15] border border-white/[0.14] text-[12px] font-semibold text-white inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                    >
                      <Plus className="w-3.5 h-3.5" />
                      <span>Add to Queue</span>
                    </button>

                    {isRunning ? (
                      <button
                        type="button"
                        onClick={() => void handleStop()}
                        className="dl-chamfer-sm h-9 px-5 bg-rose-600 hover:bg-rose-500 text-white text-[12px] font-bold uppercase tracking-wide inline-flex items-center gap-2 cursor-pointer"
                      >
                        <Square className="w-3.5 h-3.5 fill-current" />
                        <span>Stop Benchmark</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={!status?.installed || isGameRunning}
                        onClick={() => void handleStart()}
                        className="dl-chamfer-sm h-9 px-5 bg-white hover:bg-white/90 text-[#09090b] text-[12px] font-bold uppercase tracking-wide inline-flex items-center gap-2 cursor-pointer disabled:opacity-50"
                      >
                        <Play className="w-3.5 h-3.5 fill-current" />
                        <span>{queue.length > 0 ? `Run Queue (${queue.length})` : 'Start Benchmark'}</span>
                      </button>
                    )}
                  </div>
                </div>

                {/* Advanced Options Drawer */}
                {showAdvanced && (
                  <div className="pt-3 border-t border-white/[0.08] grid grid-cols-1 sm:grid-cols-2 lg:grid-cols-4 gap-3 text-[12px]">
                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Run Mode
                      </label>
                      <select
                        value={runMode}
                        onChange={(e) => setRunMode(e.target.value as VirageRunMode)}
                        className="h-8 px-2 bg-[#0a0c12] border border-white/[0.14] text-white"
                      >
                        <option value="same_session">Same session (one process)</option>
                        <option value="restart_after_prewarm">Restart after prewarm</option>
                        <option value="fresh_process_per_run">Fresh process per run</option>
                      </select>
                    </div>

                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Pause Between Runs (s)
                      </label>
                      <input
                        type="number"
                        min={0}
                        max={60}
                        value={betweenRunsPauseS}
                        onChange={(e) => setBetweenRunsPauseS(Math.max(0, Number(e.target.value) || 0))}
                        className="h-8 px-2 bg-[#0a0c12] border border-white/[0.14] text-white font-mono"
                      />
                    </div>

                    <div className="flex flex-col gap-1">
                      <label className="text-[10.5px] uppercase tracking-wider text-white/50">
                        Max Streaming Pause (ms)
                      </label>
                      <input
                        type="number"
                        min={200}
                        max={10000}
                        step={100}
                        value={maxStreamingPauseMs}
                        onChange={(e) => setMaxStreamingPauseMs(Math.max(200, Number(e.target.value) || 2000))}
                        className="h-8 px-2 bg-[#0a0c12] border border-white/[0.14] text-white font-mono"
                      />
                    </div>

                    <div className="flex flex-col justify-center gap-1.5 pt-1">
                      <label className="inline-flex items-center gap-2 text-white/80 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={proofScreenshots}
                          onChange={(e) => setProofScreenshots(e.target.checked)}
                        />
                        <span>Proof Screenshots (PNG)</span>
                      </label>
                      <label className="inline-flex items-center gap-2 text-white/80 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={strictSysPause}
                          onChange={(e) => setStrictSysPause(e.target.checked)}
                        />
                        <span>Strict Streaming Pause</span>
                      </label>
                      <label className="inline-flex items-center gap-2 text-white/80 cursor-pointer">
                        <input
                          type="checkbox"
                          checked={waitForIdle}
                          onChange={(e) => setWaitForIdle(e.target.checked)}
                        />
                        <span>Wait for Host Idle First</span>
                      </label>
                    </div>
                  </div>
                )}

                {/* Queue List */}
                {queue.length > 0 && (
                  <div className="pt-3 border-t border-white/[0.08] space-y-2">
                    <div className="flex items-center justify-between">
                      <span className="text-[11px] uppercase tracking-wider text-white/55 font-semibold inline-flex items-center gap-1.5">
                        <Layers className="w-3.5 h-3.5" />
                        Queued Benchmarks ({queue.length})
                      </span>
                      <button
                        type="button"
                        disabled={isRunning}
                        onClick={() => setQueue([])}
                        className="text-[11px] text-rose-400 hover:text-rose-300 cursor-pointer disabled:opacity-50"
                      >
                        Clear Queue
                      </button>
                    </div>
                    <div className="space-y-1.5">
                      {queue.map((item, idx) => (
                        <div
                          key={`${item.route}-${idx}`}
                          className="px-3 py-2 bg-[#0a0c12] border border-white/[0.08] flex items-center justify-between text-[12px]"
                        >
                          <div className="font-mono text-white/85">
                            <span className="text-white/45 mr-2">#{idx + 1}</span>
                            <span>{item.route}</span>
                            <span className="text-white/40 mx-2">·</span>
                            <span className="text-[var(--dl-accent)]">{item.preset}</span>
                            <span className="text-white/40 mx-2">·</span>
                            <span>{item.measuredRuns} run(s)</span>
                          </div>
                          <button
                            type="button"
                            disabled={isRunning}
                            onClick={() => setQueue((prev) => prev.filter((_, i) => i !== idx))}
                            className="text-white/45 hover:text-rose-400 cursor-pointer"
                          >
                            <Trash2 className="w-3.5 h-3.5" />
                          </button>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </div>

              {/* Live Progress & Console Log */}
              {(progress || logs.length > 0) && (
                <div className="dl-glass p-4 border border-white/[0.09] space-y-3">
                  {progress && (
                    <div className="flex items-center justify-between gap-3">
                      <div className="flex items-center gap-2 text-[13px] font-semibold text-white">
                        {progress.running && <Loader2 className="w-4 h-4 animate-spin text-[var(--dl-accent)]" />}
                        <span>{progress.stage}</span>
                      </div>
                      <span className="text-[11.5px] font-mono text-white/60">
                        Queue {progress.queueIndex}/{progress.queueTotal} · Step {progress.stepIndex}/{progress.stepTotal}
                      </span>
                    </div>
                  )}
                  <div className="max-h-48 overflow-y-auto bg-[#06070b] border border-white/[0.07] p-3 font-mono text-[11.5px] space-y-1">
                    {logs.map((l, i) => (
                      <div
                        key={i}
                        className={
                          l.level === 'ERROR'
                            ? 'text-rose-400'
                            : l.level === 'WARN'
                              ? 'text-amber-300'
                              : 'text-white/75'
                        }
                      >
                        [{l.level}] {l.message}
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* SECTION 2: RESULTS */}
          {section === 'results' && (
            <div className="space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <input
                  type="text"
                  value={filterText}
                  onChange={(e) => setFilterText(e.target.value)}
                  placeholder="Filter by route, preset, label..."
                  className="h-8 w-72 px-3 bg-[#0c0e14] border border-white/[0.12] text-[12px] text-white"
                />
                <div className="flex items-center gap-3">
                  <label className="inline-flex items-center gap-1.5 text-[11.5px] text-white/70 cursor-pointer">
                    <input
                      type="checkbox"
                      checked={includeZipScreenshots}
                      onChange={(e) => setIncludeZipScreenshots(e.target.checked)}
                    />
                    <span>Include PNGs in Export ZIP</span>
                  </label>
                  {compareRows.length >= 2 && (
                    <button
                      type="button"
                      onClick={() => setSection('compare')}
                      className="dl-chamfer-sm h-8 px-3.5 bg-white text-[#09090b] text-[11.5px] font-bold uppercase tracking-wide inline-flex items-center gap-1.5 cursor-pointer"
                    >
                      <GitCompare className="w-3.5 h-3.5" />
                      <span>Compare ({compareRows.length})</span>
                    </button>
                  )}
                </div>
              </div>

              {filteredResults.length === 0 ? (
                <div className="dl-glass p-10 text-center border border-white/[0.08]">
                  <Gauge className="w-8 h-8 text-white/30 mx-auto mb-2" />
                  <div className="text-[14px] font-semibold text-white">No VIrage Results Yet</div>
                  <div className="text-[12px] text-white/60 mt-1">
                    Run a benchmark from the Benchmark tab. Outputs are saved automatically to{' '}
                    <code className="font-mono text-white/85">{status?.outputsDir || 'virage-outputs'}</code>.
                  </div>
                </div>
              ) : (
                <div className="grid grid-cols-1 lg:grid-cols-12 gap-4">
                  {/* Results List */}
                  <div className="lg:col-span-7 space-y-2">
                    {filteredResults.map((res) => {
                      const active = selectedResult?.id === res.id
                      const checked = compareIds.includes(res.id)
                      const ver = verifyMap[res.id]
                      return (
                        <div
                          key={res.id}
                          onClick={() => setSelectedResultId(res.id)}
                          className={`p-3.5 border transition-colors cursor-pointer ${
                            active
                              ? 'bg-white/[0.09] border-[var(--dl-accent)]'
                              : 'bg-[#0c0e14]/85 border-white/[0.08] hover:border-white/[0.2]'
                          }`}
                        >
                          <div className="flex items-start justify-between gap-2">
                            <div className="flex items-center gap-2.5 min-w-0">
                              <input
                                type="checkbox"
                                checked={checked}
                                onClick={(e) => e.stopPropagation()}
                                onChange={() => toggleCompare(res.id)}
                                title="Select for Compare"
                              />
                              <div className="min-w-0">
                                <div className="text-[13px] font-semibold text-white truncate">
                                  {res.route || res.name}
                                  {res.label ? <span className="text-white/50 font-normal"> · {res.label}</span> : null}
                                </div>
                                <div className="text-[11px] font-mono text-white/50 truncate">
                                  {res.preset} · {res.outputSize || '?'} · {res.fgStatus} · {res.validRuns}/{res.measuredRuns} valid
                                </div>
                              </div>
                            </div>
                            <div className="flex items-center gap-2 shrink-0">
                              <div className="text-right font-mono">
                                <div className="text-[15px] font-bold text-white leading-none">
                                  {fmtNum(res.avgFps)} <span className="text-[10px] text-white/50">FPS</span>
                                </div>
                                <div className="text-[10.5px] text-white/55 mt-0.5">
                                  1%L {fmtNum(res.low1pctFps)}
                                </div>
                              </div>
                              {ver ? (
                                ver.passed ? (
                                  <CheckCircle2 className="w-4 h-4 text-emerald-400" />
                                ) : (
                                  <XCircle className="w-4 h-4 text-rose-400" />
                                )
                              ) : res.valid ? (
                                <CheckCircle2 className="w-4 h-4 text-emerald-400/70" />
                              ) : (
                                <XCircle className="w-4 h-4 text-amber-400" />
                              )}
                            </div>
                          </div>
                        </div>
                      )
                    })}
                  </div>

                  {/* Selected Result Inspector */}
                  {selectedResult && (
                    <div className="lg:col-span-5 dl-glass p-4 border border-white/[0.1] space-y-4 h-fit">
                      <div>
                        <div className="text-[14px] font-bold text-white break-all">
                          {selectedResult.name}
                        </div>
                        <div className="text-[11.5px] font-mono text-white/55 mt-0.5">
                          {selectedResult.seal || 'No settings seal'} · {selectedResult.baseProfile || 'Unknown profile'}
                        </div>
                      </div>

                      <div className="grid grid-cols-3 gap-2 font-mono">
                        {[
                          { k: 'Avg FPS', v: fmtNum(selectedResult.avgFps) },
                          { k: '1% Low', v: fmtNum(selectedResult.low1pctFps) },
                          { k: '0.1% Low', v: fmtNum(selectedResult.low01pctFps) },
                          { k: 'P50 ms', v: fmtNum(selectedResult.p50Ms, 2) },
                          { k: 'P95 ms', v: fmtNum(selectedResult.p95Ms, 2) },
                          { k: 'P99 ms', v: fmtNum(selectedResult.p99Ms, 2) },
                          { k: 'Worst ms', v: fmtNum(selectedResult.worstMs, 1) },
                          { k: 'Stutter %', v: fmtNum(selectedResult.stutterPct, 2) },
                          { k: 'Peak VRAM', v: selectedResult.peakVramMb ? `${Math.round(selectedResult.peakVramMb)} MB` : '—' },
                        ].map((m) => (
                          <div key={m.k} className="p-2 bg-[#0a0c12] border border-white/[0.07]">
                            <div className="text-[10px] text-white/45 uppercase">{m.k}</div>
                            <div className="text-[13px] font-bold text-white mt-0.5">{m.v}</div>
                          </div>
                        ))}
                      </div>

                      <div className="text-[11.5px] text-white/70 space-y-1 font-mono bg-[#0a0c12] p-2.5 border border-white/[0.07]">
                        <div>Hitches: &gt;50ms={selectedResult.hitches50} · &gt;100ms={selectedResult.hitches100} · &gt;250ms={selectedResult.hitches250}</div>
                        <div>Render→Output: {selectedResult.renderSize || '?'} → {selectedResult.outputSize || '?'}</div>
                        <div>BG Load: {selectedResult.bgVerdict} · FG: {selectedResult.fgStatus} · PNGs: {selectedResult.screenshotsCount}</div>
                        {selectedResult.invalidReason && (
                          <div className="text-amber-300">Invalid reason: {selectedResult.invalidReason}</div>
                        )}
                      </div>

                      {verifyMap[selectedResult.id] && (
                        <div
                          className={`p-2.5 text-[11px] font-mono border max-h-28 overflow-y-auto whitespace-pre-wrap ${
                            verifyMap[selectedResult.id].passed
                              ? 'bg-emerald-500/10 border-emerald-400/30 text-emerald-200'
                              : 'bg-rose-500/10 border-rose-400/30 text-rose-200'
                          }`}
                        >
                          {verifyMap[selectedResult.id].output || (verifyMap[selectedResult.id].passed ? 'Verified OK' : 'Verification failed')}
                        </div>
                      )}

                      <div className="flex flex-wrap gap-2">
                        <button
                          type="button"
                          disabled={busyAction !== null}
                          onClick={() => void handleVerify(selectedResult)}
                          className="dl-chamfer-sm h-8 px-3 bg-white/[0.08] hover:bg-white/[0.15] border border-white/[0.14] text-[11.5px] font-semibold text-white inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <ShieldCheck className="w-3.5 h-3.5 text-emerald-400" />
                          <span>Verify</span>
                        </button>
                        <button
                          type="button"
                          disabled={busyAction !== null}
                          onClick={() => void handleOpenReport([selectedResult.dir])}
                          className="dl-chamfer-sm h-8 px-3 bg-white text-[#09090b] text-[11.5px] font-bold inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <FileBarChart2 className="w-3.5 h-3.5" />
                          <span>Open Report</span>
                        </button>
                        <button
                          type="button"
                          disabled={busyAction !== null}
                          onClick={() => void handleExportZip(selectedResult)}
                          className="dl-chamfer-sm h-8 px-3 bg-white/[0.08] hover:bg-white/[0.15] border border-white/[0.14] text-[11.5px] font-semibold text-white inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <Archive className="w-3.5 h-3.5" />
                          <span>Export ZIP</span>
                        </button>
                        <button
                          type="button"
                          onClick={() => void openFolder(selectedResult.dir)}
                          className="dl-chamfer-sm h-8 px-3 bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.12] text-[11.5px] text-white/85 inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <FolderOpen className="w-3.5 h-3.5" />
                          <span>Folder</span>
                        </button>
                        <button
                          type="button"
                          disabled={busyAction !== null}
                          onClick={() => void handleDelete(selectedResult)}
                          className="dl-chamfer-sm h-8 px-2.5 bg-rose-500/15 hover:bg-rose-500/25 border border-rose-400/30 text-[11.5px] text-rose-300 inline-flex items-center cursor-pointer"
                          title="Delete result"
                        >
                          <Trash2 className="w-3.5 h-3.5" />
                        </button>
                      </div>
                    </div>
                  )}
                </div>
              )}
            </div>
          )}

          {/* SECTION 3: COMPARE */}
          {section === 'compare' && (
            <div className="space-y-4">
              {compareRows.length < 2 ? (
                <div className="dl-glass p-10 text-center border border-white/[0.08]">
                  <GitCompare className="w-8 h-8 text-white/30 mx-auto mb-2" />
                  <div className="text-[14px] font-semibold text-white">Select 2 to 10 Results to Compare</div>
                  <div className="text-[12px] text-white/60 mt-1">
                    Tick the checkboxes next to results in the <strong>Results</strong> tab to compare FPS, 1% lows, P99 frame times, and generate a combined offline VIrage HTML report.
                  </div>
                </div>
              ) : (
                <>
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex items-center gap-2 text-[12px] text-white/75">
                      <span>Baseline A:</span>
                      <select
                        value={baselineRow?.id ?? ''}
                        onChange={(e) => setBaselineId(e.target.value)}
                        className="h-8 px-2.5 bg-[#0c0e14] border border-white/[0.14] text-white font-mono text-[12px]"
                      >
                        {compareRows.map((r) => (
                          <option key={r.id} value={r.id}>
                            {r.label || r.name} ({fmtNum(r.avgFps)} FPS)
                          </option>
                        ))}
                      </select>
                    </div>

                    <button
                      type="button"
                      disabled={busyAction !== null}
                      onClick={() => void handleOpenReport(compareRows.map((r) => r.dir))}
                      className="dl-chamfer-sm h-8 px-4 bg-white text-[#09090b] text-[12px] font-bold uppercase tracking-wide inline-flex items-center gap-1.5 cursor-pointer"
                    >
                      <FileBarChart2 className="w-3.5 h-3.5" />
                      <span>Generate Comparison HTML Report</span>
                    </button>
                  </div>

                  {/* Settings comparability check */}
                  {(() => {
                    const seals = new Set(compareRows.map((r) => r.seal).filter(Boolean))
                    const routes = new Set(compareRows.map((r) => r.route).filter(Boolean))
                    const fair = seals.size <= 1 && routes.size <= 1
                    return (
                      <div
                        className={`p-3 border text-[12px] font-mono ${
                          fair
                            ? 'bg-emerald-500/10 border-emerald-400/30 text-emerald-200'
                            : 'bg-amber-500/10 border-amber-400/30 text-amber-200'
                        }`}
                      >
                        {fair
                          ? `FAIR MATCH — matching route (${[...routes][0] || 'same'}) and settings seal (${[...seals][0] || 'unsealed'}).`
                          : `SETTINGS / ROUTE MISMATCH — comparing ${routes.size} route(s) and ${seals.size} settings seal(s). Open the HTML report for full 117-field settings diff.`}
                      </div>
                    )
                  })()}

                  {/* Metric Comparison Bars */}
                  <div className="space-y-2.5">
                    {compareRows.map((row) => {
                      const isBase = row.id === baselineRow?.id
                      const fpsDelta = isBase ? { text: 'BASE A', tone: 'text-white/50' } : pctDelta(row.avgFps, baselineRow?.avgFps ?? null)
                      const lowDelta = isBase ? { text: '—', tone: 'text-white/40' } : pctDelta(row.low1pctFps, baselineRow?.low1pctFps ?? null)
                      const p99Delta = isBase ? { text: '—', tone: 'text-white/40' } : pctDelta(row.p99Ms, baselineRow?.p99Ms ?? null, true)
                      const widthPct = Math.max(4, Math.min(100, ((row.avgFps ?? 0) / maxCompareFps) * 100))
                      return (
                        <div key={row.id} className="dl-glass p-3.5 border border-white/[0.09] space-y-2">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <div className="font-semibold text-[13px] text-white">
                              {row.label || row.name}{' '}
                              <span className="text-[11px] font-mono text-white/45">
                                ({row.route} · {row.outputSize || '?'})
                              </span>
                            </div>
                            <div className="flex items-center gap-4 font-mono text-[12px]">
                              <span>
                                Avg <strong>{fmtNum(row.avgFps)}</strong>{' '}
                                <span className={fpsDelta.tone}>{fpsDelta.text}</span>
                              </span>
                              <span>
                                1%L <strong>{fmtNum(row.low1pctFps)}</strong>{' '}
                                <span className={lowDelta.tone}>{lowDelta.text}</span>
                              </span>
                              <span>
                                P99 <strong>{fmtNum(row.p99Ms, 1)}ms</strong>{' '}
                                <span className={p99Delta.tone}>{p99Delta.text}</span>
                              </span>
                            </div>
                          </div>
                          <div className="h-2 bg-white/[0.06] overflow-hidden">
                            <div
                              style={{ width: `${widthPct}%` }}
                              className={`h-full ${isBase ? 'bg-white/70' : 'bg-[var(--dl-accent)]'}`}
                            />
                          </div>
                        </div>
                      )
                    })}
                  </div>
                </>
              )}
            </div>
          )}

          {/* Required GPL-3.0-or-later VIrage Credit Footer */}
          <div className="pt-4 border-t border-white/[0.07] flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-white/50">
            <span>
              Powered by{' '}
              <button
                type="button"
                onClick={() => void openExternalUrl('https://github.com/VIrage-bench/VIrage')}
                className="text-white/80 hover:text-white underline inline-flex items-center gap-1 cursor-pointer"
              >
                <span>VIrage</span>
                <ExternalLink className="w-3 h-3" />
              </button>{' '}
              (GPL-3.0-or-later)
            </span>
            <span className="font-mono text-[11px]">
              Outputs stored in {status?.outputsDir || 'virage-outputs'}
            </span>
          </div>
        </div>
      </div>
    </div>
  )
}
