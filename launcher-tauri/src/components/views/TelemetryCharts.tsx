import { useMemo, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  Check,
  ChevronDown,
  Copy,
  FileText,
  Maximize2,
  RefreshCw,
  X,
} from 'lucide-react'
import type {
  TelemetryPoint,
  TelemetryRunDetail,
  TelemetryRunSummary,
} from '@/types/launcher'

type TimeSliceId = 'full' | 'first60' | 'mid' | 'last60'

interface TelemetryChartsProps {
  runs: TelemetryRunSummary[]
  activeRun: TelemetryRunDetail | null
  onSelectRun: (runId: string) => void
  onRefreshRuns: () => void
  onCopyRawLog: (runId: string) => Promise<void>
}

export default function TelemetryCharts({
  runs,
  activeRun,
  onSelectRun,
  onRefreshRuns,
  onCopyRawLog,
}: TelemetryChartsProps) {
  const [slice, setSlice] = useState<TimeSliceId>('full')
  const [hoverIdx, setHoverIdx] = useState<number | null>(null)
  const [copiedSummary, setCopiedSummary] = useState(false)
  const [copiedRaw, setCopiedRaw] = useState(false)
  const [expandedModal, setExpandedModal] = useState(false)
  const [comparisonOpen, setComparisonOpen] = useState(false)
  const [otherId, setOtherId] = useState('')

  const slicedSamples = useMemo<TelemetryPoint[]>(() => {
    if (!activeRun) return []
    const all = activeRun.samples
    if (slice === 'full' || all.length < 10) return all
    if (slice === 'first60') return all.filter((s) => s.sec <= 60)
    if (slice === 'last60') {
      const maxSec = all[all.length - 1]?.sec ?? 120
      return all.filter((s) => s.sec >= Math.max(0, maxSec - 60))
    }
    const start = Math.floor(all.length * 0.25)
    const end = Math.ceil(all.length * 0.75)
    return all.slice(start, end)
  }, [activeRun, slice])

  const handleCopySummary = async () => {
    if (!activeRun) return
    const summary = `${activeRun.label} (${activeRun.buildVersion}) | ${activeRun.resolution} ${activeRun.upscaler} | Avg: ${activeRun.avgFps} FPS | 1% Low: ${activeRun.onePercentLow} FPS | GPU: ${activeRun.gpuPct}% | CPU: ${activeRun.cpuPct}% | VRAM: ${activeRun.vramGb} GB | ${activeRun.bottleneck}`
    try {
      await navigator.clipboard.writeText(summary)
      setCopiedSummary(true)
      setTimeout(() => setCopiedSummary(false), 1500)
    } catch {
      // ignore
    }
  }

  const handleCopyRaw = async () => {
    if (!activeRun) return
    await onCopyRawLog(activeRun.id)
    setCopiedRaw(true)
    setTimeout(() => setCopiedRaw(false), 1500)
  }

  const top6Runs = runs.slice(0, 6)
  const otherRun = runs.find((r) => r.id === otherId && r.id !== activeRun?.id)
  const maxComparisonFps = Math.max(120, ...top6Runs.map((r) => r.avgFps))

  const hoveredSample =
    hoverIdx !== null && slicedSamples[hoverIdx] ? slicedSamples[hoverIdx] : null

  const diagnosisText = useMemo(() => {
    if (!activeRun) return ''
    if (!activeRun.cacheWarm) {
      return 'Shader compilation spikes detected early in the session — pre-warming shaders will smooth 1% lows.'
    }
    if (activeRun.bottleneck === 'GPU-Bound') {
      return 'Healthy GPU-limited run — your CPU and system memory kept frame delivery smooth.'
    }
    if (activeRun.bottleneck === 'CPU-Bound') {
      return 'Processor-limited in dense areas — lowering Crowd/Traffic density in Game Tuning will boost FPS.'
    }
    return 'Balanced CPU and GPU utilization across the recorded session.'
  }, [activeRun])

  const chartsGrid = (tall = false) => (
    <div className="grid grid-cols-1 md:grid-cols-2 gap-3.5">
      <SvgMetricChart
        title="Frame Rate"
        unit=" FPS"
        color="#f5f5f5"
        samples={slicedSamples}
        accessor={(p) => p.fps}
        hoverIdx={hoverIdx}
        onHoverIdx={setHoverIdx}
        height={tall ? 170 : 118}
      />
      <SvgMetricChart
        title="GPU Utilization"
        unit="%"
        color="#10b981"
        samples={slicedSamples}
        accessor={(p) => p.gpuPct}
        hoverIdx={hoverIdx}
        onHoverIdx={setHoverIdx}
        minOverride={0}
        maxOverride={100}
        height={tall ? 170 : 118}
      />
      <SvgMetricChart
        title="CPU Utilization"
        unit="%"
        color="#38bdf8"
        samples={slicedSamples}
        accessor={(p) => p.cpuPct}
        hoverIdx={hoverIdx}
        onHoverIdx={setHoverIdx}
        minOverride={0}
        maxOverride={100}
        height={tall ? 170 : 118}
      />
      <SvgMetricChart
        title="VRAM Usage"
        unit=" MB"
        color="#a78bfa"
        samples={slicedSamples}
        accessor={(p) => p.vramMb}
        hoverIdx={hoverIdx}
        onHoverIdx={setHoverIdx}
        height={tall ? 170 : 118}
      />
    </div>
  )

  return (
    <div className="space-y-5">
      {/* Focal Point: Clean Session Hero Summary Card */}
      {activeRun && (
        <section className="rounded-2xl bg-[#141414] border border-[#222222] p-5 space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex items-center gap-2">
              <select
                value={activeRun.id}
                onChange={(e) => onSelectRun(e.target.value)}
                aria-label="Select Session"
                className="h-9 px-3 rounded-xl bg-[#0c0c0c] border border-[#262626] text-[12.5px] font-medium text-white cursor-pointer"
              >
                {runs.map((r) => (
                  <option key={r.id} value={r.id} className="bg-[#141414]">
                    {r.label} ({r.startedAt})
                  </option>
                ))}
              </select>

              <button
                type="button"
                onClick={onRefreshRuns}
                title="Refresh session list"
                className="h-9 w-9 rounded-xl bg-[#0c0c0c] hover:bg-[#1a1a1a] border border-[#262626] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
              >
                <RefreshCw className="w-3.5 h-3.5" />
              </button>
            </div>

            <div className="flex items-center gap-2">
              {/* Time Window Slices */}
              <div className="inline-flex items-center gap-1 bg-[#0c0c0c] p-1 rounded-xl border border-[#242424]">
                {(
                  [
                    { id: 'full', label: 'Full' },
                    { id: 'first60', label: 'First 60s' },
                    { id: 'mid', label: 'Middle' },
                    { id: 'last60', label: 'Last 60s' },
                  ] as Array<{ id: TimeSliceId; label: string }>
                ).map((s) => (
                  <button
                    key={s.id}
                    type="button"
                    onClick={() => setSlice(s.id)}
                    className={`px-2.5 py-1 rounded-lg text-[11.5px] font-medium transition-colors cursor-pointer ${
                      slice === s.id
                        ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                        : 'text-[#888888] hover:text-white'
                    }`}
                  >
                    {s.label}
                  </button>
                ))}
              </div>

              <button
                type="button"
                onClick={() => setExpandedModal(true)}
                className="h-8.5 px-3 rounded-xl bg-[#0c0c0c] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
              >
                <Maximize2 className="w-3.5 h-3.5" />
                <span className="hidden sm:inline">Expand</span>
              </button>
            </div>
          </div>

          {/* Clean Metrics + Plain-English Diagnosis */}
          <div className="grid grid-cols-2 sm:grid-cols-5 gap-3 pt-1">
            <SummaryStat label="Average FPS" value={`${activeRun.avgFps}`} primary />
            <SummaryStat label="1% Low FPS" value={`${activeRun.onePercentLow}`} />
            <SummaryStat label="VRAM Peak" value={`${activeRun.vramGb} GB`} />
            <SummaryStat label="GPU / CPU" value={`${activeRun.gpuPct}% / ${activeRun.cpuPct}%`} />
            <SummaryStat
              label="Shader Cache"
              value={activeRun.cacheWarm ? 'Warm' : 'Cold'}
            />
          </div>

          <div className="pt-3 border-t border-[#1f1f1f] flex flex-wrap items-center justify-between gap-2 text-[12px]">
            <span className="text-[#a3a3a3]">{diagnosisText}</span>
            {hoveredSample && (
              <span className="font-mono tabular-nums text-[11.5px] text-white">
                {hoveredSample.sec}s · {hoveredSample.fps} FPS · GPU {hoveredSample.gpuPct}% · CPU{' '}
                {hoveredSample.cpuPct}%
              </span>
            )}
          </div>
        </section>
      )}

      {/* 4 Synchronized SVG Charts */}
      {chartsGrid(false)}

      {/* Progressive Disclosure: Session Comparison & Raw CSV Export */}
      <section className="rounded-2xl bg-[#141414] border border-[#222222] overflow-hidden">
        <button
          type="button"
          onClick={() => setComparisonOpen((p) => !p)}
          className="w-full px-5 py-4 flex items-center justify-between text-left hover:bg-[#181818] transition-colors cursor-pointer"
        >
          <div>
            <div className="text-[13.5px] font-semibold text-white">
              Compare Recent Runs &amp; Export Data
            </div>
            <div className="text-[12px] text-[#888888]">
              Side-by-side comparison of your last 6 sessions and raw CSV telemetry export.
            </div>
          </div>
          <ChevronDown
            className={`w-4 h-4 text-[#888888] transition-transform ${
              comparisonOpen ? 'rotate-180' : ''
            }`}
          />
        </button>

        <AnimatePresence initial={false}>
          {comparisonOpen && (
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              className="border-t border-[#1f1f1f] p-5 space-y-4"
            >
              <div className="space-y-2">
                {top6Runs.map((run) => {
                  const avgRatio = Math.min(1, run.avgFps / maxComparisonFps)
                  const lowRatio = Math.min(
                    1,
                    run.onePercentLow / maxComparisonFps,
                  )
                  return (
                    <div
                      key={run.id}
                      onClick={() => onSelectRun(run.id)}
                      className="grid grid-cols-12 items-center gap-3 text-[12px] cursor-pointer hover:bg-[#1b1b1b] px-2.5 py-1.5 rounded-lg"
                    >
                      <div className="col-span-4 truncate text-[#d4d4d4]">
                        {run.label}
                      </div>
                      <div className="col-span-6 h-2.5 rounded-full bg-[#0a0a0a] relative overflow-hidden">
                        <div
                          style={{
                            transform: `scaleX(${avgRatio})`,
                            transformOrigin: 'left center',
                          }}
                          className="absolute inset-0 bg-white/85"
                        />
                        <div
                          style={{
                            transform: `scaleX(${lowRatio})`,
                            transformOrigin: 'left center',
                          }}
                          className="absolute inset-y-0 left-0 w-full bg-emerald-400"
                        />
                      </div>
                      <div className="col-span-2 text-right font-mono tabular-nums text-[11.5px] text-white">
                        {run.avgFps}{' '}
                        <span className="text-[#777777]">
                          / {run.onePercentLow}
                        </span>
                      </div>
                    </div>
                  )
                })}
              </div>

              {activeRun && runs.length > 1 && (
                <div className="pt-3 border-t border-[#1f1f1f] space-y-3">
                  <div className="flex flex-wrap items-center gap-2 text-[12px] text-[#a3a3a3]">
                    <span>{activeRun.label} against</span>
                    <select
                      value={otherRun?.id ?? ''}
                      onChange={(e) => setOtherId(e.target.value)}
                      aria-label="Session to compare with"
                      className="h-8 px-2.5 rounded-lg bg-[#0c0c0c] border border-[#262626] text-[12px] text-white cursor-pointer"
                    >
                      <option value="" className="bg-[#141414]">
                        Pick a session
                      </option>
                      {runs
                        .filter((r) => r.id !== activeRun.id)
                        .map((r) => (
                          <option key={r.id} value={r.id} className="bg-[#141414]">
                            {r.label} ({r.startedAt})
                          </option>
                        ))}
                    </select>
                  </div>
                  {otherRun && <RunDifference run={activeRun} other={otherRun} />}
                </div>
              )}

              <div className="pt-3 border-t border-[#1f1f1f] flex items-center justify-end gap-2">
                <button
                  type="button"
                  onClick={() => void handleCopySummary()}
                  className="h-8.5 px-3.5 rounded-xl bg-[#0c0c0c] hover:bg-[#1c1c1c] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                >
                  {copiedSummary ? (
                    <Check className="w-3.5 h-3.5 text-emerald-400" />
                  ) : (
                    <Copy className="w-3.5 h-3.5" />
                  )}
                  <span>Copy Summary</span>
                </button>
                <button
                  type="button"
                  onClick={() => void handleCopyRaw()}
                  className="h-8.5 px-3.5 rounded-xl bg-[#0c0c0c] hover:bg-[#1c1c1c] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                >
                  {copiedRaw ? (
                    <Check className="w-3.5 h-3.5 text-emerald-400" />
                  ) : (
                    <FileText className="w-3.5 h-3.5" />
                  )}
                  <span>Copy Raw CSV</span>
                </button>
              </div>
            </motion.div>
          )}
        </AnimatePresence>
      </section>

      {/* Expanded Fullscreen Graph Modal */}
      <AnimatePresence>
        {expandedModal && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            className="fixed inset-0 z-50 bg-black/80 flex items-center justify-center p-6"
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.97 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.97 }}
              className="w-full max-w-5xl rounded-2xl bg-[#111111] border border-[#262626] p-6 space-y-4 shadow-2xl"
            >
              <div className="flex items-center justify-between border-b border-[#1f1f1f] pb-3">
                <div>
                  <h3 className="text-[15px] font-semibold text-white">
                    {activeRun?.label}
                  </h3>
                  <p className="text-[12px] text-[#888888]">
                    {activeRun?.resolution} · {activeRun?.upscaler} · Avg{' '}
                    {activeRun?.avgFps} FPS
                  </p>
                </div>
                <button
                  type="button"
                  onClick={() => setExpandedModal(false)}
                  className="h-8 w-8 rounded-lg bg-[#1a1a1a] flex items-center justify-center text-[#999999] hover:text-white cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>
              {chartsGrid(true)}
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  )
}

