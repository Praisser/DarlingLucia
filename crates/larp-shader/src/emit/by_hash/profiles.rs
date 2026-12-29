// The entries of `by_hash::PROFILES`: per-shader optimization profiles (`OptProfile`),
// keyed by the program's 16-hex BLAKE3 hash. This file is not in `crate::sources()`: each
// program's cache key takes what applies to it (`crate::emit::rules_for`).
//
// Every entry selects only semantics-preserving IR CSE/LICM/descriptor/sinking/
// rematerialization/wide-load scope without altering floating-point math.
&[
    // --- Compute Shader Profiles ---
    (0x922e1d0ee1e19a85, OptProfile::NoHoist),
    (0x5cf00dc39042edaf, OptProfile::BalancedRemat),
    (0xbe6ce5d849d51127, OptProfile::BalancedSinkRemat),
    (0x6bb493a39685ddcc, OptProfile::AggressiveRemat),
    (0x919bafe017d59512, OptProfile::NoHoistWide),
    (0xf133e35efed2a48a, OptProfile::AggressiveSinkRemat),
    (0xdf11dcd012cd7382, OptProfile::BalancedRematWide),
    (0x0a5ecfee6b79e13b, OptProfile::AggressiveSinkRemat),
    (0xa3d1a26ad0c8c2cd, OptProfile::NoFixed),
    (0x1c8165626a581de4, OptProfile::NoHoist),
    (0x20b78ee12ecdb57d, OptProfile::BalancedSinkRemat),
    (0xcf7a9d328289d2a8, OptProfile::LoopOnlyDescWide),
    (0x348e1e8c414c7eca, OptProfile::NoFixed),
    (0x9938c251a313fe28, OptProfile::LoopOnlyDescWide),
    (0xab5455fc6abb804f, OptProfile::NoFixed),
    (0x9c15f00bc28065f6, OptProfile::AggressiveSinkRematWide),
    (0x5a51983c7d66607b, OptProfile::NoHoistRemat),
    (0xd6dba265fd10bc2b, OptProfile::AggressiveSinkRematWide),
    (0x7a071f906f98311b, OptProfile::WideLoads),
    (0x407e2119439e40e1, OptProfile::WideLoads),
    (0x9be0368502fe75a0, OptProfile::WideLoads),
    (0xb6df66af105d8b2d, OptProfile::LoopOnlyDescWide),
    (0xbba90b2f0ff2eada, OptProfile::LoopOnlyDescWide),
    (0x5b6eed17c131f881, OptProfile::NoHoistWide),
    (0x231d2daa66789312, OptProfile::LoopOnlyDescWide),
    (0xd9978c76c746d809, OptProfile::WideLoads),
    (0x9a6eb0b35e956927, OptProfile::LoopOnlyDescWide),

    // --- Pixel & Paired Mesh Shader Profiles ---
    (0x48e74d16cbfa45e3, OptProfile::BalancedRematWide),
    (0xa944b2f732760372, OptProfile::BalancedRematWide),
    (0xe5a6ec7657990b89, OptProfile::NoHoistWide),
    (0x21e71a8255a23fba, OptProfile::NoHoist),
    (0x94d281151ca58b4f, OptProfile::LoopOnlyDescWide),
    (0xef5409053e14aa82, OptProfile::LoopOnlyDescWide),
    (0x6695d7f5e3f6d351, OptProfile::WideLoads),
    (0x818a9a0ec6a53abb, OptProfile::AggressiveSinkRemat),
    (0x093c64546c55554e, OptProfile::AggressiveSinkRemat),
    (0x78a7a69c077ecfdc, OptProfile::BalancedSinkRemat),
    (0xb36c288fccc767b0, OptProfile::BalancedSinkRemat),
    (0x3488a0567a9d10df, OptProfile::WideLoads),
    (0x8fc72d8fa74c12f0, OptProfile::WideLoads),
    (0xa0f0a3c97bd2074d, OptProfile::NoHoistWide),
    (0x4ee6e34d8e008c63, OptProfile::NoHoistWide),
    (0x398971d1222d8f95, OptProfile::Aggressive),
    (0x1cd9bc634417a981, OptProfile::BalancedRemat),
    (0x3711fdad456538a1, OptProfile::RematOnly),
    (0xea2eadde55090b27, OptProfile::RematOnly),

    // --- Wave32 Foliage / Terrain / Glass / SSR Remat Profiles ---
    (0x89a622617919c92a, OptProfile::BalancedRemat),
    (0xdf4b2c7798c14c90, OptProfile::RematOnly),
    (0x56a84ca73fca9a9c, OptProfile::NoFixedRemat),
    (0x5630e9f88a7bf24d, OptProfile::BalancedSinkRemat),
    (0xbb85ae39b74872a7, OptProfile::RematOnly),
    (0x4be59685cba35bdf, OptProfile::RematOnly),
    (0xa6478bc7f3711c07, OptProfile::RematOnly),
    (0x7168dd781ca7efb9, OptProfile::RematOnly),

    // --- Wave 1 Heavy Compute Profiles (2fe07814, a53a7977, 87df9971) ---
    (0x2fe078146e7045ff, OptProfile::BalancedSinkRematWide),
    (0xa53a7977fe762268, OptProfile::BalancedSinkRematWide),
    (0x87df99711607dd60, OptProfile::BalancedSinkRemat),

    // --- Wave 2 Heavy Pixel + Shared Mesh Profiles (fb93cb23, 19acd330, 3b8e20bf, dbbc6ccc, 674e860f) ---
    (0xfb93cb23cbe58dc0, OptProfile::BalancedSinkRematWide),
    (0x19acd330dacc8f32, OptProfile::BalancedSinkRematWide),
    (0x3b8e20bfbc47af72, OptProfile::BalancedSinkRematWide),
    (0xdbbc6ccc56963935, OptProfile::BalancedRematWide),
    (0x674e860f9713b8ce, OptProfile::BalancedRematWide),

    // --- Wave 3 Heavy Downtown Loop-Free Pixel Profiles (2af15279, 11f05e25, 8866d7d1, 4b3d2c8f) ---
    // Measured via DXIL live-value sweep (`back=0`, `raw(f)` unchanged across all 4):
    // `NoHoistRemat` drops avg live SSA values by 8.1-10.7 and peak by 5 with zero loop penalty.
    // (`48e74d16cbfa45e3` stays `BalancedRematWide` above to keep `raw_i32=0` out of its nested loop;
    // `2edbd011d7110758` stays `Auto` — identical 3,755 B / 71-inst SV_Depth DXIL in all profiles.)
    (0x2af15279e972b948, OptProfile::NoHoistRemat),
    (0x11f05e25425baf60, OptProfile::NoHoistRemat),
    (0x8866d7d19733564c, OptProfile::NoHoistRemat),
    (0x4b3d2c8f7a15e7a1, OptProfile::NoHoistRemat),

    // --- Wave 4 Heavy Compute Profiles (776d835d, 5a51983c, 2bf91065) ---
    // Measured via DXIL live-value sweep (`raw(f)` & `lpR(f)` unchanged across all 3):
    // - `776d835da5ffa646`: peak 305->214 (-91), avg 187.1->128.8 (-58.3)
    // - `5a51983c7d66607b`: peak 309->251 (-58), avg 195.9->143.0 (-52.9) (updated from WideLoads above)
    // - `2bf91065944bcff4`: peak 373->300 (-73), avg 187.2->151.2 (-36.0)
    // (`922e1d0ee1e19a85` stays `NoHoist` above, asserted in `by_hash.rs`;
    // `f64bac83df2ea939` stays `Auto`, already peak=78/avg=46.0 texture-bound;
    // `811d22a5c9d794db` replaced via Strategy A `shaders/replace/811d22a5c9d794db.compute.hlsl`.)
    (0x776d835da5ffa646, OptProfile::NoHoistRemat),
    (0x2bf91065944bcff4, OptProfile::NoHoistRemat),

    // --- Explicit Standard Pins (prevent Auto Balanced heuristic from hurting hot-loop shaders) ---
    (0xbad01f53f53248e5, OptProfile::Standard),
    (0x117143a278e9a631, OptProfile::Standard),
    (0x6318f669e4f17d65, OptProfile::Standard),
    (0x1af4a50c7fb40c97, OptProfile::Standard),
    (0x8cb27ccf2d50c606, OptProfile::Standard),
    (0x982f3cccd5c04294, OptProfile::Standard),
    (0x488b12f581b37bfc, OptProfile::Standard),
]
