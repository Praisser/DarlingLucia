import React, { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Copy, Maximize2, RefreshCw, X } from 'lucide-react';
import type { TelemetryRunDetail, TelemetryRunSummary, TelemetrySample } from '../types';

type MetricKey = 'fps' | 'cpuPct' | 'gpuPct' | 'vramMb';
type WindowSlice = 'full' | 'first60' | 'mid' | 'last60';

function fmtDuration(sec: number): string {
  const s = Math.max(0, Math.round(sec));
  if (s >= 3600) {
    const h = Math.floor(s / 3600);
    const m = Math.floor((s % 3600) / 60);
    const rem = s % 60;
    return `${h}:${String(m).padStart(2, '0')}:${String(rem).padStart(2, '0')}`;
  }
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${String(m).padStart(2, '0')}:${String(rem).padStart(2, '0')}`;
}

function fmtAxisTick(sec: number, totalSpanSec: number): string {
  const s = Math.max(0, Math.round(sec));
  if (totalSpanSec < 120) return `${s}s`;
  if (totalSpanSec >= 3600) {
    const mins = Math.round(s / 60);
    return `${mins}m`;
  }
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${m}:${String(rem).padStart(2, '0')}`;
}

function fmtPct(v: number | null | undefined): string {
  return v === null || v === undefined ? 'N/A' : `${v.toFixed(1)}%`;
}

function nearestIndexByTime(points: TelemetrySample[], targetT: number): number {
  let lo = 0;
  let hi = points.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (points[mid].tSec < targetT) lo = mid + 1;
    else hi = mid;
  }
  if (lo > 0 && Math.abs(points[lo - 1].tSec - targetT) <= Math.abs(points[lo].tSec - targetT)) {
    return lo - 1;
  }
  return lo;
}

