import React, { useState } from 'react';
import { AlertTriangle, CheckCircle2, ChevronDown, ChevronRight, Loader2, RefreshCw, XCircle } from 'lucide-react';
import type { GraphicsConfig, HostHardware, PreflightReport } from '../types';
import { autoStreamBudgetMb } from '../lib/streamBudget';
import { autoProfile } from '../lib/autoProfile';

type State = 'ok' | 'warn' | 'fail';

interface Check {
  id: string;
  label: string;
  detail: string;
  state: State;
  action?: { label: string; run: () => void; busyKey?: string };
}

const ICON: Record<State, React.ReactNode> = {
  ok: <CheckCircle2 className="w-3.5 h-3.5 text-[#2DD4BF] shrink-0" />,
  warn: <AlertTriangle className="w-3.5 h-3.5 text-amber-300 shrink-0" />,
  fail: <XCircle className="w-3.5 h-3.5 text-rose-300 shrink-0" />,
};

/// Every check the old launcher's Readiness Checklist made, with its state
/// shown even when it passes, and a one-click fix where there is one.
export function buildChecks(args: {
  hardware: HostHardware | null;
  preflight: PreflightReport | null;
  graphics: GraphicsConfig;
  specProfile: string;
  shaStatus: 'idle' | 'verified' | 'mismatch';
  shadersWarm: boolean;
  isRunning: boolean;
  onRunTool: (tool: string) => void;
  onOpenPaths: () => void;
  onOpenUacModal: () => void;
  onPreset: (name: string) => void;
  onStreamAuto: () => void;
  onWarm: () => void;
}): Check[] {
  const { hardware: hw, preflight: pf, graphics: g } = args;
  const out: Check[] = [];
  if (!pf) return out;

  out.push({
    id: 'runtime',
    label: 'DarlingLucia runtime',
    detail: pf.runtimeExists ? `Found · ${pf.runtimeVersion ?? 'version unknown'}` : 'DarlingLucia.exe not found',
    state: pf.runtimeExists ? 'ok' : 'fail',
    action: pf.runtimeExists ? undefined : { label: 'Set path', run: args.onOpenPaths },
  });
  out.push({
    id: 'sha',
    label: 'Runtime integrity',
    detail:
      args.shaStatus === 'verified'
        ? 'SHA-256 matches the release'
        : args.shaStatus === 'mismatch'
          ? 'SHA-256 differs from the release (local build or damaged file)'
          : 'Checked when you press Play',
    state: args.shaStatus === 'mismatch' ? 'warn' : 'ok',
  });
  out.push({
    id: 'game',
    label: 'Title folder',
    detail: pf.gameValid ? pf.gameExeFound ?? 'Title executable found' : 'Pick your title folder',
    state: pf.gameValid ? 'ok' : 'fail',
    action: pf.gameValid ? undefined : { label: 'Select', run: args.onOpenPaths },
  });
  if (pf.defenderLocked) {
    out.push({
      id: 'defender',
      label: 'Runtime file lock',
      detail: 'Windows Defender or another program is holding DarlingLucia.exe',
      state: 'fail',
    });
  }
  out.push({
    id: 'd3d12',
    label: 'D3D12 Agility SDK',
    detail: pf.d3d12Installed ? 'D3D12Core.dll ready' : 'Needed to start the game',
    state: pf.d3d12Installed ? 'ok' : 'fail',
    action: pf.d3d12Installed ? undefined : { label: 'Install', run: () => args.onRunTool('get-d3d12'), busyKey: 'get-d3d12' },
  });

  if (hw?.vendor === 'NVIDIA') {
    out.push({
      id: 'dlss',
      label: 'NVIDIA DLSS',
      detail: pf.dlssInstalled ? 'Streamline DLLs ready' : 'Recommended on NVIDIA cards',
      state: pf.dlssInstalled ? 'ok' : g.upscaler.startsWith('fsr') || g.upscaler === 'off' ? 'warn' : 'fail',
      action: pf.dlssInstalled ? undefined : { label: 'Install', run: () => args.onRunTool('get-dlss'), busyKey: 'get-dlss' },
    });
    const heapOk = !hw.nvHeapUnset && (hw.nvHeapMb ?? 0) >= 1024;
    const want = hw.ramGb <= 16 ? 1024 : 2048;
    out.push({
      id: 'nvheap',
      label: 'NVIDIA shader heap',
      detail: heapOk ? `${hw.nvHeapMb} MiB set` : `512 MiB default; set ${want} MiB once to avoid device-removed crashes`,
      state: heapOk ? 'ok' : 'warn',
      action: heapOk ? undefined : { label: 'Fix', run: args.onOpenUacModal },
    });
  } else if (hw) {
    out.push({
      id: 'fsr',
      label: 'AMD FSR 3',
      detail: pf.fsrInstalled ? 'FSR 3 DLLs ready' : 'Recommended upscaler on AMD / Intel',
      state: pf.fsrInstalled ? 'ok' : 'warn',
      action: pf.fsrInstalled ? undefined : { label: 'Install', run: () => args.onRunTool('get-fsr'), busyKey: 'get-fsr' },
    });
  }

  if (hw && hw.vramGb > 0) {
    const auto = autoProfile(hw);
    const onAuto = args.specProfile === 'Auto';
    out.push({
      id: 'profile',
      label: onAuto ? `Auto profile · ${auto.tier}` : `Your own settings · ${auto.tier}`,
      detail: onAuto
        ? `${auto.summary}. Picked from this PC's memory; if anything feels off, change it on the Graphics page or below.`
        : `Auto would pick: ${auto.summary}`,
      state: 'ok',
      action: onAuto ? undefined : { label: 'Use Auto', run: () => args.onPreset('Auto') },
    });
  }

  if (hw) {
    const low = hw.ramGb <= 18 || hw.vramGb <= 8.5;
    const safe =
      g.consoleProfile === 'series-s' && (g.streamBudgetMb === 0 || g.streamBudgetMb <= 2500);
    out.push({
      id: 'tuning',
      label: low ? `${Math.round(hw.ramGb)} GB RAM / ${Math.round(hw.vramGb)} GB VRAM tuning` : 'Memory profile',
      detail: !low
        ? 'Enough memory for any profile'
        : safe
          ? 'Series S · safe stream budget'
          : `${g.consoleProfile === 'series-x' ? 'Series X' : 'High stream budget'} may stutter or crash on this PC`,
      state: !low || safe ? 'ok' : 'warn',
      action: !low || safe ? undefined : { label: 'Apply Low Spec', run: () => args.onPreset('Low Spec') },
    });

    const auto = autoStreamBudgetMb(hw.vramGb, g.rayTracing, g.resolution);
    const set = g.streamBudgetMb;
    const over = auto !== null && set > 0 && set > auto;
    // Far below what the card holds: the game thins far textures to their
    // blurriest level once the pool fills, with VRAM left unused (seen on a
    // 16 GB card set to 2048 MB). Never on 8 GB cards, where 2048 is the floor.
    const under = auto !== null && set > 0 && hw.vramGb >= 10 && set < auto * 0.6 && auto - set >= 1536;
    out.push({
      id: 'stream',
      label: 'Stream budget',
      detail:
        set > 0
          ? `${set} MB set${auto !== null ? ` · auto would be ~${auto} MB for ${hw.vramGb.toFixed(0)} GB VRAM` : ''}${
              over ? ' · above what the card holds' : under ? ' · far below what the card holds: textures will turn blurry' : ''
            }`
          : `Auto · ~${auto ?? '?'} MB from ${hw.vramGb.toFixed(0)} GB VRAM, ${g.resolution}, RT ${g.rayTracing ? 'on' : 'off'}`,
      state: over || under ? 'warn' : 'ok',
      action: over || under ? { label: 'Use auto', run: args.onStreamAuto } : undefined,
    });

    const commit = hw.commitHeadroomGb;
    out.push({
      id: 'commit',
      label: 'RAM + page file free',
      detail:
        commit >= 8
          ? `${commit.toFixed(1)} GB free to commit`
          : `${commit.toFixed(1)} GB free to commit; raise the page file (16 GB or system managed)`,
      state: commit >= 8 ? 'ok' : commit >= 4 ? 'warn' : 'fail',
    });
    if (hw.storageFreeGb > 0) {
      out.push({
        id: 'disk',
        label: 'Free disk space',
        detail: `${hw.storageFreeGb.toFixed(0)} GB free on the game's drive${hw.storageFreeGb < 20 ? '; the cache and streaming need ~20 GB' : ''}`,
        state: hw.storageFreeGb >= 20 ? 'ok' : hw.storageFreeGb >= 8 ? 'warn' : 'fail',
      });
    }
  }

  const cacheMb = pf.pipelineCacheMb;
  const warm = args.shadersWarm || (cacheMb ?? 0) > 0;
  out.push({
    id: 'cache',
    label: 'Shader cache',
    detail: cacheMb === null
      ? `${warm ? 'Warm · ' : ''}Measuring pipeline cache…`
      : warm
        ? `Warm · ${cacheMb} MB of pipelines`
        : `Cold · ${cacheMb} MB of pipelines: the first start builds shaders, later starts are fast`,
    state: warm ? 'ok' : 'warn',
    action:
      warm || args.isRunning ? undefined : { label: 'Warm now', run: args.onWarm },
  });
  return out;
}