const COMPARED: Array<{
  label: string
  unit: string
  digits: number
  value: (r: TelemetryRunSummary) => number
  /** Which way is better; none where neither is. */
  better?: 'more'
}> = [
  { label: 'Average FPS', unit: '', digits: 1, value: (r) => r.avgFps, better: 'more' },
  { label: '1% Low FPS', unit: '', digits: 1, value: (r) => r.onePercentLow, better: 'more' },
  { label: 'VRAM Peak', unit: ' GB', digits: 1, value: (r) => r.vramGb },
  { label: 'GPU', unit: '%', digits: 0, value: (r) => r.gpuPct },
  { label: 'CPU', unit: '%', digits: 0, value: (r) => r.cpuPct },
]

function RunDifference({
  run,
  other,
}: {
  run: TelemetryRunSummary
  other: TelemetryRunSummary
}) {
  const settings = (r: TelemetryRunSummary) =>
    `${r.buildVersion} · ${r.resolution} · ${r.upscaler} · ${Math.round(r.durationSec / 60)} min · shaders ${r.cacheWarm ? 'ready' : 'not ready'}`
  return (
    <div className="space-y-2">
      <table className="w-full text-[12px] text-left">
        <thead className="text-[#777777]">
          <tr>
            <th className="font-normal py-1" />
            <th className="font-normal text-right">This</th>
            <th className="font-normal text-right">Other</th>
            <th className="font-normal text-right">Difference</th>
          </tr>
        </thead>
        <tbody className="font-mono tabular-nums text-white">
          {COMPARED.map((c) => {
            const [a, b] = [c.value(run), c.value(other)]
            const diff = Number((a - b).toFixed(c.digits))
            const colour =
              c.better && diff !== 0
                ? diff > 0
                  ? 'text-emerald-400'
                  : 'text-[#f87171]'
                : 'text-[#a3a3a3]'
            return (
              <tr key={c.label} className="border-t border-[#1b1b1b]">
                <th className="font-sans font-normal text-[#a3a3a3] py-1.5">{c.label}</th>
                <td className="text-right">{a.toFixed(c.digits)}{c.unit}</td>
                <td className="text-right">{b.toFixed(c.digits)}{c.unit}</td>
                <td className={`text-right ${colour}`}>
                  {diff > 0 ? '+' : ''}{diff.toFixed(c.digits)}{c.unit}
                </td>
              </tr>
            )
          })}
        </tbody>
      </table>
      <div className="text-[11.5px] text-[#777777] space-y-0.5">
        <div>This: {settings(run)}</div>
        <div>Other: {settings(other)}</div>
        <div>
          Two sessions only compare well on the same route, at the same time of day and with
          the same settings.
        </div>
      </div>
    </div>
  )
}

