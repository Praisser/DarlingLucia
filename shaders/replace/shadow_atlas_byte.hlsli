// Local-light ray-traced shadow atlas byte encoding.
//
// Atlas 2 stores a byte read directly by lighting as linear visibility (byte / 255) and by the next
// frame's shadow tracer as packed `(q << 2) | class` where `q = round(63 * v)` is 6-bit linear
// visibility and `class` (0..3) is temporal history state.
//
// Writing `(q << 2) | class` directly leaks up to `3 / 255` brightness on fully shadowed pixels
// (`q == 0, class > 0`), showing up as faint bright borders around 8x8 tiles near lamps.
//
// Mapping `class` tags on Atlas 2:
// - `q == 0, class > 0`  -> `0`   (exact zero visibility, no tile-edge leak)
// - `q == 0, class == 0` -> `1`   (preserves moving-caster history reset `class == 0`)
// - `q == 63, class == 3|1` -> `255` (exact full visibility)
// - `q == 63, class == 2`   -> `254`
// - `q == 63, class == 0`   -> `253`
// - `1 <= q <= 62`: tag 0 -> class 3, tag 1 -> class 0, tag 2 -> class 2, tag 3 -> class 1
//   (bijective, keeping linear `byte / 255 ~= q / 63` within <= 3/255).

#ifndef SHADOW_ATLAS_BYTE_HLSLI
#define SHADOW_ATLAS_BYTE_HLSLI

uint shadow_atlas_lit_byte(uint packed)
{
    uint q = (packed >> 2u) & 63u;
    uint k = packed & 3u;
    if (q == 0u)
    {
        return (k == 0u) ? 1u : 0u;
    }
    if (q == 63u)
    {
        return (k == 0u) ? 253u : ((k == 2u) ? 254u : 255u);
    }
    uint tag = (k == 0u) ? 1u : ((k == 1u) ? 3u : ((k == 2u) ? 2u : 0u));
    return (q << 2u) | tag;
}

uint shadow_atlas_packed_byte(uint byte_val)
{
    uint b = byte_val & 255u;
    if (b == 0u)
    {
        return 3u;
    }
    if (b == 255u)
    {
        return 255u;
    }
    uint q = b >> 2u;
    uint tag = b & 3u;
    uint k = (tag == 0u) ? 3u : ((tag == 1u) ? 0u : ((tag == 2u) ? 2u : 1u));
    return (q << 2u) | k;
}

#endif
