
// The depth range is volatile: keep and mean do not read depth and pass the
// image UAV handle in that table slot instead.
#define RS "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, flags=DESCRIPTORS_VOLATILE)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2)"
// Stencil-aware place/gather root signature (`t1`: scene stencil SRV).
#define RS_STENCIL "RootConstants(num32BitConstants=20, b0), DescriptorTable(SRV(t0, flags=DESCRIPTORS_VOLATILE)), DescriptorTable(SRV(t1, flags=DESCRIPTORS_VOLATILE)), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2)"
#define CX 64
#define CY 36
#define CELLS (CX * CY)
#define PX 160
#define PY 90
cbuffer Set : register(b0) {
    float level; float constant; float strength; float radius;
    float near; float tan_y; uint width; uint height;
    float follow; float most; float air; float once;
    float jump; float fresh; float dt; float fill;
    float filter; uint chroma_scrub; float least; float cell_rise;
};
#ifndef BOUND
Texture2D<float> depth : register(t0);
#endif
// Cells: the light they send out (then, at CELLS, the slow mean), from
// CELLS + 1 on where they are (sign of `.w` encodes interior stencil when
// `place_stencil` runs), from SHARES on the share of the title's own light at
// each of the 25 places of a cell the keep reads (x; y: written), followed by
// `INT_MEAN_IDX` (`float4(slow_int, int_scale)`) and `INT_META_IDX`
// (`float4(has_int, int_frac, gscale, stencil_ready)`).
#define SHARES (2 * CELLS + 1)
#define INT_MEAN_IDX (SHARES + 25 * CELLS)
#define INT_META_IDX (SHARES + 25 * CELLS + 1)
// Each cell's light as last sent (`.w` > 0: kept), for `cell_rise`.
#define RISE_IDX (SHARES + 25 * CELLS + 2)
// `float4(sky share, open share, interior share, 0)` of the picture's cells
// (`mean`): what the RT-off sky gathers' indoor weight is told.
#define OPEN_IDX (SHARES + 25 * CELLS + 2 + CELLS)
RWStructuredBuffer<float4> cells : register(u1);
// Three a point: red, green and blue, each a mean and a direction.
RWStructuredBuffer<float4> points : register(u2);
static const float3 LUMA = float3(0.2126, 0.7152, 0.0722);
// cos/sin(2.399963) for golden-angle spiral stepping without per-tap trig.
static const float CA = -0.7373688780783201;
static const float SA = 0.6754902942615237;

bool ok1(float x) {
    return !isnan(x) && !isinf(x);
}

bool ok3(float3 v) {
    return !any(isnan(v)) && !any(isinf(v));
}

// Effective brightness matching `LUMA` on neutral/warm hues while avoiding
// under-counting saturated blue/violet sky misses.
float energy(float3 c) {
    return max(dot(c, LUMA), 0.65 * max(c.r, max(c.g, c.b)));
}

bool is_sky_tinted(float3 c) {
    return c.b > 1.15 * max(c.r, c.g) && dot(c, LUMA) > 1e-5;
}

// Almost only red: no light the title makes outdoors at night is that bare
// (sodium and tungsten keep their green). Relative only, as night probes are
// dim and the exposure lifts them.
bool is_bare_red(float3 c) {
    return c.r > 4.0 * max(c.g, c.b) && c.r > 1e-4;
}
// In reflections (glass), wherever the red scrub is on.
bool is_red_garbage(float3 c) {
    return (chroma_scrub & 2u) != 0 && is_bare_red(c);
}
// In bounce light, only while the picture counts as outdoors (bit 2): indoors
// the lamps' warm bounce stays.
bool is_red_bounce_garbage(float3 c) {
    return (chroma_scrub & 4u) != 0 && is_bare_red(c);
}

// Drops magenta, neon-green, electric blue/violet, and cyan probe-memory
// spikes controlled by `filter` and `chroma_scrub`.
float3 scrub_probe_chroma(float3 c) {
    if (filter > 0.5 && c.g < 0.5 * min(c.r, c.b) && max(c.r, c.b) > 0.02) c = 0.0;
    if (filter > 0.5 && c.g > 2.5 * max(c.r, c.b) && c.g > 0.02) c = 0.0;
    if (filter > 1.5 && c.b > 2.5 * c.g && c.b > c.r && c.b > 0.02) c = 0.0;
    if (filter > 0.5 && (chroma_scrub & 1u) != 0 && c.r < 0.35 * min(c.g, c.b) && max(c.g, c.b) > 0.02) c = 0.0;
    if (is_red_bounce_garbage(c)) c = 0.0;
    return c;
}

// Clamps extreme chromatic spikes on an indirect estimate `found` without
// darkening neutral or warm bounce.
float3 scrub_found_estimate(float3 c) {
    c = ok3(c) ? max(c, 0.0) : float3(0.0, 0.0, 0.0);
    if (filter > 0.5 && c.g < 0.5 * min(c.r, c.b) && max(c.r, c.b) > 0.02) {
        float cap_rb = max(c.g * 2.0, 0.02);
        c.r = min(c.r, cap_rb);
        c.b = min(c.b, cap_rb);
    }
    if (filter > 0.5 && c.g > 2.5 * max(c.r, c.b) && c.g > 0.02) {
        c.g = min(c.g, max(max(c.r, c.b) * 2.5, 0.02));
    }
    if (filter > 1.5 && c.b > 2.5 * c.g && c.b > c.r && c.b > 0.02) {
        c.b = min(c.b, max(max(c.r, c.g) * 2.5, 0.02));
    }
    if (filter > 0.5 && (chroma_scrub & 1u) != 0 && c.r < 0.35 * min(c.g, c.b) && max(c.g, c.b) > 0.02) {
        float cap_gb = max(c.r / 0.35, 0.02);
        c.g = min(c.g, cap_gb);
        c.b = min(c.b, cap_gb);
    }
    if (c.b > 2.5 * max(c.r, c.g) && c.b > 0.25) {
        c.b = max(max(c.r, c.g) * 2.5, 0.25);
    }
    if (is_red_bounce_garbage(c)) {
        c.r = max(c.g, c.b) * 4.0;
    }
    return c;
}

