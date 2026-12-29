//! Native pixel-snapped layout & vector draw-command builder for `PerfScene`
//! (F3 Tiers 1–3) and `MenuScene` (F1/F10 Settings Modal).

use crate::overlay::atlas::FontFace;
use crate::overlay::gpu::{UiDraw, pack_rgba};
use crate::overlay::scene::{
    Accent, ExpertLayout, MenuCategoryItem, MenuChoiceItem, MenuControl, MenuHitLayout,
    MenuInputDevice, MenuRowKind, MenuScene, MenuTiming, PALETTE_ALABASTER, PALETTE_ASH,
    PALETTE_BRASS, PALETTE_SAGE, PALETTE_STEEL, PALETTE_STONE, PALETTE_TERRACOTTA,
    PALETTE_VERMILION, PerfScene, PerfTier, UiHitKind, UiHitRect, UiScrollTrack,
};

fn timing_rgb(t: MenuTiming) -> [u8; 3] {
    match t {
        MenuTiming::Now => PALETTE_SAGE,
        MenuTiming::NowResets => PALETTE_BRASS,
        MenuTiming::NextStart => PALETTE_VERMILION,
    }
}

/// Renders `PerfScene` into `draw`, returning the union bounding box `[x0, y0, x1, y1]`
/// for Kawase blur (`None` when `tier == PerfTier::CompactBar` or `blur == false`).
pub fn build_perf_scene(
    scene: &PerfScene,
    vw: u32,
    vh: u32,
    dpi_scale: f32,
    draw: &mut UiDraw<'_>,
) -> Option<[f32; 4]> {
    if scene.tier == PerfTier::Off || vw < 160 || vh < 120 {
        return None;
    }
    let s = ((vh as f32 / 1080.0) * dpi_scale.max(0.8)).clamp(0.85, 2.25);
    let dp = |v: f32| (v * s).round();
    let inset = dp(16.0);

    match scene.tier {
        PerfTier::Off => None,
        PerfTier::CompactBar => {
            draw_compact_bar(scene, inset, s, draw);
            None
        }
        PerfTier::Standard => {
            let rect = draw_standard_hud(scene, inset, inset, vw as f32, vh as f32, s, false, draw);
            scene.blur.then_some(rect)
        }
        PerfTier::Expert => {
            let left = draw_standard_hud(scene, inset, inset, vw as f32, vh as f32, s, true, draw);
            let diag_w = dp(380.0).min((vw as f32 - left[2] - inset * 2.0).max(dp(320.0)));
            let right_x = match scene.layout {
                ExpertLayout::Adjacent => {
                    let cand = left[2] + dp(12.0);
                    if cand + diag_w <= vw as f32 - inset {
                        cand
                    } else {
                        (vw as f32 - inset - diag_w).max(inset)
                    }
                }
                ExpertLayout::Split => (vw as f32 - inset - diag_w).max(left[2] + dp(8.0)),
            };
            let right = draw_expert_card(scene, right_x, inset, diag_w, vh as f32, s, draw);
            if !scene.blur {
                return None;
            }
            Some([
                left[0].min(right[0]),
                left[1].min(right[1]),
                left[2].max(right[2]),
                left[3].max(right[3]),
            ])
        }
    }
}

fn draw_compact_bar(scene: &PerfScene, inset: f32, s: f32, draw: &mut UiDraw<'_>) {
    let dp = |v: f32| (v * s).round();
    let bar_h = dp(34.0);
    let pad_x = dp(14.0);
    let gap = dp(11.0);
    let sep_gap = dp(20.0);
    let f_val = 14.0 * s;
    let f_lbl = 12.0 * s;
    let f_fps = 15.5 * s;

    let mut total_w = pad_x * 2.0;
    let w_fps = draw.atlas.measure_text(FontFace::Mono, f_fps, &scene.fps_text, true)
        + dp(5.0)
        + draw.atlas.measure_text(FontFace::SansSemiBold, f_lbl, "FPS", false)
        + dp(8.0)
        + draw.atlas.measure_text(FontFace::Mono, f_lbl, &scene.frame_ms_text, true);
    total_w += w_fps;

    let w_cpu = draw.atlas.measure_text(FontFace::SansSemiBold, f_lbl, "CPU", false)
        + dp(6.0)
        + draw.atlas.measure_text(FontFace::Mono, f_val, &scene.cpu_pct_text, true);
    total_w += sep_gap + w_cpu;

    let gpu_hot = scene.gpu_pct.is_some_and(|g| g >= 95.0);
    let w_gpu = draw.atlas.measure_text(FontFace::SansSemiBold, f_lbl, "GPU", false)
        + dp(6.0)
        + draw.atlas.measure_text(FontFace::Mono, f_val, &scene.gpu_pct_text, true)
        + if gpu_hot { dp(10.0) } else { 0.0 };
    total_w += sep_gap + w_gpu;

    let w_ram = draw.atlas.measure_text(FontFace::SansSemiBold, f_lbl, "RAM", false)
        + dp(6.0)
        + draw.atlas.measure_text(FontFace::Mono, f_val, &scene.ram_text, true);
    total_w += sep_gap + w_ram;

    let w_vram = draw.atlas.measure_text(FontFace::SansSemiBold, f_lbl, "VRAM", false)
        + dp(6.0)
        + draw.atlas.measure_text(FontFace::Mono, f_val, &scene.bar_vram_text, true);
    total_w += sep_gap + w_vram;

    if scene.logging_active {
        total_w += dp(14.0);
    }

    let x0 = inset;
    let y0 = inset;
    let bar_w = total_w.round();
    draw.glass(x0, y0, bar_w, bar_h, dp(7.0), 0.88, false);

    let y_mid = y0 + bar_h * 0.5;
    let (_, _, lh_val) = draw.atlas.line_metrics(FontFace::Mono, f_val);
    let (_, _, lh_fps) = draw.atlas.line_metrics(FontFace::Mono, f_fps);
    let (_, _, lh_lbl) = draw.atlas.line_metrics(FontFace::SansSemiBold, f_lbl);
    let y_val = y_mid - lh_val * 0.5 + 1.0;
    let y_fps = y_mid - lh_fps * 0.5 + 1.0;
    let y_lbl = y_mid - lh_lbl * 0.5 + 1.0;

    let col_main = pack_rgba(PALETTE_ALABASTER, 255);
    let col_stone = pack_rgba(PALETTE_STONE, 255);
    let col_sep = pack_rgba([255, 255, 255], 32);

    let mut cx = x0 + pad_x;
    cx += draw.text(FontFace::Mono, f_fps, cx, y_fps, &scene.fps_text, col_main, true) + dp(5.0);
    cx += draw.text(FontFace::SansSemiBold, f_lbl, cx, y_lbl, "FPS", col_stone, false) + dp(8.0);
    cx += draw.text(FontFace::Mono, f_lbl, cx, y_lbl, &scene.frame_ms_text, col_stone, true);

    let draw_sep = |d: &mut UiDraw<'_>, sx: f32| {
        d.rect(sx.round(), (y_mid - dp(7.5)).round(), 1.0, dp(15.0), 0.0, col_sep);
    };

    cx += gap * 0.9;
    draw_sep(draw, cx);
    cx += gap * 0.9;
    cx += draw.text(FontFace::SansSemiBold, f_lbl, cx, y_lbl, "CPU", col_stone, false) + dp(6.0);
    cx += draw.text(FontFace::Mono, f_val, cx, y_val, &scene.cpu_pct_text, col_main, true);

    cx += gap * 0.9;
    draw_sep(draw, cx);
    cx += gap * 0.9;
    cx += draw.text(FontFace::SansSemiBold, f_lbl, cx, y_lbl, "GPU", col_stone, false) + dp(6.0);
    cx += draw.text(FontFace::Mono, f_val, cx, y_val, &scene.gpu_pct_text, col_main, true);
    if gpu_hot {
        cx += dp(5.0);
        let dsz = dp(5.5);
        draw.rect(cx, (y_mid - dsz * 0.5).round(), dsz, dsz, dsz * 0.5, pack_rgba(PALETTE_VERMILION, 255));
        cx += dsz;
    }

    cx += gap * 0.9;
    draw_sep(draw, cx);
    cx += gap * 0.9;
    cx += draw.text(FontFace::SansSemiBold, f_lbl, cx, y_lbl, "RAM", col_stone, false) + dp(6.0);
    cx += draw.text(FontFace::Mono, f_val, cx, y_val, &scene.ram_text, col_main, true);

    cx += gap * 0.9;
    draw_sep(draw, cx);
    cx += gap * 0.9;
    cx += draw.text(FontFace::SansSemiBold, f_lbl, cx, y_lbl, "VRAM", col_stone, false) + dp(6.0);
    cx += draw.text(FontFace::Mono, f_val, cx, y_val, &scene.bar_vram_text, col_main, true);

    if scene.logging_active {
        let dsz = dp(5.5);
        draw.rect(
            (cx + dp(7.0)).round(),
            (y_mid - dsz * 0.5).round(),
            dsz,
            dsz,
            dsz * 0.5,
            pack_rgba(PALETTE_VERMILION, 255),
        );
    }
}