export const ReadinessChecks: React.FC<{
  checks: Check[];
  busyTool: string | null;
  onRefresh: () => void;
}> = ({ checks, busyTool, onRefresh }) => {
  const problems = checks.filter((c) => c.state !== 'ok').length;
  const [open, setOpen] = useState<boolean | null>(null);
  const expanded = open ?? problems > 0;
  if (checks.length === 0) return null;
  const tone = checks.some((c) => c.state === 'fail') ? 'border-rose-500/30' : problems ? 'border-amber-500/25' : 'border-white/[0.08]';

  return (
    <div className={`acrylic rounded-xl border ${tone} flex flex-col min-h-0`}>
      <div className="flex items-center gap-2 px-3.5 py-2.5">
        <button onClick={() => setOpen(!expanded)} className="flex items-center gap-2 text-xs font-semibold text-white min-w-0">
          {expanded ? <ChevronDown className="w-3.5 h-3.5 text-zinc-400" /> : <ChevronRight className="w-3.5 h-3.5 text-zinc-400" />}
          <span className="truncate">Readiness checks</span>
          <span
            className={`font-mono-num text-[11px] font-medium ${
              problems === 0 ? 'text-[#2DD4BF]' : checks.some((c) => c.state === 'fail') ? 'text-rose-300' : 'text-amber-300'
            }`}
          >
            {checks.length - problems}/{checks.length} ready
          </span>
        </button>
        <button onClick={onRefresh} title="Check again" className="ml-auto p-1 rounded-md hover:bg-white/[0.10] text-zinc-400 hover:text-white">
          <RefreshCw className="w-3.5 h-3.5" />
        </button>
      </div>
      {expanded && (
        <div className="px-3.5 pb-3 space-y-1.5 overflow-y-auto min-h-0">
          {checks.map((c) => (
            <div key={c.id} className="flex items-start gap-2 text-[11.5px]">
              <div className="mt-0.5">{ICON[c.state]}</div>
              <div className="min-w-0 flex-1">
                <div className="text-zinc-100 font-medium">{c.label}</div>
                <div className="text-zinc-400 leading-snug break-words">{c.detail}</div>
              </div>
              {c.action && (
                <button
                  onClick={c.action.run}
                  disabled={busyTool !== null}
                  className={`shrink-0 px-2 py-0.5 rounded text-[11px] font-medium transition disabled:opacity-50 flex items-center gap-1 ${
                    c.state === 'fail'
                      ? 'bg-rose-500/20 hover:bg-rose-500/35 text-rose-100'
                      : 'bg-amber-500/20 hover:bg-amber-500/35 text-amber-100'
                  }`}
                >
                  {c.action.busyKey && busyTool === c.action.busyKey && <Loader2 className="w-3 h-3 animate-spin" />}
                  {c.action.label}
                </button>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
