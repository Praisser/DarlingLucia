// The game's own automatic stream budget (`compute_auto_stream_budget_bytes`
// in crates/larp-hle/src/pager.rs, through `auto_stream_budget_for_vram_rt_res`
// in apps/larp/src/play.rs): it comes from the graphics card's memory, the
// output size and ray tracing only. RAM and the page file play no part.

const RES: Record<string, [number, number]> = {
  '720p': [1280, 720],
  '936p': [1664, 936],
  '1080p': [1920, 1080],
  '1440p': [2560, 1440],
  '3440x1440': [3440, 1440],
  '4k': [3840, 2160],
};

export function outputPixels(resolution: string): number {
  const known = RES[resolution.toLowerCase()];
  if (known) return known[0] * known[1];
  const m = /^(\d+)x(\d+)$/i.exec(resolution.trim());
  return m ? Number(m[1]) * Number(m[2]) : 1920 * 1080;
}

/** Megabytes the game picks when no stream budget is set, or null without a card size. */
export function autoStreamBudgetMb(vramGb: number, rayTracing: boolean, resolution: string): number | null {
  if (!(vramGb > 0)) return null;
  const available = vramGb * 1024 * 0.85; // dedicated * 85%, in MiB
  const fixed = 2200 + (rayTracing ? 450 : 0) + (outputPixels(resolution) * 135) / 1_000_000 + 512;
  const floor = available < 9000 ? 1800 : 2400;
  const pool = Math.max(((available - fixed) * 72) / 100, floor);
  return Math.floor(pool);
}