fn draw_standard_hud(
    scene: &PerfScene,
    x0: f32,
    y0: f32,
    vw: f32,
    vh: f32,
    s: f32,
    expert_mode: bool,
    draw: &mut UiDraw<'_>,
) -> [f32; 4] {
    let dp = |v: f32| (v * s).round();
    let pad = dp(14.0);
    let f_big = 28.0 * s;
    let f_ms_hdr = 16.0 * s;
    let f_row = 13.5 * s;
    let f_small = 12.0 * s;

    let mut need_w = dp(340.0);
    for pool in &scene.vram_pools {
        let w = draw.atlas.measure_text(FontFace::Sans, f_row, &pool.label, false)
            + draw.atlas.measure_text(FontFace::Mono, f_row, &pool.size_text, true)
            + pad * 2.0
            + dp(28.0);
        need_w = need_w.max(w);
    }
    let card_w = need_w.min(dp(408.0)).min((vw - x0 * 2.0).max(dp(260.0))).round();
    let inner_w = card_w - pad * 2.0;

    let row_h = dp(19.0);
    let pool_row_h = dp(18.5);
    let div_h = dp(12.0);
    let graph_h = dp(58.0);
    let hdr_h = dp(34.0);
    let meter_h = dp(14.0);

    let mut card_h = pad * 2.0 + hdr_h + dp(6.0) + graph_h + dp(10.0);
    card_h += row_h * 3.0 + dp(24.0); // 1% low, 0.1% low, Longest, Limit
    card_h += div_h;
    card_h += row_h * 4.0; // CPU, GPU, RAM, VRAM
    if scene.frame_gen_text.is_some() {
        card_h += row_h;
    }
    card_h += div_h + meter_h + (scene.vram_pools.len() as f32) * pool_row_h;
    card_h += div_h;
    if scene.shared_text.is_some() {
        card_h += row_h;
    }
    if scene.stream_text.is_some() {
        card_h += row_h;
    }
    card_h += row_h; // Pipelines
    if scene.denoise_row.is_some() {
        card_h += row_h;
    }
    if scene.compiling_text.is_some() {
        card_h += row_h;
    }
    if scene.build_label.is_some() {
        card_h += dp(16.0);
    }
    card_h = card_h.min(vh - y0 - dp(12.0)).round();

    let bg_alpha = if scene.blur { 0.76 } else { 0.89 };
    draw.glass(x0, y0, card_w, card_h, dp(10.0), bg_alpha, scene.blur);

    let col_main = pack_rgba(PALETTE_ALABASTER, 255);
    let col_stone = pack_rgba(PALETTE_STONE, 255);
    let col_ash = pack_rgba(PALETTE_ASH, 255);
    let col_div = pack_rgba([255, 255, 255], 20);

    let mut cy = y0 + pad;
    let x_in = x0 + pad;
    let x_right = x0 + card_w - pad;

    // 1. Header row
    let mut hx = x_in;
    hx += draw.text(FontFace::Mono, f_big, hx, cy - dp(2.0), &scene.fps_text, col_main, true) + dp(5.0);
    if let Some(gen_fps) = &scene.gen_fps_text {
        hx += draw.text(
            FontFace::Mono,
            f_ms_hdr,
            hx,
            cy + dp(8.0),
            gen_fps,
            pack_rgba(Accent::Generated.rgb(), 255),
            true,
        ) + dp(5.0);
    }
    hx += draw.text(FontFace::SansSemiBold, f_small, hx, cy + dp(11.0), "FPS", col_stone, false) + dp(10.0);
    draw.text(FontFace::Mono, f_ms_hdr, hx, cy + dp(8.0), &scene.frame_ms_text, col_stone, true);

    let tier_tag = if expert_mode { "3/3" } else { "2/3" };
    let tw = draw.text_right(FontFace::Mono, f_small, x_right, cy + dp(2.0), tier_tag, col_stone, true);
    if scene.logging_active && !expert_mode {
        let dsz = dp(5.5);
        draw.rect(
            (x_right - tw - dp(8.0) - dsz).round(),
            (cy + dp(6.0)).round(),
            dsz,
            dsz,
            dsz * 0.5,
            pack_rgba(PALETTE_VERMILION, 255),
        );
    }
    cy += hdr_h + dp(6.0);

    // 2. 120-sample antialiased frametime polyline graph with fade fill
    draw_frametime_graph(
        x_in,
        cy,
        inner_w,
        graph_h,
        s,
        &scene.frametime_samples,
        scene.frametime_top_ms,
        draw,
    );
    cy += graph_h + dp(10.0);

    // 3. Pacing rows (3 aligned columns: Label | FPS | ms)
    let x_fps_end = x_right - dp(72.0);
    let draw_pace = |d: &mut UiDraw<'_>, y: f32, lbl: &str, fps: &str, ms: &str, val_col: u32| {
        d.text(FontFace::Sans, f_row, x_in, y, lbl, col_stone, false);
        d.text_right(FontFace::Mono, f_row, x_fps_end, y, fps, val_col, true);
        d.text_right(FontFace::Mono, f_row, x_right, y, ms, col_stone, true);
    };
    draw_pace(draw, cy, &scene.lbl_1p_low, &scene.low_1_fps, &scene.low_1_ms, col_main);
    cy += row_h;
    draw_pace(draw, cy, &scene.lbl_01p_low, &scene.low_01_fps, &scene.low_01_ms, col_main);
    cy += row_h;
    draw_pace(draw, cy, &scene.lbl_longest, &scene.longest_fps, &scene.longest_ms, col_stone);
    cy += row_h;

    // Limit pill
    draw.text(FontFace::Sans, f_row, x_in, cy + dp(2.0), &scene.lbl_limit, col_stone, false);
    draw_status_pill(draw, x_right, cy, s, &scene.limit_label, scene.limit_accent.rgb());
    cy += dp(24.0);

    // Divider
    draw.rect(x_in, (cy + div_h * 0.45).round(), inner_w, 1.0, 0.0, col_div);
    cy += div_h;

    // 4. Hardware summary
    if let Some(fg) = &scene.frame_gen_text {
        draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_frame_gen, col_stone, false);
        draw.text_right(FontFace::Mono, f_row, x_right, cy, fg, pack_rgba(Accent::Generated.rgb(), 255), true);
        cy += row_h;
    }
    draw.text(FontFace::Sans, f_row, x_in, cy, "CPU", col_stone, false);
    draw.text_right(FontFace::Mono, f_row, x_fps_end, cy, &scene.cpu_pct_text, col_main, true);
    draw.text_right(FontFace::Mono, f_row, x_right, cy, &scene.cpu_ms_text, col_stone, true);
    cy += row_h;

    draw.text(FontFace::Sans, f_row, x_in, cy, "GPU", col_stone, false);
    draw.text_right(FontFace::Mono, f_row, x_fps_end, cy, &scene.gpu_pct_text, col_main, true);
    draw.text_right(FontFace::Mono, f_row, x_right, cy, &scene.gpu_ms_text, col_stone, true);
    cy += row_h;

    draw.text(FontFace::Sans, f_row, x_in, cy, "RAM", col_stone, false);
    draw.text_right(FontFace::Mono, f_row, x_right, cy, &scene.ram_text, col_main, true);
    cy += row_h;

    draw.text(FontFace::Sans, f_row, x_in, cy, "VRAM", col_stone, false);
    let vram_col = if scene.vram_over_budget { pack_rgba(PALETTE_VERMILION, 255) } else { col_main };
    draw.text_right(FontFace::Mono, f_row, x_right, cy, &scene.vram_text, vram_col, true);
    cy += row_h;

    // Divider
    draw.rect(x_in, (cy + div_h * 0.45).round(), inner_w, 1.0, 0.0, col_div);
    cy += div_h;

    // 5. Stacked VRAM pool bar (strictly clipped inside bar bounds, no stray right tick)
    let bar_h = dp(8.0);
    draw.rect(x_in, cy, inner_w, bar_h, dp(3.5), pack_rgba([255, 255, 255], 16));
    let prev_clip = draw.push_clip([x_in, cy, x_in + inner_w, cy + bar_h]);
    let mut seg_x = x_in;
    for (idx, pool) in scene.vram_pools.iter().enumerate() {
        let seg_w = (pool.share * inner_w).round();
        if seg_w >= 1.0 && seg_x < x_in + inner_w {
            let is_last = idx + 1 == scene.vram_pools.len();
            let clamped = if is_last {
                (x_in + inner_w - seg_x).min(seg_w.max(0.0))
            } else {
                seg_w.min(x_in + inner_w - seg_x)
            };
            draw.rect(seg_x, cy, clamped, bar_h, dp(2.0), pack_rgba(pool.color, 235));
            seg_x += clamped;
        }
    }
    if let Some(mark_share) = scene.vram_budget_share
        && mark_share > 0.03
        && mark_share < 0.97
    {
        let mx = (x_in + mark_share * inner_w).round().min(x_in + inner_w - 2.0);
        draw.rect(mx, cy, 1.5, bar_h, 0.0, pack_rgba(PALETTE_ALABASTER, 210));
    }
    draw.pop_clip(prev_clip);
    cy += meter_h;

    let dot = dp(7.0);
    for pool in &scene.vram_pools {
        draw.rect(x_in, (cy + dp(4.5)).round(), dot, dot, dot * 0.5, pack_rgba(pool.color, 245));
        let lbl_col = if pool.is_unnamed { col_ash } else { col_stone };
        let val_w = draw.text_right(FontFace::Mono, f_row, x_right, cy, &pool.size_text, col_main, true);
        let max_lbl_w = (inner_w - dot - dp(14.0) - val_w).max(20.0);
        draw.text_truncated(FontFace::Sans, f_row, x_in + dot + dp(8.0), cy, max_lbl_w, &pool.label, lbl_col, false);
        cy += pool_row_h;
    }

    // Divider
    draw.rect(x_in, (cy + div_h * 0.45).round(), inner_w, 1.0, 0.0, col_div);
    cy += div_h;

    // 6. Footer rows
    if let Some(shared) = &scene.shared_text {
        draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_shared, col_stone, false);
        let sc = if scene.shared_over { pack_rgba(PALETTE_VERMILION, 255) } else { col_main };
        draw.text_right(FontFace::Mono, f_row, x_right, cy, shared, sc, true);
        cy += row_h;
    }
    if let Some(stream) = &scene.stream_text {
        draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_stream, col_stone, false);
        let sc = if scene.stream_fixed { pack_rgba(PALETTE_BRASS, 255) } else { col_main };
        draw.text_right(FontFace::Mono, f_row, x_right, cy, stream, sc, true);
        cy += row_h;
    }
    draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_pipelines, col_stone, false);
    draw.text_right(FontFace::Mono, f_row, x_right, cy, &scene.pipelines_text, col_main, true);
    cy += row_h;

    if let Some(denoise) = &scene.denoise_row {
        draw.text(FontFace::Sans, f_row, x_in, cy, "Denoise", col_stone, false);
        draw.text_right(FontFace::Mono, f_row, x_right, cy, denoise, col_main, true);
        cy += row_h;
    }

    if let Some(comp) = &scene.compiling_text {
        draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_compiling, pack_rgba(PALETTE_BRASS, 255), false);
        draw.text_right(FontFace::Mono, f_row, x_right, cy, comp, pack_rgba(PALETTE_BRASS, 255), true);
        cy += row_h;
    }
    if let Some(build) = &scene.build_label {
        draw.text_right(FontFace::Sans, f_small, x_right, cy + dp(2.0), build, col_stone, false);
    }

    [x0, y0, x0 + card_w, y0 + card_h]
}

