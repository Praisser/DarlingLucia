import React, { useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Copy, Maximize2, RefreshCw, X } from 'lucide-react';
import type { TelemetryRunDetail, TelemetryRunSummary } from '../types';

type MetricKey = 'fps' | 'cpuPct' | 'gpuPct' | 'vramMb';
type WindowSlice = 'full' | 'first60' | 'mid' | 'last60';

function fmtMMSS(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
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
    invoke<TelemetryRunDetail>('parse_run_telemetry', { path: selectedPath, maxPoints: 100 })
      .then((d) => {
        if (alive) setDetail(d);
      })
      .catch(() => {});
    return () => {
      alive = false;
      setDetail(null); // Free telemetry array when switching away to keep RAM tiny
    };
  }, [selectedPath]);

  const points = useMemo(() => {
    const src = detail?.samples ?? [];
    if (slice === 'full' || src.length === 0) return src;
    const total = src[src.length - 1].tSec;
    if (slice === 'first60') return src.filter((s) => s.tSec <= Math.min(60, total));
    if (slice === 'last60') return src.filter((s) => s.tSec >= Math.max(0, total - 60));
    return src.filter((s) => s.tSec >= total * 0.25 && s.tSec <= total * 0.75);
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
    const padX = 8;
    const padY = 10;
    const maxVal = Math.max(1, ...points.map((p) => p[metric]));
    const dPath =
      points.length < 2
        ? ''
        : points
            .map((p, i) => {
              const x = padX + (i / (points.length - 1)) * (W - padX * 2);
              const y = H - padY - (p[metric] / maxVal) * (H - padY * 2);
              return `${i === 0 ? 'M' : 'L'}${x.toFixed(1)},${y.toFixed(1)}`;
            })
            .join(' ');

    const scrubX =
      hoverIdx !== null && points.length > 1
        ? padX + (hoverIdx / (points.length - 1)) * (W - padX * 2)
        : null;

    return (
      <svg
        viewBox={`0 0 ${W} ${H}`}
        className="w-full overflow-visible cursor-crosshair"
        style={{ height: H }}
        onMouseMove={(e) => {
          if (points.length < 2) return;
          const rect = e.currentTarget.getBoundingClientRect();
          const ratio = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
          setHoverIdx(Math.round(ratio * (points.length - 1)));
        }}
        onMouseLeave={() => setHoverIdx(null)}
      >
        <line x1={padX} y1={padY} x2={W - padX} y2={padY} stroke="rgba(255,255,255,0.06)" strokeDasharray="3 3" />
        <line x1={padX} y1={H / 2} x2={W - padX} y2={H / 2} stroke="rgba(255,255,255,0.06)" strokeDasharray="3 3" />
        <line x1={padX} y1={H - padY} x2={W - padX} y2={H - padY} stroke="rgba(255,255,255,0.08)" />
        {dPath && <path d={dPath} fill="none" stroke={strokeColor} strokeWidth="2" />}
        {scrubX !== null && (
          <line x1={scrubX} y1={padY} x2={scrubX} y2={H - padY} stroke="rgba(255,255,255,0.45)" strokeWidth="1" />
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
      `${s.fileName} (${fmtMMSS(s.durationSecs)}) | Avg ${s.avgFps} FPS | 1% Low ${s.onePercentLow} FPS | Peak VRAM ${s.peakVramMb} MB | CPU ${s.avgCpuPct}% | GPU ${s.avgGpuPct}%`,
    );
    onToast('Telemetry summary copied');
  };

  const maxBarFps = Math.max(1, ...runs.map((r) => r.avgFps));

  return (
    <div className="space-y-4">
      {/* Run Selector & Actions */}
      <div className="acrylic-card rounded-2xl p-4 flex flex-wrap items-center justify-between gap-3 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={selectedPath}
            onChange={(e) => setSelectedPath(e.target.value)}
            className="dl-select font-mono-num text-[11px] max-w-xs"
          >
            {runs.length === 0 && <option value="">No telemetry logs found</option>}
            {runs.map((r) => (
              <option key={r.path} value={r.path}>
                {r.fileName} · {fmtMMSS(r.durationSecs)} · {r.avgFps} FPS
              </option>
            ))}
          </select>

          {(['full', 'first60', 'mid', 'last60'] as const).map((w) => (
            <button
              key={w}
              onClick={() => setSlice(w)}
              className={`px-2.5 py-1 rounded-lg transition ${
                slice === w ? 'bg-[#FF5E62]/20 text-white border border-[#FFB35C]/30' : 'text-zinc-400 hover:text-white'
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

      {/* Pure SVG Time-Series Line Graph */}
      <div className="acrylic-card rounded-2xl p-4 space-y-3">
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
                className={`px-2.5 py-1 rounded-lg transition ${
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
                t={fmtMMSS(points[hoverIdx].tSec)} · {points[hoverIdx].fps} FPS · CPU {points[hoverIdx].cpuPct}% · GPU{' '}
                {points[hoverIdx].gpuPct}% · {points[hoverIdx].vramMb} MB
              </span>
            ) : (
              <span className="font-mono-num text-zinc-500">
                {points.length > 0 ? `${points.length} samples plotted` : 'Select a log with frame samples'}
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
        <div className="rounded-xl bg-[#0B0712]/70 border border-white/[0.06] p-3">{renderSvg(680, 170)}</div>
      </div>

      {/* Cross-Run Bar Chart */}
      <div className="acrylic-card rounded-2xl p-4 space-y-3">
        <div className="text-xs font-medium text-white">Run Comparison (Avg FPS vs 1% Low)</div>
        {runs.length === 0 ? (
          <div className="text-xs text-zinc-400">No completed logs found yet in Logs/.</div>
        ) : (
          <div className="space-y-2">
            {runs.slice(0, 6).map((r) => (
              <button
                key={r.path}
                onClick={() => setSelectedPath(r.path)}
                className={`w-full text-left p-2 rounded-xl transition ${
                  r.path === selectedPath ? 'bg-white/[0.08]' : 'hover:bg-white/[0.04]'
                }`}
              >
                <div className="flex justify-between text-[11px] font-mono-num mb-1 gap-2">
                  <span className="truncate text-zinc-100">{r.fileName}</span>
                  <span className="text-zinc-400 shrink-0">
                    {r.avgFps} avg · {r.onePercentLow} 1% · {r.peakVramMb} MB · CPU {r.avgCpuPct}% · GPU {r.avgGpuPct}%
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

      {/* Expanded Graph Modal */}
      {expanded && (
        <div className="fixed inset-0 z-[140] bg-black/70 backdrop-blur-sm flex items-center justify-center p-5">
          <div className="acrylic rounded-2xl w-full max-w-4xl flex flex-col overflow-hidden">
            <div className="px-5 py-3.5 border-b border-white/[0.08] flex items-center justify-between">
              <div>
                <div className="text-sm font-semibold text-white">
                  {detail?.summary.fileName ?? 'Run Telemetry Inspection'}
                </div>
                {detail && (
                  <div className="text-[11px] text-zinc-400 font-mono-num">
                    Avg {detail.summary.avgFps} FPS · 1% Low {detail.summary.onePercentLow} FPS · Peak{' '}
                    {detail.summary.peakVramMb} MB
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
            <div className="p-5">{renderSvg(820, 290)}</div>
          </div>
        </div>
      )}
    </div>
  );
};
