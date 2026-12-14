import React, { useMemo, useState } from 'react';
import { Search } from 'lucide-react';
import type { F10SchemaItem } from '../types';
import type { HelpTipData } from './PlayView';

const GROUPS: { id: string; label: string }[] = [
  { id: 'key', label: 'Recommended Levers' },
  { id: 'all', label: 'All Settings' },
  { id: 'display', label: 'Display & Picture' },
  { id: 'upscaling', label: 'Upscaling & Frame Gen' },
  { id: 'camera', label: 'Camera & FOV' },
  { id: 'world', label: 'World & LOD' },
  { id: 'shadows_rt', label: 'Shadows & RT' },
  { id: 'lighting', label: 'Lighting & Volumetrics' },
  { id: 'textures', label: 'Textures & Streaming' },
  { id: 'water_adv', label: 'Water, Foliage & Adv.' },
];

export const GraphicsView: React.FC<{
  schema: F10SchemaItem[];
  f10Values: Record<string, string>;
  rayTracing?: boolean;
  upscaler?: string;
  dlssRrInstalled?: boolean;
  skipIntro?: boolean;
  skipPipelinePrebuild?: boolean;
  onToggleSkipIntro?: () => void;
  onToggleSkipPipelinePrebuild?: () => void;
  onChangeF10: (key: string, val: string) => void;
  onApplyRecommended: () => void;
  onViewIni: () => void;
  onShowTip: (el: HTMLElement, data: HelpTipData) => void;
  onHideTip: () => void;
}> = ({
  schema,
  f10Values,
  rayTracing = false,
  upscaler = 'performance',
  dlssRrInstalled = false,
  skipIntro = true,
  skipPipelinePrebuild = false,
  onToggleSkipIntro,
  onToggleSkipPipelinePrebuild,
  onChangeF10,
  onApplyRecommended,
  onViewIni,
  onShowTip,
  onHideTip,
}) => {
  const [group, setGroup] = useState('key');
  const [query, setQuery] = useState('');
  const [modifiedOnly, setModifiedOnly] = useState(false);

  const modifiedCount = useMemo(
    () => Object.values(f10Values).filter((v) => v && v !== 'default').length,
    [f10Values],
  );

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return schema.filter((item) => {
      const val = f10Values[item.key] ?? 'default';
      if (modifiedOnly && (!val || val === 'default')) return false;
      if (!q) {
        if (group === 'key') return item.keyLever;
        if (group !== 'all' && item.group !== group) return false;
      } else {
        const hay = `${item.label} ${item.key} ${item.about} ${item.env ?? ''}`.toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
  }, [schema, f10Values, group, query, modifiedOnly]);

  return (
    <div className="h-full flex flex-col px-3 sm:px-6 pb-3 pt-1 gap-3 overflow-hidden">
      <div className="flex items-center justify-between gap-3 flex-wrap shrink-0">
        <div>
          <h1 className="text-lg font-semibold tracking-tight text-white">Graphics (F10)</h1>
          <p className="text-xs text-zinc-400">
            All {schema.length} F10 &amp; engine settings. Changes auto-save immediately to{' '}
            <span className="font-mono-num text-zinc-300">settings.ini</span>.
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            onClick={onApplyRecommended}
            className="px-3 py-1.5 rounded-lg bg-[#2DD4BF]/15 hover:bg-[#2DD4BF]/25 border border-[#2DD4BF]/35 text-xs font-medium text-[#2DD4BF] transition"
          >
            Apply Recommended
          </button>
          <button
            onClick={onViewIni}
            className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.13] border border-white/[0.10] text-xs text-zinc-200 transition"
          >
            View settings.ini
          </button>
        </div>
      </div>

      {/* Startup & External Benchmark Options */}
      {(onToggleSkipIntro || onToggleSkipPipelinePrebuild) && (
        <div className="grid grid-cols-1 lg:grid-cols-2 gap-2.5 shrink-0">
          {onToggleSkipIntro && (
            <div className="acrylic-card rounded-xl px-4 py-2.5 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="text-[12.5px] font-medium text-zinc-100">Skip Intro</div>
                <div className="text-[10.5px] text-zinc-400">
                  Off plays the intro Bink video; On skips straight to the menu.
                </div>
              </div>
              <button
                type="button"
                onClick={onToggleSkipIntro}
                className={`dl-switch shrink-0 ${skipIntro ? 'on' : ''}`}
              />
            </div>
          )}
          {onToggleSkipPipelinePrebuild && (
            <div className="acrylic-card rounded-xl px-4 py-2.5 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="text-[12.5px] font-medium text-zinc-100">
                  Skip Pipeline Prebuild (External / Mirage Benchmark Safe)
                </div>
                <div className="text-[10.5px] text-zinc-400">
                  Writes %LOCALAPPDATA%\DarlingLucia\skip_pipeline_prebuild.flag so direct larp.exe / Mirage launches trust warm blobs.
                </div>
              </div>
              <button
                type="button"
                onClick={onToggleSkipPipelinePrebuild}
                className={`dl-switch shrink-0 ${skipPipelinePrebuild ? 'on' : ''}`}
              />
            </div>
          )}
        </div>
      )}

      {/* Category Pills & Search */}
      <div className="acrylic rounded-xl p-2.5 flex flex-col gap-2.5 shrink-0">
        <div className="flex items-center gap-1.5 overflow-x-auto pb-0.5">
          {GROUPS.map((g) => {
            const active = !query.trim() && group === g.id;
            return (
              <button
                key={g.id}
                onClick={() => {
                  setGroup(g.id);
                  setQuery('');
                }}
                className={`px-3 py-1.5 rounded-lg text-xs font-medium whitespace-nowrap transition ${
                  active
                    ? 'bg-gradient-to-r from-[#FF5E62]/25 to-[#FFB35C]/20 text-white border border-[#FFB35C]/35'
                    : 'text-zinc-400 hover:text-white border border-transparent'
                }`}
              >
                {g.id === 'all' ? `All (${schema.length})` : g.label}
              </button>
            );
          })}
        </div>

        <div className="flex items-center justify-between gap-3 flex-wrap">
          <div className="relative flex-1 min-w-[220px] max-w-sm">
            <Search className="w-3.5 h-3.5 text-zinc-500 absolute left-3 top-1/2 -translate-y-1/2" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={`Search all ${schema.length} settings...`}
              className="w-full pl-8 pr-3 py-1.5 rounded-lg bg-[#0B0712]/75 border border-white/[0.08] text-xs text-white placeholder-zinc-500 outline-none focus:border-[#FFB35C]/50"
            />
          </div>
          <label className="flex items-center gap-2 text-xs text-zinc-300 cursor-pointer">
            <input
              type="checkbox"
              checked={modifiedOnly}
              onChange={(e) => setModifiedOnly(e.target.checked)}
              className="accent-[#FF5E62]"
            />
            <span>Modified only ({modifiedCount})</span>
          </label>
        </div>
      </div>

      {/* Matte Card 2-Column Grid (Zero per-card compositor blur for minimal WebView2 GPU RAM) */}
      <div className="flex-1 overflow-y-auto pr-1">
        <div className="grid grid-cols-1 xl:grid-cols-2 gap-2.5">
          {visible.map((item) => {
            const val = f10Values[item.key] ?? 'default';
            const isRec = item.recommended && val === item.recommended;
            const isSwitch = item.choices.length === 2 && item.choices[0] === 'off' && item.choices[1] === 'on';
            const f10Up = f10Values.upscaler;
            const dlssUpscalerActive =
              f10Up && f10Up !== 'default'
                ? f10Up === 'dlss'
                : !upscaler.startsWith('fsr') && upscaler !== 'off';
            const isDlssRr = item.key === 'dlss_rr';
            const rrAllowed = !isDlssRr || (rayTracing && dlssUpscalerActive);
            const tipData: HelpTipData = {
              about: item.about,
              key: item.key,
              env: item.env,
              when: item.when,
              rec: item.recommended,
              impact: item.perfHint,
            };

            return (
              <div
                key={item.key}
                className={`acrylic-card rounded-xl px-4 py-3 flex items-center justify-between gap-3 transition ${
                  rrAllowed ? 'hover:border-white/[0.15]' : 'opacity-60'
                }`}
              >
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2 min-w-0">
                    <span className="text-[13px] font-medium text-zinc-100 truncate">{item.label}</span>
                    {item.when === 'reset' && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] bg-amber-500/15 text-amber-300 border border-amber-500/25 shrink-0">
                        On Launch
                      </span>
                    )}
                    {item.when === 'start' && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] bg-rose-500/15 text-rose-300 border border-rose-500/25 shrink-0">
                        Restart
                      </span>
                    )}
                    {item.when === 'now' && (
                      <span className="w-1.5 h-1.5 rounded-full bg-[#2DD4BF]/80 shrink-0" title="Applies live" />
                    )}
                    {isRec && (
                      <span className="px-1.5 py-0.5 rounded text-[10px] bg-[#2DD4BF]/15 text-[#2DD4BF] shrink-0">
                        Rec
                      </span>
                    )}
                    {isDlssRr && (
                      <span
                        className={`px-1.5 py-0.5 rounded text-[10px] shrink-0 ${
                          dlssRrInstalled
                            ? 'bg-emerald-500/15 text-emerald-300'
                            : 'bg-zinc-500/15 text-zinc-400'
                        }`}
                      >
                        {dlssRrInstalled ? 'nvngx_dlssd.dll detected' : 'nvngx_dlssd.dll missing'}
                      </span>
                    )}
                    <span
                      className="help-q"
                      onMouseEnter={(e) => onShowTip(e.currentTarget, tipData)}
                      onMouseLeave={onHideTip}
                    >
                      ?
                    </span>
                  </div>
                  {isDlssRr && (
                    <div className="text-[10.5px] text-zinc-400 mt-1 leading-snug">
                      Off by default. Replaces RT denoisers with DLSS-RR when supported; can cause heavy FPS loss on
                      some RTX 20/30 cards unless paired with INT8 acceleration. Requires RT ON + DLSS.
                    </div>
                  )}
                </div>

                <div className="shrink-0">
                  {isSwitch ? (
                    <button
                      type="button"
                      disabled={!rrAllowed}
                      onClick={() => onChangeF10(item.key, val === 'on' ? 'off' : 'on')}
                      className={`dl-switch ${rrAllowed && val === 'on' ? 'on' : ''} ${
                        !rrAllowed ? 'cursor-not-allowed opacity-50' : ''
                      }`}
                    />
                  ) : (
                    <select
                      value={val}
                      onChange={(e) => onChangeF10(item.key, e.target.value)}
                      className="dl-select min-w-[144px]"
                    >
                      <option value="default">
                        {item.recommended ? `Default (Rec: ${item.recommended})` : 'Default'}
                      </option>
                      {item.choices.map((ch) => (
                        <option key={ch} value={ch}>
                          {ch}
                        </option>
                      ))}
                    </select>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
};
