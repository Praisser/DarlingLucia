import React, { useEffect, useState } from 'react';
import { Activity, BarChart3, Check, Flame, Play, Square } from 'lucide-react';
import type { GraphicsConfig, LauncherSettings } from '../types';
import type { SaveStatus } from '../hooks/useAutoSave';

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

export const PlayView: React.FC<{
  settings: LauncherSettings;
  f10Values: Record<string, string>;
  activeBuild: string;
  isRunning: boolean;
  elapsedSecs: number;
  saveStatus: SaveStatus;
  onPreset: (name: string) => void;
  onUpdateGraphics: (patch: Partial<GraphicsConfig>) => void;
  onLaunch: (preloadOnly: boolean) => void;
  onOpenTelemetry: () => void;
  onShowTip: (el: HTMLElement, data: HelpTipData) => void;
  onHideTip: () => void;
}> = ({
  settings,
  f10Values,
  activeBuild,
  isRunning,
  elapsedSecs,
  saveStatus,
  onPreset,
  onUpdateGraphics,
  onLaunch,
  onOpenTelemetry,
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

  return (
    <div className="h-full w-full flex flex-col justify-between px-6 pb-5 pt-2 relative">
      {/* FIXED RIGHT-HAND CLOCK ANCHORED TO BACKDROP */}
      <div className="fixed top-14 right-6 z-20 pointer-events-none text-right">
        <div className="text-[44px] leading-none font-light tracking-tight text-white/95 font-mono-num drop-shadow-[0_2px_14px_rgba(16,11,24,0.85)]">
          {timeText}
        </div>
        <div className="mt-1.5 flex items-center justify-end gap-2.5 text-xs text-zinc-200/85 drop-shadow-[0_1px_8px_rgba(16,11,24,0.9)]">
          {isRunning ? (
            <span className="inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full bg-[#2DD4BF]/15 border border-[#2DD4BF]/40 text-[#2DD4BF] font-mono-num text-[11px] font-medium">
              <span className="w-1.5 h-1.5 rounded-full bg-[#2DD4BF] animate-pulse" />
              Running · {fmtMMSS(elapsedSecs)}
            </span>
          ) : (
            <span className="text-[#FFB35C] font-medium">{dateText}</span>
          )}
        </div>
      </div>

      {/* COMPACT RIGHT-HAND 5-METRIC TELEMETRY CARD */}
      <div className="self-end mt-[74px] w-[328px] max-w-full acrylic rounded-2xl p-4 flex flex-col gap-3 z-10">
        <div className="flex items-center justify-between gap-2">
          <div className="text-xs font-semibold text-white flex items-center gap-2">
            <Activity className="w-3.5 h-3.5 text-[#FF5E62]" />
            <span>Last Run Telemetry</span>
          </div>
          <button
            onClick={onOpenTelemetry}
            className="text-[11px] text-[#2DD4BF] hover:underline flex items-center gap-1 font-medium"
          >
            <BarChart3 className="w-3 h-3" /> Graphs &amp; Logs →
          </button>
        </div>

        {r ? (
          <div className="grid grid-cols-3 gap-2">
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">Avg FPS</div>
              <div className="text-sm font-semibold font-mono-num text-[#FF5E62]">{r.avgFps}</div>
            </div>
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">1% Low</div>
              <div className="text-sm font-semibold font-mono-num text-white">{r.onePercentLowFps}</div>
            </div>
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">VRAM</div>
              <div className="text-sm font-semibold font-mono-num text-[#2DD4BF]">
                {(r.peakVramMb / 1024).toFixed(1)}G
              </div>
            </div>
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">CPU %</div>
              <div className="text-sm font-semibold font-mono-num text-[#FFB35C]">
                {r.avgCpuPct ? `${r.avgCpuPct}%` : '—'}
              </div>
            </div>
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">GPU %</div>
              <div className="text-sm font-semibold font-mono-num text-[#D946EF]">
                {r.avgGpuPct ? `${r.avgGpuPct}%` : '—'}
              </div>
            </div>
            <div className="rounded-lg bg-[#0B0712]/65 border border-white/[0.06] px-2.5 py-2">
              <div className="text-[10px] text-zinc-400">Cache</div>
              <div className="text-xs font-semibold text-emerald-300 mt-0.5">
                {r.coldCache ? 'Cold' : 'Warm'}
              </div>
            </div>
          </div>
        ) : (
          <p className="text-xs text-zinc-400">No completed run logged yet.</p>
        )}
      </div>

      {/* TALLER BOTTOM LAUNCH DOCK */}
      <div className="acrylic rounded-2xl px-5 py-4 flex flex-col gap-3.5 z-10 min-h-[146px] justify-between">
        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div className="flex items-center gap-1 p-1 rounded-xl bg-[#0B0712]/65 border border-white/[0.07]">
            {['Auto', 'Low Spec', 'Balanced', 'High 1440p', 'Custom'].map((p) => (
              <button
                key={p}
                onClick={() => onPreset(p)}
                className={`px-2.5 py-1 rounded-lg text-[11.5px] font-medium transition ${
                  settings.specProfile === p
                    ? 'bg-gradient-to-r from-[#FF5E62]/25 to-[#FFB35C]/20 text-white border border-[#FFB35C]/35'
                    : 'text-zinc-400 hover:text-white border border-transparent'
                }`}
              >
                {p}
              </button>
            ))}
          </div>

          <div className="flex items-center gap-2 flex-wrap">
            <select
              value={g.resolution}
              onChange={(e) => onUpdateGraphics({ resolution: e.target.value })}
              className="dl-select"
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
              className="dl-select"
              title="Upscaler"
            >
              {[
                ['performance', 'DLSS Perf'],
                ['balanced', 'DLSS Balanced'],
                ['quality', 'DLSS Quality'],
                ['dlaa', 'DLAA'],
                ['fsr-performance', 'FSR 3 Perf'],
                ['fsr-quality', 'FSR 3 Quality'],
                ['off', 'Upscaler Off'],
              ].map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>

            <select
              value={g.consoleProfile}
              onChange={(e) => onUpdateGraphics({ consoleProfile: e.target.value })}
              className="dl-select"
              title="Console Profile"
            >
              <option value="series-s">Series S</option>
              <option value="series-x">Series X</option>
            </select>

            <select
              value={g.windowMode}
              onChange={(e) => onUpdateGraphics({ windowMode: e.target.value })}
              className="dl-select"
              title="Display Mode"
            >
              <option value="borderless">Borderless</option>
              <option value="windowed">Windowed</option>
              <option value="fullscreen">Fullscreen</option>
            </select>

            <select
              value={g.frameCap}
              onChange={(e) => onUpdateGraphics({ frameCap: e.target.value })}
              className="dl-select"
              title="FPS Cap"
            >
              {[
                ['30', '30 FPS'],
                ['40', '40 FPS'],
                ['60', '60 FPS'],
                ['90', '90 FPS'],
                ['120', '120 FPS'],
                ['1000', 'Uncapped'],
              ].map(([v, l]) => (
                <option key={v} value={v}>
                  {l}
                </option>
              ))}
            </select>

            <div className="flex items-center gap-2 px-2.5 py-1 rounded-lg bg-[#0B0712]/65 border border-white/[0.08]">
              <span className="text-[11.5px] text-zinc-200 font-medium">RT</span>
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
        </div>

        <div className="flex items-center justify-between gap-4 pt-3 border-t border-white/[0.08] flex-wrap">
          <div className="flex items-center gap-3 text-xs text-zinc-400">
            <span className="inline-flex items-center gap-1.5 text-[#2DD4BF] font-medium">
              <Check className="w-3.5 h-3.5" />
              {saveStatus === 'saving' ? 'Saving...' : 'Auto-saved · settings.ini'}
            </span>
            <span className="text-white/20">|</span>
            <span className="font-mono-num text-zinc-300">{activeBuild}</span>
            <span className="text-white/20 hidden md:inline">|</span>
            <span className="font-mono-num text-[11.5px] text-zinc-400 hidden md:inline">
              {g.consoleProfile === 'series-x' ? 'Series X' : 'Series S'} · LOD{' '}
              {f10Values.lod_scale ?? g.lodScale} · {g.recordingWorkers} workers ·{' '}
              {g.reverb === 'dry' ? 'Dry audio' : 'Reverb on'}
            </span>
          </div>

          <div className="flex items-center gap-2.5">
            <button
              onClick={() => onLaunch(true)}
              disabled={isRunning}
              className="h-10 px-4 rounded-xl bg-white/[0.07] hover:bg-white/[0.13] border border-white/[0.10] text-xs font-medium text-zinc-100 flex items-center gap-2 disabled:opacity-40 transition"
            >
              <Flame className="w-3.5 h-3.5 text-[#FFB35C]" />
              <span>Warm Shaders</span>
            </button>
            <button
              onClick={() => onLaunch(false)}
              className={`h-10 px-7 rounded-xl text-sm flex items-center gap-2 ${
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
          </div>
        </div>
      </div>
    </div>
  );
};