// Warm/neutral interior room bounce floor from the interior-only temporal mean
// (falling back to global slow mean when no interior cells are present).
float3 room_bounce_base() {
    float4 im = cells[INT_MEAN_IDX];
    float3 slow_int = ok3(im.rgb) ? max(im.rgb, 0.0) : float3(0, 0, 0);
    float3 slow_glob = max(cells[CELLS].rgb, 0.0);
    float3 base = dot(slow_int, LUMA) > 1e-6 ? slow_int : slow_glob;
    float bl = dot(base, LUMA);
    if (base.b > 1.12 * max(base.r, base.g) && bl > 1e-5) {
        float3 neutral = float3(1.02, 0.99, 0.94) * bl;
        base = lerp(base, neutral, 0.65);
    }
    return max(base, float3(0.018, 0.017, 0.015));
}

#ifndef BOUND
// The point seen at a texel, in metres from the eye (x right, y up, z away).
float3 seen_fast(int2 p, int2 max_p, float2 inv_size, float tan_x) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), max_p), 0));
    float z = min(near / max(d, 1e-7), 1000.0);
    float2 ndc = (float2(p) + 0.5) * inv_size * 2.0 - 1.0;
    return float3(ndc.x * tan_x * z, -ndc.y * tan_y * z, z);
}

float seen_z(int2 p, int2 max_p) {
    float d = depth.Load(int3(clamp(p, int2(0, 0), max_p), 0));
    return min(near / max(d, 1e-7), 1000.0);
}
#endif