fn draw_expert_card(
    scene: &PerfScene,
    x0: f32,
    y0: f32,
    card_w: f32,
    vh: f32,
    s: f32,
    draw: &mut UiDraw<'_>,
) -> [f32; 4] {
    let dp = |v: f32| (v * s).round();
    let pad = dp(14.0);
    let inner_w = card_w - pad * 2.0;
    let f_hdr = 13.5 * s;
    let f_row = 13.0 * s;
    let f_small = 12.0 * s;
    let f_core = 11.5 * s;

    let n_cores = scene.core_loads.len();
    let cols = if n_cores <= 16 { 2 } else if n_cores <= 32 { 4 } else { 0 };
    let core_rows = if cols > 0 { n_cores.div_ceil(cols) } else { 1 };
    let core_row_h = dp(17.5);
    let core_grid_h = if cols > 0 { core_rows as f32 * core_row_h } else { dp(28.0) };

    let row_h = dp(18.5);
    let mut card_h = pad * 2.0 + dp(24.0); // header
    card_h += dp(18.0) + dp(52.0) + dp(12.0); // CPU vs GPU graph
    card_h += dp(18.0) + dp(32.0) + dp(12.0); // Streaming I/O
    card_h += dp(20.0) + core_grid_h + dp(12.0); // Per-core CPU grid
    card_h += dp(20.0) + dp(21.0) + row_h * 6.0 + dp(12.0); // Breakdown section (title + Primary Limit + 6 rows)
    if scene.denoise_row.is_some() {
        card_h += row_h;
    }
    card_h += dp(28.0); // Opt-in log footer bar
    card_h = card_h.min(vh - y0 - dp(12.0)).round();

    let bg_alpha = if scene.blur { 0.76 } else { 0.89 };
    draw.glass(x0, y0, card_w, card_h, dp(10.0), bg_alpha, scene.blur);

    let col_main = pack_rgba(PALETTE_ALABASTER, 255);
    let col_stone = pack_rgba(PALETTE_STONE, 255);
    let col_steel = pack_rgba(PALETTE_STEEL, 255);
    let col_verm = pack_rgba(PALETTE_VERMILION, 255);
    let col_div = pack_rgba([255, 255, 255], 20);

    let x_in = x0 + pad;
    let x_right = x0 + card_w - pad;
    let mut cy = y0 + pad;

    // Header
    draw.text(FontFace::SansSemiBold, f_hdr, x_in, cy, &scene.lbl_diag_title, col_main, false);
    draw.text_right(FontFace::Mono, f_small, x_right, cy + 1.0, "3/3", col_stone, true);
    cy += dp(24.0);

    // Graph A: CPU vs GPU dual polyline
    draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_cpu_vs_gpu, col_stone, false);
    let gpu_leg = if scene.gpu_samples_real {
        format!("GPU {}", scene.gpu_ms_text)
    } else {
        format!("GPU~ {}", scene.gpu_ms_text)
    };
    let w_gpu_l = draw.text_right(FontFace::Mono, f_small, x_right, cy + 1.0, &gpu_leg, col_stone, true);
    let dot = dp(5.5);
    let gx_dot = (x_right - w_gpu_l - dp(5.0) - dot).round();
    draw.rect(gx_dot, (cy + dp(3.5)).round(), dot, dot, dot * 0.5, col_verm);
    let cpu_leg = format!("CPU {}", scene.cpu_ms_text);
    let w_cpu_l = draw.text_right(FontFace::Mono, f_small, gx_dot - dp(10.0), cy + 1.0, &cpu_leg, col_stone, true);
    draw.rect((gx_dot - dp(10.0) - w_cpu_l - dp(5.0) - dot).round(), (cy + dp(3.5)).round(), dot, dot, dot * 0.5, col_steel);
    cy += dp(18.0);

    let g1_h = dp(52.0);
    draw.rect(x_in, cy, inner_w, g1_h, dp(4.0), pack_rgba([255, 255, 255], 8));
    draw_polyline(x_in, cy, inner_w, g1_h, &scene.gpu_samples, scene.dual_top_ms, 1.5, col_verm, true, draw);
    draw_polyline(x_in, cy, inner_w, g1_h, &scene.cpu_samples, scene.dual_top_ms, 1.5, col_steel, false, draw);
    cy += g1_h + dp(12.0);

    // Graph B: Streaming I/O
    draw.text(FontFace::Sans, f_row, x_in, cy, &scene.lbl_streaming_io, col_stone, false);
    draw.text_right(FontFace::Mono, f_small, x_right, cy + 1.0, &scene.io_mbs_text, col_main, true);
    cy += dp(18.0);
    let g2_h = dp(32.0);
    draw.rect(x_in, cy, inner_w, g2_h, dp(4.0), pack_rgba([255, 255, 255], 8));
    draw_polyline(x_in, cy, inner_w, g2_h, &scene.io_samples, scene.io_top_mbs, 1.25, col_steel, true, draw);
    cy += g2_h + dp(12.0);

    // Per-Core CPU Grid (contiguous C00..C{N-1}, bright & crisp)
    let core_hdr = format!("{} ({}C/{}T)", scene.lbl_per_core, scene.phys_cores, scene.log_cores);
    draw.text(FontFace::SansSemiBold, f_small, x_in, cy, &core_hdr, col_stone, false);
    draw.text_right(FontFace::Mono, f_small, x_right, cy, &scene.peak_core_text, col_main, true);
    cy += dp(20.0);

    if cols > 0 && n_cores > 0 {
        let col_gap = dp(10.0);
        let col_w = (inner_w - col_gap * (cols as f32 - 1.0)) / cols as f32;
        for idx in 0..n_cores {
            let c_idx = idx / core_rows;
            let r_idx = idx % core_rows;
            let cx = x_in + c_idx as f32 * (col_w + col_gap);
            let ry = cy + r_idx as f32 * core_row_h;
            let load = scene.core_loads[idx].clamp(0.0, 100.0);
            let load_rgb = if load >= 85.0 {
                PALETTE_VERMILION
            } else if load >= 60.0 {
                PALETTE_BRASS
            } else {
                PALETTE_STEEL
            };
            let lbl = format!("C{idx:02}");
            let pct = format!("{load:>3.0}%");
            draw.text(FontFace::Mono, f_core, cx, ry, &lbl, col_stone, true);
            let bar_x = cx + dp(30.0);
            let pct_w = dp(35.0);
            let bar_w = (col_w - dp(30.0) - pct_w - dp(4.0)).max(dp(14.0));
            let bar_y = (ry + dp(4.0)).round();
            let bar_h = dp(5.5);
            draw.rect(bar_x, bar_y, bar_w, bar_h, dp(2.0), pack_rgba([255, 255, 255], 16));
            let fill_w = (bar_w * (load / 100.0)).round();
            if fill_w >= 1.0 {
                draw.rect(bar_x, bar_y, fill_w, bar_h, dp(2.0), pack_rgba(load_rgb, 240));
            }
            draw.text_right(FontFace::Mono, f_core, cx + col_w, ry, &pct, col_main, true);
        }
    } else if n_cores > 0 {
        let step = (inner_w / n_cores as f32).max(2.0);
        let bw = (step - 1.0).max(1.0);
        for (idx, &load) in scene.core_loads.iter().enumerate() {
            let load_rgb = if load >= 85.0 { PALETTE_VERMILION } else if load >= 60.0 { PALETTE_BRASS } else { PALETTE_STEEL };
            let bh = ((load / 100.0).clamp(0.05, 1.0) * dp(26.0)).round();
            draw.rect(x_in + idx as f32 * step, cy + dp(26.0) - bh, bw, bh, 1.0, pack_rgba(load_rgb, 235));
        }
    }
    cy += core_grid_h + dp(10.0);
    draw.rect(x_in, cy, inner_w, 1.0, 0.0, col_div);
    cy += dp(10.0);

    // Breakdown rows
    draw.text(FontFace::SansSemiBold, f_small, x_in, cy, &scene.lbl_breakdown, col_stone, false);
    cy += dp(20.0);

    draw.text(FontFace::Sans, f_row, x_in, cy + 1.0, &scene.lbl_primary_limit, col_stone, false);
    draw_status_pill(draw, x_right, cy - dp(1.0), s, &scene.limit_label, scene.limit_accent.rgb());
    cy += dp(21.0);

    for (k, v) in [
        (&scene.lbl_gfx_queue, &scene.diag_gfx_ms),
        (&scene.lbl_cmp_queue, &scene.diag_cmp_ms),
        (&scene.lbl_cpu_prep, &scene.diag_prep_ms),
        (&scene.lbl_ds_hit, &scene.diag_ds_hit),
        (&scene.lbl_ds_workers, &scene.diag_ds_workers),
        (&scene.lbl_pipelines, &scene.diag_pipelines),
    ] {
        draw.text(FontFace::Sans, f_row, x_in, cy, k, col_stone, false);
        draw.text_right(FontFace::Mono, f_row, x_right, cy, v, col_main, true);
        cy += row_h;
    }
    if let Some(denoise) = &scene.denoise_row {
        draw.text(FontFace::Sans, f_row, x_in, cy, "Denoise", col_stone, false);
        draw.text_right(FontFace::Mono, f_row, x_right, cy, denoise, col_main, true);
    }

    // Opt-in logging footer bar
    let foot_h = dp(26.0);
    let foot_y = (y0 + card_h - pad - foot_h).round();
    draw.pill(x_in, foot_y, inner_w, foot_h, dp(5.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 22), 1.0);
    let dsz = dp(6.0);
    let hint_txt = "Shift+F3";
    let hint_w = draw.text_right(FontFace::Mono, 11.5 * s, x_right - dp(8.0), foot_y + dp(6.0), hint_txt, col_stone, true);
    let max_left_w = (inner_w - dp(26.0) - hint_w - dp(10.0)).max(40.0);
    if scene.logging_active {
        draw.rect((x_in + dp(8.0)).round(), (foot_y + (foot_h - dsz) * 0.5).round(), dsz, dsz, dsz * 0.5, col_verm);
        let mins = scene.logging_elapsed_secs / 60;
        let secs = scene.logging_elapsed_secs % 60;
        let file_tag = scene
            .log_path_text
            .as_deref()
            .and_then(|p| std::path::Path::new(p).file_name().and_then(|n| n.to_str()))
            .map_or_else(String::new, |f| format!(" · {f}"));
        let txt = format!("{} {:02}:{:02}{file_tag}", scene.lbl_log_active, mins, secs);
        draw.text_truncated(FontFace::Mono, 11.5 * s, x_in + dp(19.0), foot_y + dp(6.0), max_left_w, &txt, col_main, true);
    } else {
        draw.pill((x_in + dp(8.0)).round(), (foot_y + (foot_h - dsz) * 0.5).round(), dsz, dsz, dsz * 0.5, 0, col_stone, 1.0);
        draw.text_truncated(FontFace::Sans, 11.5 * s, x_in + dp(19.0), foot_y + dp(6.0), max_left_w, &scene.lbl_log_off, col_stone, false);
    }

    [x0, y0, x0 + card_w, y0 + card_h]
}

