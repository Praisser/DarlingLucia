import type {
  F10Group,
  F10ItemSchema,
  F10Option,
  F10Values,
  LauncherSettings,
  SpecPresetId,
} from '@/types/launcher'

const QUALITY_OPTS: F10Option[] = [
  { value: 'default', label: 'Default' },
  { value: 'low', label: 'Low' },
  { value: 'medium', label: 'Medium' },
  { value: 'high', label: 'High' },
  { value: 'ultra', label: 'Ultra' },
]

const QUALITY_OFF_OPTS: F10Option[] = [
  { value: 'default', label: 'Default' },
  { value: 'off', label: 'Off' },
  { value: 'low', label: 'Low' },
  { value: 'medium', label: 'Medium' },
  { value: 'high', label: 'High' },
  { value: 'ultra', label: 'Ultra' },
]

const RESOLUTION_15_OPTS: F10Option[] = [
  { value: 'default', label: 'Default (Desktop)' },
  { value: '1280x720', label: '1280×720 (720p)' },
  { value: '1366x768', label: '1366×768' },
  { value: '1600x900', label: '1600×900 (900p)' },
  { value: '1664x936', label: '1664×936 (936p)' },
  { value: '1920x1080', label: '1920×1080 (1080p)' },
  { value: '1920x1200', label: '1920×1200 (16:10)' },
  { value: '2560x1080', label: '2560×1080 (UW-FHD)' },
  { value: '2560x1440', label: '2560×1440 (1440p)' },
  { value: '2560x1600', label: '2560×1600 (16:10)' },
  { value: '3200x1800', label: '3200×1800 (1800p)' },
  { value: '3440x1440', label: '3440×1440 (UW-QHD)' },
  { value: '3840x1600', label: '3840×1600 (UW-4K)' },
  { value: '3840x2160', label: '3840×2160 (4K UHD)' },
  { value: '5120x1440', label: '5120×1440 (32:9)' },
  { value: '5120x2160', label: '5120×2160 (5K2K)' },
]

const TEX_LOD_TARGETS: Array<{ suffix: string; label: string }> = [
  { suffix: 'character', label: 'Tex LOD Scale · Characters' },
  { suffix: 'vehicle', label: 'Tex LOD Scale · Vehicles' },
  { suffix: 'world', label: 'Tex LOD Scale · World Architecture' },
  { suffix: 'vegetation', label: 'Tex LOD Scale · Vegetation' },
  { suffix: 'terrain', label: 'Tex LOD Scale · Terrain Megatexture' },
  { suffix: 'roads', label: 'Tex LOD Scale · Roads & Asphalt' },
  { suffix: 'interiors', label: 'Tex LOD Scale · Interiors' },
  { suffix: 'decals', label: 'Tex LOD Scale · World Decals' },
  { suffix: 'weapons', label: 'Tex LOD Scale · Weapons & Viewmodel' },
  { suffix: 'props', label: 'Tex LOD Scale · Street Props' },
  { suffix: 'sky', label: 'Tex LOD Scale · Sky & Clouds' },
  { suffix: 'water_foam', label: 'Tex LOD Scale · Water & Caustics' },
  { suffix: 'ui_atlas', label: 'Tex LOD Scale · HUD & Map Atlas' },
]

export const F10_GROUPS: F10Group[] = [
  'Display & Picture',
  'Upscaling & Frame Gen',
  'Camera & FOV',
  'World & LOD',
  'Shadows & RT',
  'Lighting & Volumetrics',
  'Textures & Streaming',
  'Water, Foliage & Adv.',
]

/**
 * Complete 113-item F10 Graphics Schema (matching f10sync.rs + 4 launcher_env levers).
 * Exactly 14 items carry `recommended: true` for the "Recommended Levers" quick view.
 */