export const TelemetryCharts: React.FC<{ onToast: (m: string) => void }> = ({ onToast }) => {
  const [runs, setRuns] = useState<TelemetryRunSummary[]>([]);
  const [selectedPath, setSelectedPath] = useState('');
  const [detail, setDetail] = useState<TelemetryRunDetail | null>(null);
  const [metric, setMetric] = useState<MetricKey>('fps');
  const [slice, setSlice] = useState<WindowSlice>('full');
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const [expanded, setExpanded] = useState(false);

  const loadRuns = () => {
    invoke<TelemetryRunSummary[]>('list_telemetry_runs', { limit: 12 })
      .then((list) => {
        setRuns(list);
        if (list[0] && !list.some((r) => r.path === selectedPath)) {
          setSelectedPath(list[0].path);
        }
      })
      .catch(() => {});
  };

  useEffect(() => {
    loadRuns();
  }, []);

  useEffect(() => {
    if (!selectedPath) return;
    let alive = true;
    setHoverIdx(null);
    invoke<TelemetryRunDetail>('parse_run_telemetry', { path: selectedPath, maxPoints: 200 })
      .then((d) => {
        if (alive) setDetail(d);
      })
      .catch(() => {});
    return () => {
      alive = false;
      setDetail(null);
    };
  }, [selectedPath]);

  const points = useMemo(() => {
    const src = detail?.samples ?? [];
    if (slice === 'full' || src.length === 0) return src;
    const total = src[src.length - 1].tSec;
    if (total <= 60) return src;
    if (slice === 'first60') {
      const sliced = src.filter((s) => s.tSec <= 60);
      return sliced.length >= 2 ? sliced : src.slice(0, Math.min(2, src.length));
    }
    if (slice === 'last60') {
      const sliced = src.filter((s) => s.tSec >= total - 60);
      return sliced.length >= 2 ? sliced : src.slice(-Math.min(2, src.length));
    }
    const sliced = src.filter((s) => s.tSec >= total * 0.25 && s.tSec <= total * 0.75);
    return sliced.length >= 2 ? sliced : src;
  }, [detail, slice]);

  const strokeColor =
    metric === 'fps'
      ? '#FF5E62'
      : metric === 'cpuPct'
        ? '#FFB35C'
        : metric === 'gpuPct'
          ? '#D946EF'
          : '#2DD4BF';

  const renderSvg = (W: number, H: number) => {
    const plotLeft = 42;
    const plotRight = W - 14;
    const plotTop = 12;
    const plotBottom = H - 26;
    const plotW = plotRight - plotLeft;
    const plotH = plotBottom - plotTop;

    const validValues = points
      .map((p) => p[metric])
      .filter((v): v is number => v !== null && v !== undefined && Number.isFinite(v));
    const hasMetricData = validValues.length > 0;
    const maxVal =
      metric === 'cpuPct' || metric === 'gpuPct'
        ? 100
        : Math.max(1, ...validValues);

    const tStart = points.length > 0 ? points[0].tSec : 0;
    const tEnd = points.length > 1 ? points[points.length - 1].tSec : tStart + 1;
    const tSpan = Math.max(1, tEnd - tStart);

    const xOf = (t: number) => plotLeft + ((t - tStart) / tSpan) * plotW;
    const yOf = (v: number) => plotBottom - (v / maxVal) * plotH;

    // Build SVG path skipping null points so missing CPU/GPU samples never draw fake 0% flatlines
    let dPath = '';
    let penDown = false;
    for (const p of points) {
      const val = p[metric];
      if (val === null || val === undefined || !Number.isFinite(val)) {
        penDown = false;
        continue;
      }
      const x = xOf(p.tSec);
      const y = yOf(val);
      dPath += `${penDown ? 'L' : 'M'}${x.toFixed(1)},${y.toFixed(1)} `;
      penDown = true;
    }

    const tickCount = 5;
    const ticks = Array.from({ length: tickCount }, (_, i) => tStart + (tSpan * i) / (tickCount - 1));

    const hovered = hoverIdx !== null && points[hoverIdx] ? points[hoverIdx] : null;
    const hoveredVal = hovered ? hovered[metric] : null;
    const scrubX = hovered ? xOf(hovered.tSec) : null;
    const scrubY = hoveredVal !== null && hoveredVal !== undefined ? yOf(hoveredVal) : null;
    const flipLeft = scrubX !== null && scrubX > W * 0.65;

    return (
      <svg
        viewBox={`0 0 ${W} ${H}`}
        className="w-full cursor-crosshair select-none block"
        style={{ height: H }}
        onMouseMove={(e) => {
          if (points.length < 2) return;
          const svgEl = e.currentTarget;
          let svgX = 0;
          const ctm = svgEl.getScreenCTM();
          if (ctm) {
            const pt = svgEl.createSVGPoint();
            pt.x = e.clientX;
            pt.y = e.clientY;
            svgX = pt.matrixTransform(ctm.inverse()).x;
          } else {
            const rect = svgEl.getBoundingClientRect();
            svgX = ((e.clientX - rect.left) / Math.max(1, rect.width)) * W;
          }
          const clampedX = Math.max(plotLeft, Math.min(plotRight, svgX));
          const hoverT = tStart + ((clampedX - plotLeft) / plotW) * tSpan;
          setHoverIdx(nearestIndexByTime(points, hoverT));
        }}
        onMouseLeave={() => setHoverIdx(null)}
      >
        {/* Horizontal gridlines + Y labels */}
        {[0, 0.5, 1].map((frac) => {
          const gy = plotBottom - frac * plotH;
          const labelVal = Math.round(maxVal * frac);
          return (
            <g key={frac}>
              <line
                x1={plotLeft}
                y1={gy}
                x2={plotRight}
                y2={gy}
                stroke={frac === 0 ? 'rgba(255,255,255,0.12)' : 'rgba(255,255,255,0.06)'}
                strokeDasharray={frac === 0 ? undefined : '3 3'}
              />
              <text
                x={plotLeft - 6}
                y={gy + 3}
                textAnchor="end"
                fill="rgba(180,175,190,0.75)"
                fontSize="9.5"
                className="font-mono-num"
              >
                {metric === 'cpuPct' || metric === 'gpuPct' ? `${labelVal}%` : labelVal}
              </text>
            </g>
          );
        })}

        {/* Dynamic X-axis ticks */}
        {points.length >= 2 &&
          ticks.map((tk, i) => (
            <text
              key={i}
              x={xOf(tk)}
              y={H - 7}
              textAnchor={i === 0 ? 'start' : i === ticks.length - 1 ? 'end' : 'middle'}
              fill="rgba(180,175,190,0.75)"
              fontSize="9.5"
              className="font-mono-num"
            >
              {fmtAxisTick(tk, tSpan)}
            </text>
          ))}

        {/* Empty / N/A notice for old logs without sidecar CPU/GPU */}
        {!hasMetricData && (
          <text
            x={plotLeft + plotW / 2}
            y={plotTop + plotH / 2}
            textAnchor="middle"
            fill="rgba(180,175,190,0.65)"
            fontSize="11.5"
          >
            {points.length === 0
              ? 'No frame samples in selected log'
              : `No ${metric === 'cpuPct' ? 'CPU %' : metric === 'gpuPct' ? 'GPU %' : metric} sidecar data recorded for this run`}
          </text>
        )}

        {dPath && <path d={dPath} fill="none" stroke={strokeColor} strokeWidth="2" strokeLinejoin="round" />}

        {/* Crosshair, snapped active dot & auto-flipped tooltip */}
        {hovered && scrubX !== null && (
          <g pointerEvents="none">
            <line
              x1={scrubX}
              y1={plotTop}
              x2={scrubX}
              y2={plotBottom}
              stroke="rgba(255,255,255,0.45)"
              strokeWidth="1"
              strokeDasharray="2 2"
            />
            {scrubY !== null && (
              <circle cx={scrubX} cy={scrubY} r="4" fill={strokeColor} stroke="#0B0712" strokeWidth="1.5" />
            )}
            <g transform={`translate(${flipLeft ? scrubX - 166 : scrubX + 10}, ${plotTop + 4})`}>
              <rect
                width="156"
                height="56"
                rx="6"
                fill="rgba(14,10,22,0.92)"
                stroke="rgba(255,255,255,0.16)"
                strokeWidth="1"
              />
              <text x="8" y="14" fill="#FFB35C" fontSize="9.5" className="font-mono-num">
                t = {fmtDuration(hovered.tSec)}
              </text>
              <text x="8" y="28" fill="#F4F2F7" fontSize="9.5" className="font-mono-num">
                FPS {hovered.fps.toFixed(1)} · VRAM {hovered.vramMb} MB
              </text>
              <text x="8" y="42" fill="#C4BDD1" fontSize="9.5" className="font-mono-num">
                CPU {fmtPct(hovered.cpuPct)} · GPU {fmtPct(hovered.gpuPct)}
              </text>
            </g>
          </g>
        )}
      </svg>
    );
  };

  const copyRaw = async () => {
    if (!selectedPath) return;
    try {
      const raw = await invoke<string>('read_raw_log', { path: selectedPath, maxBytes: 262144 });
      await navigator.clipboard.writeText(raw);
      onToast('Raw session log copied');
    } catch (e) {
      onToast(String(e));
    }
  };

  const copySummary = () => {
    if (!detail) return;
    const s = detail.summary;
    navigator.clipboard.writeText(
      `${s.fileName} (${fmtDuration(s.durationSecs)}) | Avg ${s.avgFps} FPS | 1% Low ${s.onePercentLow} FPS | Peak VRAM ${s.peakVramMb} MB | CPU ${fmtPct(s.avgCpuPct)} | GPU ${fmtPct(s.avgGpuPct)}`,
    );
    onToast('Telemetry summary copied');
  };

  const maxBarFps = Math.max(1, ...runs.map((r) => r.avgFps));

  return (
    <div className="space-y-4">
      <div className="acrylic-card rounded-xl p-4 flex flex-wrap items-center justify-between gap-3 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={selectedPath}
            onChange={(e) => setSelectedPath(e.target.value)}
            className="dl-select font-mono-num text-[11px] max-w-xs"
          >
            {runs.length === 0 && <option value="">No telemetry logs found</option>}
            {runs.map((r) => (
              <option key={r.path} value={r.path}>
                {r.fileName} · {fmtDuration(r.durationSecs)} · {r.avgFps} FPS
              </option>
            ))}
          </select>

          {(['full', 'first60', 'mid', 'last60'] as const).map((w) => (
            <button
              key={w}
              onClick={() => setSlice(w)}
              className={`px-2.5 py-1 rounded-md transition ${
                slice === w ? 'bg-white/[0.14] text-white border border-white/[0.18]' : 'text-zinc-400 hover:text-white'
              }`}
            >
              {w === 'full' ? 'Full' : w === 'first60' ? '1st 60s' : w === 'mid' ? 'Mid' : 'Last 60s'}
            </button>
          ))}
        </div>

        <div className="flex items-center gap-2">
          <button
            onClick={loadRuns}
            className="px-2.5 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-zinc-200 flex items-center gap-1"
            title="Refresh logs"
          >
            <RefreshCw className="w-3.5 h-3.5" />
          </button>
          <button
            onClick={copySummary}
            disabled={!detail}
            className="px-3 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] flex items-center gap-1.5 disabled:opacity-40"
          >
            <Copy className="w-3.5 h-3.5" /> Copy Summary
          </button>
          <button
            onClick={copyRaw}
            disabled={!selectedPath}
            className="px-3 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] flex items-center gap-1.5 disabled:opacity-40"
          >
            <Copy className="w-3.5 h-3.5" /> Copy Raw Log
          </button>
        </div>
      </div>

      <div className="acrylic-card rounded-xl p-4 space-y-3">
        <div className="flex items-center justify-between text-xs gap-2 flex-wrap">
          <div className="flex gap-1.5">
            {(
              [
                ['fps', 'FPS'],
                ['cpuPct', 'CPU %'],
                ['gpuPct', 'GPU %'],
                ['vramMb', 'VRAM MB'],
              ] as const
            ).map(([k, lbl]) => (
              <button
                key={k}
                onClick={() => setMetric(k)}
                className={`px-2.5 py-1 rounded-md transition ${
                  metric === k ? 'bg-[#2DD4BF]/20 text-[#2DD4BF]' : 'text-zinc-400 hover:text-white'
                }`}
              >
                {lbl}
              </button>
            ))}
          </div>
          <div className="flex items-center gap-3">
            {hoverIdx !== null && points[hoverIdx] ? (
              <span className="font-mono-num text-[#FFB35C]">
                t={fmtDuration(points[hoverIdx].tSec)} · {points[hoverIdx].fps.toFixed(1)} FPS · CPU{' '}
                {fmtPct(points[hoverIdx].cpuPct)} · GPU {fmtPct(points[hoverIdx].gpuPct)} · {points[hoverIdx].vramMb} MB
              </span>
            ) : (
              <span className="font-mono-num text-zinc-500">
                {points.length > 0
                  ? `${points.length} samples · ${fmtDuration(points[points.length - 1].tSec)}`
                  : 'Select a log with frame samples'}
              </span>
            )}
            <button
              onClick={() => setExpanded(true)}
              className="p-1 rounded-md hover:bg-white/[0.08] text-zinc-400 hover:text-white"
              title="Expand Graph"
            >
              <Maximize2 className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>
        <div className="rounded-lg bg-[#0B0712]/70 border border-white/[0.06] p-3">{renderSvg(680, 190)}</div>
      </div>

      <div className="acrylic-card rounded-xl p-4 space-y-3">
        <div className="text-xs font-medium text-white">Run Comparison (Avg FPS vs 1% Low)</div>
        {runs.length === 0 ? (
          <div className="text-xs text-zinc-400">No completed logs found yet in Logs/.</div>
        ) : (
          <div className="space-y-2">
            {runs.slice(0, 6).map((r) => (
              <button
                key={r.path}
                onClick={() => setSelectedPath(r.path)}
                className={`w-full text-left p-2 rounded-lg transition ${
                  r.path === selectedPath ? 'bg-white/[0.08]' : 'hover:bg-white/[0.04]'
                }`}
              >
                <div className="flex justify-between text-[11px] font-mono-num mb-1 gap-2">
                  <span className="truncate text-zinc-100">{r.fileName}</span>
                  <span className="text-zinc-400 shrink-0">
                    {r.avgFps} avg · {r.onePercentLow} 1% · {r.peakVramMb} MB · CPU {fmtPct(r.avgCpuPct)} · GPU{' '}
                    {fmtPct(r.avgGpuPct)}
                  </span>
                </div>
                <div className="h-2 w-full rounded-full bg-[#0B0712]/80 overflow-hidden relative">
                  <div
                    className="h-full bg-[#FFB35C]/80 rounded-full"
                    style={{ width: `${(r.avgFps / maxBarFps) * 100}%` }}
                  />
                  <div
                    className="h-full bg-[#2DD4BF] rounded-full absolute left-0 top-0"
                    style={{ width: `${(r.onePercentLow / maxBarFps) * 100}%` }}
                  />
                </div>
              </button>
            ))}
          </div>
        )}
      </div>

      {expanded && (
        <div className="fixed inset-0 z-[140] bg-black/70 backdrop-blur-sm flex items-center justify-center p-5">
          <div className="acrylic rounded-xl w-full max-w-4xl flex flex-col overflow-hidden">
            <div className="px-5 py-3.5 border-b border-white/[0.08] flex items-center justify-between">
              <div>
                <div className="text-sm font-semibold text-white">
                  {detail?.summary.fileName ?? 'Run Telemetry Inspection'}
                </div>
                {detail && (
                  <div className="text-[11px] text-zinc-400 font-mono-num">
                    {fmtDuration(detail.summary.durationSecs)} · Avg {detail.summary.avgFps} FPS · 1% Low{' '}
                    {detail.summary.onePercentLow} FPS · Peak {detail.summary.peakVramMb} MB · CPU{' '}
                    {fmtPct(detail.summary.avgCpuPct)} · GPU {fmtPct(detail.summary.avgGpuPct)}
                  </div>
                )}
              </div>
              <button
                onClick={() => setExpanded(false)}
                className="p-1.5 rounded-lg hover:bg-white/[0.08] text-zinc-400 hover:text-white"
              >
                <X className="w-4 h-4" />
              </button>
            </div>
            <div className="p-5">{renderSvg(820, 310)}</div>
          </div>
        </div>
      )}
    </div>
  );
};