function SummaryStat({
  label,
  value,
  primary,
}: {
  label: string
  value: string
  primary?: boolean
}) {
  return (
    <div className="rounded-xl bg-[#0d0d0d] border border-[#202020] px-3.5 py-2.5">
      <div className="text-[11px] text-[#7c7c7c]">{label}</div>
      <div
        className={`font-display tabular-nums font-bold mt-0.5 ${
          primary ? 'text-[22px] text-white' : 'text-[16px] text-[#e5e5e5]'
        }`}
      >
        {value}
      </div>
    </div>
  )
}

function SvgMetricChart({
  title,
  unit,
  color,
  samples,
  accessor,
  hoverIdx,
  onHoverIdx,
  minOverride,
  maxOverride,
  height = 118,
}: {
  title: string
  unit: string
  color: string
  samples: TelemetryPoint[]
  accessor: (p: TelemetryPoint) => number
  hoverIdx: number | null
  onHoverIdx: (idx: number | null) => void
  minOverride?: number
  maxOverride?: number
  height?: number
}) {
  const w = 420
  const h = height
  const padY = 12
  const gradId = `grad-${title.replace(/[^a-zA-Z0-9]/g, '')}-${h}`

  const { polyline, areaPoints, coords, minVal, maxVal, latestVal } =
    useMemo(() => {
      if (!samples.length) {
        return {
          polyline: '',
          areaPoints: '',
          coords: [] as Array<{ x: number; y: number }>,
          minVal: 0,
          maxVal: 100,
          latestVal: 0,
        }
      }
      const vals = samples.map(accessor)
      const rawMin = minOverride ?? Math.min(...vals) * 0.92
      const rawMax = maxOverride ?? Math.max(...vals) * 1.06
      const span = Math.max(1, rawMax - rawMin)

      const xy = vals.map((v, i) => {
        const x = samples.length === 1 ? 0 : (i / (samples.length - 1)) * w
        const y = h - padY - ((v - rawMin) / span) * (h - padY * 2)
        return { x, y }
      })
      const pts = xy.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ')
      return {
        polyline: pts,
        areaPoints: `0,${h - padY} ${pts} ${w},${h - padY}`,
        coords: xy,
        minVal: Math.round(rawMin),
        maxVal: Math.round(rawMax),
        latestVal: vals[vals.length - 1] ?? 0,
      }
    }, [accessor, h, maxOverride, minOverride, samples])

  const activePoint =
    hoverIdx !== null && samples[hoverIdx]
      ? accessor(samples[hoverIdx])
      : latestVal
  const activeCoord =
    hoverIdx !== null && coords[hoverIdx] ? coords[hoverIdx] : null

  return (
    <div className="rounded-2xl bg-[#141414] border border-[#222222] p-4 space-y-2">
      <div className="flex items-center justify-between text-[12px]">
        <span className="font-medium text-[#a3a3a3]">{title}</span>
        <span style={{ color }} className="font-mono font-semibold tabular-nums">
          {activePoint}
          {unit}
        </span>
      </div>

      <svg
        viewBox={`0 0 ${w} ${h}`}
        className="w-full overflow-visible cursor-crosshair select-none"
        style={{ height }}
        onMouseMove={(e) => {
          if (!samples.length) return
          const rect = e.currentTarget.getBoundingClientRect()
          const relX = Math.max(
            0,
            Math.min(1, (e.clientX - rect.left) / rect.width),
          )
          const idx = Math.round(relX * (samples.length - 1))
          onHoverIdx(idx)
        }}
        onMouseLeave={() => onHoverIdx(null)}
      >
        <defs>
          <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={color} stopOpacity={0.2} />
            <stop offset="100%" stopColor={color} stopOpacity={0} />
          </linearGradient>
        </defs>

        <line x1={0} y1={padY} x2={w} y2={padY} stroke="#202020" strokeWidth={1} />
        <line x1={0} y1={h / 2} x2={w} y2={h / 2} stroke="#1b1b1b" strokeWidth={1} />
        <line x1={0} y1={h - padY} x2={w} y2={h - padY} stroke="#202020" strokeWidth={1} />

        {areaPoints && <polygon fill={`url(#${gradId})`} points={areaPoints} />}

        {polyline && (
          <polyline
            fill="none"
            stroke={color}
            strokeWidth={1.75}
            strokeLinejoin="round"
            points={polyline}
          />
        )}

        {activeCoord && (
          <>
            <line
              x1={activeCoord.x}
              y1={4}
              x2={activeCoord.x}
              y2={h - 4}
              stroke="#ffffff"
              strokeOpacity={0.35}
              strokeDasharray="3 3"
              strokeWidth={1}
            />
            <circle
              cx={activeCoord.x}
              cy={activeCoord.y}
              r={3.5}
              fill={color}
              stroke="#0a0a0a"
              strokeWidth={1.5}
            />
          </>
        )}
      </svg>

      <div className="flex items-center justify-between font-mono tabular-nums text-[10px] text-[#666666]">
        <span>min {minVal}</span>
        <span>max {maxVal}</span>
      </div>
    </div>
  )
}
