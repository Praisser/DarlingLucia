import React, { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import { AlertTriangle, CheckCircle2, FileCheck2, Film, FolderOpen, Image, Monitor, Pause, Play, Shield, Timer } from 'lucide-react';
import { listen } from '@tauri-apps/api/event';
import type {
  CaptureValidation,
  AppPaths,
  DisplayStatus,
  DownloadProgressPayload,
  F10MenuConfig,
  HostHardware,
  InstalledBuild,
  LauncherSettings,
  LogEntry,
  PreflightReport,
  ReleaseInfo,
  StorageStats,
} from '../types';

function versionOf(v?: string | null): string {
  const m = /(\d+)\.(\d+)\.(\d+)/.exec(v ?? '');
  return m ? `${m[1]}.${m[2]}.${m[3]}` : '';
}

function cmpVersion(a?: string | null, b?: string | null): number {
  const pa = versionOf(a).split('.').map(Number);
  const pb = versionOf(b).split('.').map(Number);
  if (pa.length < 3 || pb.length < 3) return 0;
  for (let i = 0; i < 3; i++) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

import { MANAGED_ENV_VARS } from '../lib/envVars';

export type SettingsSubTab = 'APPEARANCE' | 'DEVICE' | 'STORAGE' | 'PATHS' | 'ENV_VARS' | 'LOGS';

function fmtBytes(bytes: number): string {
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(0)} MB`;
  return `${Math.round(bytes / 1024)} KB`;
}

export const SettingsView: React.FC<{
  subtab: SettingsSubTab;
  onSelectSubtab: (t: SettingsSubTab) => void;
  settings: LauncherSettings;
  f10Menu: F10MenuConfig;
  hardware: HostHardware | null;
  preflight: PreflightReport | null;
  paths: AppPaths | null;
  liveLogs: LogEntry[];
  pausedByUser: boolean;
  onTogglePauseBg: () => void;
  onUpdateSettings: (patch: Partial<LauncherSettings>) => void;
  onUpdateMenu: (patch: Partial<F10MenuConfig>) => void;
  onOpenUacModal: () => void;
  onRefreshHardwareAndPreflight: () => void;
  envReady: boolean;
  onChangeEnvVar: (key: string, val: string) => void;
  onResetEnvVars: () => void;
  onToast: (m: string) => void;
}> = ({
  subtab,
  onSelectSubtab,
  settings,
  f10Menu,
  hardware,
  preflight,
  paths,
  liveLogs,
  pausedByUser,
  onTogglePauseBg,
  onUpdateSettings,
  onUpdateMenu,
  onOpenUacModal,
  onRefreshHardwareAndPreflight,
  envReady,
  onChangeEnvVar,
  onResetEnvVars,
  onToast,
}) => {
  const [storage, setStorage] = useState<StorageStats | null>(null);
  const [builds, setBuilds] = useState<InstalledBuild[]>([]);
  const [releases, setReleases] = useState<ReleaseInfo[]>([]);
  const [downloadingTag, setDownloadingTag] = useState<string | null>(null);
  const [dlProgress, setDlProgress] = useState<DownloadProgressPayload | null>(null);
  const [confirmUninstall, setConfirmUninstall] = useState<{ id: string; name: string } | null>(null);
  const [confirmDeleteBuild, setConfirmDeleteBuild] = useState<InstalledBuild | null>(null);
  const [pwStatus, setPwStatus] = useState<DisplayStatus | null>(null);
  const [toolBusy, setToolBusy] = useState<string | null>(null);

  useEffect(() => {
    const unsub = listen<DownloadProgressPayload>('download-progress', (ev) => {
      setDlProgress(ev.payload);
    });
    return () => {
      unsub.then((fn) => fn()).catch(() => {});
    };
  }, []);

  const [releasesBusy, setReleasesBusy] = useState(false);
  // PortWatch: recorder and display state
  const [captureSecs, setCaptureSecs] = useState(120);
  const [captureEnd, setCaptureEnd] = useState<number | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [lastCapture, setLastCapture] = useState<string | null>(null);
  const [validation, setValidation] = useState<CaptureValidation | null>(null);
  const [origRes, setOrigRes] = useState<{ w: number; h: number } | null>(null);
  const [pmBusy, setPmBusy] = useState(false);
  useEffect(() => {
    if (captureEnd === null) return;
    const id = window.setInterval(() => {
      const t = Date.now();
      setNowMs(t);
      if (t >= captureEnd) {
        setCaptureEnd(null);
        onToast('Capture finished; open the captures folder to see it');
      }
    }, 1000);
    return () => window.clearInterval(id);
  }, [captureEnd, onToast]);
  const refreshPw = () => invoke<DisplayStatus>('get_portwatch_status').then(setPwStatus).catch(() => {});
  const fmtClock = (sec: number) => `${Math.floor(sec / 60)}:${String(Math.max(0, sec) % 60).padStart(2, '0')}`;
  const checkReleases = (loud: boolean) => {
    setReleasesBusy(true);
    invoke<ReleaseInfo[]>('fetch_github_releases')
      .then((r) => {
        setReleases(r.filter((x) => !x.prerelease));
        if (loud) onToast('Checked GitHub releases');
      })
      .catch((e) => loud && onToast(String(e)))
      .finally(() => setReleasesBusy(false));
  };

  const loadStorage = () => {
    invoke<StorageStats>('get_storage_stats').then(setStorage).catch(() => {});
  };

  useEffect(() => {
    if (subtab === 'STORAGE') loadStorage();
    if (subtab === 'PATHS') {
      invoke<InstalledBuild[]>('list_installed_builds').then(setBuilds).catch(() => {});
      checkReleases(false);
    }
    if (subtab === 'LOGS') {
      invoke<DisplayStatus>('get_portwatch_status').then(setPwStatus).catch(() => {});
    }
  }, [subtab]);

  const pickMedia = async (kind: 'image' | 'video') => {
    try {
      const filters =
        kind === 'video'
          ? [{ name: 'Video', extensions: ['mp4', 'webm'] }]
          : [{ name: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp'] }];
      const picked = await open({ multiple: false, filters });
      if (typeof picked === 'string' && picked) {
        const copied = await invoke<string>('import_backdrop', { path: picked });
        onUpdateSettings({
          appearance: {
            ...settings.appearance,
            backdropMode: kind,
            customMediaPath: copied,
          },
        });
        onToast(`${kind === 'video' ? 'Live video' : 'Image'} backdrop loaded from disk`);
      }
    } catch (e) {
      onToast(String(e));
    }
  };

  const browseFolder = async (target: 'gameDir' | 'runtimeExe' | 'dataDir' | 'savesDir' | 'cacheDir' | 'logsDir') => {
    try {
      const picked =
        target === 'runtimeExe'
          ? await open({ multiple: false, filters: [{ name: 'Executable', extensions: ['exe'] }] })
          : await open({ directory: true, multiple: false });
      if (typeof picked === 'string' && picked) {
        onUpdateSettings({ [target]: picked } as Partial<LauncherSettings>);
        onRefreshHardwareAndPreflight();
        onToast(`Updated ${target}`);
      }
    } catch (e) {
      onToast(String(e));
    }
  };

  const useRuntimeFolderForData = () => {
    const rt = settings.runtimeExe.trim();
    if (!rt) {
      onToast('Set Active Runtime Exe first.');
      return;
    }
    const parts = rt.replace(/\//g, '\\').split('\\');
    if (parts.length <= 1) return;
    parts.pop(); // remove DarlingLucia.exe
    if (parts[parts.length - 1]?.toLowerCase() === 'bin' && parts.length > 1) {
      parts.pop(); // step up from bin\ to the install root
    }
    const root = parts.join('\\');
    onUpdateSettings({
      dataDir: root,
      savesDir: '',
      cacheDir: '',
      logsDir: '',
    });
    onRefreshHardwareAndPreflight();
    onToast(`Data, saves, cache & logs set inside ${root}`);
  };

  const runTool = async (arg: string, uninstallId?: string) => {
    setToolBusy(arg);
    try {
      if (uninstallId) {
        const msg = await invoke<string>('uninstall_sdk', {
          sdkId: uninstallId,
          runtimeExe: settings.runtimeExe,
        });
        onToast(msg);
      } else {
        await invoke<string>('run_runtime_tool', {
          runtimeExe: settings.runtimeExe,
          args: [arg],
        });
        onToast(`Completed ${arg}`);
      }
      onRefreshHardwareAndPreflight();
    } catch (e) {
      onToast(String(e));
    } finally {
      setToolBusy(null);
    }
  };

  const SUBS: [SettingsSubTab, string][] = [
    ['APPEARANCE', 'Appearance & Media'],
    ['DEVICE', 'Device & Shaders'],
    ['STORAGE', 'Storage & Cache'],
    ['PATHS', 'Paths & Builds'],
    ['ENV_VARS', 'Environment Variables'],
    ['LOGS', 'PortWatch 4K'],
  ];

  const bucketColors: Record<string, string> = {
    cache: '#FF5E62',
    logs: '#F59E0B',
    builds: '#D946EF',
    saves: '#2DD4BF',
    mods: '#FFB35C',
  };


  return (
    <div className="h-full flex flex-col px-3 sm:px-6 pb-3 pt-1 gap-4 overflow-hidden">
      <div className="flex items-center justify-between gap-3 flex-wrap shrink-0">
        <h1 className="text-lg font-semibold tracking-tight text-white">Settings</h1>
        <div className="acrylic rounded-xl p-1 flex items-center gap-1 overflow-x-auto">
          {SUBS.map(([id, lbl]) => (
            <button
              key={id}
              onClick={() => onSelectSubtab(id)}
              className={`px-3 py-1.5 rounded-lg text-xs font-medium whitespace-nowrap transition ${
                subtab === id
                  ? 'bg-gradient-to-r from-[#FF5E62]/25 to-[#FFB35C]/20 text-white border border-[#FFB35C]/35'
                  : 'text-zinc-400 hover:text-white border border-transparent'
              }`}
            >
              {lbl}
            </button>
          ))}
        </div>
      </div>

      <div className="flex-1 overflow-y-auto pr-1">
        {subtab === 'APPEARANCE' && (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <div className="acrylic-card rounded-2xl p-5 space-y-4">
              <div className="flex items-center justify-between">
                <div className="text-sm font-semibold text-white">Theme &amp; Animated Backdrops</div>
                <button
                  onClick={onTogglePauseBg}
                  className="px-2.5 py-1 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] text-xs text-zinc-200 flex items-center gap-1.5"
                >
                  {pausedByUser ? <Play className="w-3.5 h-3.5" /> : <Pause className="w-3.5 h-3.5" />}
                  {pausedByUser ? 'Play' : 'Pause'}
                </button>
              </div>
              <div className="flex items-center gap-1.5 p-1 rounded-xl bg-[#0B0712]/65 border border-white/[0.07]">
                {[
                  ['twilight', 'Twilight Plum'],
                  ['oled', 'Pitch Black OLED'],
                  ['coastal', 'Coastal Teal'],
                ].map(([tid, tlbl]) => {
                  const active = (settings.appearance.theme ?? 'twilight') === tid;
                  return (
                    <button
                      key={tid}
                      onClick={() =>
                        onUpdateSettings({
                          appearance: { ...settings.appearance, theme: tid },
                        })
                      }
                      className={`flex-1 py-1.5 rounded-lg text-xs font-medium transition ${
                        active
                          ? 'bg-gradient-to-r from-[#FF5E62]/25 to-[#FFB35C]/20 text-white border border-[#FFB35C]/35'
                          : 'text-zinc-400 hover:text-white border border-transparent'
                      }`}
                    >
                      {tlbl}
                    </button>
                  );
                })}
              </div>
              <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5">
                {[
                  {
                    id: 'preset:twilight',
                    name: 'Vice Twilight',
                    desc: 'Animated sunset clouds, shimmer & palms',
                    grad: 'from-[#2E143F] via-[#FF5E62] to-[#FFB35C]',
                  },
                  {
                    id: 'preset:coastal',
                    name: 'Coastal Night',
                    desc: 'Dark plum & teal skyline trails',
                    grad: 'from-[#0B0814] via-[#133544] to-[#2DD4BF]',
                  },
                  {
                    id: 'preset:matte',
                    name: 'Studio Matte',
                    desc: 'Zero-CPU minimal twilight gradient',
                    grad: 'from-[#100B18] via-[#1D132E] to-[#100B18]',
                  },
                ].map((p) => (
                  <button
                    key={p.id}
                    onClick={() =>
                      onUpdateSettings({
                        appearance: { ...settings.appearance, backdropMode: p.id },
                      })
                    }
                    className={`text-left rounded-xl p-2 border transition ${
                      settings.appearance.backdropMode === p.id
                        ? 'border-[#FFB35C]/60 bg-white/[0.08]'
                        : 'border-white/[0.08] bg-white/[0.03] hover:bg-white/[0.06]'
                    }`}
                  >
                    <div className={`h-14 rounded-lg bg-gradient-to-br ${p.grad} mb-2`} />
                    <div className="text-xs font-medium text-white truncate">{p.name}</div>
                    <div className="text-[10px] text-zinc-400 mt-0.5 line-clamp-2">{p.desc}</div>
                  </button>
                ))}
              </div>
            </div>

            <div className="acrylic-card rounded-2xl p-5 space-y-4">
              <div className="text-sm font-semibold text-white">Custom Image / Looping Video</div>
              <p className="text-xs text-zinc-400">
                Streamed directly off disk via Tauri Asset Protocol (zero base64 heap bloat) and auto-paused in-game.
              </p>
              <div className="flex flex-wrap gap-2">
                <button
                  onClick={() => pickMedia('image')}
                  className="px-3.5 py-1.5 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] text-xs text-white flex items-center gap-1.5"
                >
                  <Image className="w-3.5 h-3.5 text-[#FFB35C]" /> Upload Image
                </button>
                <button
                  onClick={() => pickMedia('video')}
                  className="px-3.5 py-1.5 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] text-xs text-white flex items-center gap-1.5"
                >
                  <Film className="w-3.5 h-3.5 text-[#FF5E62]" /> Upload Video
                </button>
                <button
                  onClick={() =>
                    onUpdateSettings({
                      appearance: {
                        ...settings.appearance,
                        backdropMode: 'preset:twilight',
                        customMediaPath: '',
                      },
                    })
                  }
                  className="px-3 py-1.5 rounded-lg bg-white/[0.04] hover:bg-white/[0.10] text-xs text-zinc-400 hover:text-white"
                >
                  Reset
                </button>
              </div>
              <div className="pt-2 border-t border-white/[0.08] space-y-3 text-xs">
                <div className="flex items-center justify-between">
                  <span className="text-zinc-300">
                    Backdrop Blur (<span className="font-mono-num">{settings.appearance.blurPx}px</span>)
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={24}
                    value={settings.appearance.blurPx}
                    onChange={(e) =>
                      onUpdateSettings({
                        appearance: { ...settings.appearance, blurPx: Number(e.target.value) },
                      })
                    }
                    className="w-40 accent-[#FF5E62]"
                  />
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-zinc-300">
                    Backdrop Dim (<span className="font-mono-num">{settings.appearance.dimPercent}%</span>)
                  </span>
                  <input
                    type="range"
                    min={20}
                    max={80}
                    value={settings.appearance.dimPercent}
                    onChange={(e) =>
                      onUpdateSettings({
                        appearance: { ...settings.appearance, dimPercent: Number(e.target.value) },
                      })
                    }
                    className="w-40 accent-[#FF5E62]"
                  />
                </div>
                <div className="flex items-center justify-between">
                  <span className="text-zinc-300">Pause Video / Animation In-Game</span>
                  <button
                    type="button"
                    onClick={() =>
                      onUpdateSettings({
                        appearance: {
                          ...settings.appearance,
                          pauseOnMinimize: !settings.appearance.pauseOnMinimize,
                        },
                      })
                    }
                    className={`dl-switch ${settings.appearance.pauseOnMinimize ? 'on' : ''}`}
                  />
                </div>
              </div>
            </div>
          </div>
        )}

        {subtab === 'DEVICE' && (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <div className="acrylic-card rounded-2xl p-5 space-y-3">
              <div className="text-sm font-semibold text-white">Hardware Summary</div>
              <div className="space-y-2 text-xs">
                {[
                  ['GPU', hardware ? `${hardware.gpu} (${hardware.vramGb.toFixed(1)} GB)` : 'Scanning...'],
                  ['CPU', hardware ? `${hardware.cpu} (${hardware.logicalCores} threads)` : '—'],
                  ['System RAM', hardware ? `${hardware.ramGb.toFixed(1)} GB` : '—'],
                  ['OS / API', hardware ? `${hardware.os} · ${hardware.dx12_2 ? 'DX12.2' : 'DX12'}` : '—'],
                  ['Free Disk', hardware ? `${hardware.storageFreeGb.toFixed(0)} GB free` : '—'],
                ].map(([k, v]) => (
                  <div key={k} className="flex justify-between py-1 border-b border-white/[0.06] last:border-0">
                    <span className="text-zinc-400">{k}</span>
                    <span className="text-zinc-100 font-mono-num">{v}</span>
                  </div>
                ))}
              </div>
            </div>

            <div className="acrylic-card rounded-2xl p-5 flex flex-col justify-between gap-4">
              <div>
                <div className="flex items-center justify-between mb-2">
                  <span className="text-sm font-semibold text-white">NVIDIA Shader Heap</span>
                  <span
                    className={`px-2 py-0.5 rounded-full text-[11px] font-mono-num ${
                      hardware && !hardware.nvHeapUnset
                        ? 'bg-[#2DD4BF]/15 text-[#2DD4BF]'
                        : 'bg-amber-500/15 text-amber-300'
                    }`}
                  >
                    {hardware?.nvHeapMb ? `${hardware.nvHeapMb} MiB` : '512 MiB Default'}
                  </span>
                </div>
                <p className="text-xs text-zinc-400 leading-relaxed">
                  Elevating the NVIDIA driver shader heap to 1024–2048 MiB prevents{' '}
                  <span className="font-mono-num text-zinc-200">0x887A0005</span> device-removed faults during heavy
                  shader compilation.
                </p>
              </div>
              <button onClick={onOpenUacModal} className="w-fit px-4 py-2 rounded-xl btn-play text-xs flex items-center gap-2">
                <Shield className="w-3.5 h-3.5" /> Configure Heap (Admin)
              </button>
            </div>

            <div className="acrylic-card rounded-2xl p-5 space-y-2.5 lg:col-span-2">
              <div className="text-sm font-semibold text-white mb-2">Runtime Shader &amp; Low-Latency Controls</div>
              <div className="grid grid-cols-1 md:grid-cols-2 lg:grid-cols-3 gap-3 text-xs">
                <div className="flex items-center justify-between p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07]">
                  <span className="text-zinc-200">Dynamic Weather Fix</span>
                  <button
                    type="button"
                    onClick={() => onUpdateMenu({ weatherFix: !f10Menu.weatherFix })}
                    className={`dl-switch ${f10Menu.weatherFix ? 'on' : ''}`}
                  />
                </div>
                <div className="flex items-center justify-between p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07]">
                  <span className="text-zinc-200">NVIDIA Reflex Sleep</span>
                  <button
                    type="button"
                    onClick={() => onUpdateMenu({ reflexSleep: !f10Menu.reflexSleep })}
                    className={`dl-switch ${f10Menu.reflexSleep ? 'on' : ''}`}
                  />
                </div>
                <div className="flex items-center justify-between p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07]">
                  <span className="text-zinc-200">NVAPI CPU-Visible VRAM</span>
                  <button
                    type="button"
                    onClick={() =>
                      onUpdateSettings({
                        graphics: { ...settings.graphics, nvapiCvv: !settings.graphics.nvapiCvv },
                      })
                    }
                    className={`dl-switch ${settings.graphics.nvapiCvv ? 'on' : ''}`}
                  />
                </div>
                <div className="flex items-center justify-between p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07]">
                  <span className="text-zinc-200">DLSS Preset</span>
                  <select
                    value={settings.graphics.dlssPreset}
                    onChange={(e) =>
                      onUpdateSettings({
                        graphics: { ...settings.graphics, dlssPreset: e.target.value },
                      })
                    }
                    className="dl-select"
                  >
                    {['K', 'J', 'E', 'D', 'C', 'A'].map((p) => (
                      <option key={p} value={p}>
                        Preset {p}
                      </option>
                    ))}
                  </select>
                </div>
                {(() => {
                  const f10Up = settings.f10Overrides?.upscaler;
                  const isDlss =
                    f10Up && f10Up !== 'default'
                      ? f10Up === 'dlss'
                      : !settings.graphics.upscaler.startsWith('fsr') &&
                        settings.graphics.upscaler !== 'off';
                  const rrAllowed = settings.graphics.rayTracing && isDlss;
                  const rrOn = rrAllowed && Boolean(settings.graphics.dlssRayReconstruction);
                  return (
                    <div
                      className={`p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07] md:col-span-2 ${
                        rrAllowed ? '' : 'opacity-60'
                      }`}
                    >
                      <div className="flex items-center justify-between gap-3">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className="text-zinc-200">DLSS Ray Reconstruction</span>
                          <span
                            className={`px-1.5 py-0.5 rounded text-[10px] ${
                              preflight?.dlssRrInstalled
                                ? 'bg-emerald-500/15 text-emerald-300'
                                : 'bg-zinc-500/15 text-zinc-400'
                            }`}
                          >
                            {preflight?.dlssRrInstalled
                              ? 'nvngx_dlssd.dll detected'
                              : 'nvngx_dlssd.dll missing'}
                          </span>
                        </div>
                        <button
                          type="button"
                          disabled={!rrAllowed}
                          onClick={() => {
                            const nextVal = !settings.graphics.dlssRayReconstruction;
                            onUpdateSettings({
                              graphics: { ...settings.graphics, dlssRayReconstruction: nextVal },
                              f10Overrides: {
                                ...settings.f10Overrides,
                                dlss_rr: nextVal ? 'on' : 'off',
                              },
                            });
                          }}
                          className={`dl-switch ${rrOn ? 'on' : ''} ${
                            !rrAllowed ? 'cursor-not-allowed opacity-50' : ''
                          }`}
                        />
                      </div>
                      <div className="text-[11px] text-zinc-400 mt-1.5 leading-snug">
                        Off by default. Replaces RT denoisers with DLSS-RR when supported; can cause
                        heavy FPS loss on some RTX 20/30 cards unless paired with INT8 acceleration.
                        Requires RT ON + DLSS.
                      </div>
                    </div>
                  );
                })()}
                <div className="flex items-center justify-between p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07]">
                  <span className="text-zinc-200">FG Backend</span>
                  <select
                    value={f10Menu.fgBackend}
                    onChange={(e) => onUpdateMenu({ fgBackend: e.target.value })}
                    className="dl-select"
                  >
                    {['auto', 'dlss', 'fsr', 'mvfg'].map((v) => (
                      <option key={v} value={v}>
                        {v}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
            </div>

            <div className="acrylic-card rounded-2xl p-5 lg:col-span-2">
              <div className="text-sm font-semibold text-white mb-3">Runtime SDKs</div>
              <div className="grid grid-cols-1 md:grid-cols-2 gap-3">
                {[
                  { id: 'd3d12', tool: 'get-d3d12', name: 'D3D12 Agility SDK', ok: preflight?.d3d12Installed },
                  { id: 'dlss', tool: 'get-dlss', name: 'NVIDIA DLSS (Streamline)', ok: preflight?.dlssInstalled },
                  { id: 'fsr', tool: 'get-fsr', name: 'AMD FidelityFX FSR 3', ok: preflight?.fsrInstalled },
                  { id: 'mfg', tool: 'get-mfg', name: 'MVFG Unlocker', ok: preflight?.mfgInstalled },
                ].map((sdk) => (
                  <div
                    key={sdk.id}
                    className="p-3 rounded-xl bg-[#0B0712]/55 border border-white/[0.07] flex items-center justify-between"
                  >
                    <div>
                      <div className="text-xs font-medium text-white">{sdk.name}</div>
                      <div className="text-[11px] font-mono-num text-zinc-400">
                        {sdk.ok ? 'Installed' : 'Not installed'}
                      </div>
                    </div>
                    <button
                      disabled={toolBusy !== null}
                      onClick={() => {
                        if (sdk.ok) {
                          setConfirmUninstall({ id: sdk.id, name: sdk.name });
                        } else {
                          runTool(sdk.tool);
                        }
                      }}
                      className={`px-3 py-1 rounded-lg text-xs font-medium transition ${
                        sdk.ok
                          ? 'bg-white/[0.07] hover:bg-rose-500/25 text-zinc-300 hover:text-rose-200'
                          : 'btn-play'
                      }`}
                    >
                      {toolBusy === sdk.tool ? 'Working...' : sdk.ok ? 'Uninstall' : 'Install'}
                    </button>
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}

        {subtab === 'STORAGE' && (
          <div className="acrylic-card rounded-2xl p-5 space-y-5">
            <div className="flex items-center justify-between">
              <div>
                <div className="text-sm font-semibold text-white">DarlingLucia Storage Footprint</div>
                <div className="text-xs text-zinc-400 mt-0.5">
                  Total used:{' '}
                  <span className="font-mono-num text-white font-semibold">
                    {storage ? fmtBytes(storage.totalBytes) : 'Scanning...'}
                  </span>
                </div>
              </div>
              <button
                onClick={loadStorage}
                className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.13] text-xs text-zinc-200"
              >
                Rescan
              </button>
            </div>

            {storage && (
              <>
                <div className="h-3 w-full rounded-full bg-[#0B0712]/80 p-0.5 flex gap-0.5 overflow-hidden border border-white/[0.08]">
                  {storage.buckets.map(
                    (b) =>
                      b.bytes > 0 && (
                        <div
                          key={b.id}
                          style={{
                            width: `${(b.bytes / Math.max(1, storage.totalBytes)) * 100}%`,
                            background: bucketColors[b.id] ?? '#94A3B8',
                          }}
                          className="h-full rounded-full transition-all duration-300"
                        />
                      ),
                  )}
                </div>
                <div className="divide-y divide-white/[0.06]">
                  {storage.buckets.map((b) => (
                    <div key={b.id} className="py-2.5 flex items-center justify-between text-xs gap-2">
                      <div className="flex items-center gap-2.5">
                        <span
                          className="w-2.5 h-2.5 rounded-full"
                          style={{ background: bucketColors[b.id] ?? '#94A3B8' }}
                        />
                        <span className="text-zinc-200 font-medium">{b.label}</span>
                      </div>
                      <div className="flex items-center gap-2.5">
                        <span className="font-mono-num text-zinc-300">{fmtBytes(b.bytes)}</span>
                        {b.id === 'cache' && (
                          <button
                            onClick={() =>
                              invoke<number>('clean_pipeline_cache')
                                .then((mb) => {
                                  onToast(`Cleared ${mb} MB from pipeline cache`);
                                })
                                .catch((e) => onToast(String(e)))
                                .finally(() => {
                                  loadStorage();
                                  onRefreshHardwareAndPreflight();
                                })
                            }
                            className="px-2.5 py-1 rounded-lg bg-white/[0.08] hover:bg-white/[0.15] text-zinc-100"
                          >
                            Clean Pipelines
                          </button>
                        )}
                        {b.id === 'logs' && (
                          <button
                            onClick={() =>
                              invoke<number>('clear_old_logs', { keepLatest: 5 })
                                .then((bytes) => {
                                  onToast(`Cleared ${fmtBytes(bytes)} of old logs`);
                                  loadStorage();
                                })
                                .catch((e) => onToast(String(e)))
                            }
                            className="px-2.5 py-1 rounded-lg bg-white/[0.08] hover:bg-white/[0.15] text-zinc-100"
                          >
                            Clear Old Logs
                          </button>
                        )}
                        <button
                          onClick={() => invoke('open_folder', { path: b.path }).catch((e) => onToast(String(e)))}
                          className="px-2 py-1 rounded-lg bg-white/[0.04] hover:bg-white/[0.10] text-zinc-400 hover:text-white"
                        >
                          Open
                        </button>
                      </div>
                    </div>
                  ))}
                </div>
              </>
            )}
          </div>
        )}

        {subtab === 'PATHS' && (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <div className="acrylic-card rounded-2xl p-5 space-y-3">
              <div className="flex items-center justify-between gap-2 flex-wrap">
                <div className="text-sm font-semibold text-white">Folders &amp; Paths</div>
                <div className="flex items-center gap-1.5">
                  <button
                    onClick={useRuntimeFolderForData}
                    className="px-2.5 py-1 rounded-md bg-white/[0.06] hover:bg-white/[0.12] text-[10.5px] text-zinc-200"
                    title="Keep saves, cache, and logs inside the folder where the game runtime lives"
                  >
                    Use Runtime Folder
                  </button>
                  <button
                    onClick={() => {
                      onUpdateSettings({ savesDir: '', cacheDir: '', logsDir: '' });
                      onRefreshHardwareAndPreflight();
                      onToast('Subfolders reset to follow Data Folder');
                    }}
                    className="px-2.5 py-1 rounded-md bg-white/[0.06] hover:bg-white/[0.12] text-[10.5px] text-zinc-300"
                    title="Clear separate overrides so saves, cache, and logs stay inside Data Folder"
                  >
                    Reset Subfolders
                  </button>
                </div>
              </div>
              <div>
                <div className="text-[11px] text-zinc-400 mb-1">Title Folder</div>
                <div className="flex gap-2">
                  <input
                    value={settings.gameDir}
                    onChange={(e) => onUpdateSettings({ gameDir: e.target.value })}
                    className="flex-1 px-3 py-1.5 rounded-lg bg-[#0B0712]/70 border border-white/[0.08] font-mono-num text-[11px] text-zinc-200 outline-none"
                  />
                  <button
                    onClick={() => browseFolder('gameDir')}
                    className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-xs text-zinc-200"
                  >
                    Browse
                  </button>
                </div>
              </div>
              <div>
                <div className="text-[11px] text-zinc-400 mb-1">Active Runtime Exe</div>
                <div className="flex gap-2">
                  <input
                    value={settings.runtimeExe}
                    onChange={(e) => onUpdateSettings({ runtimeExe: e.target.value })}
                    className="flex-1 px-3 py-1.5 rounded-lg bg-[#0B0712]/70 border border-white/[0.08] font-mono-num text-[11px] text-zinc-200 outline-none"
                  />
                  <button
                    onClick={() => browseFolder('runtimeExe')}
                    className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-xs text-zinc-200"
                  >
                    Browse
                  </button>
                </div>
              </div>
              {(
                [
                  ['dataDir', 'Data Folder (holds saves, cache & logs by default)', paths?.dataRoot ?? ''],
                  ['savesDir', 'Saves Folder (optional override)', settings.savesDir || paths?.savesDir || (paths ? `${paths.dataRoot}\\data` : '')],
                  ['cacheDir', 'Cache Folder (optional override)', settings.cacheDir || paths?.cacheDir || (paths ? `${paths.dataRoot}\\Cache` : '')],
                  ['logsDir', 'Logs Folder (optional override)', settings.logsDir || paths?.logsDir || (paths ? `${paths.dataRoot}\\Logs` : '')],
                ] as const
              ).map(([field, lbl, fallback]) => {
                const rawVal = settings[field] ?? '';
                const openTarget = rawVal.trim() || fallback;
                return (
                  <div key={field}>
                    <div className="text-[11px] text-zinc-400 mb-1">{lbl}</div>
                    <div className="flex gap-2">
                      <input
                        value={rawVal}
                        placeholder={fallback}
                        onChange={(e) => onUpdateSettings({ [field]: e.target.value } as Partial<LauncherSettings>)}
                        className="flex-1 px-3 py-1.5 rounded-lg bg-[#0B0712]/70 border border-white/[0.08] font-mono-num text-[11px] text-zinc-200 placeholder:text-zinc-500 outline-none"
                      />
                      <button
                        onClick={() => browseFolder(field)}
                        className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-xs text-zinc-200"
                      >
                        Browse
                      </button>
                      <button
                        disabled={!openTarget}
                        onClick={() => invoke('open_folder', { path: openTarget }).catch((e) => onToast(String(e)))}
                        className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-xs text-zinc-200 disabled:opacity-40"
                      >
                        Open
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>

            <div className="acrylic-card rounded-2xl p-5 space-y-3">
              <div className="flex items-center justify-between">
                <div className="text-sm font-semibold text-white">Builds &amp; Releases</div>
                <button
                  disabled={releasesBusy}
                  onClick={() => checkReleases(true)}
                  className="px-3 py-1 rounded-lg bg-white/[0.08] hover:bg-white/[0.14] text-xs text-white disabled:opacity-50"
                >
                  {releasesBusy ? 'Checking...' : 'Check again'}
                </button>
              </div>
              <div className="divide-y divide-white/[0.06] text-xs">
                <div className="py-2.5 flex items-center justify-between gap-2">
                  <div className="min-w-0">
                    <div>
                      <span className="font-mono-num font-semibold text-white">{preflight?.runtimeVersion ?? 'Runtime'}</span>
                      <span className="ml-2 px-1.5 py-0.5 rounded bg-[#2DD4BF]/15 text-[#2DD4BF] text-[10px]">Running now</span>
                    </div>
                    <div className="text-[11px] text-zinc-500 font-mono-num truncate">{settings.runtimeExe}</div>
                  </div>
                </div>
                {releases.length > 0 && (
                  <div className="pt-2.5 pb-1 text-[10.5px] uppercase tracking-wide text-zinc-500">GitHub releases</div>
                )}
                {releases.slice(0, 5).map((rel, i) => {
                  const installed = versionOf(preflight?.runtimeVersion) === versionOf(rel.tag);
                  const newer = cmpVersion(rel.tag, preflight?.runtimeVersion) > 0;
                  return (
                    <div key={rel.tag} className="py-2.5 flex items-center justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex items-center gap-2 flex-wrap">
                          <span className="font-mono-num font-semibold text-white">{rel.tag}</span>
                          {i === 0 && <span className="px-1.5 py-0.5 rounded bg-white/[0.10] text-zinc-200 text-[10px]">Latest</span>}
                          {installed && <span className="px-1.5 py-0.5 rounded bg-[#2DD4BF]/15 text-[#2DD4BF] text-[10px]">Installed</span>}
                          <span className="text-[11px] text-zinc-500 font-mono-num">{rel.publishedAt}</span>
                        </div>
                        <div className="text-[11px] text-zinc-400 truncate">{rel.name}</div>
                      </div>
                      {newer && rel.installerUrl && (
                        <button
                          disabled={downloadingTag !== null}
                          onClick={() => {
                            setDownloadingTag(rel.tag);
                            onToast(`Downloading ${rel.tag}; the launcher restarts when it is installed`);
                            invoke('self_update_launcher', { tag: rel.tag, url: rel.installerUrl })
                              .catch((e) => onToast(String(e)))
                              .finally(() => setDownloadingTag(null));
                          }}
                          className="px-3 py-1 rounded-lg btn-play text-xs shrink-0"
                        >
                          {downloadingTag === rel.tag ? 'Updating...' : `Update to ${rel.tag}`}
                        </button>
                      )}
                    </div>
                  );
                })}
                {builds.length > 0 && (
                  <div className="pt-2.5 pb-1 text-[10.5px] uppercase tracking-wide text-zinc-500">
                    Older downloaded builds ({builds.length}) · safe to delete
                  </div>
                )}
                {builds.map((b) => {
                  const active = settings.runtimeExe.toLowerCase() === b.exePath.toLowerCase();
                  return (
                    <div key={b.tag} className="py-2.5 flex items-center justify-between gap-2">
                      <div>
                        <span className="font-mono-num font-semibold text-white">{b.tag}</span>
                        {active && (
                          <span className="ml-2 px-1.5 py-0.5 rounded bg-[#2DD4BF]/15 text-[#2DD4BF] text-[10px]">
                            Active
                          </span>
                        )}
                      </div>
                      {!active && (
                        <div className="flex items-center gap-1.5">
                          <button
                            onClick={() => {
                              onUpdateSettings({ runtimeExe: b.exePath });
                              onToast(`Switched active runtime to ${b.tag}`);
                            }}
                            className="px-3 py-1 rounded-lg bg-white/[0.08] hover:bg-white/[0.15] text-white"
                          >
                            Switch
                          </button>
                          <button
                            onClick={() => setConfirmDeleteBuild(b)}
                            className="px-2.5 py-1 rounded-lg bg-white/[0.05] hover:bg-rose-500/25 text-zinc-400 hover:text-rose-200"
                          >
                            Delete
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })}
                {downloadingTag && dlProgress && (
                  <div className="py-3 space-y-1.5">
                    <div className="flex items-center justify-between text-[11px]">
                      <span className="text-white font-mono-num">
                        Downloading {dlProgress.tag} — {dlProgress.percent}%
                      </span>
                      <span className="text-zinc-400 font-mono-num">
                        {dlProgress.downloadedMb.toFixed(1)} / {dlProgress.totalMb > 0 ? dlProgress.totalMb.toFixed(1) : '?'} MB · {dlProgress.speedMbps.toFixed(1)} MB/s
                      </span>
                    </div>
                    <div className="flex items-center gap-2">
                      <div className="flex-1 h-2 rounded-full bg-[#0B0712] overflow-hidden border border-white/[0.08]">
                        <div
                          className="h-full bg-[var(--coral)] transition-all duration-150"
                          style={{ width: `${dlProgress.percent}%` }}
                        />
                      </div>
                      <button
                        onClick={() => invoke('cancel_download').catch(() => {})}
                        className="px-2 py-0.5 rounded bg-white/[0.08] hover:bg-rose-500/25 text-[11px] text-zinc-200"
                      >
                        Cancel
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {subtab === 'ENV_VARS' && (
          <fieldset disabled={!envReady} className="space-y-4">
            <div className="acrylic-card rounded-2xl p-5 flex items-center justify-between gap-4 flex-wrap">
              <div>
                <div className="text-sm font-semibold text-white">Permanent Environment Variables (HKCU\Environment)</div>
                <div className="text-xs text-zinc-400 mt-0.5">
                  {envReady ? <>Auto-saves immediately to both <span className="font-mono-num text-zinc-300">launcher-settings.json</span> and Windows User Environment Variables. Selecting Default removes the variable.</> : 'Reading user environment…'}
                </div>
              </div>
              <button
                type="button"
                onClick={onResetEnvVars}
                className="px-3 py-1.5 rounded-lg bg-rose-500/15 hover:bg-rose-500/25 border border-rose-500/30 text-xs font-medium text-rose-200 transition"
              >
                Reset All to Default
              </button>
            </div>

            <div className="grid grid-cols-1 lg:grid-cols-2 gap-3">
              {MANAGED_ENV_VARS.map((spec) => {
                const cur = settings.envVars?.[spec.key] ?? 'default';
                return (
                  <div
                    key={spec.key}
                    className="acrylic-card rounded-xl px-4 py-3 flex items-center justify-between gap-3"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2 min-w-0">
                        <span className="text-[12.5px] font-medium text-zinc-100 truncate">{spec.label}</span>
                        <span className="text-[10px] font-mono-num text-zinc-400 truncate">{spec.key}</span>
                      </div>
                      <div className="text-[10.5px] text-zinc-400 mt-0.5 leading-snug">{spec.description}</div>
                    </div>

                    <div className="shrink-0">
                      {spec.kind === 'bool' ? (
                        <div className="inline-flex rounded-lg bg-[#0B0712]/80 border border-white/[0.08] p-0.5 text-[11px]">
                          {(
                            [
                              ['default', 'Default'],
                              ['1', 'On (1)'],
                              ['0', 'Off (0)'],
                            ] as const
                          ).map(([v, lbl]) => {
                            const active = cur === v || (v === 'default' && !cur);
                            return (
                              <button
                                key={v}
                                type="button"
                                onClick={() => onChangeEnvVar(spec.key, v)}
                                className={`px-2 py-1 rounded-md transition ${
                                  active
                                    ? 'bg-[#2DD4BF]/20 text-[#2DD4BF] border border-[#2DD4BF]/35'
                                    : 'text-zinc-400 hover:text-white border border-transparent'
                                }`}
                              >
                                {lbl}
                              </button>
                            );
                          })}
                        </div>
                      ) : (
                        <select
                          value={cur}
                          onChange={(e) => onChangeEnvVar(spec.key, e.target.value)}
                          className="dl-select min-w-[120px]"
                        >
                          <option value="default">
                            {spec.recommended ? `Default (Rec: ${spec.recommended})` : 'Default'}
                          </option>
                          {(spec.choices ?? []).map((ch) => (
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
          </fieldset>
        )}

        {subtab === 'LOGS' && (() => {
          const remaining = captureEnd ? Math.max(0, Math.round((captureEnd - nowMs) / 1000)) : 0;
          const g = settings.graphics;
          const checks: { label: string; ok: boolean; detail: string }[] = pwStatus
            ? [
                {
                  label: '3840×2160 mode on this display',
                  ok: pwStatus.supports4k,
                  detail: pwStatus.supports4k ? 'Available' : 'Turn on DSR (NVIDIA) or VSR (AMD) first',
                },
                {
                  label: 'Windows desktop at 4K',
                  ok: pwStatus.is4kActive,
                  detail: `${pwStatus.currentWidth}×${pwStatus.currentHeight}`,
                },
                {
                  label: 'Game output at 4K',
                  ok: g.resolution === '4k',
                  detail: g.resolution === '4k' ? '3840×2160' : `${g.resolution}; set 4K on Play`,
                },
                {
                  label: 'Quality upscaler',
                  ok: g.upscaler === 'quality' || g.upscaler === 'fsr-quality',
                  detail: g.upscaler,
                },
                {
                  label: 'Frame generation off',
                  ok: !g.fgEnabled,
                  detail: g.fgEnabled ? `on (${g.fgMode})` : 'off',
                },
                {
                  label: 'PresentMon installed',
                  ok: pwStatus.presentmonInstalled,
                  detail: pwStatus.presentmonInstalled ? 'Ready' : 'Install it on the right',
                },
              ]
            : [];
          return (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <div className="acrylic-card rounded-2xl p-5 space-y-4">
              <div className="flex items-center justify-between gap-2">
                <div className="text-sm font-semibold text-white flex items-center gap-2">
                  <Monitor className="w-4 h-4 text-zinc-400" /> PortWatch 4K checks
                </div>
                <button onClick={refreshPw} className="text-xs text-zinc-400 hover:text-white">
                  Recheck
                </button>
              </div>
              <div className="space-y-2 text-xs">
                {checks.length === 0 && <div className="text-zinc-500">Checking the display...</div>}
                {checks.map((c) => (
                  <div key={c.label} className="flex items-start gap-2">
                    {c.ok ? (
                      <CheckCircle2 className="w-3.5 h-3.5 text-[#2DD4BF] shrink-0 mt-0.5" />
                    ) : (
                      <AlertTriangle className="w-3.5 h-3.5 text-amber-300 shrink-0 mt-0.5" />
                    )}
                    <span className="text-zinc-200 flex-1">{c.label}</span>
                    <span className={`font-mono-num text-[11px] ${c.ok ? 'text-zinc-400' : 'text-amber-200'}`}>{c.detail}</span>
                  </div>
                ))}
              </div>
              {pwStatus && (
                <div className="flex flex-wrap gap-2 text-xs">
                  <button
                    disabled={!pwStatus.supports4k || pwStatus.is4kActive}
                    onClick={() => {
                      setOrigRes({ w: pwStatus.currentWidth, h: pwStatus.currentHeight });
                      invoke<DisplayStatus>('set_windows_resolution', { width: 3840, height: 2160 })
                        .then((d) => {
                          setPwStatus(d);
                          onToast(`Display: ${d.currentWidth}×${d.currentHeight}`);
                        })
                        .catch((e) => onToast(String(e)));
                    }}
                    className="px-3 py-1.5 rounded-lg btn-play disabled:opacity-40"
                  >
                    Switch Windows to 3840×2160
                  </button>
                  {(pwStatus.is4kActive || origRes) && (
                    <button
                      onClick={() => {
                        const r = origRes ?? { w: 1920, h: 1080 };
                        invoke<DisplayStatus>('set_windows_resolution', { width: r.w, height: r.h })
                          .then((d) => {
                            setPwStatus(d);
                            setOrigRes(null);
                            onToast(`Display: ${d.currentWidth}×${d.currentHeight}`);
                          })
                          .catch((e) => onToast(String(e)));
                      }}
                      className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-zinc-200"
                    >
                      Restore {origRes ? `${origRes.w}×${origRes.h}` : '1920×1080'}
                    </button>
                  )}
                </div>
              )}
              <div className="pt-3 border-t border-white/[0.07] space-y-1.5 text-[11px] text-zinc-400 leading-relaxed">
                <p>
                  <span className="text-zinc-200 font-medium">NVIDIA:</span> NVIDIA App → Graphics → Global → DSR Factors (tick{' '}
                  <span className="font-mono-num text-zinc-300">2.25x DL</span> on 1440p or <span className="font-mono-num text-zinc-300">4.00x</span> on 1080p).
                </p>
                <p>
                  <span className="text-zinc-200 font-medium">AMD:</span> AMD Software → Gaming → Display → Virtual Super Resolution.
                </p>
                <p>
                  <span className="text-zinc-200 font-medium">Intel Arc:</span> needs a native 4K display.
                </p>
              </div>
            </div>

            <div className="acrylic-card rounded-2xl p-5 space-y-4">
              <div className="flex items-center justify-between gap-2">
                <div className="text-sm font-semibold text-white flex items-center gap-2">
                  <Timer className="w-4 h-4 text-zinc-400" /> Frame-time recorder (PresentMon)
                </div>
                <span className={`text-xs ${pwStatus?.presentmonInstalled ? 'text-[#2DD4BF]' : 'text-zinc-500'}`}>
                  {pwStatus?.presentmonInstalled ? 'Ready' : 'Not installed'}
                </span>
              </div>
              <p className="text-xs text-zinc-400 leading-relaxed">
                Records every frame of the running game (60 to 180 s). Press{' '}
                <span className="font-mono-num text-zinc-200 px-1.5 py-0.5 rounded bg-white/[0.08]">F11</span> in game to start or stop.
                Windows asks for admin approval each time.
              </p>
              <div className="flex items-center gap-2.5 flex-wrap text-xs">
                <label className="flex items-center gap-2 text-zinc-400">
                  Duration
                  <select
                    value={captureSecs}
                    disabled={captureEnd !== null}
                    onChange={(e) => setCaptureSecs(Number(e.target.value))}
                    className="dl-select text-[11.5px] py-1 px-2"
                  >
                    <option value={60}>60 s</option>
                    <option value={120}>120 s</option>
                    <option value={180}>180 s</option>
                  </select>
                </label>
                {!pwStatus?.presentmonInstalled ? (
                  <button
                    disabled={pmBusy}
                    onClick={() => {
                      setPmBusy(true);
                      invoke<string>('download_presentmon')
                        .then(() => {
                          onToast('Installed PresentMon');
                          refreshPw();
                        })
                        .catch((e) => onToast(String(e)))
                        .finally(() => setPmBusy(false));
                    }}
                    className="px-3 py-1.5 rounded-lg bg-white/[0.08] hover:bg-white/[0.15] text-white disabled:opacity-50"
                  >
                    {pmBusy ? 'Downloading...' : 'Install PresentMon'}
                  </button>
                ) : captureEnd === null ? (
                  <button
                    onClick={() =>
                      invoke<string>('start_presentmon_capture', { durationSecs: captureSecs })
                        .then((p) => {
                          setLastCapture(p);
                          setValidation(null);
                          setNowMs(Date.now());
                          setCaptureEnd(Date.now() + captureSecs * 1000);
                        })
                        .catch((e) => onToast(String(e)))
                    }
                    className="px-3.5 py-1.5 rounded-lg btn-play"
                  >
                    Record {captureSecs} s
                  </button>
                ) : (
                  <button
                    onClick={() =>
                      invoke('stop_presentmon_capture')
                        .then(() => {
                          setCaptureEnd(null);
                          onToast('Stopped the capture');
                        })
                        .catch((e) => onToast(String(e)))
                    }
                    className="px-3.5 py-1.5 rounded-lg btn-stop"
                  >
                    Stop ({fmtClock(remaining)})
                  </button>
                )}
              </div>
              {captureEnd !== null && (
                <div className="space-y-1.5">
                  <div className="flex justify-between font-mono-num text-[11px] text-zinc-300">
                    <span>Recording victory.exe...</span>
                    <span>
                      {fmtClock(captureSecs - remaining)} / {fmtClock(captureSecs)}
                    </span>
                  </div>
                  <div className="w-full h-1.5 rounded-full bg-white/10 overflow-hidden">
                    <div
                      className="h-full bg-[var(--coral)] transition-all duration-1000"
                      style={{ width: `${((captureSecs - remaining) / captureSecs) * 100}%` }}
                    />
                  </div>
                </div>
              )}
              {lastCapture && (
                <div className="text-[11px] text-zinc-400 break-all">
                  Last capture: <span className="font-mono-num text-zinc-200">{lastCapture}</span>
                </div>
              )}
              <div className="flex items-center gap-2 flex-wrap text-xs">
                {pwStatus && (
                  <button
                    onClick={() => invoke('open_folder', { path: pwStatus.capturesDir }).catch((e) => onToast(String(e)))}
                    className="px-3 py-1.5 rounded-lg bg-white/[0.07] hover:bg-white/[0.14] text-zinc-200 flex items-center gap-1.5"
                  >
                    <FolderOpen className="w-3.5 h-3.5" /> Open captures folder
                  </button>
                )}
                <button
                  onClick={async () => {
                    const picked = await open({
                      multiple: false,
                      defaultPath: pwStatus?.capturesDir,
                      filters: [{ name: 'Frame-time log', extensions: ['csv', 'json'] }],
                    });
                    if (typeof picked === 'string') {
                      invoke<CaptureValidation>('validate_frametime_log', { path: picked }).then(setValidation);
                    }
                  }}
                  className="px-3 py-1.5 rounded-lg bg-white/[0.05] hover:bg-white/[0.10] text-zinc-200 flex items-center gap-1.5"
                >
                  <FileCheck2 className="w-3.5 h-3.5" /> Validate a log
                </button>
              </div>
              {validation && (
                <div
                  className={`rounded-lg border px-3 py-2 text-[11px] ${
                    validation.valid
                      ? 'border-emerald-500/30 bg-emerald-950/20 text-emerald-300'
                      : 'border-rose-500/30 bg-rose-950/20 text-rose-300'
                  }`}
                >
                  <p className="font-mono-num">{validation.fileName}</p>
                  <p>{validation.message}</p>
                </div>
              )}
            </div>
          </div>
          );
        })()}
      </div>

      {confirmUninstall && (
        <div className="fixed inset-0 z-[160] bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="acrylic rounded-xl w-full max-w-sm p-5 space-y-4">
            <div>
              <div className="text-sm font-semibold text-white">Uninstall {confirmUninstall.name}?</div>
              <div className="text-xs text-zinc-400 mt-1">
                Removes its DLLs from the active runtime bin folder. You can reinstall it anytime.
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmUninstall(null)}
                className="px-3 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-xs text-zinc-200"
              >
                Cancel
              </button>
              <button
                onClick={() => {
                  const target = confirmUninstall;
                  setConfirmUninstall(null);
                  runTool(`uninstall-${target.id}`, target.id);
                }}
                className="px-3.5 py-1.5 rounded-lg bg-rose-600 hover:bg-rose-500 text-xs font-medium text-white"
              >
                Uninstall
              </button>
            </div>
          </div>
        </div>
      )}

      {confirmDeleteBuild && (
        <div className="fixed inset-0 z-[160] bg-black/70 backdrop-blur-sm flex items-center justify-center p-4">
          <div className="acrylic rounded-xl w-full max-w-sm p-5 space-y-4">
            <div>
              <div className="text-sm font-semibold text-white">Delete cached build {confirmDeleteBuild.tag}?</div>
              <div className="text-xs text-zinc-400 mt-1">
                This permanently removes builds/{confirmDeleteBuild.tag} from disk.
              </div>
            </div>
            <div className="flex justify-end gap-2">
              <button
                onClick={() => setConfirmDeleteBuild(null)}
                className="px-3 py-1.5 rounded-lg bg-white/[0.06] hover:bg-white/[0.12] text-xs text-zinc-200"
              >
                Cancel
              </button>
              <button
                onClick={() => {
                  const b = confirmDeleteBuild;
                  setConfirmDeleteBuild(null);
                  invoke<string>('delete_cached_build', {
                    tag: b.tag,
                    activeExe: settings.runtimeExe,
                  })
                    .then((msg) => {
                      onToast(msg);
                      invoke<InstalledBuild[]>('list_installed_builds').then(setBuilds);
                    })
                    .catch((e) => onToast(String(e)));
                }}
                className="px-3.5 py-1.5 rounded-lg bg-rose-600 hover:bg-rose-500 text-xs font-medium text-white"
              >
                Delete
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
