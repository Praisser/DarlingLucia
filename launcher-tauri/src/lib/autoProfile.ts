// The Auto profile: settings picked from the PC's graphics memory (VRAM) and
// system memory (RAM). The baseline is the tested 8 GB VRAM / 16 GB RAM laptop
// (1080p, DLSS Quality, Series S, RT on, 2048 MB stream budget, medium global
// illumination); every step up in VRAM or RAM raises the values that memory
// pays for. VRAM drives picture size, textures, streaming and ray tracing; RAM
// drives the console profile (Series X keeps more of the world in memory) and
// how far detail reaches.
import type { GraphicsConfig, HostHardware } from '../types';

export interface AutoProfile {
  /** e.g. "16 GB VRAM · 32 GB RAM" */
  tier: string;
  /** One line of what it picks. */
  summary: string;
  graphics: Partial<GraphicsConfig>;
  f10: Record<string, string>;
}

const VRAM_TIERS = [
  // label, resolution, upscaler, texture, stream MB, GI, reflections, volumetrics, RT, RT shadows
  { gb: 8, res: '1080p', up: 'quality', tex: 'full', stream: '2048', gi: 'medium', refl: 'low', vol: 'low', rt: true, rts: 'low' },
  { gb: 12, res: '1440p', up: 'quality', tex: 'full', stream: '3072', gi: 'medium', refl: 'medium', vol: 'medium', rt: true, rts: 'low' },
  { gb: 16, res: '1440p', up: 'quality', tex: 'full', stream: '4096', gi: 'high', refl: 'high', vol: 'medium', rt: true, rts: 'medium' },
  { gb: 24, res: '4k', up: 'balanced', tex: 'full', stream: '6144', gi: 'high', refl: 'high', vol: 'high', rt: true, rts: 'high' },
  { gb: 32, res: '4k', up: 'quality', tex: 'full', stream: '6144', gi: 'ultra', refl: 'ultra', vol: 'high', rt: true, rts: 'ultra' },
] as const;

const RAM_TIERS = [
  { gb: 16, lod: '1', grass: '0.5', cull: '2' },
  { gb: 24, lod: '1', grass: '0.75', cull: '1' },
  { gb: 32, lod: '1.5', grass: '1', cull: '1' },
  { gb: 64, lod: '2', grass: '1.5', cull: '0.5' },
] as const;

function vramTier(gb: number): number {
  if (gb <= 9) return 0;
  if (gb <= 13) return 1;
  if (gb <= 20) return 2;
  if (gb <= 28) return 3;
  return 4;
}

function ramTier(gb: number): number {
  if (gb <= 18) return 0;
  if (gb <= 26) return 1;
  if (gb <= 40) return 2;
  return 3;
}

const UPSCALER_LABEL: Record<string, string> = {
  performance: 'DLSS Perf',
  balanced: 'DLSS Balanced',
  quality: 'DLSS Quality',
  'fsr-performance': 'FSR Perf',
  'fsr-balanced': 'FSR Balanced',
  'fsr-quality': 'FSR Quality',
};

export function autoProfile(hw: HostHardware): AutoProfile {
  const belowBaseline = hw.vramGb > 0 && (hw.vramGb < 7 || hw.ramGb < 14);
  const v = VRAM_TIERS[vramTier(hw.vramGb)];
  const r = RAM_TIERS[ramTier(hw.ramGb)];
  const nvidia = hw.vendor === 'NVIDIA';

  // Series X needs both: 12 GB of VRAM and more than 16 GB of RAM.
  const seriesX = !belowBaseline && vramTier(hw.vramGb) >= 1 && ramTier(hw.ramGb) >= 1;
  // 4K stays with Series X; Series S tops out at 1440p.
  const res = belowBaseline ? '1080p' : !seriesX && v.res === '4k' ? '1440p' : v.res;
  let up: string = belowBaseline ? 'performance' : v.up;
  if (!nvidia) up = up === 'quality' ? 'fsr-quality' : up === 'balanced' ? 'fsr-balanced' : 'fsr-performance';
  // 6 recording threads is what the baseline laptop (16 threads) was tested
  // with; only PCs above it on both VRAM and RAM get more, by core count.
  const baseline = belowBaseline || vramTier(hw.vramGb) === 0 || ramTier(hw.ramGb) === 0;
  const workers = baseline ? '6' : hw.logicalCores >= 16 ? '8' : hw.logicalCores >= 12 ? '7' : '6';

  const tex = belowBaseline ? '1 level down' : v.tex;
  const stream = belowBaseline ? '2048' : v.stream;
  const lod = belowBaseline ? '0.5' : r.lod;
  // Ray tracing on for every card; the runtime turns it off by itself on a GPU
  // without DXR 1.1.
  const rt = v.rt;
  const gi = belowBaseline ? 'low' : v.gi;

  const graphics: Partial<GraphicsConfig> = {
    resolution: res,
    upscaler: up,
    consoleProfile: seriesX ? 'series-x' : 'series-s',
    streamBudgetMb: Number(stream),
    lodScale: lod,
    textureDetail: tex,
    recordingWorkers: workers,
    rayTracing: rt,
    frameCap: belowBaseline ? '30' : '60',
  };
  const f10: Record<string, string> = {
    console: seriesX ? 'series-x' : 'series-s',
    stream_budget: stream,
    lod_scale: lod,
    texture_detail: tex,
    LARP_SUBRENDER_WORKERS: workers,
    global_illumination_quality: gi,
    reflection_quality: belowBaseline ? 'low' : v.refl,
    volumetrics_quality: belowBaseline ? 'low' : v.vol,
    rt_directional_shadows: belowBaseline ? 'low' : v.rts,
    rt_local_shadows: belowBaseline ? 'low' : v.rts,
    grass_lod: belowBaseline ? '0.5' : r.grass,
    small_cull_threshold: belowBaseline ? '2' : r.cull,
  };

  const tier = `${Math.round(hw.vramGb)} GB VRAM · ${Math.round(hw.ramGb)} GB RAM`;
  const summary = [
    res === '4k' ? '4K' : res,
    UPSCALER_LABEL[up] ?? up,
    seriesX ? 'Series X' : 'Series S',
    `RT ${rt ? 'on' : 'off'}`,
    `stream ${stream} MB`,
    `GI ${gi}`,
    `LOD ${lod}`,
    `textures ${tex}`,
  ].join(' · ');
  return { tier, summary, graphics, f10 };
}