export const F10_SCHEMA: F10ItemSchema[] = [
  // =========================================================================
  // 1. Display & Picture (10 items incl. console env lever)
  // =========================================================================
  {
    key: 'console',
    label: 'Console Hardware Profile',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'series-s',
    recommendedValue: 'series-s',
    recommended: true,
    options: [
      { value: 'default', label: 'Default' },
      { value: 'series-s', label: 'Series S (Lean Memory)' },
      { value: 'series-x', label: 'Series X (High Asset Tier)' },
    ],
    applyTiming: 'start',
    perfImpact: 'High',
    iniSection: 'LauncherEnv',
    iniKey: 'console',
    envVar: 'DL_CONSOLE_PROFILE',
    description: 'Selects base streaming pool budgets and geometry LOD tables.',
  },
  {
    key: 'language',
    label: 'Subtitle & UI Language',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'en-US',
    recommendedValue: 'en-US',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'en-US', label: 'English (US)' },
      { value: 'fr-FR', label: 'Français' },
      { value: 'de-DE', label: 'Deutsch' },
      { value: 'es-ES', label: 'Español' },
      { value: 'ja-JP', label: '日本語' },
      { value: 'pt-BR', label: 'Português (BR)' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'language',
    description: 'Overrides runtime localization string table.',
  },
  {
    key: 'resolution',
    label: 'Output Resolution',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '1920x1080',
    recommendedValue: '1920x1080',
    recommended: true,
    options: RESOLUTION_15_OPTS,
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'Display',
    iniKey: 'resolution',
    description: 'Swapchain output target resolution prior to upscaler pass.',
  },
  {
    key: 'display_mode',
    label: 'Display Mode',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'borderless',
    recommendedValue: 'borderless',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'borderless', label: 'Borderless Windowed' },
      { value: 'windowed', label: 'Windowed' },
      { value: 'fullscreen', label: 'Exclusive Fullscreen' },
    ],
    applyTiming: 'reset',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'window_mode',
    description: 'DXGI flip-model presentation mode. Borderless supports instant Alt+Tab.',
  },
  {
    key: 'gamma',
    label: 'Display Gamma (sRGB)',
    group: 'Display & Picture',
    kind: 'slider',
    defaultValue: '2.2',
    recommendedValue: '2.2',
    min: 1.6,
    max: 2.8,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'gamma',
    description: 'Midtone transfer curve for SDR monitors.',
  },
  {
    key: 'sync_interval',
    label: 'V-Sync Interval',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '0',
    recommendedValue: '0',
    options: [
      { value: 'default', label: 'Default' },
      { value: '0', label: 'Off (Tear / VRR)' },
      { value: '1', label: 'Full Refresh (1x)' },
      { value: '2', label: 'Half Refresh (1/2x)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'sync_interval',
    description: 'Present sync interval. Keep Off (0) on G-SYNC / FreeSync displays.',
  },
  {
    key: 'frame_rate',
    label: 'Frame Rate Cap',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '60',
    recommendedValue: '60',
    recommended: true,
    options: [
      { value: 'default', label: 'Default (0)' },
      { value: '30', label: '30 FPS' },
      { value: '40', label: '40 FPS (120Hz Balanced)' },
      { value: '60', label: '60 FPS' },
      { value: '90', label: '90 FPS' },
      { value: '120', label: '120 FPS' },
      { value: '144', label: '144 FPS' },
      { value: '1000', label: 'Uncapped (1000)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Display',
    iniKey: 'frame_rate',
    description: 'High-precision QPC frame pacer ceiling.',
  },
  {
    key: 'graphics_quality_preset',
    label: 'Master Quality Preset',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'low',
    recommendedValue: 'low',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'low', label: 'Low Spec' },
      { value: 'balanced', label: 'Balanced' },
      { value: 'high', label: 'High 1440p' },
      { value: 'custom', label: 'Custom' },
    ],
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'Display',
    iniKey: 'graphics_quality_preset',
    description: 'Base CVar bundle before per-key F10 overrides are applied.',
  },
  {
    key: 'vrs_enabled',
    label: 'Variable Rate Shading (Tier 2)',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Display',
    iniKey: 'vrs_enabled',
    description: '2×2 shading rate in low-contrast motion periphery.',
  },
  {
    key: 'map_msaa',
    label: 'Minimap & Vector MSAA',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '2x',
    recommendedValue: 'off',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'off', label: 'Off' },
      { value: '2x', label: '2× MSAA' },
      { value: '4x', label: '4× MSAA' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'map_msaa',
    description: 'Multisampling for world map vector overlays.',
  },

  // =========================================================================
  // 2. Upscaling & Frame Gen (9 items)
  // =========================================================================
  {
    key: 'upscaler',
    label: 'Temporal Upscaler',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'dlss',
    recommendedValue: 'dlss',
    recommended: true,
    options: [
      { value: 'default', label: 'Default' },
      { value: 'dlss', label: 'NVIDIA DLSS Super Resolution' },
      { value: 'fsr3', label: 'AMD FidelityFX FSR 3.1' },
      { value: 'xess', label: 'Intel XeSS 3.0.2 Super Resolution' },
      { value: 'dittosr', label: 'DittoSR' },
      { value: 'off', label: 'Off (Native / TAA)' },
    ],
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'Upscaling',
    iniKey: 'upscaler',
    description: 'Selects Streamline DLSS or FSR 3 reconstruction backend.',
  },
  {
    key: 'upscaler_mode',
    label: 'Upscaler Quality Mode',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'balanced',
    recommendedValue: 'performance',
    recommended: true,
    options: [
      { value: 'default', label: 'Default' },
      { value: 'performance', label: 'Performance (50% scale)' },
      { value: 'balanced', label: 'Balanced (58% scale)' },
      { value: 'quality', label: 'Quality (67% scale)' },
      { value: 'dlaa', label: 'DLAA / Native AA (100%)' },
      { value: 'ultra quality', label: 'Ultra Quality (77% scale)' },
      { value: 'ultra performance', label: 'Ultra Performance (33% scale)' },
    ],
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Upscaling',
    iniKey: 'upscaler_mode',
    description: 'Internal render resolution scale factor.',
  },
  {
    key: 'dlss_rr',
    label: 'DLSS Ray Reconstruction',
    group: 'Upscaling & Frame Gen',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    requiresDlssd: true,
    applyTiming: 'reset',
    perfImpact: 'Medium',
    iniSection: 'Upscaling',
    iniKey: 'dlss_rr',
    description: 'Replaces spatial/temporal RT denoisers. Requires nvngx_dlssd.dll, RT On, and DLSS.',
  },
  {
    key: 'upscaler_sharpening',
    label: 'Upscaler RCAS Sharpening',
    group: 'Upscaling & Frame Gen',
    kind: 'slider',
    defaultValue: 'off',
    recommendedValue: 'off',
    min: 0,
    max: 1,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'upscaler_sharpening',
    description: 'Post-reconstruction contrast-adaptive sharpening pass.',
  },
  {
    key: 'frame_generation',
    label: 'Frame Generation Multiplier',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'off',
    recommendedValue: 'off',
    recommended: true,
    options: [
      { value: 'default', label: 'Default' },
      { value: 'off', label: 'Off (1× Native Present)' },
      { value: '2x', label: '2× Frame Gen' },
      { value: '3x', label: '3× Multi-Frame Gen' },
      { value: '4x', label: '4× Multi-Frame Gen' },
    ],
    applyTiming: 'reset',
    perfImpact: 'High',
    iniSection: 'Upscaling',
    iniKey: 'frame_generation',
    description: 'Optical-flow interpolated present pacing. Keep Off for PortWatch 4K validation.',
  },
  {
    key: 'frame_generator',
    label: 'Frame Generator Backend',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'dlss',
    recommendedValue: 'dlss',
    options: [
      { value: 'default', label: 'Default (Auto)' },
      { value: 'dlss', label: 'DLSS-G (Streamline)' },
      { value: 'fsr', label: 'FSR 3 Frame Gen' },
      { value: 'mvfg', label: 'MVFG (Built-in)' },
      { value: 'ditto', label: 'Ditto Async FG' },
      { value: 'xess', label: 'Intel XeSS 3.0.2 FG + XeLL' },
    ],
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'Upscaling',
    iniKey: 'frame_generator',
    description: 'Selects swapchain interpolation provider.',
  },
  {
    key: 'reflex',
    label: 'NVIDIA Reflex Low Latency',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'on',
    recommendedValue: 'on',
    recommended: true,
    options: [
      { value: 'default', label: 'Default' },
      { value: 'off', label: 'Off' },
      { value: 'on', label: 'On' },
      { value: 'boost', label: 'On + Boost' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'reflex',
    description: 'Eliminates render queue backpressure just-in-time before GPU submission.',
  },
  {
    key: 'reflex_with_xefg',
    label: 'Force Reflex With XeSS FG',
    group: 'Upscaling & Frame Gen',
    kind: 'toggle',
    defaultValue: '0',
    recommendedValue: '0',
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'reflex_with_xefg',
    description: 'Override automatic Reflex pause while Intel XeLL paces XeSS FG (default OFF).',
  },
  {
    key: 'frame_warp',
    label: 'Reflex 2 Frame Warp (Experimental)',
    group: 'Upscaling & Frame Gen',
    kind: 'toggle',
    defaultValue: 'off',
    recommendedValue: 'off',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'frame_warp',
    description: 'Experimental. Warps the 3D view to your aim. Requires RTX, nvngx_latewarp.dll, and an upscaler. Off by default.',
  },
  {
    key: 'frame_warp_reach',
    label: 'Frame Warp Reach',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: '1.9',
    recommendedValue: '1.9',
    options: [
      { value: 'default', label: 'Default (1.9°)' },
      { value: '1.0', label: '1.0°' },
      { value: '1.5', label: '1.5°' },
      { value: '1.9', label: '1.9° (Cleanest Kernel)' },
      { value: '2.5', label: '2.5°' },
      { value: '3.0', label: '3.0°' },
      { value: '4.0', label: '4.0°' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'frame_warp_reach',
    description: 'Maximum degrees Reflex 2 Frame Warp may turn a frame.',
  },
  {
    key: 'scaling_mode',
    label: 'Aspect Scaling Mode',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'aspect',
    recommendedValue: 'aspect',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'aspect', label: 'Preserve Aspect Ratio' },
      { value: 'stretch', label: 'Stretch to Window' },
      { value: 'integer', label: 'Integer Pixel Scale' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'scaling_mode',
    description: 'Controls letterbox vs full-panel stretch when output aspect differs.',
  },
  {
    key: 'taa',
    label: 'Fallback Temporal AA',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'high',
    recommendedValue: 'medium',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Upscaling',
    iniKey: 'taa',
    description: 'Used only when Upscaler is set to Off.',
  },

  // =========================================================================
  // 3. Camera & FOV (5 items)
  // =========================================================================
  {
    key: 'first_person',
    label: 'Default First-Person Mode',
    group: 'Camera & FOV',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Camera',
    iniKey: 'first_person',
    description: 'Starts on-foot camera in first-person perspective.',
  },
  {
    key: 'fov_tp_foot',
    label: '3rd-Person On-Foot FOV',
    group: 'Camera & FOV',
    kind: 'slider',
    defaultValue: '75',
    recommendedValue: '75',
    min: 55,
    max: 110,
    step: 1,
    unit: '°',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Camera',
    iniKey: 'fov_tp_foot',
    description: 'Horizontal FOV while on foot in 3rd-person. Wider values increase frustum draw count.',
  },
  {
    key: 'fov_tp_vehicle',
    label: '3rd-Person Vehicle FOV',
    group: 'Camera & FOV',
    kind: 'slider',
    defaultValue: '80',
    recommendedValue: '78',
    min: 55,
    max: 115,
    step: 1,
    unit: '°',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Camera',
    iniKey: 'fov_tp_vehicle',
    description: 'Horizontal chase-camera FOV while driving.',
  },
  {
    key: 'fov_fp_foot',
    label: '1st-Person On-Foot FOV',
    group: 'Camera & FOV',
    kind: 'slider',
    defaultValue: '85',
    recommendedValue: '85',
    min: 60,
    max: 115,
    step: 1,
    unit: '°',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Camera',
    iniKey: 'fov_fp_foot',
    description: 'First-person weapon and world horizontal field of view.',
  },
  {
    key: 'fov_fp_vehicle',
    label: '1st-Person Cockpit FOV',
    group: 'Camera & FOV',
    kind: 'slider',
    defaultValue: '82',
    recommendedValue: '80',
    min: 60,
    max: 115,
    step: 1,
    unit: '°',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Camera',
    iniKey: 'fov_fp_vehicle',
    description: 'Interior dashboard camera field of view.',
  },

  // =========================================================================
  // 4. World & LOD (11 items incl. LARP_SUBRENDER_WORKERS)
  // =========================================================================
  {
    key: 'draw_scale',
    label: 'World Draw Distance Scale',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '0.85',
    recommendedValue: '0.75',
    recommended: true,
    min: 0.4,
    max: 1.5,
    step: 0.05,
    unit: '×',
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'World',
    iniKey: 'draw_scale',
    description: 'Global multiplier for static mesh LOD transition rings.',
  },
  {
    key: 'crowd_density',
    label: 'Pedestrian Crowd Density',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '0.65',
    recommendedValue: '0.50',
    recommended: true,
    min: 0.1,
    max: 1.25,
    step: 0.05,
    unit: '×',
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'World',
    iniKey: 'crowd_density',
    description: 'Controls AI skeletal animation and cloth worker CPU load.',
  },
  {
    key: 'traffic_density',
    label: 'Vehicle Traffic Density',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '0.65',
    recommendedValue: '0.50',
    min: 0.1,
    max: 1.25,
    step: 0.05,
    unit: '×',
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'World',
    iniKey: 'traffic_density',
    description: 'Controls active physics wheeled vehicles and headlight shadow casters.',
  },
  {
    key: 'lod_scale',
    label: 'Object Detail Distance',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'default',
    recommendedValue: '0.5',
    options: [
      { value: 'default', label: 'Default' },
      ...['0.25', '0.5', '0.75', '1', '1.5', '2', '4'].map(value => ({ value, label: value + '×' })),
    ],
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'World',
    iniKey: 'lod_scale',
    description: 'Scales triangle density across mid-field city blocks.',
  },
  {
    key: 'small_cull_threshold',
    label: 'Small Prop Screen-Size Cull',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '2.0',
    recommendedValue: '3.0',
    min: 0.5,
    max: 6.0,
    step: 0.25,
    unit: 'px',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'World',
    iniKey: 'small_cull_threshold',
    description: 'Minimum projected pixel radius before clutter meshes are culled.',
  },
  {
    key: 'imposter_quality',
    label: 'Distant Octahedral Imposters',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'reset',
    perfImpact: 'Medium',
    iniSection: 'World',
    iniKey: 'imposter_quality',
    description: 'Atlas resolution for far-horizon building and palm tree imposters.',
  },
  {
    key: 'vehicle_lod_bias',
    label: 'Vehicle Mesh LOD Bias',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '0.0',
    recommendedValue: '0.25',
    min: -0.5,
    max: 1.0,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'World',
    iniKey: 'vehicle_lod_bias',
    description: 'Positive bias shifts traffic cars to simpler wheel/interior meshes earlier.',
  },
  {
    key: 'vehicle_hd_count',
    label: 'Max High-Detail Vehicles',
    group: 'World & LOD',
    kind: 'slider',
    defaultValue: '12',
    recommendedValue: '8',
    min: 2,
    max: 32,
    step: 1,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'World',
    iniKey: 'vehicle_hd_count',
    description: 'Maximum nearby vehicles rendered with full cockpit & brake caliper geometry.',
  },
  {
    key: 'damage_models_enabled',
    label: 'Deformable Vehicle Mesh',
    group: 'World & LOD',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'reset',
    perfImpact: 'Low',
    iniSection: 'World',
    iniKey: 'damage_models_enabled',
    description: 'Enables per-vertex collision displacement targets.',
  },
  {
    key: 'grass_lod',
    label: 'Procedural Grass Density & Range',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'World',
    iniKey: 'grass_lod',
    description: 'Controls instanced blade count in wetlands and highway medians.',
  },
  {
    key: 'LARP_SUBRENDER_WORKERS',
    label: 'Subrender Command Workers',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'default',
    recommendedValue: '6',
    recommended: true,
    options: [
      { value: 'default', label: 'Default (Auto)' },
      ...['4', '5', '6', '7', '8', '12'].map(value => ({ value, label: value + ' Threads' })),
    ],
    applyTiming: 'start',
    perfImpact: 'High',
    iniSection: 'LauncherEnv',
    iniKey: 'subrender_workers',
    envVar: 'LARP_SUBRENDER_WORKERS',
    description: 'Parallel D3D12 command-list recording worker threads.',
  },

  // =========================================================================
  // 5. Shadows & RT (16 items)
  // =========================================================================
  {
    key: 'nvapi_cvv',
    label: 'NVAPI CPU-Visible VRAM Pool',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'default',
    recommendedValue: 'default',
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'RayTracing',
    iniKey: 'nvapi_cvv',
    description: 'Places dynamic BVH upload buffers in ReBAR CPU-visible VRAM.',
  },
  {
    key: 'rt_directional_shadows',
    label: 'RT Sun & Moon Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    recommended: true,
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'RayTracing',
    iniKey: 'rt_directional_shadows',
    description: 'Ray-traced variable penumbra sun shadows. High BVH traversal cost.',
  },
  {
    key: 'rt_local_shadows',
    label: 'RT Local Point/Spot Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'RayTracing',
    iniKey: 'rt_local_shadows',
    description: 'Ray-traced neon sign, streetlamp, and vehicle headlight shadows.',
  },
  {
    key: 'rt_lod_light_shadows',
    label: 'RT Distant Light Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'reset',
    perfImpact: 'High',
    iniSection: 'RayTracing',
    iniKey: 'rt_lod_light_shadows',
    description: 'Extends ray-traced shadow casting to LOD1/LOD2 proxy geometry.',
  },
  {
    key: 'rt_dynamic_shadows',
    label: 'RT Skinned Character Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'reset',
    perfImpact: 'High',
    iniSection: 'RayTracing',
    iniKey: 'rt_dynamic_shadows',
    description: 'Includes animated pedestrian BLAS rebuilds every frame.',
  },
  {
    key: 'bvh_quality',
    label: 'Acceleration Structure (BVH) Tier',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'default',
    recommendedValue: 'default',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'start',
    perfImpact: 'High',
    iniSection: 'RayTracing',
    iniKey: 'bvh_quality',
    description: 'Controls TLAS instance radius and compaction frequency.',
  },
  {
    key: 'directional_shadows',
    label: 'Cascaded Sun Shadow Resolution',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'medium',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Shadows',
    iniKey: 'directional_shadows',
    description: 'Shadowmap cascade atlas size (1024px–4096px).',
  },
  {
    key: 'local_shadows',
    label: 'Local Shadow Atlas Quality',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Shadows',
    iniKey: 'local_shadows',
    description: 'Cached spot/point shadow tile resolution.',
  },
  {
    key: 'screen_space_shadows',
    label: 'Contact Screen-Space Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Shadows',
    iniKey: 'screen_space_shadows',
    description: 'Short-range depth-buffer raymarch for fine ground contact.',
  },
  {
    key: 'alpha_shadows',
    label: 'Foliage Alpha-Tested Shadows',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'alpha_shadows',
    description: 'Controls palm frond cutout evaluation in outer shadow cascades.',
  },
  {
    key: 'grass_shadows',
    label: 'Grass Blade Shadow Casting',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'grass_shadows',
    description: 'Renders instanced grass into cascade 0.',
  },
  {
    key: 'long_shadows',
    label: 'Golden-Hour Long Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'long_shadows',
    description: 'Low-angle sun horizon shadow frustum extension.',
  },
  {
    key: 'particle_shadows',
    label: 'Translucent Smoke & Dust Shadows',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'low',
    recommendedValue: 'off',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'particle_shadows',
    description: 'Fourier opacity shadow maps for tire smoke and explosions.',
  },
  {
    key: 'soft_shadows',
    label: 'PCSS Shadow Filtering',
    group: 'Shadows & RT',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'soft_shadows',
    description: 'Poisson disk tap count for cascade penumbra softening.',
  },
  {
    key: 'height_map_shadows',
    label: 'Terrain Heightfield Far Shadows',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Shadows',
    iniKey: 'height_map_shadows',
    description: 'Cheap clipmap height trace beyond cascade 3.',
  },
  {
    key: 'async_compute_enabled',
    label: 'D3D12 Async Compute Queue',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'Shadows',
    iniKey: 'async_compute_enabled',
    description: 'Overlaps light culling and SSAO with shadow depth rasterization.',
  },

  // =========================================================================
  // 6. Lighting & Volumetrics (14 items incl. LARP_DSP_CONVOLVE)
  // =========================================================================
  {
    key: 'exposure',
    label: 'Auto-Exposure Bias (EV)',
    group: 'Lighting & Volumetrics',
    kind: 'slider',
    defaultValue: '0.0',
    recommendedValue: '0.0',
    min: -2.0,
    max: 2.0,
    step: 0.1,
    unit: ' EV',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Lighting',
    iniKey: 'exposure',
    description: 'Histogram eye-adaptation EV compensation.',
  },
  {
    key: 'global_illumination_quality',
    label: 'Global Illumination (Probe / RTGI)',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    recommended: true,
    options: QUALITY_OPTS,
    applyTiming: 'reset',
    perfImpact: 'Extreme',
    iniSection: 'Lighting',
    iniKey: 'global_illumination_quality',
    description: 'Controls radiance probe update rate and indoor bounce fidelity.',
  },
  {
    key: 'reflection_quality',
    label: 'World Reflections (SSR / Hybrid RT)',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'reset',
    perfImpact: 'High',
    iniSection: 'Lighting',
    iniKey: 'reflection_quality',
    description: 'Wet road and storefront glossy reflection ray budget.',
  },
  {
    key: 'volumetrics_quality',
    label: 'Volumetric Fog & Godrays',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    recommended: true,
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Lighting',
    iniKey: 'volumetrics_quality',
    description: 'Froxel volume grid Z-slice density.',
  },
  {
    key: 'volumetrics_lighting_quality',
    label: 'Volumetric Local Light Injection',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Lighting',
    iniKey: 'volumetrics_lighting_quality',
    description: 'Scatters neon and streetlight cones into humid night air.',
  },
  {
    key: 'volumetrics_raymarch_resolution_unclamped',
    label: 'Unclamped Volumetric Raymarch',
    group: 'Lighting & Volumetrics',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Lighting',
    iniKey: 'volumetrics_raymarch_resolution_unclamped',
    description: 'Disables half-res clamp at 4K. Leave Off unless benchmarking.',
  },
  {
    key: 'lighting_quality',
    label: 'Clustered Direct Lighting Tier',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'medium',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Lighting',
    iniKey: 'lighting_quality',
    description: 'Maximum lights evaluated per clustered shading tile.',
  },
  {
    key: 'mirror_quality',
    label: 'Vehicle & Interior Planar Mirrors',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Lighting',
    iniKey: 'mirror_quality',
    description: 'Rear-view mirror render target resolution and draw distance.',
  },
  {
    key: 'ssro_sample_count',
    label: 'Ambient Occlusion (GTAO) Samples',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Lighting',
    iniKey: 'ssro_sample_count',
    description: 'Horizon-based diffuse/specular occlusion slice count.',
  },
  {
    key: 'subsurface_scatter_quality',
    label: 'Skin & Foliage Subsurface Scattering',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'high',
    recommendedValue: 'medium',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Lighting',
    iniKey: 'subsurface_scatter_quality',
    description: 'Separable Burley SSS diffusion profile accuracy.',
  },
  {
    key: 'alpha_transmission',
    label: 'Stained Glass & Canopy Transmission',
    group: 'Lighting & Volumetrics',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Lighting',
    iniKey: 'alpha_transmission',
    description: 'Tinted light transmission through thin translucent surfaces.',
  },
  {
    key: 'timecycle_quality',
    label: 'Weather & Timecycle LUT Precision',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'high',
    recommendedValue: 'medium',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Lighting',
    iniKey: 'timecycle_quality',
    description: 'Atmospheric scattering LUT update cadence (pairs with Dynamic Weather Fix).',
  },
  {
    key: 'transfer_queues_enabled',
    label: 'Async PCIe Copy Queue',
    group: 'Lighting & Volumetrics',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Lighting',
    iniKey: 'transfer_queues_enabled',
    description: 'Uses dedicated DMA copy engine for probe & mipmap uploads.',
  },
  {
    key: 'LARP_DSP_CONVOLVE',
    label: 'Audio Convolution Reverb',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'default',
    recommendedValue: 'dry',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'dry', label: 'Dry (keep routed audio)' },
      { value: 'off', label: 'Off (silence routed audio)' },
      { value: 'on', label: 'On (Full Acoustic IR)' },
    ],
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'LauncherEnv',
    iniKey: 'dsp_convolve',
    envVar: 'LARP_DSP_CONVOLVE',
    description: 'Disabling acoustic impulse-response convolution frees CPU headroom on 6/8-core chips.',
  },

  // =========================================================================
  // 7. Textures & Streaming (24 items: 11 core + 13 tex_lod_scale_* sliders)
  // =========================================================================
  {
    key: 'stream_budget',
    label: 'VRAM Texture Stream Budget',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'auto',
    recommendedValue: 'auto',
    recommended: true,
    options: [
      { value: 'default', label: 'Default (Auto)' },
      { value: 'auto', label: 'Auto (70% Free VRAM)' },
      { value: '2048', label: '2048 MiB (6 GB GPU)' },
      { value: '2500', label: '2500 MiB' },
      { value: '3072', label: '3072 MiB (8 GB GPU)' },
      { value: '4096', label: '4096 MiB' },
      { value: '4608', label: '4608 MiB (12 GB GPU)' },
      { value: '6144', label: '6144 MiB (16+ GB GPU)' },
    ],
    applyTiming: 'start',
    perfImpact: 'Extreme',
    iniSection: 'LauncherEnv',
    iniKey: 'stream_budget',
    envVar: 'LARP_STREAM_BUDGET_MB',
    description: 'Residency pool cap. Over-allocating triggers PCIe paging stutter.',
  },
  {
    key: 'texture_detail',
    label: 'Streamed Texture Detail',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'default',
    recommendedValue: '1 level down',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'full', label: 'Full' },
      { value: '1 level down', label: '1 level down' },
      { value: '2 levels down', label: '2 levels down' },
    ],
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Textures',
    iniKey: 'texture_detail',
    description: 'Top mip level permitted into the residency heap.',
  },
  {
    key: 'texture_quality',
    label: 'Anisotropic Filtering',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: '8x',
    recommendedValue: '8x',
    options: [
      { value: 'default', label: 'Default' },
      { value: '2x', label: '2× Aniso' },
      { value: '4x', label: '4× Aniso' },
      { value: '8x', label: '8× Aniso' },
      { value: '16x', label: '16× Aniso' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Textures',
    iniKey: 'texture_quality',
    description: 'Oblique road and sidewalk surface sharpness.',
  },
  {
    key: 'texture_streaming_quality',
    label: 'Streamer Prefetch Aggressiveness',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'medium',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'texture_streaming_quality',
    description: 'Velocity-based mip prediction lookahead window.',
  },
  {
    key: 'max_tex_upgrades_per_frame',
    label: 'Max Mip Upgrades / Frame',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '16',
    recommendedValue: '12',
    min: 4,
    max: 64,
    step: 2,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'max_tex_upgrades_per_frame',
    description: 'Caps frame-time spikes when entering dense districts at high speed.',
  },
  {
    key: 'manual_mip_bias',
    label: 'Global Sampler Mip Bias',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '0.0',
    recommendedValue: '0.0',
    min: -1.0,
    max: 1.5,
    step: 0.1,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'manual_mip_bias',
    description: 'Additional sampler LOD offset (0.0 preserves native upscaler mip hook).',
  },
  {
    key: 'decoration_resolution_shift',
    label: 'Signage & Graffiti Mip Shift',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '0',
    recommendedValue: '1',
    min: 0,
    max: 3,
    step: 1,
    applyTiming: 'reset',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'decoration_resolution_shift',
    description: 'Drops street poster/decal top mips by N powers of two to save VRAM.',
  },
  {
    key: 'entity_tex_limit_ped',
    label: 'Entity Pool · Pedestrian Textures',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '512',
    recommendedValue: '384',
    min: 128,
    max: 1024,
    step: 64,
    unit: ' MB',
    applyTiming: 'reset',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'entity_tex_limit_ped',
    description: 'Dedicated sub-budget for unique crowd clothing variations.',
  },
  {
    key: 'entity_tex_limit_vehicle',
    label: 'Entity Pool · Vehicle Liveries',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '512',
    recommendedValue: '384',
    min: 128,
    max: 1024,
    step: 64,
    unit: ' MB',
    applyTiming: 'reset',
    perfImpact: 'Medium',
    iniSection: 'Textures',
    iniKey: 'entity_tex_limit_vehicle',
    description: 'Dedicated sub-budget for vehicle paint, dirt, and interior trim.',
  },
  {
    key: 'entity_tex_limit_prop',
    label: 'Entity Pool · Dynamic Props',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '256',
    recommendedValue: '192',
    min: 64,
    max: 512,
    step: 32,
    unit: ' MB',
    applyTiming: 'reset',
    perfImpact: 'Low',
    iniSection: 'Textures',
    iniKey: 'entity_tex_limit_prop',
    description: 'Sub-budget for physics-interactive street props.',
  },
  {
    key: 'entity_tex_limit_world',
    label: 'Entity Pool · World Architecture',
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '1536',
    recommendedValue: '1280',
    min: 512,
    max: 4096,
    step: 128,
    unit: ' MB',
    applyTiming: 'reset',
    perfImpact: 'High',
    iniSection: 'Textures',
    iniKey: 'entity_tex_limit_world',
    description: 'Primary pool for city building facades and interiors.',
  },
  ...TEX_LOD_TARGETS.map<F10ItemSchema>((item) => ({
    key: `tex_lod_scale_${item.suffix}`,
    label: item.label,
    group: 'Textures & Streaming',
    kind: 'slider',
    defaultValue: '1.0',
    recommendedValue: '0.85',
    min: 0.25,
    max: 2.0,
    step: 0.05,
    unit: '×',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Textures',
    iniKey: `tex_lod_scale_${item.suffix}`,
    description: `Category mip distance multiplier for ${item.label.toLowerCase()}.`,
  })),

  // =========================================================================
  // 8. Water, Foliage & Adv. (24 items)
  // =========================================================================
  {
    key: 'water_quality',
    label: 'Ocean & Canal Shader Tier',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Advanced',
    iniKey: 'water_quality',
    description: 'Master FFT ocean spectrum and shoreline refraction quality.',
  },
  {
    key: 'water_lighting_quality',
    label: 'Water Subsurface Scattering',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'water_lighting_quality',
    description: 'Turquoise wave crest light transmission.',
  },
  {
    key: 'water_reflection_res',
    label: 'Water Reflection Resolution',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'half',
    recommendedValue: 'quarter',
    options: [
      { value: 'default', label: 'Default' },
      { value: 'quarter', label: 'Quarter Res (1/4)' },
      { value: 'half', label: 'Half Res (1/2)' },
      { value: 'full', label: 'Full Res (1:1)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'water_reflection_res',
    description: 'Internal buffer scale for water surface reflections.',
  },
  {
    key: 'water_ssr',
    label: 'Water Screen-Space Reflections',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'true',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Advanced',
    iniKey: 'water_ssr',
    description: 'Hierarchical Z-buffer trace across canals and ocean.',
  },
  {
    key: 'water_simulation',
    label: 'Interactive Boat Wake Simulation',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'water_simulation',
    description: ' shallow-water solver grid resolution around watercraft.',
  },
  {
    key: 'water_wave_detail',
    label: 'FFT Wave Cascade Count',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Advanced',
    iniKey: 'water_wave_detail',
    description: 'Number of inverse-FFT capillary wave cascades.',
  },
  {
    key: 'water_tessellation',
    label: 'Water Mesh Hardware Tessellation',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'water_tessellation',
    description: 'Hull/Domain shader subdivision near camera.',
  },
  {
    key: 'tree_quality',
    label: 'Canopy & Palm Mesh Quality',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'tree_quality',
    description: 'Wind-bent branch hierarchy detail.',
  },
  {
    key: 'tree_tessellation',
    label: 'Tree Bark Displacement',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'tree_tessellation',
    description: 'Close-range trunk silhouette tessellation.',
  },
  {
    key: 'particles_quality',
    label: 'GPU Particle Simulation Budget',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'particles_quality',
    description: 'Sparks, rain splashes, and debris emitter counts.',
  },
  {
    key: 'particle_lighting',
    label: 'Lit Translucent Particles',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'particle_lighting',
    description: 'Per-particle clustered light evaluation.',
  },
  {
    key: 'decals_quality',
    label: 'Bullet, Tire & Mud Decals',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'high',
    recommendedValue: 'medium',
    options: QUALITY_OPTS,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Advanced',
    iniKey: 'decals_quality',
    description: 'Deferred decal ring-buffer lifetime and max count.',
  },
  {
    key: 'deepsurface_quality',
    label: 'Mud & Sand Deep Deformation',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'deepsurface_quality',
    description: 'Persistent tire rut heightfield displacement.',
  },
  {
    key: 'tessellation_quality',
    label: 'World Surface Tessellation',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'tessellation_quality',
    description: 'Cobblestone and roof tile subdivision factor.',
  },
  {
    key: 'pom_enabled',
    label: 'Parallax Occlusion Mapping (POM)',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'pom_enabled',
    description: 'Per-pixel heightmap raymarch on brick walls and rubble.',
  },
  {
    key: 'fur_quality',
    label: 'Wildlife Shell Fur',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Advanced',
    iniKey: 'fur_quality',
    description: 'Shell count on fauna.',
  },
  {
    key: 'hair_budget',
    label: 'Strand Hair Primitives Budget',
    group: 'Water, Foliage & Adv.',
    kind: 'select',
    defaultValue: 'medium',
    recommendedValue: 'low',
    options: QUALITY_OFF_OPTS,
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Advanced',
    iniKey: 'hair_budget',
    description: 'Visibility-buffer strand count on hero characters.',
  },
  {
    key: 'hair_simulation',
    label: 'Strand Hair Physics Solver',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'true',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Advanced',
    iniKey: 'hair_simulation',
    description: 'Compute spring-constraint solver for character hair.',
  },
  {
    key: 'motion_blur',
    label: 'Per-Object & Camera Motion Blur',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'motion_blur',
    description: 'Shutter velocity gather pass.',
  },
  {
    key: 'motion_blur_limit',
    label: 'Motion Blur Max Tile Velocity',
    group: 'Water, Foliage & Adv.',
    kind: 'slider',
    defaultValue: '16',
    recommendedValue: '8',
    min: 0,
    max: 32,
    step: 2,
    unit: 'px',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'motion_blur_limit',
    description: 'Maximum blur kernel radius in pixels.',
  },
  {
    key: 'motion_blur_scale',
    label: 'Motion Blur Shutter Scale',
    group: 'Water, Foliage & Adv.',
    kind: 'slider',
    defaultValue: '0.5',
    recommendedValue: '0.0',
    min: 0,
    max: 1,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'motion_blur_scale',
    description: 'Scales camera angular velocity contribution.',
  },
  {
    key: 'lens_flare_shift',
    label: 'Anamorphic Lens Flare Intensity',
    group: 'Water, Foliage & Adv.',
    kind: 'slider',
    defaultValue: '0.5',
    recommendedValue: '0.35',
    min: 0,
    max: 1,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'lens_flare_shift',
    description: 'Headlight and sun optical ghost intensity.',
  },
  {
    key: 'sharpen_intensity',
    label: 'Final Tonemap Sharpen',
    group: 'Water, Foliage & Adv.',
    kind: 'slider',
    defaultValue: '0.15',
    recommendedValue: '0.15',
    min: 0,
    max: 1,
    step: 0.05,
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'sharpen_intensity',
    description: 'Post-tonemap filmic micro-contrast.',
  },
  {
    key: 'chromatic_aberration',
    label: 'Lens Chromatic Fringe',
    group: 'Water, Foliage & Adv.',
    kind: 'toggle',
    defaultValue: 'false',
    recommendedValue: 'false',
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'PostProcess',
    iniKey: 'chromatic_aberration',
    description: 'Edge spectral shift in post-processing.',
  },
]

export function buildDefaultF10Values(): F10Values {
  const out: F10Values = {}
  for (const item of F10_SCHEMA) {
    out[item.key] = item.defaultValue
  }
  return out
}

export interface HardwarePresetContext {
  vramTotalGb: number
  systemRamGb: number
  gpuVendor: 'nvidia' | 'amd' | 'intel' | 'unknown'
  cpuThreads?: number
  mfgReady?: boolean
}

export function resolveAutoTier(
  hw?: HardwarePresetContext,
): 'low-spec' | 'balanced' | 'high-1440p' {
  if (!hw) return 'balanced'
  if (hw.vramTotalGb >= 12 && hw.systemRamGb >= 24) return 'high-1440p'
  const threads = hw.cpuThreads ?? 8
  if (hw.vramTotalGb >= 8 && hw.systemRamGb >= 16 && threads >= 12) return 'balanced'
  if (hw.vramTotalGb <= 8 || hw.systemRamGb <= 16) return 'low-spec'
  return 'balanced'
}

export function buildPresetF10Values(
  preset: SpecPresetId,
  hw?: HardwarePresetContext,
): F10Values {
  const base = buildDefaultF10Values()
  const effective = preset === 'auto' ? resolveAutoTier(hw) : preset
  const upscaler = hw && hw.gpuVendor !== 'nvidia' ? 'fsr3' : 'dlss'
  const tightVram = !hw || hw.vramTotalGb <= 8
  const fastCpu = (hw?.cpuThreads ?? 8) >= 12
  const enableDlssg = Boolean(hw?.gpuVendor === 'nvidia' && hw?.mfgReady)

  // Benchmark-verified clean defaults across all tiers (no lighting-flicker overrides).
  base.stream_budget = 'auto'
  base.bvh_quality = 'low'
  base.rt_dynamic_shadows = 'default'
  base.rt_lod_light_shadows = 'default'
  base.rt_directional_shadows = 'default'
  base.ssro_sample_count = 'default'
  base.async_compute_enabled = 'default'
  base.taa = '0'
  base.sync_interval = '0'
  base.motion_blur = 'off'
  base.dlss_rr = tightVram ? 'off' : 'default'
  base.frame_generator = enableDlssg ? 'dlss' : 'default'
  base.frame_generation = enableDlssg ? '2x' : 'off'
  base.reflex = hw?.gpuVendor === 'nvidia' ? 'on' : 'default'
  base.upscaler = upscaler

  if (effective === 'low-spec') {
    base.console = 'series-s'
    base.resolution = '1920x1080'
    base.frame_rate = '30'
    base.desired_fps = '30'
    base.upscaler_mode = preset === 'auto' ? 'balanced' : 'performance'
    base.graphics_quality_preset = '1'
    base.global_illumination_quality = 'medium'
    base.lighting_quality = 'low'
    base.directional_shadow_quality = 'low'
    base.local_shadow_quality = 'low'
    base.reflection_quality = 'low'
    base.mirror_quality = 'low'
    base.particle_quality = 'low'
    base.subsurface_scatter_quality = 'low'
    base.volumetrics_quality = 'low'
    base.water_quality = 'low'
    base.water_lighting_quality = 'low'
    base.water_simulation_quality = 'low'
    base.water_surface_wave_sim_quality = 'low'
    base.texture_detail = '1 level down'
    base.texture_quality = 'high'
    base.ped_max_texture_quality = 'low'
    base.ped_prop_max_texture_quality = 'low'
    base.vehicle_max_texture_quality = 'low'
    base.lod_scale = '0.5'
    base.grass_lod = '0.5'
    base.small_cull_threshold = '2'
    base.rt_local_shadows = 'low'
    base.shadow_soft_shadows = 'low'
  } else if (effective === 'balanced') {
    base.console = 'series-s'
    base.resolution = '1920x1080'
    base.frame_rate = fastCpu ? '40' : '30'
    base.desired_fps = fastCpu ? '40' : '30'
    base.upscaler_mode = 'balanced'
    base.graphics_quality_preset = tightVram ? '2' : '1'
    base.global_illumination_quality = 'medium'
    base.lighting_quality = 'medium'
    base.directional_shadow_quality = 'medium'
    base.local_shadow_quality = 'low'
    base.reflection_quality = 'low'
    base.shadow_soft_shadows = 'low'
    base.particle_quality = 'low'
    base.volumetrics_quality = 'low'
    base.water_quality = 'low'
    base.water_simulation_quality = 'low'
    base.water_surface_wave_sim_quality = 'low'
    base.texture_detail = tightVram ? '1 level down' : 'full'
    base.texture_quality = 'high'
    if (tightVram) {
      base.ped_max_texture_quality = 'low'
      base.ped_prop_max_texture_quality = 'low'
      base.vehicle_max_texture_quality = 'low'
    }
    base.lod_scale = tightVram ? '0.5' : '0.75'
  } else if (effective === 'high-1440p') {
    base.console = 'series-x'
    base.resolution = '2560x1440'
    base.frame_rate = '60'
    base.desired_fps = '60'
    base.upscaler_mode = 'quality'
    base.graphics_quality_preset = '2'
    base.global_illumination_quality = 'medium'
    base.directional_shadow_quality = 'medium'
    base.local_shadow_quality = 'low'
    base.reflection_quality = 'low'
    base.volumetrics_quality = 'low'
    base.water_quality = 'low'
    base.texture_detail = 'full'
    base.texture_quality = 'high'
    base.lod_scale = '1'
  }
  return base
}

export function countModifiedF10(values: F10Values): number {
  let count = 0
  for (const item of F10_SCHEMA) {
    const cur = values[item.key]
    if (cur !== undefined && cur !== 'default' && cur !== item.defaultValue) {
      count++
    }
  }
  return count
}

const RES_QUICK_TO_F10: Record<LauncherSettings['resolution'], string> = {
  '720p': '1280x720',
  '936p': '1664x936',
  '1080p': '1920x1080',
  '1440p': '2560x1440',
  '3440x1440': '3440x1440',
  '4k': '3840x2160',
}

const F10_TO_RES_QUICK: Record<string, LauncherSettings['resolution']> = {
  '1280x720': '720p',
  '1664x936': '936p',
  '1920x1080': '1080p',
  '2560x1440': '1440p',
  '3440x1440': '3440x1440',
  '3840x2160': '4k',
}

export function applyQuickDockToF10(
  currentF10: F10Values,
  settings: LauncherSettings,
  previous?: LauncherSettings,
): F10Values {
  const next = { ...currentF10 }
  if (previous) {
    // A quick control can represent fewer values than F10. Preserve all
    // unrelated advanced rows, including explicit resets and custom modes.
    const projected = applyQuickDockToF10(currentF10, settings)
    const fields: [keyof LauncherSettings, string[]][] = [
      ['resolution', ['resolution']], ['consoleProfile', ['console']],
      ['displayMode', ['display_mode']], ['fpsCap', ['frame_rate', 'desired_fps']],
      ['upscaler', ['upscaler', 'upscaler_mode']], ['fgBackend', ['frame_generator']],
      ['dlssRayReconstruction', ['dlss_rr']], ['nvapiCpuVisibleVram', ['nvapi_cvv']],
    ]
    for (const [field, keys] of fields) {
      if (settings[field] !== previous[field]) {
        for (const key of keys) next[key] = projected[key]
      }
    }
    return next
  }
  next.frame_generator = settings.fgBackend === 'auto' ? 'default' : settings.fgBackend
  next.dlss_rr = settings.dlssRayReconstruction ? 'on' : 'off'
  next.nvapi_cvv = settings.nvapiCpuVisibleVram ? 'on' : 'off'
  next.resolution = RES_QUICK_TO_F10[settings.resolution] ?? '1920x1080'
  next.console = settings.consoleProfile
  next.display_mode = settings.displayMode
  next.frame_rate = settings.fpsCap === 0 ? 'default' : String(settings.fpsCap)
  if (settings.fpsCap === 30 || settings.fpsCap === 40 || settings.fpsCap === 60) {
    next.desired_fps = String(settings.fpsCap)
  } else {
    next.desired_fps = 'default'
  }
  if (next.rt_directional_shadows === 'true' || next.rt_directional_shadows === 'false') {
    next.rt_directional_shadows = 'default'
  }

  switch (settings.upscaler) {
    case 'dlss-perf':
      next.upscaler = 'dlss'
      next.upscaler_mode = 'performance'
      break
    case 'dlss-balanced':
      next.upscaler = 'dlss'
      next.upscaler_mode = 'balanced'
      break
    case 'dlss-quality':
      next.upscaler = 'dlss'
      next.upscaler_mode = 'quality'
      break
    case 'dlaa':
      next.upscaler = 'dlss'
      next.upscaler_mode = 'dlaa'
      break
    case 'fsr3-perf':
      next.upscaler = 'fsr3'
      next.upscaler_mode = 'performance'
      break
    case 'fsr3-balanced':
      next.upscaler = 'fsr3'
      next.upscaler_mode = 'balanced'
      break
    case 'fsr3-quality':
      next.upscaler = 'fsr3'
      next.upscaler_mode = 'quality'
      break
    case 'off':
      next.upscaler = 'off'
      break
  }
  return next
}

export function deriveQuickDockPatchFromF10(
  key: string,
  value: string,
  allF10: F10Values,
): Partial<LauncherSettings> {
  const patch: Partial<LauncherSettings> = { specPreset: 'custom' }
  if (key === 'frame_generator') {
    patch.fgBackend = value === 'default' ? 'auto' : value as LauncherSettings['fgBackend']
  }
  if (key === 'dlss_rr') patch.dlssRayReconstruction = value === 'on'
  if (key === 'nvapi_cvv') patch.nvapiCpuVisibleVram = value === 'on'
  if (key === 'resolution' && F10_TO_RES_QUICK[value]) {
    patch.resolution = F10_TO_RES_QUICK[value]
  }
  if (key === 'console' && (value === 'series-s' || value === 'series-x')) {
    patch.consoleProfile = value
  }
  if (
    key === 'display_mode' &&
    (value === 'borderless' || value === 'windowed' || value === 'fullscreen')
  ) {
    patch.displayMode = value
  }
  if (key === 'frame_rate') {
    const num = value === 'default' ? 0 : Number(value)
    if ([0, 30, 40, 60, 90, 120, 144, 1000].includes(num)) {
      patch.fpsCap = num as LauncherSettings['fpsCap']
    }
  }
  if (key === 'upscaler' || key === 'upscaler_mode') {
    const up = key === 'upscaler' ? value : allF10.upscaler
    const mode = key === 'upscaler_mode' ? value : allF10.upscaler_mode
    if (up === 'off') patch.upscaler = 'off'
    else if (up === 'dlss') {
      if (mode === 'performance') patch.upscaler = 'dlss-perf'
      else if (mode === 'quality') patch.upscaler = 'dlss-quality'
      else if (mode === 'dlaa') patch.upscaler = 'dlaa'
      else patch.upscaler = 'dlss-balanced'
    } else if (up === 'fsr3') {
      if (mode === 'performance') patch.upscaler = 'fsr3-perf'
      else if (mode === 'quality') patch.upscaler = 'fsr3-quality'
      else patch.upscaler = 'fsr3-balanced'
    }
  }
  return patch
}

export function serializeSettingsIni(
  values: F10Values,
  settings: LauncherSettings,
): string {
  const bySection = new Map<string, string[]>()
  for (const item of F10_SCHEMA) {
    const val = values[item.key] ?? item.defaultValue
    const list = bySection.get(item.iniSection) ?? []
    list.push(`${item.iniKey} = ${val}`)
    bySection.set(item.iniSection, list)
  }

  const lines: string[] = [
    '; DarlingLucia Runtime Configuration (settings.ini)',
    `; Generated by DarlingLucia Launcher — Active Build ${settings.activeBuildVersion}`,
    `; Dynamic Weather Fix = ${settings.dynamicWeatherFix} | Skip Intro = ${settings.skipIntro} | DLSS Preset = ${settings.dlssPreset}`,
    '',
    '[Startup]',
    `skip_intro = ${settings.skipIntro}`,
    '',
  ]

  for (const [section, entries] of bySection.entries()) {
    lines.push(`[${section}]`)
    lines.push(...entries)
    lines.push('')
  }

  return lines.join('\n')
}
