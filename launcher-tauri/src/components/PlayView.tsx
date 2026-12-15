import React, { useEffect, useState } from 'react';
import { Activity, BarChart3, Check, Flame, Play, Square, CloudSun } from 'lucide-react';
import type { GraphicsConfig, HostHardware, LauncherSettings, PreflightReport } from '../types';
import type { SaveStatus } from '../hooks/useAutoSave';
import { ReadinessChecks, buildChecks } from './ReadinessChecks';

export interface HelpTipData {
  about: string;
  key?: string;
  env?: string | null;
  when?: string;
  rec?: string | null;
  impact?: string | null;
}

function fmtMMSS(sec: number): string {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, '0')}:${String(s).padStart(2, '0')}`;
}

function deriveBottleneck(avgGpuPct?: number, avgCpuPct?: number, avgDraws?: number, avgFps?: number): {
  label: string;
  tone: string;
} {
  if ((avgGpuPct ?? 0) >= 85 && (avgCpuPct ?? 0) < 75) {
    return { label: 'GPU-Bound', tone: 'text-amber-300' };
  }
  if ((avgCpuPct ?? 0) >= 80 && (avgGpuPct ?? 0) < 80) {
    return { label: 'CPU-Bound', tone: 'text-rose-300' };
  }
  if ((avgDraws ?? 0) >= 5200 && (avgFps ?? 0) > 0 && (avgFps ?? 0) < 30) {
    return { label: 'Draw/CPU-Bound', tone: 'text-rose-300' };
  }
  if ((avgGpuPct ?? 0) > 0 || (avgCpuPct ?? 0) > 0) {
    return { label: 'Balanced', tone: 'text-[#2DD4BF]' };
  }
  return { label: 'Balanced', tone: 'text-zinc-300' };
}

export const PlayView: React.FC<{
  settings: LauncherSettings;
  f10Values: Record<string, string>;
  hardware: HostHardware | null;
  preflight: PreflightReport | null;
  activeBuild: string;
  shadersWarm: boolean;
  weatherFix: boolean;
  shaStatus: 'idle' | 'verified' | 'mismatch';
  isRunning: boolean;
  elapsedSecs: number;
  saveStatus: SaveStatus;
  onPreset: (name: string) => void;
  onUpdateGraphics: (patch: Partial<GraphicsConfig>) => void;
  onEnableWeatherFix: () => void;
  onOpenUacModal: () => void;
  onLaunch: (preloadOnly: boolean) => void;
  onOpenTelemetry: () => void;
  busyTool: string | null;
  onRunTool: (tool: string) => void;
  onOpenPaths: () => void;
  onStreamAuto: () => void;
  onRefresh: () => void;
  onShowTip: (el: HTMLElement, data: HelpTipData) => void;
  onHideTip: () => void;
}> = ({
  settings,
  f10Values,
  hardware,
  preflight,
  activeBuild,
  shadersWarm,
  weatherFix,
  shaStatus,
  isRunning,
  elapsedSecs,
  saveStatus,
  onPreset,
  onUpdateGraphics,
  onEnableWeatherFix,
  onOpenUacModal,
  onLaunch,
  onOpenTelemetry,
  busyTool,
  onRunTool,
  onOpenPaths,
  onStreamAuto,
  onRefresh,
  onShowTip,
  onHideTip,
}) => {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    const id = window.setInterval(() => setNow(new Date()), 15_000);
    return () => window.clearInterval(id);
  }, []);

  const timeText = now.toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' });
  const dateText = now.toLocaleDateString([], { weekday: 'short', month: 'short', day: 'numeric' });
  const r = settings.lastRun;
  const g = settings.graphics;

  const checks = buildChecks({
    hardware,
    preflight,
    graphics: g,
    specProfile: settings.specProfile,
    shaStatus,
    shadersWarm,
    isRunning,
    onRunTool,
    onOpenPaths,
    onOpenUacModal,
    onPreset,
    onStreamAuto,
    onWarm: () => onLaunch(true),
  });

  const bottleneck = r ? deriveBottleneck(r.avgGpuPct, r.avgCpuPct, r.avgDraws, r.avgFps) : null;

  return (
    <div className="h-full w-full overflow-y-auto overflow-x-hidden">
      <div className="min-h-full flex flex-col gap-4 px-3 sm:px-6 pb-4 pt-2">
      {/* TOP REGION: readiness + notes (left), clock + last run (right); wraps on narrow windows */}
      <div className="flex flex-wrap-reverse items-start justify-between gap-4 z-10">
        <div className="flex flex-col gap-2.5 flex-1 min-w-[280px] max-w-[540px]">
          <ReadinessChecks checks={checks} busyTool={busyTool} onRefresh={onRefresh} />

          {/* Weather Fix callout — auto-hides once weatherFix is ON; RT-off lighting note stays minimal when !rayTracing */}
          {(!weatherFix || !g.rayTracing) && (
            <div className="acrylic rounded-xl px-3.5 py-2.5 flex items-center justify-between gap-3 text-[11.5px] text-zinc-300">
              <div className="flex items-start gap-2">
                <CloudSun className="w-3.5 h-3.5 text-zinc-400 shrink-0 mt-0.5" />
                <span className="leading-snug">
                  {!g.rayTracing
                    ? 'Interior lighting is not yet perfect with RT off (known issue, actively being improved).'
                    : ''}
                  {!weatherFix ? (!g.rayTracing ? ' Enable Weather Fix if weather gets stuck.' : 'Enable Weather Fix if weather gets stuck.') : ''}
                </span>
              </div>
              {!weatherFix && (
                <button
                  onClick={onEnableWeatherFix}
                  className="shrink-0 px-2.5 py-1 rounded-md bg-white/[0.08] hover:bg-white/[0.15] border border-white/[0.10] text-zinc-100 text-[11px] font-medium transition"
                >
                  Enable
                </button>
              )}
            </div>
          )}
        </div>

        <div className="flex flex-col items-stretch gap-3 w-full sm:w-[332px] shrink-0">
        <div className="text-right pointer-events-none">
          <div className="text-[32px] lg:text-[42px] leading-none font-light tracking-tight text-white/95 font-mono-num drop-shadow-[0_2px_10px_rgba(16,11,24,0.85)]">
            {timeText}
          </div>
          <div className="mt-1 flex items-center justify-end gap-2 text-xs text-zinc-200/85">
            {isRunning ? (
              <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-md bg-[#2DD4BF]/15 border border-[#2DD4BF]/35 text-[#2DD4BF] font-mono-num text-[11px] font-medium">
                <span className="w-1.5 h-1.5 rounded-full bg-[#2DD4BF] animate-pulse" />
                Running · {fmtMMSS(elapsedSecs)}
              </span>
            ) : (
              <span className="text-zinc-300 font-medium">{dateText}</span>
            )}
          </div>
        </div>
        {/* COMPACT RIGHT-HAND TELEMETRY CARD */}
        <div className="acrylic rounded-xl p-4 flex flex-col gap-3">
          <div className="flex items-center justify-between gap-2">
            <div className="text-xs font-semibold text-white flex items-center gap-2">
              <Activity className="w-3.5 h-3.5 text-[var(--coral)]" />
              <span>Last Run Telemetry</span>
            </div>
            <button
              onClick={onOpenTelemetry}
              className="text-[11px] text-[#2DD4BF] hover:underline flex items-center gap-1 font-medium"
            >
              <BarChart3 className="w-3 h-3" /> Details →
            </button>
          </div>

          {r ? (
            <>
              <div className="grid grid-cols-3 gap-2">
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">Avg FPS</div>
                  <div className="text-sm font-semibold font-mono-num text-white">{r.avgFps}</div>
                </div>
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">1% Low</div>
                  <div className="text-sm font-semibold font-mono-num text-zinc-200">{r.onePercentLowFps}</div>
                </div>
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">VRAM</div>
                  <div className="text-sm font-semibold font-mono-num text-[#2DD4BF]">
                    {(r.peakVramMb / 1024).toFixed(1)}G
                  </div>
                </div>
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">CPU %</div>
                  <div className="text-sm font-semibold font-mono-num text-zinc-200">
                    {r.avgCpuPct ? `${r.avgCpuPct}%` : '—'}
                  </div>
                </div>
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">GPU %</div>
                  <div className="text-sm font-semibold font-mono-num text-zinc-200">
                    {r.avgGpuPct ? `${r.avgGpuPct}%` : '—'}
                  </div>
                </div>
                <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.07] px-2.5 py-2">
                  <div className="text-[10px] text-zinc-400">Cache</div>
                  <div className="text-xs font-semibold text-emerald-300 mt-0.5">
                    {r.coldCache ? 'Cold' : 'Warm'}
                  </div>
                </div>
              </div>
              {bottleneck && (
                <div className="flex items-center justify-between text-[11px] pt-1 border-t border-white/[0.07]">
                  <span className="text-zinc-400">Bottleneck</span>
                  <span className={`font-medium font-mono-num ${bottleneck.tone}`}>{bottleneck.label}</span>
                </div>
              )}
            </>
          ) : (
            <p className="text-xs text-zinc-400">No completed run logged yet.</p>
          )}
        </div>
        </div>
      </div>

      <div className="flex-1" />

      {/* BOTTOM REGION: Compact Quick Settings (bottom-left) + Play / Warm Shaders (bottom-right) */}
      <div className="flex items-end justify-between gap-4 z-10 flex-wrap">
        {/* BOTTOM-LEFT COMPACT QUICK SETTINGS */}
        <div className="acrylic rounded-xl p-3.5 flex flex-col gap-2.5 flex-1 min-w-[280px] max-w-[720px]">
          <div className="flex items-center justify-between gap-3 flex-wrap">
            <div className="flex items-center gap-1 p-0.5 rounded-lg bg-[#0B0712]/65 border border-white/[0.07]">
              {['Auto', 'Low Spec', 'Balanced', 'High 1440p', 'Custom'].map((p) => (
                <button
                  key={p}
                  onClick={() => onPreset(p)}
                  className={`px-2 py-1 rounded-md text-[11px] font-medium transition ${
                    settings.specProfile === p
                      ? 'bg-white/[0.14] text-white border border-white/[0.18]'
                      : 'text-zinc-400 hover:text-white border border-transparent'
                  }`}
                >
                  {p}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-2 text-[11px] text-zinc-400">
              <span className="inline-flex items-center gap-1 text-[#2DD4BF]">
                <Check className="w-3 h-3" />
                {saveStatus === 'saving' ? 'Saving...' : 'Saved'}
              </span>
              <span className="font-mono-num text-zinc-300">{activeBuild}</span>
            </div>
          </div>

          <div className="flex items-center gap-1.5 flex-wrap">
            <select
              value={g.resolution}
              onChange={(e) => onUpdateGraphics({ resolution: e.target.value })}
              className="dl-select text-[11.5px] py-1 px-2"
              title="Resolution"
            >
              {[
                ['720p', '720p'],
                ['936p', '936p'],
                ['1080p', '1080p'],
                ['1440p', '1440p'],
                ['3440x1440', '3440×1440'],
                ['4k', '4K'],
              ].map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>

            <select
              value={g.upscaler}
              onChange={(e) => onUpdateGraphics({ upscaler: e.target.value })}
              className="dl-select text-[11.5px] py-1 px-2"
              title="Upscaler"
            >
              {[
                ['performance', 'DLSS Perf'],
                ['balanced', 'DLSS Balanced'],
                ['quality', 'DLSS Quality'],
                ['dlaa', 'DLAA'],
                ['fsr-performance', 'FSR 3 Perf'],
                ['fsr-balanced', 'FSR 3 Balanced'],
                ['fsr-quality', 'FSR 3 Quality'],
                ['off', 'Off'],
              ].map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>

            <select
              value={g.consoleProfile}
              onChange={(e) => onUpdateGraphics({ consoleProfile: e.target.value })}
              className="dl-select text-[11.5px] py-1 px-2"
              title="Console Profile"
            >
              <option value="series-s">Series S</option>
              <option value="series-x">Series X</option>
            </select>

            <select
              value={g.windowMode}
              onChange={(e) => onUpdateGraphics({ windowMode: e.target.value })}
              className="dl-select text-[11.5px] py-1 px-2"
              title="Display Mode"
            >
              <option value="borderless">Borderless</option>
              <option value="windowed">Windowed</option>
              <option value="fullscreen">Fullscreen</option>
            </select>

            <select
              value={g.frameCap || '0'}
              onChange={(e) => onUpdateGraphics({ frameCap: e.target.value })}
              className="dl-select text-[11.5px] py-1 px-2"
              title="FPS Cap"
            >
              {[
                ['0', 'Default'],
                ['30', '30 FPS'],
                ['40', '40 FPS'],
                ['60', '60 FPS'],
                ['90', '90 FPS'],
                ['120', '120 FPS'],
                ['144', '144 FPS'],
                ['1000', 'Uncapped'],
              ].map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>

            <div className="flex items-center gap-1.5 px-2 py-1 rounded-lg bg-[#0B0712]/65 border border-white/[0.08]">
              <span className="text-[11px] text-zinc-200 font-medium">RT</span>
              <button
                type="button"
                onClick={() => onUpdateGraphics({ rayTracing: !g.rayTracing })}
                className={`dl-switch ${g.rayTracing ? 'on' : ''}`}
              />
              <span
                className="help-q"
                onMouseEnter={(e) =>
                  onShowTip(e.currentTarget, {
                    about: 'Enables hardware ray-traced sun and local shadows.',
                    key: 'rt_directional_shadows / rt_local_shadows',
                    when: 'now',
                    rec: 'Off (8-12 GB GPUs)',
                    impact: 'Disabling RT saves ~18-30% GPU frame time and ~1.4 GB VRAM.',
                  })
                }
                onMouseLeave={onHideTip}
              >
                ?
              </span>
            </div>
          </div>

          <div className="text-[10.5px] font-mono-num text-zinc-400">
            {g.consoleProfile === 'series-x' ? 'Series X' : 'Series S'} · LOD {f10Values.lod_scale ?? g.lodScale} ·{' '}
            {g.recordingWorkers} workers · {g.reverb === 'dry' ? 'Dry audio' : 'Reverb on'}
          </div>
        </div>

        {/* BOTTOM-RIGHT: Prominent Play + conditional Warm Shaders directly below */}
        <div className="flex flex-col items-stretch gap-2 min-w-[200px] flex-1 sm:flex-none">
          <button
            onClick={() => onLaunch(false)}
            className={`h-12 px-8 rounded-xl text-sm flex items-center justify-center gap-2 ${
              isRunning ? 'btn-stop' : 'btn-play'
            }`}
          >
            {isRunning ? (
              <>
                <Square className="w-4 h-4 fill-current" />
                <span>Stop</span>
              </>
            ) : (
              <>
                <Play className="w-4 h-4 fill-current" />
                <span>Play</span>
              </>
            )}
          </button>

          {!shadersWarm && (
            <button
              onClick={() => onLaunch(true)}
              disabled={isRunning}
              className="h-9 px-4 rounded-lg acrylic hover:bg-white/[0.12] text-xs font-medium text-zinc-200 flex items-center justify-center gap-2 disabled:opacity-40 transition"
            >
              <Flame className="w-3.5 h-3.5 text-amber-400" />
              <span>Warm Shaders</span>
            </button>
          )}
        </div>
      </div>
      </div>
    </div>
  );
};
