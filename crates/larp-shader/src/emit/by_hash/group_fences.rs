// The entries of `by_hash::GROUP_FENCES`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`): each program's cache
// key takes what applies to it (`crate::emit::rules_for`).
//
// Each was read in the disassembly: a branch some lanes take writes group memory, every lane
// reads or adds to it behind the branch, and the console code has no barrier between.
// Adapted from other GPL-3.0-or-later builds.
&[
    // A lamp's shadow mask in tiles of one wave: one lane says whether the whole tile is one
    // shade, every lane reads that. Read too early, a tile takes another tile's shade.
    0x208e39fafbdf639d,
    0x47608b6c13152cd1,
    0x5cf00dc39042edaf,
    0xb53dd5baea7ac7da,
    0xe6ac855a4cddb16d,
    // the same mask's forms for hair, for every pixel and with traced rays
    0x0a5ecfee6b79e13b,
    0x12b0005a30bc18a9,
    0x2889c21328c69e58,
    0x888af37a584acf98,
    0xbc76c37f9fa3672b,
    0xeb9a057a81d18c42,
    // The fog's close volume: some lanes load a depth, the others read it.
    0xa3d1a26ad0c8c2cd,
    // Tile classification: one lane loads the tile's bounds, all test against them.
    0xd3c330847c597f3c,
    0xdc25b96c7c93b19e,
    0xecbdc68c0c21db6f,
    0xf3b2feefe3871e15,
    // One lane clears sums or masks, then every lane adds to them: an addition ahead of the
    // clearing is lost. Water codec (2), the bounced light's rays (2), skin tiles, weather
    // particles, lightning.
    0x01d0c7a8cab915bd,
    0xf8dc520ba59cd5ce,
    0x39f0e9aeb156a61c,
    0x66d8f8f6a74feddb,
    0x49460c1d1b5fafa0,
    0x7f61193d2c0e5f22,
    0xb9fd43023ccbee2e,
]