fn draw_frametime_graph(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    samples: &[f32],
    top_ms: f32,
    draw: &mut UiDraw<'_>,
) {
    let dp = |v: f32| (v * s).round();
    draw.rect(x, y, w, h, dp(4.0), pack_rgba([255, 255, 255], 8));
    let top = top_ms.max(36.0);
    let guide_col = pack_rgba([255, 255, 255], 38);
    let lbl_col = pack_rgba(PALETTE_STONE, 235);
    for (ms, txt) in [(33.333f32, "33.3"), (16.667f32, "16.6")] {
        if ms < top * 0.96 {
            let gy = (y + h - (ms / top) * (h - dp(4.0)) - dp(2.0)).round();
            draw.dashed_line(x + dp(2.0), gy, x + w - dp(42.0), gy, 1.0, dp(6.0), guide_col);
            draw.text_right(FontFace::Mono, 11.5 * s, x + w - dp(4.0), gy - dp(6.5), txt, lbl_col, true);
        }
    }
    if samples.len() < 2 {
        return;
    }
    let mut sorted = samples.to_vec();
    let mid = sorted.len() / 2;
    let (_, med, _) = sorted.select_nth_unstable_by(mid, f32::total_cmp);
    let median = *med;
    let step = (w - dp(4.0)) / (samples.len() - 1).max(1) as f32;
    let base_y = y + h - dp(2.0);
    let plot_h = h - dp(6.0);

    for i in 0..samples.len() {
        let px = x + dp(2.0) + i as f32 * step;
        let v = samples[i];
        let py = base_y - (v / top).clamp(0.0, 1.0) * plot_h;
        let spike = v > 33.333 || (median > 1.0 && v > median * 1.5);
        let top_fill = if spike { pack_rgba(PALETTE_VERMILION, 70) } else { pack_rgba(PALETTE_STEEL, 58) };
        let bot_fill = if spike { pack_rgba(PALETTE_VERMILION, 6) } else { pack_rgba(PALETTE_STEEL, 5) };
        let col_h = (base_y - py).max(1.0);
        draw.rect_grad_vert(px, py, (step + 0.5).max(1.5), col_h, 0.0, top_fill, bot_fill);
    }

    for i in 0..samples.len() - 1 {
        let x0 = x + dp(2.0) + i as f32 * step;
        let x1 = x + dp(2.0) + (i + 1) as f32 * step;
        let v0 = samples[i];
        let v1 = samples[i + 1];
        let y0 = base_y - (v0 / top).clamp(0.0, 1.0) * plot_h;
        let y1 = base_y - (v1 / top).clamp(0.0, 1.0) * plot_h;
        let spike = v0 > 33.333 || v1 > 33.333 || (median > 1.0 && (v0 > median * 1.5 || v1 > median * 1.5));
        let col = if spike { pack_rgba(PALETTE_VERMILION, 255) } else { pack_rgba(PALETTE_STEEL, 255) };
        draw.line(x0, y0, x1, y1, 1.5 * s.min(1.4), col);
    }
}

fn draw_polyline(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    samples: &[f32],
    top: f32,
    thickness: f32,
    color: u32,
    fill: bool,
    draw: &mut UiDraw<'_>,
) {
    if samples.len() < 2 || top <= 0.0 {
        return;
    }
    let base_y = y + h - 2.0;
    let plot_h = (h - 5.0).max(2.0);
    let step = (w - 4.0) / (samples.len() - 1).max(1) as f32;
    if fill {
        let top_c = (color & 0x00FF_FFFF) | (48 << 24);
        let bot_c = (color & 0x00FF_FFFF) | (4 << 24);
        for (i, &v) in samples.iter().enumerate() {
            let px = x + 2.0 + i as f32 * step;
            let py = base_y - (v / top).clamp(0.0, 1.0) * plot_h;
            draw.rect_grad_vert(px, py, (step + 0.5).max(1.2), (base_y - py).max(1.0), 0.0, top_c, bot_c);
        }
    }
    for i in 0..samples.len() - 1 {
        let x0 = x + 2.0 + i as f32 * step;
        let x1 = x + 2.0 + (i + 1) as f32 * step;
        let y0 = base_y - (samples[i] / top).clamp(0.0, 1.0) * plot_h;
        let y1 = base_y - (samples[i + 1] / top).clamp(0.0, 1.0) * plot_h;
        draw.line(x0, y0, x1, y1, thickness, color);
    }
}

fn draw_status_pill(draw: &mut UiDraw<'_>, x_right: f32, y_top: f32, s: f32, label: &str, rgb: [u8; 3]) -> f32 {
    let f = 11.5 * s;
    let ph = (20.0 * s).round();
    let pad_x = (8.0 * s).round();
    let tw = draw.atlas.measure_text(FontFace::SansSemiBold, f, label, false);
    let pw = (tw + pad_x * 2.0).round();
    let px = (x_right - pw).round();
    draw.pill(px, y_top.round(), pw, ph, (4.0 * s).round(), pack_rgba(rgb, 34), pack_rgba(rgb, 150), 1.0);
    draw.text(FontFace::SansSemiBold, f, px + pad_x, y_top + (3.0 * s).round(), label, pack_rgba(rgb, 255), false);
    pw
}

fn draw_left_status_pill(draw: &mut UiDraw<'_>, x_left: f32, y_top: f32, s: f32, label: &str, rgb: [u8; 3]) -> f32 {
    let f = 12.0 * s;
    let ph = (21.0 * s).round();
    let pad_x = (9.0 * s).round();
    let tw = draw.atlas.measure_text(FontFace::SansSemiBold, f, label, false);
    let pw = (tw + pad_x * 2.0).round();
    draw.pill(x_left.round(), y_top.round(), pw, ph, (4.0 * s).round(), pack_rgba(rgb, 34), pack_rgba(rgb, 155), 1.0);
    draw.text(FontFace::SansSemiBold, f, x_left + pad_x, y_top + (3.5 * s).round(), label, pack_rgba(rgb, 255), false);
    pw
}

