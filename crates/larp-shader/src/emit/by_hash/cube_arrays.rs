// The entries of `by_hash::CUBE_ARRAYS`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`): each program's cache
// key takes what applies to it (`crate::emit::rules_for`).
//
// The title's far lamps: past about 80 m a lamp is drawn as a light volume by these. Each has
// one `image_sample_lz` of the lamps' light profiles, a cube array (32x32 a face), at the face
// plus 8 times the lamp's profile number. Read as a 2D array it was black, and the light of
// every far lamp with a profile with it: the ground and the mist under street lamps went dark
// where the near light hands over to the far one, and came and went as the camera moved.
// Adapted from other GPL-3.0-or-later builds.
&[
    // PSPointLight, PSCapsuleLight: on surfaces
    0x55e52a40b5d79b20,
    0xa885ba5d98ce46bf,
    // PSPointLightAtmosphericVolumetric, PSCapsuleLightAtmosphericVolumetric: in mist
    0x5d4389902b7a1230,
    0x84d690628d0f4d29,
    // PSPointLightUnderwaterVolumetric, PSCapsuleLightUnderwaterVolumetric
    0x3418d12baef02f3c,
    0x9ef4880c6edb2123,
]
