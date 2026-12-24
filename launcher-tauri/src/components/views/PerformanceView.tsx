import { useEffect, useMemo, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  Activity,
  Archive,
  ArrowDownToLine,
  Check,
  CheckCircle2,
  ChevronDown,
  Copy,
  FileCheck2,
  FolderOpen,
  Monitor,
  RefreshCw,
  Search,
  TerminalSquare,
  Trash2,
  XCircle,
} from 'lucide-react'
import TelemetryCharts from '@/components/views/TelemetryCharts'
import type {
  LogEntry,
  LogLevel,
  PerformanceSubTabId,
  PortWatchStatus,
  PortWatchValidationReport,
  TelemetryRunDetail,
  TelemetryRunSummary,
} from '@/types/launcher'

interface PerformanceViewProps {
  subTab: PerformanceSubTabId
  onSelectSubTab: (tab: PerformanceSubTabId) => void
  logs: LogEntry[]
  logsFolder: string
  isGameRunning: boolean
  isZippingLogs: boolean
  telemetryRuns: TelemetryRunSummary[]
  activeTelemetryRun: TelemetryRunDetail | null
  portWatch: PortWatchStatus | null
  validationReport: PortWatchValidationReport | null

  onSelectTelemetryRun: (runId: string) => void
  onRefreshTelemetry: () => void
  onCopyRawTelemetryLog: (runId: string) => Promise<void>
  onZipLogs: () => void
  onOpenFolder: (path: string) => void
  onClearLogs: () => void
  onRecheckPortWatch: () => void
  onUseTestingPreset: () => void
  onSwitchWindowsRes: (res: string) => void
  onInstallPresentMon: () => void
  onStartPresentMon: (dur: 60 | 120 | 180) => void
  onStopPresentMon: () => void
  onValidateLog: (fileName?: string) => void
}

type LevelFilter = 'ALL' | LogLevel