/// Renders the `MenuScene` Settings Modal and returns `(blur_rect, MenuHitLayout)`.
pub fn build_menu_scene(
    scene: &MenuScene,
    vw: u32,
    vh: u32,
    dpi_scale: f32,
    draw: &mut UiDraw<'_>,
) -> (Option<[f32; 4]>, MenuHitLayout) {
    let mut hits = MenuHitLayout::default();
    if vw < 320 || vh < 240 {
        return (None, hits);
    }
    let s = ((vh as f32 / 1080.0) * dpi_scale.max(0.85) * scene.text_scale).clamp(0.85, 2.1);
    let dp = |v: f32| (v * s).round();

    let vwf = vw as f32;
    let vhf = vh as f32;

    if !scene.peek {
        draw.rect(0.0, 0.0, vwf, vhf, 0.0, pack_rgba([5, 7, 10], 88));
    }

    let modal_w = (dp(980.0).min(vwf * 0.92)).round();
    let modal_h = (dp(720.0).min(vhf * 0.88)).round();
    let mx = ((vwf - modal_w) * 0.5).round();
    let my = ((vhf - modal_h) * 0.5).round();
    let pad = dp(20.0);
    let x_in = mx + pad;
    let x_right = mx + modal_w - pad;
    let inner_w = modal_w - pad * 2.0;

    let norm_rect = |x0: f32, y0: f32, x1: f32, y1: f32| -> [f32; 4] {
        [x0 / vwf, y0 / vhf, x1 / vwf, y1 / vhf]
    };

    hits.rects.push(UiHitRect { rect: norm_rect(mx, my, mx + modal_w, my + modal_h), kind: UiHitKind::ModalBody });

    let use_blur = scene.blur && !scene.peek;
    let alpha = if use_blur { 0.80 } else { 0.93 };
    draw.glass(mx, my, modal_w, modal_h, dp(12.0), alpha, use_blur);

    let col_main = pack_rgba(PALETTE_ALABASTER, 255);
    let col_light = pack_rgba([220, 224, 229], 255);
    let col_stone = pack_rgba(PALETTE_STONE, 255);
    let col_terra = pack_rgba(PALETTE_TERRACOTTA, 255);
    let col_div = pack_rgba([255, 255, 255], 20);

    // 1. Row 1 — Prominent Branding Bar (60 dp)
    let brand_h = dp(58.0);
    let mut hx = x_in;
    hx += draw.text(FontFace::SansSemiBold, 25.0 * s, hx, my + dp(16.0), &scene.title, col_main, false) + dp(12.0);
    draw.rect(hx.round(), my + dp(20.0), dp(3.0), dp(19.0), dp(1.5), col_terra);
    hx += dp(13.0);
    let settings_lbl = scene.subtitle.to_uppercase();
    draw.text(FontFace::SansSemiBold, 14.5 * s, hx, my + dp(22.0), &settings_lbl, col_stone, false);

    // Right badges: Device (XBOX / PS / KB+M) + Version
    let badge_f = 12.0 * s;
    let dev_lbl = scene.input_device.badge_label();
    let dev_w = draw.atlas.measure_text(FontFace::SansSemiBold, badge_f, dev_lbl, false) + dp(16.0);
    let dev_x = x_right - dev_w;
    let badge_y = my + dp(18.0);
    let badge_h = dp(24.0);
    let (dev_fill, dev_bord, dev_txt) = if scene.input_device == MenuInputDevice::KeyCaps {
        (pack_rgba([255, 255, 255], 14), pack_rgba([255, 255, 255], 34), col_stone)
    } else {
        (pack_rgba(PALETTE_TERRACOTTA, 34), pack_rgba(PALETTE_TERRACOTTA, 145), col_main)
    };
    draw.pill(dev_x, badge_y, dev_w, badge_h, dp(5.0), dev_fill, dev_bord, 1.0);
    draw.text(FontFace::SansSemiBold, badge_f, dev_x + dp(8.0), badge_y + dp(5.0), dev_lbl, dev_txt, false);

    if !scene.version_badge.is_empty() {
        let ver_w = draw.atlas.measure_text(FontFace::Mono, badge_f, &scene.version_badge, true) + dp(16.0);
        let ver_x = dev_x - dp(8.0) - ver_w;
        draw.pill(ver_x, badge_y, ver_w, badge_h, dp(5.0), pack_rgba([255, 255, 255], 10), pack_rgba([255, 255, 255], 24), 1.0);
        draw.text(FontFace::Mono, badge_f, ver_x + dp(8.0), badge_y + dp(5.0), &scene.version_badge, col_stone, true);
    }

    let mut cy = my + brand_h;
    draw.rect(x_in, cy, inner_w, 1.0, 0.0, col_div);

    // 2. Row 2 — Dedicated Scissored/Scrollable Tab Strip (44 dp, strictly inside modal)
    let tab_strip_h = dp(44.0);
    let (prev_hint, next_hint) = match scene.input_device {
        MenuInputDevice::Xbox => ("LB", "RB"),
        MenuInputDevice::PlayStation => ("L1", "R1"),
        MenuInputDevice::KeyCaps => ("Q", "E"),
    };
    let hint_f = 12.0 * s;
    let tab_f_active = 14.5 * s;
    let tab_f_idle = 14.0 * s;
    let prev_w = draw.atlas.measure_text(FontFace::Mono, hint_f, prev_hint, false) + dp(16.0);
    let next_w = draw.atlas.measure_text(FontFace::Mono, hint_f, next_hint, false) + dp(16.0);
    let hint_h = dp(24.0);
    let hint_y = cy + ((tab_strip_h - hint_h) * 0.5).round();

    draw.pill(x_in, hint_y, prev_w, hint_h, dp(5.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 30), 1.0);
    draw.text(FontFace::Mono, hint_f, x_in + dp(8.0), hint_y + dp(5.0), prev_hint, col_stone, false);
    hits.rects.push(UiHitRect { rect: norm_rect(x_in, cy, x_in + prev_w, cy + tab_strip_h), kind: UiHitKind::PrevTab });

    let rx_hint = x_right - next_w;
    draw.pill(rx_hint, hint_y, next_w, hint_h, dp(5.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 30), 1.0);
    draw.text(FontFace::Mono, hint_f, rx_hint + dp(8.0), hint_y + dp(5.0), next_hint, col_stone, false);
    hits.rects.push(UiHitRect { rect: norm_rect(rx_hint, cy, x_right, cy + tab_strip_h), kind: UiHitKind::NextTab });

    let tab_view_x0 = (x_in + prev_w + dp(10.0)).round();
    let tab_view_x1 = (rx_hint - dp(10.0)).round();
    let tab_view_w = (tab_view_x1 - tab_view_x0).max(dp(120.0));
    let tab_pad_x = dp(14.0);
    let tab_gap = dp(6.0);
    let tab_h = dp(32.0);
    let tab_y = cy + ((tab_strip_h - tab_h) * 0.5).round();

    let mut tab_spans: Vec<(f32, f32)> = Vec::with_capacity(scene.tabs.len());
    let mut cursor = 0.0f32;
    for (i, label) in scene.tabs.iter().enumerate() {
        let f = if i == scene.active_tab { tab_f_active } else { tab_f_idle };
        let tw = (draw.atlas.measure_text(FontFace::SansSemiBold, f, label, false) + tab_pad_x * 2.0).round();
        tab_spans.push((cursor, tw));
        cursor += tw + tab_gap;
    }
    let tabs_total_w = (cursor - if scene.tabs.is_empty() { 0.0 } else { tab_gap }).max(0.0);
    let max_tab_scroll = (tabs_total_w - tab_view_w).max(0.0);
    let tab_scroll_x = if let Some(&(ax, aw)) = tab_spans.get(scene.active_tab) {
        let desired_center = ax + aw * 0.5 - tab_view_w * 0.5;
        desired_center.clamp(0.0, max_tab_scroll).round()
    } else {
        0.0
    };

    let prev_tab_clip = draw.push_clip([tab_view_x0, cy, tab_view_x1, cy + tab_strip_h]);
    for (i, (label, (rel_x, tw))) in scene.tabs.iter().zip(&tab_spans).enumerate() {
        let tx = (tab_view_x0 + *rel_x - tab_scroll_x).round();
        let tx_end = tx + *tw;
        if tx_end <= tab_view_x0 || tx >= tab_view_x1 {
            continue;
        }
        let active = i == scene.active_tab;
        if active {
            draw.rect(tx, tab_y, *tw, tab_h, dp(6.0), pack_rgba(PALETTE_TERRACOTTA, 36));
            draw.rect(tx + dp(5.0), tab_y + tab_h - dp(2.5), *tw - dp(10.0), dp(2.5), 1.0, col_terra);
        }
        draw.text(
            if active { FontFace::SansSemiBold } else { FontFace::Sans },
            if active { tab_f_active } else { tab_f_idle },
            tx + tab_pad_x,
            tab_y + dp(7.5),
            label,
            if active { col_main } else { col_stone },
            false,
        );
        let hx0 = tx.max(tab_view_x0);
        let hx1 = tx_end.min(tab_view_x1);
        if hx1 > hx0 + dp(4.0) {
            hits.rects.push(UiHitRect { rect: norm_rect(hx0, tab_y, hx1, tab_y + tab_h), kind: UiHitKind::Tab(i) });
        }
    }
    if tab_scroll_x > 1.0 {
        draw.rect(tab_view_x0, cy + dp(4.0), dp(18.0), tab_strip_h - dp(8.0), 0.0, pack_rgba([13, 13, 15], 210));
        draw.text(FontFace::SansSemiBold, 13.0 * s, tab_view_x0 + dp(3.0), cy + dp(14.0), "‹", col_main, false);
    }
    if tab_scroll_x + 1.0 < max_tab_scroll {
        draw.rect(tab_view_x1 - dp(18.0), cy + dp(4.0), dp(18.0), tab_strip_h - dp(8.0), 0.0, pack_rgba([13, 13, 15], 210));
        draw.text_right(FontFace::SansSemiBold, 13.0 * s, tab_view_x1 - dp(3.0), cy + dp(14.0), "›", col_main, false);
    }
    draw.pop_clip(prev_tab_clip);

    cy += tab_strip_h;
    draw.rect(x_in, cy, inner_w, 1.0, 0.0, col_div);
    cy += dp(10.0);

    // 3. Search Bar (40 dp)
    let search_h = dp(40.0);
    let search_border = if scene.search_focused { col_terra } else { pack_rgba([255, 255, 255], 28) };
    let search_fill = if scene.search_focused { pack_rgba(PALETTE_TERRACOTTA, 18) } else { pack_rgba([255, 255, 255], 12) };
    draw.pill(x_in, cy, inner_w, search_h, dp(7.0), search_fill, search_border, 1.0);
    hits.rects.push(UiHitRect { rect: norm_rect(x_in, cy, x_right, cy + search_h), kind: UiHitKind::Search });

    let mg_x = x_in + dp(13.0);
    let mg_y = cy + dp(12.5);
    draw.pill(mg_x, mg_y, dp(11.0), dp(11.0), dp(5.5), 0, col_stone, 1.4);
    draw.line(mg_x + dp(9.5), mg_y + dp(9.5), mg_x + dp(14.0), mg_y + dp(14.0), 1.6, col_stone);

    let sx_text = x_in + dp(35.0);
    let sy_text = cy + dp(12.0);
    if scene.search_query.is_empty() && !scene.search_focused {
        draw.text(FontFace::Sans, 14.0 * s, sx_text, sy_text, &scene.search_placeholder, col_stone, false);
    } else {
        let tw = draw.text(FontFace::Sans, 14.0 * s, sx_text, sy_text, &scene.search_query, col_main, false);
        if scene.search_focused {
            draw.rect((sx_text + tw + 2.0).round(), cy + dp(10.0), 2.0, dp(20.0), 0.0, col_terra);
        }
    }

    if let Some((matched, total)) = scene.search_count {
        let cw = dp(22.0);
        let cx_btn = x_right - dp(8.0) - cw;
        draw.text(FontFace::SansSemiBold, 14.0 * s, cx_btn + dp(6.0), cy + dp(11.0), "×", col_stone, false);
        hits.rects.push(UiHitRect { rect: norm_rect(cx_btn, cy + dp(4.0), cx_btn + cw, cy + search_h - dp(4.0)), kind: UiHitKind::SearchClear });
        let badge = format!("{matched} / {total}");
        let bw = draw.atlas.measure_text(FontFace::Mono, 12.0 * s, &badge, true) + dp(14.0);
        let bx = cx_btn - dp(6.0) - bw;
        draw.pill(bx, cy + dp(9.0), bw, dp(22.0), dp(4.0), pack_rgba([255, 255, 255], 14), pack_rgba([255, 255, 255], 26), 1.0);
        draw.text(FontFace::Mono, 12.0 * s, bx + dp(7.0), cy + dp(13.0), &badge, col_stone, true);
    } else if !scene.search_focused {
        let kb = match scene.input_device {
            MenuInputDevice::Xbox => "Y",
            MenuInputDevice::PlayStation => "Triangle",
            MenuInputDevice::KeyCaps => "Ctrl+F",
        };
        let bw = draw.atlas.measure_text(FontFace::Mono, 11.5 * s, kb, false) + dp(14.0);
        let bx = x_right - dp(10.0) - bw;
        draw.pill(bx, cy + dp(9.0), bw, dp(22.0), dp(4.0), pack_rgba([255, 255, 255], 10), pack_rgba([255, 255, 255], 24), 1.0);
        draw.text(FontFace::Mono, 11.5 * s, bx + dp(7.0), cy + dp(13.0), kb, col_stone, false);
    }
    cy += search_h + dp(8.0);

    // 4. Dedicated Upper Effect & Status Strip (36 dp)
    let strip_h = dp(36.0);
    draw.pill(x_in, cy, inner_w, strip_h, dp(7.0), pack_rgba([255, 255, 255], 10), pack_rgba([255, 255, 255], 22), 1.0);
    let mut strip_right = x_right - dp(10.0);
    if let Some(fold) = &scene.fold_all_label {
        let fw = draw.atlas.measure_text(FontFace::Sans, 12.0 * s, fold, false) + dp(14.0);
        let fx = strip_right - fw;
        let fy = cy + ((strip_h - dp(22.0)) * 0.5).round();
        draw.pill(fx, fy, fw, dp(22.0), dp(4.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 24), 1.0);
        draw.text(FontFace::Sans, 12.0 * s, fx + dp(7.0), fy + dp(4.0), fold, col_stone, false);
        hits.rects.push(UiHitRect { rect: norm_rect(fx, cy, fx + fw, cy + strip_h), kind: UiHitKind::FoldAll });
        strip_right = fx - dp(10.0);
    }
    let sx_strip = x_in + dp(12.0);
    if let Some((pill_lbl, timing)) = &scene.effect_pill {
        let py = cy + ((strip_h - dp(21.0)) * 0.5).round();
        let pw = draw_left_status_pill(draw, sx_strip, py, s, pill_lbl, timing_rgb(*timing));
        if let Some(msg) = &scene.effect_text {
            let tx = sx_strip + pw + dp(10.0);
            let max_w = (strip_right - tx).max(40.0);
            draw.text_truncated(FontFace::Sans, 14.0 * s, tx, cy + dp(9.5), max_w, msg, col_light, false);
        }
    } else if let Some(msg) = &scene.effect_text {
        draw.text_truncated(FontFace::Sans, 13.5 * s, sx_strip, cy + dp(9.5), (strip_right - sx_strip).max(40.0), msg, col_stone, false);
    } else {
        draw.text_truncated(FontFace::Sans, 13.0 * s, sx_strip, cy + dp(10.0), (strip_right - sx_strip).max(40.0), &scene.source_caption, col_stone, false);
    }
    cy += strip_h + dp(8.0);

    // Controls Toolbar (filter pills + FindKey + Undo + Reset Category) if present
    if !scene.filter_pills.is_empty() {
        let mut fx = x_in;
        for (idx, (lbl, active)) in scene.filter_pills.iter().enumerate() {
            let pw = draw.atlas.measure_text(FontFace::SansSemiBold, 11.5 * s, lbl, false) + dp(14.0);
            let fill = if *active { pack_rgba(PALETTE_TERRACOTTA, 34) } else { pack_rgba([255, 255, 255], 10) };
            let bord = if *active { col_terra } else { pack_rgba([255, 255, 255], 22) };
            draw.pill(fx, cy, pw, dp(24.0), dp(4.0), fill, bord, 1.0);
            draw.text(FontFace::SansSemiBold, 11.5 * s, fx + dp(7.0), cy + dp(5.0), lbl, if *active { col_main } else { col_stone }, false);
            hits.rects.push(UiHitRect { rect: norm_rect(fx, cy, fx + pw, cy + dp(24.0)), kind: UiHitKind::Filter(idx) });
            fx += pw + dp(6.0);
        }
        let mut rx = x_right;
        if let Some(rc) = &scene.reset_cat_label {
            let bw = draw.atlas.measure_text(FontFace::Sans, 11.5 * s, rc, false) + dp(14.0);
            rx -= bw;
            draw.pill(rx, cy, bw, dp(24.0), dp(4.0), pack_rgba(PALETTE_BRASS, 24), pack_rgba(PALETTE_BRASS, 110), 1.0);
            draw.text(FontFace::Sans, 11.5 * s, rx + dp(7.0), cy + dp(5.0), rc, pack_rgba(PALETTE_BRASS, 255), false);
            hits.rects.push(UiHitRect { rect: norm_rect(rx, cy, rx + bw, cy + dp(24.0)), kind: UiHitKind::ResetCategory });
            rx -= dp(6.0);
        }
        if let Some(u) = &scene.undo_label {
            let bw = draw.atlas.measure_text(FontFace::Sans, 11.5 * s, u, false) + dp(14.0);
            rx -= bw;
            draw.pill(rx, cy, bw, dp(24.0), dp(4.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 28), 1.0);
            draw.text(FontFace::Sans, 11.5 * s, rx + dp(7.0), cy + dp(5.0), u, col_main, false);
            hits.rects.push(UiHitRect { rect: norm_rect(rx, cy, rx + bw, cy + dp(24.0)), kind: UiHitKind::Undo });
            rx -= dp(6.0);
        }
        if let Some((fk, active)) = &scene.find_key_label {
            let bw = draw.atlas.measure_text(FontFace::Sans, 11.5 * s, fk, false) + dp(14.0);
            rx -= bw;
            let fill = if *active { pack_rgba(PALETTE_TERRACOTTA, 34) } else { pack_rgba([255, 255, 255], 10) };
            let bord = if *active { col_terra } else { pack_rgba([255, 255, 255], 24) };
            draw.pill(rx, cy, bw, dp(24.0), dp(4.0), fill, bord, 1.0);
            draw.text(FontFace::Sans, 11.5 * s, rx + dp(7.0), cy + dp(5.0), fk, col_main, false);
            hits.rects.push(UiHitRect { rect: norm_rect(rx, cy, rx + bw, cy + dp(24.0)), kind: UiHitKind::FindKey });
        }
        cy += dp(30.0);
    }

    // Reserve footer + bottom description card
    let footer_h = dp(30.0);
    let status_extra = if scene.status_line.is_some() { dp(20.0) } else { 0.0 };
    let desc_h = dp(86.0) + status_extra;
    let desc_y = my + modal_h - pad - footer_h - dp(10.0) - desc_h;
    let list_y0 = cy;
    let list_h = (desc_y - dp(10.0) - list_y0).max(dp(110.0));

    // Two-pane split when categories are active (Controls tab)
    let (pane_x, pane_w) = if !scene.categories.is_empty() {
        let side_w = dp(220.0);
        draw_controls_categories(&scene.categories, scene.categories_focused, x_in, list_y0, side_w, list_h, s, vwf, vhf, draw, &mut hits);
        draw.rect((x_in + side_w + dp(10.0)).round(), list_y0, 1.0, list_h, 0.0, col_div);
        (x_in + side_w + dp(20.0), inner_w - side_w - dp(20.0))
    } else {
        (x_in, inner_w)
    };

    let sb_w = if scene.has_scrollbar { dp(12.0) } else { 0.0 };
    let rows_w = pane_w - sb_w;

    if let Some(empty) = &scene.empty_text {
        draw.text(FontFace::Sans, 15.0 * s, pane_x + dp(8.0), list_y0 + dp(16.0), empty, col_stone, false);
    } else {
        let prev_clip = draw.push_clip([pane_x, list_y0, pane_x + rows_w, list_y0 + list_h]);
        draw_option_rows(scene, pane_x, list_y0, rows_w, list_h, s, vwf, vhf, draw, &mut hits);
        draw.pop_clip(prev_clip);
    }

    if scene.has_scrollbar {
        let sx = pane_x + rows_w + dp(6.0);
        let track_w = dp(5.0);
        draw.rect(sx, list_y0, track_w, list_h, track_w * 0.5, pack_rgba([255, 255, 255], 16));
        let thumb_h = (list_h * scene.visible_fraction.clamp(0.12, 1.0)).max(dp(28.0));
        let thumb_y = list_y0 + (list_h - thumb_h) * scene.scroll_frac.clamp(0.0, 1.0);
        draw.rect(sx, thumb_y, track_w, thumb_h, track_w * 0.5, pack_rgba(PALETTE_STONE, 175));
        hits.scrollbar = Some(UiScrollTrack {
            x0: (sx - dp(5.0)) / vwf,
            x1: (sx + track_w + dp(5.0)) / vwf,
            y0: list_y0 / vhf,
            y1: (list_y0 + list_h) / vhf,
            thumb: thumb_h / vhf,
        });
    }

    // 5. Contextual Description Card
    draw.pill(x_in, desc_y, inner_w, desc_h, dp(8.0), pack_rgba([255, 255, 255], 10), pack_rgba([255, 255, 255], 22), 1.0);
    let mut dy = desc_y + dp(11.0);
    if !scene.help_title.is_empty() {
        draw.text_truncated(FontFace::SansSemiBold, 14.0 * s, x_in + dp(14.0), dy, inner_w - dp(28.0), &scene.help_title, col_main, false);
        dy += dp(20.0);
    }
    let max_lines = if scene.status_line.is_some() { 2 } else { 3 };
    dy += draw_wrapped_text(draw, FontFace::Sans, 14.0 * s, x_in + dp(14.0), dy, inner_w - dp(28.0), dp(19.5), max_lines, &scene.help_text, col_light);
    if let Some((st, accent)) = &scene.status_line {
        draw.text_truncated(FontFace::Sans, 13.0 * s, x_in + dp(14.0), dy + dp(2.0), inner_w - dp(28.0), st, pack_rgba(accent.rgb(), 255), false);
    }

    // 6. Footer Prompts + Tabular Counter
    let fy = my + modal_h - pad - footer_h + dp(4.0);
    let mut fx = x_in;
    for p in &scene.prompts {
        let kw = draw.atlas.measure_text(FontFace::Mono, 12.5 * s, &p.keys, false) + dp(12.0);
        let aw = draw.atlas.measure_text(FontFace::Sans, 13.0 * s, &p.action, false) + dp(10.0);
        if fx + kw + aw > x_right - dp(84.0) {
            break;
        }
        draw.pill(fx, fy, kw, dp(23.0), dp(4.0), pack_rgba([255, 255, 255], 12), pack_rgba([255, 255, 255], 28), 1.0);
        draw.text(FontFace::Mono, 12.5 * s, fx + dp(6.0), fy + dp(4.5), &p.keys, col_main, false);
        draw.text(FontFace::Sans, 13.0 * s, fx + kw + dp(6.0), fy + dp(4.5), &p.action, col_stone, false);
        fx += kw + aw + dp(10.0);
    }
    draw.text_right(FontFace::Mono, 13.5 * s, x_right, fy + dp(4.0), &scene.counter_text, col_stone, true);

    // Choice picker sub-modal or reset confirmation dialog
    if !scene.choices.is_empty() {
        draw_choice_popover(
            mx,
            my,
            modal_w,
            modal_h,
            scene.picker_title.as_deref().unwrap_or(&scene.help_title),
            scene.effect_pill.as_ref(),
            &scene.choices,
            s,
            vwf,
            vhf,
            draw,
            &mut hits,
        );
    }
    if let Some((title, body, yes, no)) = &scene.ask_reset {
        draw_reset_modal(mx, my, modal_w, modal_h, title, body, yes, no, s, vwf, vhf, draw, &mut hits);
    }

    (use_blur.then_some([mx, my, mx + modal_w, my + modal_h]), hits)
}

