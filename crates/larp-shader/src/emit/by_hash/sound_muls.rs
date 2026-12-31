// The entries of `by_hash::SOUND_MULS`: data only, read by the code there (which says what an
// entry means); not part of the translator's identity (`crate::sources`): each program's cache
// key takes what applies to it (`crate::emit::rules_for`).
//
// The programs that carry light from one frame, or one pixel, to the next: denoisers, history
// resolves, spreads of the bounced light and the bloom's first step. One pixel that is not a
// number stays and spreads there, so a weight of 0 has to leave out an infinite sample.
// Adapted from other GPL-3.0-or-later builds.
&[
    0x488b12f581b37bfc, // CS_Disocclusion
    0xdf5831eb7400953d, // CS_SVGF_Temporal
    0x53f242cb822600f4, // CS_SVGF_Atrous
    0xefb3e6d88a347c60, // CS_VarianceFilter
    0xca51795af843817e, // CS_VarianceFilter
    0x3e55d5ea47dbcfb1, // CS_DenoiseSpatial
    0xc256ba4a5ae07ebe, // CS_DenoiseSpatialSeparableX
    0x58eaf4a171102e0a, // CS_DenoiseSpatialSeparableY
    0x773e5dd5d74eba77, // CS_FilterShadingChange
    0xe57ca0144ecd8f70, // CS_CombinedReflections
    0xb8b848e6fed7f700, // CS_CombinedReflectionsHQ
    0xd101b70715dbf2ce, // CS_CombinedReflectionsFast
    0xdce085c07b9414b6, // CS_BilateralBlur
    0x2d16a9b30ad8b6bb, // CS_BilateralBlurAndUpdateHistory
    0xb92705a8d54e0bdc, // CS_BilateralBlurX
    0x349b369241a4a2c0, // CS_BilateralBlurY
    0x6fad2980c2774c90, // CS_UpdateHistory
    0xff6fdf23ce0b9048, // CS_SpatialFilter
    0x63381c3250b287fa, // CS_SpatialFilter_Std
    0x6547aeeef562cc81, // CS_TemporalResolve1_Opaque
    0x34992f2b65a789a5, // CS_TemporalResolve1_Alpha
    0x71883e40620a567a, // CS_TemporalResolve2_Opaque_FrameStatistics
    0x9a33a94e28209a2f, // CS_TemporalResolve2_Water
    0x81c535cf85fd9fd5, // CS_TemporalResolveOpaque
    0x4031c6c05fa7ec48, // CS_TemporalResolveOpaque_FrameStatistics
    0x1069ceb574bc92ca, // CS_TemporalResolveAlpha
    0x441c0b3940ddfa2d, // CS_TemporalResolveWater
    0x5964b734c70b91eb, // CS_VarianceFilterAlpha
    0xac0a990d1e4100f9, // CS_BilateralBlurTilingClear
    0x16a299aaa23d8bfb, // CS_ClearDenoiseInfo
    0x2f0101814913d7df, // CS_CopyDenoiseInfo
    0x03546d9c50d82518, // CS_DilateDenoiseInfo
    0x559fb027c6d5b1db, // CS_AlphaTransmissionDenoise
    0x2c3592e9bbad543f, // CS_AlphaTransmissionHistoryResolve
    0x5053352ac4370ca1, // CS_ScreenProbes_TemporalResolve
    0x2fc5d11ece80c884, // CS_ScreenProbes_TemporalResolve
    0x8cb27ccf2d50c606, // CS_ScreenProbes_RadianceSpatialFilter
    0x51b2cf55e244b3f5, // CS_ScreenProbes_ResponsivenessSpatialFilter
    0x24da8a76ee9d2bda, // CS_IrradianceCache_SpatialFilter_Separable
    0xa1f08b8b7d514a39, // PS_BrightPass
    0xaa234683ca380edb, // PS_corona
    0x93cbd0fbe56c13e3, // CS_BloomDownsampleKaris
    0x78f54f95839e3adf, // CS_BloomDownsampleKarisTAAHistory
    0x84cab312955c0693, // CS_BloomDownsampleKarisWithOpticalMask
    0x0b922bb75dab88ed, // CS_SpatialFilterAlpha
    0x17e736204a05a105, // CS_ScreenProbes_PrefilterRadianceMips
    0x2da4beb386509b77, // CS_AlphTransmissionPrefilterMip
    0x0a5ecfee6b79e13b, // CS_GenerateShadowMasks_HairOnly
    0x0ea6fac38d096770, // CS_DenoiseShadowMaskLDSPacked
    0x27eda70a9b51b1b7, // CS_Primary_SpatialFilter
    0x34fb51b8a0312e82, // CS_ScreenProbes_TemporalResolve_ReflectiveCaustics
    0x5cf00dc39042edaf, // CS_GenerateShadowMasks_Checkerboard_NoHair
    0xc89f7bd38af4f529, // CS_SceneColorTemporalResolveDualOutputDOFAware
    0x2dc364df5d3278b8, // CS_FinalGather_0_1_1_0
    0x940c2635dc1312f4, // CS_FinalGather_1_1_1_0
    0xb96880482a17f632, // CS_ProjDecalReduceClassification_Vectorized
    0xc4183d3cbee28e8e, // CS_ProjDecalResolve_Vectorized
]