export default function PerformanceView({
  subTab,
  onSelectSubTab,
  logs,
  logsFolder,
  isGameRunning,
  isZippingLogs,
  telemetryRuns,
  activeTelemetryRun,
  portWatch,
  validationReport,
  onSelectTelemetryRun,
  onRefreshTelemetry,
  onCopyRawTelemetryLog,
  onZipLogs,
  onOpenFolder,
  onClearLogs,
  onRecheckPortWatch,
  onUseTestingPreset,
  onSwitchWindowsRes,
  onInstallPresentMon,
  onStartPresentMon,
  onStopPresentMon,
  onValidateLog,
}: PerformanceViewProps) {
  const [pmDuration, setPmDuration] = useState<60 | 120 | 180>(60)
  const [checksOpen, setChecksOpen] = useState(false)
  const [levelFilter, setLevelFilter] = useState<LevelFilter>('ALL')
  const [findText, setFindText] = useState('')
  const [followScroll, setFollowScroll] = useState(true)
  const [copiedConsole, setCopiedConsole] = useState(false)
  const consoleRef = useRef<HTMLDivElement | null>(null)

  const filteredLogs = useMemo(() => {
    const q = findText.trim().toLowerCase()
    return logs.filter((entry) => {
      if (levelFilter !== 'ALL' && entry.level !== levelFilter) return false
      if (q) {
        const hay = `${entry.scope} ${entry.message} ${entry.timestamp}`.toLowerCase()
        if (!hay.includes(q)) return false
      }
      return true
    })
  }, [findText, levelFilter, logs])

  useEffect(() => {
    if (!followScroll || subTab !== 'diagnostics') return
    const el = consoleRef.current
    if (el) el.scrollTop = el.scrollHeight
  }, [filteredLogs.length, followScroll, subTab])

  const handleCopyConsole = async () => {
    const raw = filteredLogs
      .map((l) => `[${l.timestamp}] [${l.level}] [${l.scope}] ${l.message}`)
      .join('\n')
    try {
      await navigator.clipboard.writeText(raw)
      setCopiedConsole(true)
      setTimeout(() => setCopiedConsole(false), 1500)
    } catch {
      // ignore
    }
  }

  const pwPassedCount =
    portWatch?.checks.filter((c) => c.passed).length ?? 0

  return (
    <div className="h-full overflow-y-auto px-6 sm:px-10 py-5">
      <div className="max-w-4xl mx-auto space-y-6">
        {/* Header + 3 Calm Sub-Views */}
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-[22px] font-semibold tracking-tight text-white">
              Performance
            </h1>
            <p className="text-[13px] text-[#888888] mt-0.5">
              Session frame-rate analytics, 4K capture tools, and diagnostics.
            </p>
          </div>

          <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-[#141414] border border-[#222222]">
            <button
              type="button"
              onClick={() => onSelectSubTab('recap')}
              className={`h-8.5 px-3.5 rounded-lg text-[12.5px] font-medium inline-flex items-center gap-2 transition-colors cursor-pointer ${
                subTab === 'recap'
                  ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                  : 'text-[#8e8e8e] hover:text-white'
              }`}
            >
              <Activity className="w-3.5 h-3.5" />
              <span>Session Recap</span>
            </button>

            <button
              type="button"
              onClick={() => onSelectSubTab('benchmark')}
              className={`h-8.5 px-3.5 rounded-lg text-[12.5px] font-medium inline-flex items-center gap-2 transition-colors cursor-pointer ${
                subTab === 'benchmark'
                  ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                  : 'text-[#8e8e8e] hover:text-white'
              }`}
            >
              <Monitor className="w-3.5 h-3.5" />
              <span>4K Capture</span>
            </button>

            <button
              type="button"
              onClick={() => onSelectSubTab('diagnostics')}
              className={`h-8.5 px-3.5 rounded-lg text-[12.5px] font-medium inline-flex items-center gap-2 transition-colors cursor-pointer ${
                subTab === 'diagnostics'
                  ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                  : 'text-[#8e8e8e] hover:text-white'
              }`}
            >
              <TerminalSquare className="w-3.5 h-3.5" />
              <span>Diagnostics</span>
            </button>
          </div>
        </div>

        {/* 1. SESSION RECAP */}
        {subTab === 'recap' && (
          <TelemetryCharts
            runs={telemetryRuns}
            activeRun={activeTelemetryRun}
            onSelectRun={onSelectTelemetryRun}
            onRefreshRuns={onRefreshTelemetry}
            onCopyRawLog={onCopyRawTelemetryLog}
          />
        )}

        {/* 2. 4K BENCHMARK (PORTWATCH) */}
        {subTab === 'benchmark' && portWatch && (
          <div className="space-y-5">
            {/* Primary Focal Point: PresentMon Frame-Time Recorder */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] p-6 space-y-4">
              <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="space-y-1">
                  <h2 className="text-[16px] font-semibold text-white">
                    Frame-Time Recorder (PresentMon)
                  </h2>
                  <p className="text-[12.5px] text-[#888888] max-w-lg">
                    Record hardware frame delivery during gameplay, or press{' '}
                    <kbd className="font-mono text-[11px] px-1.5 py-0.5 rounded bg-[#0a0a0a] border border-[#282828] text-white">
                      F11
                    </kbd>{' '}
                    at any time while in game.
                  </p>
                </div>

                <div className="flex items-center gap-2.5">
                  <div className="inline-flex items-center gap-1 bg-[#0a0a0a] p-1 rounded-xl border border-[#242424]">
                    {([60, 120, 180] as const).map((sec) => (
                      <button
                        key={sec}
                        type="button"
                        disabled={portWatch.recording}
                        onClick={() => setPmDuration(sec)}
                        className={`px-3 py-1 rounded-lg font-mono text-[11.5px] cursor-pointer ${
                          pmDuration === sec
                            ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                            : 'text-[#888888] hover:text-white'
                        }`}
                      >
                        {sec}s
                      </button>
                    ))}
                  </div>

                  {!portWatch.presentMonInstalled ? (
                    <button
                      type="button"
                      onClick={onInstallPresentMon}
                      style={{
                        backgroundColor: 'var(--dl-cta-bg)',
                        color: 'var(--dl-cta-text)',
                      }}
                      className="h-9.5 px-4 rounded-xl font-semibold text-[13px] cursor-pointer"
                    >
                      Install PresentMon
                    </button>
                  ) : portWatch.recording ? (
                    <button
                      type="button"
                      onClick={onStopPresentMon}
                      className="h-9.5 px-4 rounded-xl bg-[#dc2626] hover:bg-[#ef4444] text-white font-semibold text-[13px] cursor-pointer"
                    >
                      Stop ({portWatch.recordingElapsedSec}s /{' '}
                      {portWatch.recordingTargetSec}s)
                    </button>
                  ) : (
                    <button
                      type="button"
                      onClick={() => onStartPresentMon(pmDuration)}
                      style={{
                        backgroundColor: 'var(--dl-cta-bg)',
                        color: 'var(--dl-cta-text)',
                      }}
                      className="h-9.5 px-4 rounded-xl font-semibold text-[13px] hover:opacity-90 cursor-pointer"
                    >
                      Start {pmDuration}s Capture
                    </button>
                  )}
                </div>
              </div>

              {portWatch.recording && (
                <div className="h-1.5 rounded-full bg-[#0a0a0a] border border-[#242424] overflow-hidden">
                  <motion.div
                    animate={{
                      scaleX:
                        portWatch.recordingElapsedSec /
                        portWatch.recordingTargetSec,
                    }}
                    style={{ transformOrigin: 'left center' }}
                    className="h-full w-full bg-emerald-400"
                  />
                </div>
              )}

              <div className="pt-3 border-t border-[#1f1f1f] flex flex-wrap items-center justify-between gap-2">
                <button
                  type="button"
                  onClick={() => onOpenFolder(portWatch.capturesDir)}
                  className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#191919] border border-[#262626] text-[12px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
                >
                  <FolderOpen className="w-3.5 h-3.5" />
                  <span>Open Captures Folder</span>
                </button>

                <button
                  type="button"
                  onClick={() => onValidateLog('capture-4k-60s.csv')}
                  className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#191919] border border-[#262626] text-[12px] text-white inline-flex items-center gap-1.5 cursor-pointer"
                >
                  <FileCheck2 className="w-3.5 h-3.5 text-emerald-400" />
                  <span>Validate Capture Log</span>
                </button>
              </div>

              {validationReport && (
                <div className="rounded-xl bg-[#0d0d0d] border border-[#262626] p-3.5 space-y-1.5 text-[12px]">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-emerald-400">
                      {validationReport.passed ? 'Passed' : 'Failed'} —{' '}
                      {validationReport.fileName}
                    </span>
                    <span className="font-mono tabular-nums text-[#cccccc]">
                      Avg {validationReport.avgFps} FPS · 1% Low{' '}
                      {validationReport.onePercentLow} FPS · P99{' '}
                      {validationReport.p99FrameTimeMs} ms
                    </span>
                  </div>
                  <ul className="space-y-0.5 text-[11.5px] text-[#888888]">
                    {validationReport.notes.map((n, idx) => (
                      <li key={idx}>• {n}</li>
                    ))}
                  </ul>
                </div>
              )}
            </section>

            {/* 4K Desktop Switcher */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] p-5 flex flex-wrap items-center justify-between gap-4">
              <div>
                <h3 className="text-[14px] font-semibold text-white">
                  4K Desktop Output ({portWatch.desktopResolution.replace('x', '×')})
                </h3>
                <p className="text-[12px] text-[#888888] mt-0.5">
                  Temporarily switch Windows to 3840×2160 (supports DSR / VSR virtual 4K).
                </p>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => onSwitchWindowsRes('3840x2160')}
                  className="h-8.5 px-3.5 rounded-xl bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold cursor-pointer"
                >
                  Switch to 4K
                </button>
                <button
                  type="button"
                  onClick={() =>
                    onSwitchWindowsRes(portWatch.originalResolution)
                  }
                  className="h-8.5 px-3.5 rounded-xl bg-[#0d0d0d] hover:bg-[#191919] border border-[#262626] text-[12px] text-[#cccccc] cursor-pointer"
                >
                  Restore {portWatch.originalResolution.replace('x', '×')}
                </button>
              </div>
            </section>

            {/* PortWatch's testing rule */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] overflow-hidden">
              <button
                type="button"
                onClick={() => setChecksOpen((p) => !p)}
                className="w-full px-5 py-4 flex items-center justify-between text-left hover:bg-[#181818] transition-colors cursor-pointer"
              >
                <div>
                  <div className="text-[13.5px] font-semibold text-white">
                    PortWatch 4K Compliance Checklist ({pwPassedCount}/
                    {portWatch.checks.length} Ready)
                  </div>
                  <div className="text-[12px] text-[#888888]">
                    4K output, upscaler on Quality, ray tracing on, no frame generation, and PresentMon ready.
                  </div>
                </div>
                <ChevronDown
                  className={`w-4 h-4 text-[#888888] transition-transform ${
                    checksOpen ? 'rotate-180' : ''
                  }`}
                />
              </button>

              <AnimatePresence initial={false}>
                {checksOpen && (
                  <motion.div
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    className="border-t border-[#1f1f1f] p-4 space-y-3"
                  >
                    <div className="flex justify-end gap-2">
                      <button
                        type="button"
                        onClick={onUseTestingPreset}
                        className="h-7.5 px-3 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[11.5px] font-semibold cursor-pointer"
                      >
                        Use Testing Preset
                      </button>
                      <button
                        type="button"
                        onClick={onRecheckPortWatch}
                        className="h-7.5 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[11.5px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
                      >
                        <RefreshCw className="w-3 h-3" />
                        <span>Recheck</span>
                      </button>
                    </div>
                    <div className="grid grid-cols-1 sm:grid-cols-2 gap-2">
                      {portWatch.checks.map((chk) => (
                        <div
                          key={chk.id}
                          className="rounded-xl bg-[#0d0d0d] border border-[#202020] p-3 flex items-center gap-2.5"
                        >
                          {chk.passed ? (
                            <CheckCircle2 className="w-4 h-4 text-emerald-400 shrink-0" />
                          ) : (
                            <XCircle className="w-4 h-4 text-amber-400 shrink-0" />
                          )}
                          <div className="min-w-0">
                            <div className="text-[12.5px] font-medium text-white truncate">
                              {chk.label}
                            </div>
                            <div className="text-[11px] text-[#7c7c7c] truncate">
                              {chk.detail}
                            </div>
                          </div>
                        </div>
                      ))}
                    </div>
                  </motion.div>
                )}
              </AnimatePresence>
            </section>
          </div>
        )}

        {/* 3. DIAGNOSTICS & CONSOLE */}
        {subTab === 'diagnostics' && (
          <div className="space-y-4">
            <section className="rounded-2xl bg-[#141414] border border-[#222222] p-5 flex flex-wrap items-center justify-between gap-4">
              <div>
                <h2 className="text-[14.5px] font-semibold text-white">
                  Support &amp; Crash Diagnostics Bundle
                </h2>
                <p className="text-[12px] text-[#888888] mt-0.5">
                  Packages session logs, active <code className="font-mono">settings.ini</code>, and hardware info into a single zip.
                </p>
              </div>
              <button
                type="button"
                disabled={isZippingLogs}
                onClick={onZipLogs}
                style={{
                  backgroundColor: 'var(--dl-cta-bg)',
                  color: 'var(--dl-cta-text)',
                }}
                className="h-9.5 px-4 rounded-xl font-semibold text-[12.5px] inline-flex items-center gap-2 hover:opacity-90 cursor-pointer disabled:opacity-60"
              >
                <Archive className="w-3.5 h-3.5" />
                <span>
                  {isZippingLogs ? 'Creating Bundle...' : 'Export Support Zip'}
                </span>
              </button>
            </section>

            <section className="rounded-2xl bg-[#141414] border border-[#222222] overflow-hidden">
              <div className="px-4 py-3 border-b border-[#1f1f1f] flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-1.5">
                  <span
                    className={`w-2 h-2 rounded-full mr-1 ${
                      isGameRunning
                        ? 'bg-emerald-400 animate-pulse'
                        : 'bg-[#555555]'
                    }`}
                  />
                  {(['ALL', 'INFO', 'WARN', 'ERROR'] as LevelFilter[]).map(
                    (lvl) => (
                      <button
                        key={lvl}
                        type="button"
                        onClick={() => setLevelFilter(lvl)}
                        className={`px-2.5 py-1 rounded-lg font-mono text-[10.5px] transition-colors cursor-pointer ${
                          levelFilter === lvl
                            ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                            : 'bg-[#0c0c0c] border border-[#242424] text-[#888888] hover:text-white'
                        }`}
                      >
                        {lvl}
                      </button>
                    ),
                  )}
                </div>

                <div className="flex items-center gap-1.5">
                  <div className="relative">
                    <Search className="w-3.5 h-3.5 text-[#666666] absolute left-2.5 top-1/2 -translate-y-1/2" />
                    <input
                      type="text"
                      value={findText}
                      onChange={(e) => setFindText(e.target.value)}
                      placeholder="Find in log..."
                      className="h-7.5 w-40 pl-8 pr-2.5 rounded-lg bg-[#0c0c0c] border border-[#242424] text-[11.5px] text-white"
                    />
                  </div>
                  <button
                    type="button"
                    onClick={() => setFollowScroll((p) => !p)}
                    className={`h-7.5 px-2.5 rounded-lg border text-[11px] inline-flex items-center gap-1 cursor-pointer ${
                      followScroll
                        ? 'bg-emerald-500/10 border-emerald-500/30 text-emerald-300'
                        : 'bg-[#0c0c0c] border-[#242424] text-[#888888]'
                    }`}
                  >
                    <ArrowDownToLine className="w-3 h-3" />
                    <span>Follow</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => void handleCopyConsole()}
                    title="Copy Log"
                    className="h-7.5 w-7.5 rounded-lg bg-[#0c0c0c] hover:bg-[#1d1d1d] border border-[#242424] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
                  >
                    {copiedConsole ? (
                      <Check className="w-3.5 h-3.5 text-emerald-400" />
                    ) : (
                      <Copy className="w-3.5 h-3.5" />
                    )}
                  </button>
                  <button
                    type="button"
                    onClick={() => onOpenFolder(logsFolder)}
                    title="Open Logs Folder"
                    className="h-7.5 w-7.5 rounded-lg bg-[#0c0c0c] hover:bg-[#1d1d1d] border border-[#242424] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
                  >
                    <FolderOpen className="w-3.5 h-3.5" />
                  </button>
                  <button
                    type="button"
                    onClick={onClearLogs}
                    title="Clear Console"
                    className="h-7.5 w-7.5 rounded-lg bg-[#0c0c0c] hover:bg-[#1d1d1d] border border-[#242424] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
                  >
                    <Trash2 className="w-3.5 h-3.5" />
                  </button>
                </div>
              </div>

              <div
                ref={consoleRef}
                className="h-80 overflow-y-auto bg-[#0b0b0b] p-4 font-mono text-[11px] space-y-1 select-text"
              >
                {filteredLogs.map((entry) => {
                  const tone =
                    entry.level === 'ERROR'
                      ? 'text-red-400'
                      : entry.level === 'WARN'
                        ? 'text-amber-300'
                        : 'text-emerald-400'
                  return (
                    <div
                      key={entry.id}
                      className="flex items-start gap-2.5 hover:bg-[#141414] px-2 py-0.5 rounded"
                    >
                      <span className="text-[#595959] shrink-0 tabular-nums">
                        {entry.timestamp}
                      </span>
                      <span className={`w-11 shrink-0 font-semibold ${tone}`}>
                        {entry.level}
                      </span>
                      <span className="text-[#787878] shrink-0">
                        [{entry.scope}]
                      </span>
                      <span className="text-[#dedede] break-all">
                        {entry.message}
                      </span>
                    </div>
                  )
                })}
              </div>
            </section>
          </div>
        )}
      </div>
    </div>
  )
}