#[allow(clippy::too_many_arguments)]
fn draw_controls_categories(
    cats: &[MenuCategoryItem],
    focused: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    vwf: f32,
    vhf: f32,
    draw: &mut UiDraw<'_>,
    hits: &mut MenuHitLayout,
) {
    let dp = |v: f32| (v * s).round();
    let row_h = dp(30.0);
    let mut cy = y;
    for (idx, cat) in cats.iter().enumerate() {
        if cy + row_h > y + h {
            break;
        }
        if cat.selected {
            let fill = if focused { pack_rgba(PALETTE_TERRACOTTA, 30) } else { pack_rgba([255, 255, 255], 16) };
            draw.rect(x, cy, w, row_h - dp(2.0), dp(6.0), fill);
            if focused {
                draw.rect(x, cy + dp(3.0), dp(3.5), row_h - dp(8.0), 1.5, pack_rgba(PALETTE_TERRACOTTA, 255));
            }
        }
        let col = if cat.selected { pack_rgba(PALETTE_ALABASTER, 255) } else { pack_rgba(PALETTE_STONE, 255) };
        draw.text_truncated(FontFace::Sans, 13.5 * s, x + dp(12.0), cy + dp(6.5), w - dp(28.0), &cat.label, col, false);
        if cat.conflict {
            let ds = dp(6.0);
            draw.rect(x + w - dp(14.0), cy + (row_h - ds) * 0.5, ds, ds, ds * 0.5, pack_rgba(PALETTE_VERMILION, 255));
        }
        hits.rects.push(UiHitRect {
            rect: [x / vwf, cy / vhf, (x + w) / vwf, (cy + row_h) / vhf],
            kind: UiHitKind::Category(idx),
        });
        cy += row_h;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_option_rows(
    scene: &MenuScene,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    vwf: f32,
    vhf: f32,
    draw: &mut UiDraw<'_>,
    hits: &mut MenuHitLayout,
) {
    let dp = |v: f32| (v * s).round();
    let row_h = dp(42.0);
    let sec_h = dp(30.0);
    let f_lbl = 16.0 * s;
    let f_sec = 12.5 * s;
    let f_val = 15.5 * s;
    let col_hdr = pack_rgba([162, 166, 173], 255);
    let col_light = pack_rgba([220, 224, 229], 255);
    let col_dim = pack_rgba([122, 126, 133], 255);
    let col_label_split = x + (w * 0.56).round();

    let mut cy = y;
    for (idx, row) in scene.rows.iter().enumerate() {
        let item_idx = scene.row_item_indices.get(idx).copied().flatten();
        match row {
            MenuRowKind::Section { title, folded } => {
                if cy + dp(12.0) >= y + h {
                    break;
                }
                let prefix = match folded {
                    Some(true) => "▸ ",
                    Some(false) => "▾ ",
                    None => "",
                };
                let full = if prefix.is_empty() { title.clone() } else { format!("{prefix}{title}") };
                draw.text(FontFace::SansSemiBold, f_sec, x + dp(12.0), cy + dp(8.0), &full, col_hdr, false);
                if let Some(ii) = item_idx {
                    let hy1 = (cy + sec_h).min(y + h);
                    hits.rects.push(UiHitRect {
                        rect: [x / vwf, cy / vhf, (x + w) / vwf, hy1 / vhf],
                        kind: UiHitKind::Row(ii),
                    });
                }
                cy += sec_h;
            }
            MenuRowKind::Option { label, control, dim, selected, hovered, pending } => {
                if cy + dp(14.0) >= y + h {
                    break;
                }
                let active_list = *selected && !scene.search_focused && !scene.categories_focused;
                let fill_h = row_h - dp(3.0);
                if active_list {
                    draw.rect(x, cy, w, fill_h, dp(7.0), pack_rgba(PALETTE_TERRACOTTA, 30));
                    draw.rect(x, cy + dp(5.0), dp(3.5), fill_h - dp(10.0), 1.5, pack_rgba(PALETTE_TERRACOTTA, 255));
                } else if *selected || *hovered {
                    draw.rect(x, cy, w, fill_h, dp(7.0), pack_rgba([255, 255, 255], 13));
                }

                // Clean 2-column layout: NO right-side timing pill; 44% right column is the value control
                let x_ctrl_right = x + w - dp(12.0);
                let y_mid = cy + fill_h * 0.5;
                let y_text = cy + dp(10.5);
                let ctrl_left;
                match control {
                    MenuControl::Switch(on) => {
                        let tw = dp(38.0);
                        let th = dp(20.0);
                        let tx = x_ctrl_right - tw;
                        let ty = (y_mid - th * 0.5).round();
                        let track_col = if *on { pack_rgba(PALETTE_TERRACOTTA, 235) } else { pack_rgba([255, 255, 255], 40) };
                        draw.rect(tx, ty, tw, th, th * 0.5, track_col);
                        let knob = dp(15.0);
                        let kx = if *on { tx + tw - knob - dp(2.5) } else { tx + dp(2.5) };
                        draw.rect(kx, ty + dp(2.5), knob, knob, knob * 0.5, pack_rgba(PALETTE_ALABASTER, 255));
                        let state_lbl = if *on { "on" } else { "off" };
                        let lw = draw.text_right(FontFace::Sans, f_val, tx - dp(10.0), y_text, state_lbl, pack_rgba(PALETTE_STONE, 255), false);
                        ctrl_left = tx - dp(10.0) - lw;
                    }
                    MenuControl::Stepper { value } => {
                        let arrow_w = dp(22.0);
                        let rx = x_ctrl_right - arrow_w;
                        draw.text(FontFace::Mono, f_val, rx + dp(6.0), y_text, ">", pack_rgba(PALETTE_STONE, 255), false);
                        let max_val_w = (x_ctrl_right - col_label_split - arrow_w * 2.0 - dp(12.0)).max(dp(60.0));
                        let fitted = fit_right_text(draw, FontFace::Mono, f_val, value, max_val_w);
                        let vw = draw.text_right(FontFace::Mono, f_val, rx - dp(4.0), y_text, &fitted, pack_rgba(PALETTE_ALABASTER, 255), true);
                        let lx = rx - dp(8.0) - vw - arrow_w;
                        draw.text(FontFace::Mono, f_val, lx + dp(6.0), y_text, "<", pack_rgba(PALETTE_STONE, 255), false);
                        ctrl_left = lx;
                        if let Some(ii) = item_idx {
                            let hy1 = (cy + row_h).min(y + h);
                            hits.rects.push(UiHitRect { rect: [lx / vwf, cy / vhf, (lx + arrow_w) / vwf, hy1 / vhf], kind: UiHitKind::StepLeft(ii) });
                            hits.rects.push(UiHitRect { rect: [rx / vwf, cy / vhf, (rx + arrow_w) / vwf, hy1 / vhf], kind: UiHitKind::StepRight(ii) });
                        }
                    }
                    MenuControl::Action { value } => {
                        let vw = (draw.atlas.measure_text(FontFace::SansSemiBold, f_val, value, false) + dp(20.0)).min(x_ctrl_right - col_label_split);
                        let bx = x_ctrl_right - vw;
                        draw.pill(bx, cy + dp(6.0), vw, dp(27.0), dp(6.0), pack_rgba([255, 255, 255], 16), pack_rgba([255, 255, 255], 40), 1.0);
                        draw.text_truncated(FontFace::SansSemiBold, f_val, bx + dp(10.0), y_text, vw - dp(20.0), value, pack_rgba(PALETTE_ALABASTER, 255), false);
                        ctrl_left = bx;
                    }
                    MenuControl::Keybind { value, listening, conflict } => {
                        let vw = (draw.atlas.measure_text(FontFace::Mono, f_val, value, false) + dp(20.0)).min(x_ctrl_right - col_label_split);
                        let bx = x_ctrl_right - vw;
                        let bord = if *listening {
                            pack_rgba(PALETTE_TERRACOTTA, 255)
                        } else if *conflict {
                            pack_rgba(PALETTE_VERMILION, 210)
                        } else {
                            pack_rgba([255, 255, 255], 36)
                        };
                        let fill = if *listening { pack_rgba(PALETTE_TERRACOTTA, 30) } else { pack_rgba([255, 255, 255], 12) };
                        draw.pill(bx, cy + dp(6.0), vw, dp(27.0), dp(6.0), fill, bord, 1.0);
                        draw.text_truncated(FontFace::Mono, f_val, bx + dp(10.0), y_text, vw - dp(20.0), value, pack_rgba(PALETTE_ALABASTER, 255), false);
                        ctrl_left = bx;
                    }
                }

                let lbl_col = if *dim {
                    col_dim
                } else if active_list {
                    pack_rgba(PALETTE_ALABASTER, 255)
                } else {
                    col_light
                };
                if *pending {
                    let ds = dp(6.0);
                    draw.rect(x + dp(10.0), y_mid - ds * 0.5, ds, ds, ds * 0.5, pack_rgba(PALETTE_BRASS, 255));
                }
                let lx = x + dp(if *pending { 21.0 } else { 14.0 });
                let max_lbl_w = (ctrl_left - lx - dp(16.0)).max(dp(48.0));
                draw.text_truncated(
                    if active_list { FontFace::SansSemiBold } else { FontFace::Sans },
                    f_lbl,
                    lx,
                    cy + dp(10.0),
                    max_lbl_w,
                    label,
                    lbl_col,
                    false,
                );

                if let Some(ii) = item_idx {
                    let hy1 = (cy + row_h).min(y + h);
                    hits.rects.push(UiHitRect { rect: [ctrl_left / vwf, cy / vhf, x_ctrl_right / vwf, hy1 / vhf], kind: UiHitKind::Value(ii) });
                    hits.rects.push(UiHitRect { rect: [x / vwf, cy / vhf, (x + w) / vwf, hy1 / vhf], kind: UiHitKind::Row(ii) });
                }
                cy += row_h;
            }
        }
    }
}

fn fit_right_text(draw: &mut UiDraw<'_>, face: FontFace, px: f32, text: &str, max_w: f32) -> String {
    if draw.atlas.measure_text(face, px, text, true) <= max_w {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        out.push(ch);
        if draw.atlas.measure_text(face, px, &out, true) + draw.atlas.measure_text(face, px, "…", true) > max_w {
            out.pop();
            out.push('…');
            break;
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_wrapped_text(
    draw: &mut UiDraw<'_>,
    face: FontFace,
    px: f32,
    x: f32,
    mut y: f32,
    max_w: f32,
    line_h: f32,
    max_lines: usize,
    text: &str,
    color: u32,
) -> f32 {
    let mut drawn = 0usize;
    let start_y = y;
    let mut line = String::new();
    for word in text.split_whitespace() {
        let sep = if line.is_empty() { "" } else { " " };
        let cand_len = line.len();
        line.push_str(sep);
        line.push_str(word);
        if draw.atlas.measure_text(face, px, &line, false) > max_w && cand_len > 0 {
            line.truncate(cand_len);
            if drawn + 1 >= max_lines {
                draw.text_truncated(face, px, x, y, max_w, &line, color, false);
                y += line_h;
                return y - start_y;
            }
            draw.text(face, px, x, y, &line, color, false);
            y += line_h;
            drawn += 1;
            line.clear();
            line.push_str(word);
        }
    }
    if !line.is_empty() && drawn < max_lines {
        draw.text_truncated(face, px, x, y, max_w, &line, color, false);
        y += line_h;
    }
    y - start_y
}

#[allow(clippy::too_many_arguments)]
fn draw_choice_popover(
    mx: f32,
    my: f32,
    mw: f32,
    mh: f32,
    title: &str,
    effect_pill: Option<&(String, MenuTiming)>,
    choices: &[MenuChoiceItem],
    s: f32,
    vwf: f32,
    vhf: f32,
    draw: &mut UiDraw<'_>,
    hits: &mut MenuHitLayout,
) {
    let dp = |v: f32| (v * s).round();
    draw.rect(mx, my, mw, mh, dp(12.0), pack_rgba([5, 7, 10], 130));

    let pw = dp(400.0).min(mw - dp(40.0));
    let row_h = dp(38.0);
    let pad = dp(12.0);
    let hdr_h = dp(42.0);
    let max_vis = 8usize.min(choices.len()).max(1);
    let selected_idx = choices.iter().position(|c| c.selected).or_else(|| choices.iter().position(|c| c.current)).unwrap_or(0);
    let start = if choices.len() <= max_vis {
        0
    } else {
        selected_idx.saturating_sub(max_vis / 2).min(choices.len() - max_vis)
    };
    let end = (start + max_vis).min(choices.len());

    let ph = hdr_h + pad + (end - start) as f32 * row_h + pad;
    let px = (mx + (mw - pw) * 0.5).round();
    let py = (my + (mh - ph) * 0.5).round();

    draw.pill(px, py, pw, ph, dp(10.0), pack_rgba(super::scene::PALETTE_OBSIDIAN, 248), pack_rgba(PALETTE_TERRACOTTA, 120), 1.0);

    // Picker Header with 1-word timing pill on the right
    let pill_w = if let Some((lbl, t)) = effect_pill {
        let rgb = timing_rgb(*t);
        let pf = 11.5 * s;
        let b_pad = dp(8.0);
        let bw = draw.atlas.measure_text(FontFace::SansSemiBold, pf, lbl, false) + b_pad * 2.0;
        let bx = px + pw - pad - bw;
        let by = py + dp(10.0);
        draw.pill(bx, by, bw, dp(21.0), dp(4.0), pack_rgba(rgb, 34), pack_rgba(rgb, 155), 1.0);
        draw.text(FontFace::SansSemiBold, pf, bx + b_pad, by + dp(3.5), lbl, pack_rgba(rgb, 255), false);
        bw + dp(10.0)
    } else {
        0.0
    };
    draw.text_truncated(FontFace::SansSemiBold, 15.0 * s, px + pad, py + dp(12.0), pw - pad * 2.0 - pill_w, title, pack_rgba(PALETTE_ALABASTER, 255), false);
    draw.rect(px + pad, py + hdr_h, pw - pad * 2.0, 1.0, 0.0, pack_rgba([255, 255, 255], 20));

    let mut cy = py + hdr_h + dp(8.0);
    for (idx, ch) in choices.iter().enumerate().skip(start).take(end - start) {
        if ch.selected {
            draw.rect(px + pad * 0.5, cy, pw - pad, row_h - dp(3.0), dp(6.0), pack_rgba(PALETTE_TERRACOTTA, 38));
            draw.rect(px + pad * 0.5, cy + dp(4.0), dp(3.5), row_h - dp(11.0), 1.5, pack_rgba(PALETTE_TERRACOTTA, 255));
        }
        if ch.current {
            let dsz = dp(6.0);
            draw.rect(px + pad + dp(2.0), cy + (row_h - dp(3.0) - dsz) * 0.5, dsz, dsz, dsz * 0.5, pack_rgba(PALETTE_SAGE, 255));
        }
        let col = if ch.selected { pack_rgba(PALETTE_ALABASTER, 255) } else { pack_rgba([210, 214, 220], 255) };
        let tx = px + pad + dp(16.0);
        draw.text_truncated(if ch.selected { FontFace::SansSemiBold } else { FontFace::Sans }, 15.0 * s, tx, cy + dp(9.0), pw - pad * 2.0 - dp(18.0), &ch.label, col, false);
        hits.rects.push(UiHitRect {
            rect: [px / vwf, cy / vhf, (px + pw) / vwf, (cy + row_h) / vhf],
            kind: UiHitKind::Choice(idx),
        });
        cy += row_h;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_reset_modal(
    mx: f32,
    my: f32,
    mw: f32,
    mh: f32,
    title: &str,
    body: &str,
    yes: &str,
    no: &str,
    s: f32,
    vwf: f32,
    vhf: f32,
    draw: &mut UiDraw<'_>,
    hits: &mut MenuHitLayout,
) {
    let dp = |v: f32| (v * s).round();
    draw.rect(mx, my, mw, mh, dp(12.0), pack_rgba([5, 7, 10], 145));
    let bw = dp(420.0);
    let bh = dp(176.0);
    let bx = (mx + (mw - bw) * 0.5).round();
    let by = (my + (mh - bh) * 0.5).round();
    draw.pill(bx, by, bw, bh, dp(10.0), pack_rgba(super::scene::PALETTE_OBSIDIAN, 246), pack_rgba(PALETTE_TERRACOTTA, 120), 1.0);
    draw.text_truncated(FontFace::SansSemiBold, 16.0 * s, bx + dp(20.0), by + dp(18.0), bw - dp(40.0), title, pack_rgba(PALETTE_ALABASTER, 255), false);
    draw_wrapped_text(draw, FontFace::Sans, 14.0 * s, bx + dp(20.0), by + dp(48.0), bw - dp(40.0), dp(19.5), 3, body, pack_rgba([220, 224, 229], 255));

    let btn_y = by + bh - dp(48.0);
    let btn_h = dp(32.0);
    let btn_w = dp(108.0);
    let yx = bx + bw - dp(20.0) - btn_w * 2.0 - dp(12.0);
    let nx = bx + bw - dp(20.0) - btn_w;
    draw.pill(yx, btn_y, btn_w, btn_h, dp(6.0), pack_rgba(PALETTE_TERRACOTTA, 44), pack_rgba(PALETTE_TERRACOTTA, 180), 1.0);
    draw.text(FontFace::SansSemiBold, 14.0 * s, yx + dp(20.0), btn_y + dp(7.5), yes, pack_rgba(PALETTE_ALABASTER, 255), false);
    draw.pill(nx, btn_y, btn_w, btn_h, dp(6.0), pack_rgba([255, 255, 255], 14), pack_rgba([255, 255, 255], 36), 1.0);
    draw.text(FontFace::Sans, 14.0 * s, nx + dp(20.0), btn_y + dp(7.5), no, pack_rgba(PALETTE_STONE, 255), false);

    hits.rects.push(UiHitRect { rect: [yx / vwf, btn_y / vhf, (yx + btn_w) / vwf, (btn_y + btn_h) / vhf], kind: UiHitKind::ResetYes });
    hits.rects.push(UiHitRect { rect: [nx / vwf, btn_y / vhf, (nx + btn_w) / vwf, (btn_y + btn_h) / vhf], kind: UiHitKind::ResetNo });
}