#ifdef KEEP
RWTexture2D<float3> radiance : register(u0);
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void keep(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    radiance.GetDimensions(w, h);
    float3 sum = 0;
    for (uint y = 0; y < 5; y++) for (uint x = 0; x < 5; x++) {
        uint2 p = uint2((float2(at.xy) + (float2(x, y) + 0.5) / 5.0) * float2(w, h) / float2(CX, CY));
        float3 c = max(radiance[p], 0.0);
        c = any(isnan(c)) || any(isinf(c)) ? 0.0 : c;
        // Scrub raw untraced probe spikes and sanity-clamp residual blue/violet
        // excess before capping by `energy(c)` so saturated blue cannot poison cells.
        c = scrub_probe_chroma(c);
        if (c.b > 2.5 * max(c.r, c.g) && c.b > 0.25) {
            c.b = max(max(c.r, c.g) * 2.5, 0.25);
        }
        // Lamps and glints count, but not for everything.
        c /= max(1.0, energy(c) / 20.0);
        // Not the stand-in's own light, reflected (`once`).
        float4 share = cells[SHARES + (at.y * CX + at.x) * 25 + y * 5 + x];
        sum += once > 0.0 && share.y > 0.0 ? c * saturate(share.x) : c;
    }
    float3 sent = sum / 25.0;
    // (`cell_rise` > 0: a cell's light goes up no faster than e-fold in
    // that many seconds; down at once. The frame's light the cells are
    // taken from has the stand-in's own light in it, a frame late: after
    // a turn, a newly seen area's light went up, the next frame's with it,
    // and the picture came up bright, then settled.)
    if (cell_rise > 0.0) {
        uint ri = RISE_IDX + at.y * CX + at.x;
        float4 was = cells[ri];
        float b = ok3(was.rgb) ? dot(max(was.rgb, 0.0), LUMA) : 0.0;
        float a = dot(sent, LUMA);
        if (was.w > 0.0 && a > 0.0) {
            float step_dt = clamp(dt > 0.0 ? dt : 0.016, 0.001, 0.1);
            float most_now = max(b, 2e-4) * exp(step_dt / cell_rise);
            sent *= min(1.0, most_now / a);
        }
        cells[ri] = float4(sent, 1.0);
    }
    cells[at.y * CX + at.x] = float4(sent, 1.0);
}
groupshared float4 mean_sum[64];
groupshared float4 mean_isum[64];
groupshared uint mean_icnt[64];
groupshared uint2 mean_open[64];
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void mean(uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.x;
    float3 s = 0.0;
    float wsum = 0.0;
    float3 isum = 0.0;
    float iwsum = 0.0;
    uint icnt = 0u;
    uint2 open = 0u;
    for (uint i = tid; i < CELLS; i += 64) {
        float3 c = cells[i].rgb;
        float4 prev_p = cells[CELLS + 1 + i];
        bool is_sky = prev_p.z > 900.0;
        bool is_int = prev_p.w < 0.0 && !is_sky;
        // Down-weight distant sky cells so a bright window never tints the room mean.
        float w = is_sky ? 0.05 : 1.0;
        s += c * w;
        wsum += w;
        if (is_int) {
            isum += c;
            iwsum += 1.0;
            icnt += 1u;
        }
        open += uint2(is_sky ? 1u : 0u, !is_sky && !is_int ? 1u : 0u);
    }
    mean_sum[tid] = float4(s, wsum);
    mean_isum[tid] = float4(isum, iwsum);
    mean_icnt[tid] = icnt;
    mean_open[tid] = open;
    GroupMemoryBarrierWithGroupSync();
    for (uint stride = 32; stride > 0; stride >>= 1) {
        if (tid < stride) {
            mean_sum[tid] += mean_sum[tid + stride];
            mean_isum[tid] += mean_isum[tid + stride];
            mean_icnt[tid] += mean_icnt[tid + stride];
            mean_open[tid] += mean_open[tid + stride];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (tid == 0) {
        float4 was = cells[CELLS];
        float3 now = mean_sum[0].rgb / max(mean_sum[0].a, 1.0);
        uint int_cnt = mean_icnt[0];
        bool in_room = int_cnt >= (CELLS / 8u);
        // (`jump` > 0: a change of more than that factor either way is
        // followed at once, as a new room is.)
        float a = max(dot(now, LUMA), 1e-5), b = max(dot(was.rgb, LUMA), 1e-5);
        float eff_jump = in_room && jump > 0.0 ? max(jump, 12.0) : jump;
        bool jumped = eff_jump > 0.0 && max(a / b, b / a) > eff_jump;
        // Its fourth part: seconds since the light around last jumped (from
        // 0.001; 0: nothing kept yet).
        float age = was.a > 0.0 && !jumped ? was.a + dt : 0.001;
        float3 slow = was.a > 0.0 ? lerp(was.rgb, now, jumped ? 1.0 : follow) : now;
        cells[CELLS] = float4(slow, age);
        float gscale = min(1.0, max(dot(slow, LUMA), 1e-9) / a);
        if (in_room) gscale = max(gscale, 0.35);

        // Separate interior-only temporal mean so rotating toward or away
        // from bright exterior windows does not collapse indoor bounce.
        float4 prev_im = cells[INT_MEAN_IDX];
        float3 prev_rgb = ok3(prev_im.rgb) ? max(prev_im.rgb, 0.0) : float3(0, 0, 0);
        float prev_il = dot(prev_rgb, LUMA);
        float step_dt = clamp(dt > 0.0 ? dt : 0.016, 0.001, 0.1);
        float3 slow_int = prev_rgb;
        float int_scale = 1.0;
        if (int_cnt >= 64u) {
            float3 now_int = mean_isum[0].rgb / max(mean_isum[0].a, 1.0);
            float ai = max(dot(now_int, LUMA), 1e-5);
            float bi = max(prev_il, 1e-5);
            bool init_int = prev_il <= 1e-6;
            bool cut_int = !init_int && max(ai / bi, bi / ai) > 16.0;
            float tau = ai > bi ? 0.45 : 2.0;
            float alpha_i = (init_int || cut_int) ? 1.0 : saturate(1.0 - exp(-step_dt / tau));
            slow_int = lerp(prev_rgb, now_int, alpha_i);
            int_scale = clamp(max(dot(slow_int, LUMA), 1e-5) / ai, 0.55, 1.45);
        } else {
            float3 seed = min(now, 0.35);
            float alpha_o = prev_il <= 1e-6 ? 1.0 : saturate(1.0 - exp(-step_dt / 1.5));
            slow_int = lerp(prev_rgb, seed, alpha_o);
            int_scale = 1.0;
        }
        cells[INT_MEAN_IDX] = float4(slow_int, int_scale);
        cells[OPEN_IDX] = float4(float2(mean_open[0]) / float(CELLS), float(int_cnt) / float(CELLS), 0.0);
        float stencil_ready = cells[INT_META_IDX].w;
        cells[INT_META_IDX] = float4(
            int_cnt >= 64u ? 1.0 : 0.0,
            float(int_cnt) / float(CELLS),
            gscale,
            stencil_ready
        );
    }
}
#endif

#ifdef PLACE
[RootSignature(RS)]
[numthreads(8, 4, 1)]
void place(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    float3 p = seen_fast(int2((float2(at.xy) + 0.5) * size / float2(CX, CY)), max_p, inv_size, tan_x);
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, p.z * p.z);
    if (at.x == 0u && at.y == 0u) {
        cells[INT_META_IDX].w = 0.0;
    }
}
#endif

#ifdef PLACE_STENCIL
// Stencil-aware `place` (64x36): encodes interior stencil bit (`& 8u`) into
// the sign of `cells[CELLS + 1 + i].w` (`-(z^2)` for interior, `+(z^2)` for
// exterior/sky) so `mean`, `gather_stencil`, `bound_alpha`, and `clear_air`
// separate interior rooms from bright exterior/sky regions.
Texture2D<uint2> stencil_tex : register(t1);
[RootSignature(RS_STENCIL)]
[numthreads(8, 4, 1)]
void place_stencil(uint3 at : SV_DispatchThreadID) {
    if (at.x >= CX || at.y >= CY) return;
    float2 size = float2(width, height);
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    float2 cell = size / float2(CX, CY);
    int2 center = clamp(int2((float2(at.xy) + 0.5) * cell), int2(0, 0), max_p);
    float3 p = seen_fast(center, max_p, inv_size, tan_x);
    bool is_int = false;
    if (p.z < 900.0) {
        uint hits = 0u;
        for (uint k = 0u; k < 4u; k++) {
            int2 q = clamp(int2((float2(at.xy) + float2(k & 1u, k >> 1u) * 0.5 + 0.25) * cell), int2(0, 0), max_p);
            if ((stencil_tex.Load(int3(q, 0)).g & 8u) != 0u) hits += 1u;
        }
        is_int = hits >= 2u;
    }
    float zz = p.z * p.z;
    cells[CELLS + 1 + at.y * CX + at.x] = float4(p, is_int ? -zz : zz);
    if (at.x == 0u && at.y == 0u) {
        cells[INT_META_IDX].w = 1.0;
    }
}
#endif

#ifdef GATHER
groupshared float4 tile_pos[64];
groupshared float3 tile_lit[64];
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void gather(uint3 at : SV_DispatchThreadID, uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.y * 8 + gtid.x;
    bool active = at.x < PX && at.y < PY;
    uint2 safe_at = min(at.xy, uint2(PX - 1, PY - 1));
    float2 size = float2(width, height);
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    float3 p = seen_fast(int2((float2(safe_at) + 0.5) * size / float2(PX, PY)), max_p, inv_size, tan_x);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float r2q = 0.25 * r2;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    for (uint base = 0; base < CELLS; base += 64) {
        tile_pos[tid] = cells[CELLS + 1 + base + tid];
        tile_lit[tid] = cells[base + tid].rgb;
        GroupMemoryBarrierWithGroupSync();
        [unroll(8)] for (uint j = 0; j < 64; j++) {
            float4 c = tile_pos[j];
            float3 L = tile_lit[j];
            float3 d = c.xyz - p;
            float dd = dot(d, d);
            float inv_dr = rcp(dd + r2);
            bool is_sky = c.z > 900.0;
            float w_raw = abs(c.w) * inv_dr;
            float w = is_sky ? (w_raw * 0.04) : w_raw;
            float3 dir = d * rsqrt(dd + r2q);
            whole += w;
            toward += w * dir;
            light += w * L;
            red += w * L.r * dir;
            green += w * L.g * dir;
            blue += w * L.b * dir;
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (active) {
        whole = max(whole, 1e-6);
        light /= whole;
        toward /= whole;
        uint at0 = (safe_at.y * PX + safe_at.x) * 3;
        points[at0] = float4(red / whole - light.r * toward, light.r);
        points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
        points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
    }
}
#endif

#ifdef GATHER_STENCIL
// Stencil-aware 160x90 directional SH gather: keeps interior probes anchored
// to interior surfaces and bounded warm window portals so exterior surfaces
// seen through openings do not cause indoor brightness swings.
Texture2D<uint2> stencil_tex : register(t1);
groupshared float4 gs_pos[64];
groupshared float3 gs_lit[64];
groupshared float gs_gscale;
groupshared float gs_gint_scale;
groupshared float3 gs_gint_base;
groupshared float gs_gint_base_l;
[RootSignature(RS_STENCIL)]
[numthreads(8, 8, 1)]
void gather_stencil(uint3 at : SV_DispatchThreadID, uint3 gtid : SV_GroupThreadID) {
    uint tid = gtid.y * 8 + gtid.x;
    if (tid == 0u) {
        float sc = cells[INT_META_IDX].z;
        gs_gscale = (ok1(sc) && sc > 0.0 && sc <= 1.0) ? sc : 1.0;
        float isc = cells[INT_MEAN_IDX].w;
        gs_gint_scale = (ok1(isc) && isc >= 0.4 && isc <= 2.0) ? isc : 1.0;
        gs_gint_base = room_bounce_base();
        gs_gint_base_l = max(dot(gs_gint_base, LUMA), 0.02);
    }
    bool active = at.x < PX && at.y < PY;
    uint2 safe_at = min(at.xy, uint2(PX - 1, PY - 1));
    float2 size = float2(width, height);
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    int2 center = clamp(int2((float2(safe_at) + 0.5) * size / float2(PX, PY)), int2(0, 0), max_p);
    float3 p = seen_fast(center, max_p, inv_size, tan_x);
    bool p_int = active && p.z < 900.0 && ((stencil_tex.Load(int3(center, 0)).g & 8u) != 0u);
    float r2 = 0.25 + 0.0025 * p.z * p.z;
    float r2q = 0.25 * r2;
    float whole = 0;
    float3 toward = 0, light = 0, red = 0, green = 0, blue = 0;
    GroupMemoryBarrierWithGroupSync();
    float ext_cap = max(3.5 * gs_gint_base_l, 0.45);
    for (uint base = 0; base < CELLS; base += 64) {
        gs_pos[tid] = cells[CELLS + 1 + base + tid];
        gs_lit[tid] = cells[base + tid].rgb;
        GroupMemoryBarrierWithGroupSync();
        if (active) {
            [unroll(8)] for (uint j = 0; j < 64; j++) {
                float4 c = gs_pos[j];
                float3 L = gs_lit[j];
                float3 d = c.xyz - p;
                float dd = dot(d, d);
                float inv_dr = rcp(dd + r2);
                bool is_sky = c.z > 900.0;
                bool cell_int = (c.w < 0.0) && !is_sky;
                float cw = abs(c.w);
                float w_raw = cw * inv_dr;
                float w = w_raw;
                if (p_int) {
                    if (is_sky) {
                        w = w_raw * 0.02;
                    } else if (!cell_int) {
                        w = min(cw, 25.0) * inv_dr * 0.12;
                        float ll = energy(L);
                        if (ll > ext_cap) {
                            L *= ext_cap / max(ll, 1e-6);
                        }
                        if (is_sky_tinted(L)) {
                            float l_luma = dot(L, LUMA);
                            L = lerp(L, float3(1.02, 0.99, 0.94) * l_luma, 0.60);
                        }
                    }
                } else if (is_sky) {
                    w = w_raw * 0.04;
                }
                float3 dir = d * rsqrt(dd + r2q);
                whole += w;
                toward += w * dir;
                light += w * L;
                red += w * L.r * dir;
                green += w * L.g * dir;
                blue += w * L.b * dir;
            }
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (active) {
        float scale = p_int ? gs_gint_scale : gs_gscale;
        whole = max(whole, 1e-6);
        toward /= whole;
        whole /= scale;
        light /= whole;
        if (p_int) {
            light = max(light, gs_gint_base * 0.50);
        }
        uint at0 = (safe_at.y * PX + safe_at.x) * 3;
        points[at0] = float4(red / whole - light.r * toward, light.r);
        points[at0 + 1] = float4(green / whole - light.g * toward, light.g);
        points[at0 + 2] = float4(blue / whole - light.b * toward, light.b);
    }
}
#endif

#ifdef AIR
RWTexture3D<float3> scattered : register(u0);
// No more than a multiple of the light around: of the room as the last
// seconds showed it, and of the surface seen in this direction (towards a
// window the air outside may be as bright as the sky is). When interior
// stencil is active, leave exterior/underwater froxels untouched and blend
// smoothly across doorway edges .
[RootSignature(RS)]
[numthreads(8, 8, 2)]
void clear_air(uint3 at : SV_DispatchThreadID) {
    uint w, h, d;
    scattered.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    float3 c = scattered[at];
    if (any(isnan(c)) || any(isinf(c))) {
        scattered[at] = 0.0;
        return;
    }
    c = max(c, 0.0);
    float has = energy(c);
    if (has <= 0.0) return;

    float2 uv = (float2(at.xy) + 0.5) / float2(w, h);
    bool has_st = cells[INT_META_IDX].w > 0.5;
    float int_w = 1.0;
    if (has_st) {
        int2 c0 = int2(round(uv * float2(CX, CY) - 0.5));
        float int_acc = 0.0, tot_w = 0.0;
        for (int dy = -1; dy <= 1; dy++) {
            for (int dx = -1; dx <= 1; dx++) {
                int2 cell = clamp(c0 + int2(dx, dy), int2(0, 0), int2(CX, CY) - 1);
                float wt = (dx == 0 && dy == 0) ? 2.0 : ((dx == 0 || dy == 0) ? 1.0 : 0.5);
                float4 cp = cells[CELLS + 1 + uint(cell.y * CX + cell.x)];
                if (cp.w < 0.0 && cp.z <= 900.0) {
                    int_acc += wt;
                }
                tot_w += wt;
            }
        }
        float col_int = int_acc / max(tot_w, 1.0);
        int_w = smoothstep(0.25, 0.65, col_int);
        if (int_w <= 0.0) return;
    }
    uint2 q = min(uint2(uv * float2(PX, PY)), uint2(PX - 1, PY - 1));
    uint at0 = (q.y * PX + q.x) * 3;
    float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    seen_there = ok3(seen_there) ? max(seen_there, 0.0) : float3(0.0, 0.0, 0.0);
    float seen_luma = max(dot(seen_there, LUMA), 0.0);
    float3 room_base = room_bounce_base();
    float base_luma = max(dot(room_base, LUMA), 1e-5);
    float3 cells_rgb = ok3(cells[CELLS].rgb) ? max(cells[CELLS].rgb, 0.0) : float3(0.0, 0.0, 0.0);
    float3 ref_rgb = has_st ? room_base : cells_rgb;
    float cells_luma = max(dot(ref_rgb, LUMA), 0.0);
    float room = min(cells_luma, seen_luma);
    float far = float(at.z) / float(d);
    float cap = air * lerp(room, seen_luma, far);
    if (has > cap || (has_st && is_sky_tinted(c) && has > base_luma * 1.15)) {
        float scale = min(cap / max(has, 1e-6), 1.0);
        float3 clamped = c * scale;
        if (has_st || cells_luma > 1e-5) {
            float3 tint_ref = has_st ? room_base : ref_rgb;
            float tint_luma = has_st ? base_luma : cells_luma;
            float target_luma = min(cap, max(dot(clamped, LUMA), 0.0));
            float3 room_tint = tint_ref * (target_luma / tint_luma);
            float tint_w = (has_st && is_sky_tinted(c)) ? 0.90 : saturate(1.0 - scale);
            clamped = lerp(clamped, room_tint, tint_w);
        }
        scattered[at] = lerp(c, clamped, int_w);
    }
}
#endif

#ifdef ALPHA
RWTexture3D<float3> alpha_light : register(u0);
groupshared uint gs_sky_cells[64];
groupshared float gs_alpha_sky;

// Bound transparent surfaces and particles in their 32x16x64 volume
// (`CS_SpatialFilterAlpha`): without RT structures, missed rays fill indoor
// dust/smoke/glass with bright blue sky radiance (`LARP_AMBIENT_ALPHA`).
// When interior stencil is active, leave exterior/underwater/sky froxels
// untouched to prevent 32x16 blocky artifacts and blend smoothly across
// doorway edges.
[RootSignature(RS)]
[numthreads(8, 4, 2)]
void bound_alpha(uint3 at : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    uint sky_cnt = 0u;
    for (uint i = gi; i < CELLS; i += 64u) {
        if (cells[CELLS + 1 + i].z > 900.0) {
            sky_cnt += 1u;
        }
    }
    gs_sky_cells[gi] = sky_cnt;
    GroupMemoryBarrierWithGroupSync();
    for (uint s = 32u; s > 0u; s >>= 1u) {
        if (gi < s) {
            gs_sky_cells[gi] += gs_sky_cells[gi + s];
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (gi == 0u) {
        gs_alpha_sky = smoothstep(0.03, 0.15, float(gs_sky_cells[0]) / float(CELLS));
    }
    GroupMemoryBarrierWithGroupSync();

    uint w, h, d;
    alpha_light.GetDimensions(w, h, d);
    if (at.x >= w || at.y >= h || at.z >= d) return;
    float3 c = alpha_light[at];
    if (any(isnan(c)) || any(isinf(c))) {
        alpha_light[at] = 0.0;
        return;
    }
    c = max(c, 0.0);
    float has = energy(c);
    if (has <= 0.0) return;

    float2 uv = (float2(at.xy) + 0.5) / float2(w, h);
    bool has_st = cells[INT_META_IDX].w > 0.5;

    // Sample 3x3 cell neighborhood for both sky visibility and interior stencil fraction.
    float2 cg = uv * float2(CX, CY) - 0.5;
    int2 c0 = int2(round(cg));
    float sky_w = 0.0, int_acc = 0.0, tot_w = 0.0;
    for (int dy = -1; dy <= 1; dy++) {
        for (int dx = -1; dx <= 1; dx++) {
            int2 cell = clamp(c0 + int2(dx, dy), int2(0, 0), int2(CX, CY) - 1);
            float wt = (dx == 0 && dy == 0) ? 2.0 : ((dx == 0 || dy == 0) ? 1.0 : 0.5);
            float4 cp = cells[CELLS + 1 + uint(cell.y * CX + cell.x)];
            if (cp.z > 900.0) {
                sky_w += wt;
            } else if (cp.w < 0.0) {
                int_acc += wt;
            }
            tot_w += wt;
        }
    }
    float local_sky = sky_w / max(tot_w, 1.0);
    float col_int = has_st ? (int_acc / max(tot_w, 1.0)) : 0.0;
    float int_w = has_st ? smoothstep(0.25, 0.65, col_int) : 0.0;
    if (has_st && int_w <= 0.0) return;

    float2 g = uv * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float3 seen_there = 0;
    for (int k = 0; k < 4; k++) {
        int2 pt = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float bw = (k & 1 ? f.x : 1.0 - f.x) * (k >> 1 ? f.y : 1.0 - f.y);
        uint at0 = uint(pt.y * PX + pt.x) * 3u;
        seen_there += bw * float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
    }

    float far = (float(at.z) + 0.5) / float(d);
    if (has_st) {
        float3 est = lerp(room_bounce_base(), seen_there, far * 0.7);
        float est_luma = max(dot(est, LUMA), 1e-5);
        float cap = max(air * est_luma, 0.04);
        float top = lerp(cap, max(has, cap), local_sky * far * 0.5);
        if (has > top || (is_sky_tinted(c) && has > est_luma * 1.15)) {
            float scale = min(top / max(has, 1e-6), 1.0);
            float3 clamped = c * scale;
            float target_luma = min(top, max(dot(clamped, LUMA), 0.0));
            float3 room_tint = est * (target_luma / est_luma);
            float tint_w = is_sky_tinted(c) ? 0.90 : saturate(1.0 - scale);
            float3 out_c = lerp(clamped, room_tint, tint_w);
            alpha_light[at] = lerp(c, out_c, int_w);
        }
        return;
    }

    // Fallback when interior stencil is unavailable: keep sky/foliage froxels untouched.
    float3 slow = max(cells[CELLS].rgb, 0.0);
    float3 near_room = dot(slow, LUMA) > dot(seen_there, LUMA) ? seen_there : slow;
    float3 est = lerp(near_room, seen_there, far);
    float est_luma = max(dot(est, LUMA), 0.0);
    float cap = air * est_luma;

    float sky_open = local_sky * max(far, gs_alpha_sky);
    float tree_open = (local_sky > 0.0 && gs_alpha_sky > 0.0)
        ? smoothstep(0.02, 0.12, local_sky) * gs_alpha_sky
        : 0.0;
    float open = max(sky_open, tree_open);
    float top = lerp(cap, max(has, cap), open);
    if (has > top) {
        float scale = top / max(has, 1e-6);
        float3 clamped = c * scale;
        if (est_luma > 1e-5) {
            float target_luma = min(top, dot(clamped, LUMA));
            float3 room_tint = est * (target_luma / est_luma);
            clamped = lerp(clamped, room_tint, saturate(1.0 - scale));
        }
        alpha_light[at] = clamped;
    }
}
#endif

#ifdef REFLECT
RWTexture2D<float3> reflected : register(u0);
// Each texel of the reflections' image (half the picture's size): the light
// the points around send along the reflected direction, as `raise` takes it
// along the normal; `level` is the share, `constant` the share of the
// title's sky kept, made no brighter than that.
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void reflect_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float2 size = float2(width, height);
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    int2 p = int2((float2(at.xy) + 0.5) * size / float2(w, h));
    float3 c = seen_fast(p, max_p, inv_size, tan_x);
    // Nothing is reflected by the sky.
    if (c.z >= 999.0) return;
    float3 l = seen_fast(p + int2(-1, 0), max_p, inv_size, tan_x), r = seen_fast(p + int2(1, 0), max_p, inv_size, tan_x);
    float3 u = seen_fast(p + int2(0, -1), max_p, inv_size, tan_x), d = seen_fast(p + int2(0, 1), max_p, inv_size, tan_x);
    float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
    float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
    float3 n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
    if (dot(n, c) > 0.0) n = -n;
    float3 v = normalize(c);
    float3 ray = v - 2.0 * dot(v, n) * n;
    float2 g = (float2(p) + 0.5) * inv_size * float2(PX, PY) - 0.5;
    int2 g0 = int2(floor(g));
    float2 f = g - float2(g0);
    float4 sr = 0, sg = 0, sb = 0;
    float sum = 0;
    for (int k = 0; k < 4; k++) {
        int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
        float z = seen_z(int2((float2(q) + 0.5) * size / float2(PX, PY)), max_p);
        float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
        float wgt = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
        uint at0 = (q.y * PX + q.x) * 3;
        sr += wgt * points[at0];
        sg += wgt * points[at0 + 1];
        sb += wgt * points[at0 + 2];
        sum += wgt;
    }
    float3 all = float3(sr.w, sg.w, sb.w) / sum;
    // Radiance from the first moments: three times the direction's share
    // for an even spread of directions, a little less for a smooth image.
    float3 found = all + 2.0 * float3(dot(sr.xyz, ray), dot(sg.xyz, ray), dot(sb.xyz, ray)) / sum;
    found = clamp(found, 0.1 * all, 3.0 * all);
    found = lerp(found, cells[CELLS].rgb, 0.2) * level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
#ifdef CLEAN
    found = min(found, 1.5);
#endif
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    // Drop magenta/violet/blue/chromatic probe garbage before mixing sky reflections
    // so specular reflections never tint surfaces green or purple.
    if (filter > 0.5 && was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    if (filter > 1.5 && was.b > 2.5 * was.g && was.b > was.r && was.b > 0.02) was = 0.0;
    if ((chroma_scrub & 1u) != 0) {
        if (was.g > 2.5 * max(was.r, was.b) && was.g > 0.02) was = 0.0;
        if (was.r < 0.35 * min(was.g, was.b) && max(was.g, was.b) > 0.02) was = 0.0;
    }
    if (is_red_garbage(was)) was = 0.0;
    float has = dot(was, LUMA);
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(found, was, constant);
}
#endif

#ifdef BOUND
#define RS_BOUND "RootConstants(num32BitConstants=20, b0), DescriptorTable(UAV(u0)), UAV(u1), UAV(u2)"
RWTexture2D<float3> reflected : register(u0);
// Fallback when the miss program has no scene depth among its tables:
// use the gathered screen points around the surface texel regardless of direction,
// falling back to the slow room mean before any points are gathered.
[RootSignature(RS_BOUND)]
[numthreads(8, 8, 1)]
void bound_light(uint3 at : SV_DispatchThreadID) {
    uint w, h;
    reflected.GetDimensions(w, h);
    if (at.x >= w || at.y >= h) return;
    float3 found = cells[CELLS].rgb;
    if (strength > 0.0) {
        uint2 q = min(uint2((float2(at.xy) + 0.5) / float2(w, h) * float2(PX, PY)), uint2(PX - 1, PY - 1));
        uint at0 = (q.y * PX + q.x) * 3;
        float3 seen_there = float3(points[at0].w, points[at0 + 1].w, points[at0 + 2].w);
        found = lerp(seen_there, found, 0.2);
    }
    found *= level;
    found = any(isnan(found)) || any(isinf(found)) ? 0.0 : max(found, 0.0);
#ifdef CLEAN
    found = min(found, 1.5);
#endif
    float3 was = reflected[at.xy];
    was = any(isnan(was)) || any(isinf(was)) ? 0.0 : max(was, 0.0);
    if (filter > 0.5 && was.g < 0.5 * min(was.r, was.b) && max(was.r, was.b) > 0.02) was = 0.0;
    if (filter > 1.5 && was.b > 2.5 * was.g && was.b > was.r && was.b > 0.02) was = 0.0;
    if ((chroma_scrub & 1u) != 0) {
        if (was.g > 2.5 * max(was.r, was.b) && was.g > 0.02) was = 0.0;
        if (was.r < 0.35 * min(was.g, was.b) && max(was.g, was.b) > 0.02) was = 0.0;
    }
    if (is_red_garbage(was)) was = 0.0;
    float has = dot(was, LUMA);
    was *= min(1.0, dot(found, LUMA) / max(has, 1e-6));
    reflected[at.xy] = lerp(found, was, constant);
}
#endif

#if defined(RAISE) || defined(RAISE_OUTLIERS)
RWTexture2D<uint> light : register(u0);
float3 unpack(uint v) {
    return float3(v & 511, (v >> 9) & 511, (v >> 18) & 511) * exp2(float(v >> 27) - 24.0);
}
uint pack(float3 c) {
    c = clamp(c, 0.0, 65408.0);
    float top = max(c.r, max(c.g, c.b));
    int e = clamp(int(floor(log2(max(top, 1e-9)))) + 16, 0, 31);
    float scale = exp2(float(24 - e));
    if (top * scale >= 511.5) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }
    uint3 m = min(uint3(c * scale + 0.5), 511u);
    return m.r | (m.g << 9) | (m.b << 18) | (uint(e) << 27);
}
[RootSignature(RS)]
[numthreads(8, 8, 1)]
void raise(uint3 at : SV_DispatchThreadID) {
    float2 size = float2(width, height);
    if (at.x >= width || at.y >= height) return;
    int2 max_p = int2(width - 1, height - 1);
    float2 inv_size = 1.0 / size;
    float tan_x = tan_y * size.x * inv_size.y;
    int2 p = int2(at.xy);
    float d_raw = depth.Load(int3(clamp(p, int2(0, 0), max_p), 0));
    // Skip only true sky (`d <= 0.0` in reversed-Z); distant geometry (`c.z > 900.0`)
    // skips neighbor/AO sampling below while still running the scrub/clamp on `light[p]`.
    if (!ok1(d_raw) || d_raw <= 0.0) {
        if (once > 0.0) {
            float2 gc = (float2(p) + 0.5) * inv_size * float2(CX, CY);
            uint2 cell = min(uint2(gc), uint2(CX - 1, CY - 1));
            uint2 k = min(uint2((gc - float2(cell)) * 5.0), uint2(4, 4));
            uint2 q = uint2((float2(cell) + (float2(k) + 0.5) / 5.0) * size / float2(CX, CY));
            if (q.x == uint(p.x) && q.y == uint(p.y)) {
                cells[SHARES + (cell.y * CX + cell.x) * 25 + k.y * 5 + k.x] = float4(1.0, 0.0, 0.0, 0.0);
            }
        }
        return;
    }
    float z_raw = min(near / max(d_raw, 1e-7), 1000.0);
    float2 ndc_p = (float2(p) + 0.5) * inv_size * 2.0 - 1.0;
    float3 c = float3(ndc_p.x * tan_x * z_raw, -ndc_p.y * tan_y * z_raw, z_raw);
    float3 n = float3(0.0, 0.0, -1.0);
    // How open it is.
    float open = 1.0;
    float noise = frac(52.9829189 * frac(dot(float2(p), float2(0.06711056, 0.00583715))));
    if (c.z <= 900.0) {
        float3 l = seen_fast(p + int2(-1, 0), max_p, inv_size, tan_x), r = seen_fast(p + int2(1, 0), max_p, inv_size, tan_x);
        float3 u = seen_fast(p + int2(0, -1), max_p, inv_size, tan_x), d = seen_fast(p + int2(0, 1), max_p, inv_size, tan_x);
        float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;
        float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;
        n = normalize(cross(dy, dx) + float3(0, 0, -1e-9));
        if (dot(n, c) > 0.0) n = -n;
        float px = min(radius * size.y / (2.0 * tan_y * c.z), 128.0);
        if (strength > 0.0 && px >= 1.5 && c.z < 400.0) {
            float sum = 0.0;
            const int N = 12;
            float inv_r2 = 1.0 / (radius * radius);
            float bias = 0.004 * c.z + 0.005;
            float a0 = noise * 6.2831853;
            float2 dir = float2(cos(a0), sin(a0));
            for (int i = 0; i < N; i++) {
                float2 o = dir * (sqrt((i + 0.5) / N) * px);
                float3 v = seen_fast(p + int2(round(o)), max_p, inv_size, tan_x) - c;
                float vv = dot(v, v);
                float over = dot(v, n) - bias;
                sum += max(over, 0.0) * rsqrt(vv + 1e-6) * saturate(1.0 - vv * inv_r2);
                dir = float2(dir.x * CA - dir.y * SA, dir.x * SA + dir.y * CA);
            }
            open = saturate(1.0 - strength * 2.0 * sum / N);
        }
    }
    float3 found;
    if (constant > 0.0) {
        found = float3(1.0, 0.98, 0.94) * constant * open;
        if (level <= 0.0) {
            light[p] = pack(found);
            return;
        }
        // Frame-1 fallback before `Role::Radiance` has populated `cells`/`points`:
        // keep scrubbing/clamping `was` against the neutral fallback `found`.
        found = max(found, float3(1.0, 0.98, 0.94) * fill * open);
    } else {
        // Between the four points around, those at its own depth first; which
        // four is dithered a little.
        float2 g = (float2(p) + 0.5) * inv_size * float2(PX, PY) - 0.5 + (noise - 0.5) * 0.5;
        int2 g0 = int2(floor(g));
        float2 f = g - float2(g0);
        float4 sr = 0, sg = 0, sb = 0;
        float sum = 0;
        for (int k = 0; k < 4; k++) {
            int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX, PY) - 1);
            float z = seen_z(int2((float2(q) + 0.5) * size / float2(PX, PY)), max_p);
            float2 b = float2(k & 1 ? f.x : 1 - f.x, k >> 1 ? f.y : 1 - f.y);
            float w = (b.x * b.y + 1e-3) / (0.02 + abs(z - c.z) / c.z);
            uint at0 = (q.y * PX + q.x) * 3;
            sr += w * points[at0];
            sg += w * points[at0 + 1];
            sb += w * points[at0 + 2];
            sum += w;
        }
        float3 all = float3(sr.w, sg.w, sb.w) / sum;
        found = all + 1.2 * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;
        found = clamp(found, 0.2 * all, 2.5 * all);
        found = lerp(found, cells[CELLS].rgb, 0.2) * level * open;
        found = scrub_found_estimate(found);
        // At least the floor (`LARP_AMBIENT_FLOOR`), shaded in creases as the rest.
        found = max(found, float3(1.0, 0.98, 0.94) * fill * open);
    }
    float3 was = unpack(light[p]);
    was = ((asuint(was) & 0x7f800000u) == 0x7f800000u) ? 0.0 : max(was, 0.0);
    // Magenta/violet, neon green, electric blue, and cyan garbage the probes'
    // memory held: dropped before bounding by `energy(...)`.
    was = scrub_probe_chroma(was);
    // What the program left counts as far as it can be true: the sky's light
    // outdoors, not the blocks of other memory.
    // For `fresh` seconds after the light around jumped (a new room) the
    // title's leftover counts for no more than the estimate, then up to
    // `most` times it again: its history holds the place before.
    float bound = fresh > 0.0 ? lerp(1.0, most, saturate(cells[CELLS].a / fresh)) : most;
    float top = max(energy(found) * bound, 1e-6);
    float has = energy(was);
#ifdef RAISE_OUTLIERS
    float predicted = max(energy(found), 1e-6);
    float dim = 1.0 - smoothstep(0.06, 0.18, predicted);
    float reject = dim * smoothstep(2.0, 5.0, has / predicted);
    float capScale = min(1.0, top / max(has, 1e-6));
    float3 retained = (was * capScale) * (1.0 - reject);
    was = lerp(was, min(was, found / capScale), reject);
#endif
    was *= min(1.0, top / max(has, 1e-6));
    float3 now = max(was, found * least);
    light[p] = pack(now);
    if (once > 0.0) {
        // At the places the next keep reads, the share of the light that is
        // the title's own.
        float2 gc = (float2(p) + 0.5) / size * float2(CX, CY);
        uint2 cell = min(uint2(gc), uint2(CX - 1, CY - 1));
        uint2 k = min(uint2((gc - float2(cell)) * 5.0), uint2(4, 4));
        uint2 q = uint2((float2(cell) + (float2(k) + 0.5) / 5.0) * size / float2(CX, CY));
        if (q.x == uint(p.x) && q.y == uint(p.y)) {
#ifdef RAISE_OUTLIERS
            was = retained;
#endif
            float share = energy(was) / max(energy(now), 1e-6);
            cells[SHARES + (cell.y * CX + cell.x) * 25 + k.y * 5 + k.x] = float4(share, 1.0, 0.0, 0.0);
        }
    }
}
#endif
