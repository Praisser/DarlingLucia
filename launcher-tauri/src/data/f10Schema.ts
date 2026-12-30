import type {
  F10Group,
  F10ItemSchema,
  F10Option,
  F10Values,
  LauncherSettings,
  SpecPresetId,
} from '@/types/launcher'

const DENS = ['0%', '10%', '25%', '40%', '50%', '65%', '75%', '85%', '100%', '125%', '150%']
const DRAW = ['20%', '30%', '40%', '50%', '60%', '70%', '80%', '90%', '100%', '125%', '150%']
const FOV_C = ['80', '85', '90', '95', '100', '105', '110', '115', '120']
const GAMMA_C = ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '10', '11', '12', '13', '14', '15', '16', '17', '18', '19', '20', '21', '22', '23', '24', '25', '26', '27', '28', '29', '30']
const LOD_C = ['0.25', '0.5', '0.75', '1', '1.5', '2', '4']
const N03 = ['0', '1', '2', '3']
const N04 = ['0', '1', '2', '3', '4']
const Q = ['low', 'medium', 'high', 'ultra']
const SW = ['off', 'on']

// A row of the game's own settings table (the launcher's backend holds the same
// keys and choices). `default` leaves the game's value alone.
function gameRow(
  key: string,
  label: string,
  group: F10Group,
  applyTiming: F10ItemSchema['applyTiming'],
  perfImpact: F10ItemSchema['perfImpact'],
  choices: string[],
  description: string,
  recommended = false,
): F10ItemSchema {
  return {
    key, label, group, applyTiming, perfImpact, description, recommended,
    kind: 'select',
    defaultValue: 'default',
    options: ['default', ...choices].map((value) => ({
      value,
      label: value === 'default' ? 'Game default' : value[0].toUpperCase() + value.slice(1),
    })),
    iniSection: 'picture',
    iniKey: key,
  }
}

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
 * The game options the launcher offers, one row per option of the runtime (f10sync.rs),
 * plus the launcher's own levers. `recommended` rows are in the "Recommended Levers" view.
 */
export const F10_SCHEMA: F10ItemSchema[] = [
  // =========================================================================
  // 1. Display & Picture
  // =========================================================================
  {
    key: 'console',
    label: 'Console Hardware Profile',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'series-s',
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
  gameRow('language', 'Menu Language', 'Display & Picture', 'now', 'Low', ['en', 'de', 'fr', 'pl', 'tr', 'zh-CN', 'zh-TW', 'es', 'pt-BR'], 'Display language for the menu, performance overlay and advisor.'),
  {
    key: 'resolution',
    label: 'Output Resolution',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '1920x1080',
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
  gameRow('gamma', 'Gamma', 'Display & Picture', 'now', 'Low', GAMMA_C, 'Output gamma curve step (15 = 2.4 gamma).'),
  gameRow('sync_interval', 'Sync Interval', 'Display & Picture', 'reset', 'Low', ['0', '1', '2', '3', '4'], 'Display refreshes per frame when frame-rate cap is 0.'),
  {
    key: 'frame_rate',
    label: 'Frame Rate Cap',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '60',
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
  gameRow('graphics_quality_preset', 'Graphics Quality Preset', 'Display & Picture', 'now', 'Low', N03, 'Title\'s internal graphics preset index.'),
  gameRow('vrs_enabled', 'Variable-Rate Shading', 'Display & Picture', 'now', 'Medium', SW, 'Hardware variable-rate shading.'),
  gameRow('map_msaa', 'Map Multisampling', 'Display & Picture', 'now', 'Low', SW, 'Multisample anti-aliasing on the world map.'),

  // =========================================================================
  // 2. Upscaling & Frame Gen
  // =========================================================================
  {
    key: 'upscaler',
    label: 'Temporal Upscaler',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'dlss',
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
    key: 'ray_denoiser',
    label: 'Ray Denoiser',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'off',
    recommended: true,
    requiresDlssd: true,
    options: [
      { value: 'off', label: 'Off (Title)' },
      { value: 'raw', label: 'Raw (No Denoise)' },
      { value: 'beer_rr', label: 'Beer RR (DLSS-RR)' },
      { value: 'nrd_reblur', label: 'NRD ReBLUR' },
      { value: 'ffx', label: 'FidelityFX 1.3' },
    ],
    applyTiming: 'now',
    perfImpact: 'Medium',
    iniSection: 'Upscaling',
    iniKey: 'ray_denoiser',
    description: 'Selects ray denoiser backend. Raw, NRD ReBLUR & FidelityFX 1.3 work on all GPUs/upscalers; only Beer RR requires nvngx_dlssd.dll + RT + DLSS.',
  },
  {
    key: 'rr_preset',
    label: 'DLSS-RR Preset',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'auto',
    requiresDlssd: true,
    options: [
      { value: 'auto', label: 'Auto' },
      { value: 'd', label: 'D (Transformer v1)' },
      { value: 'e', label: 'E (DoF + SSS)' },
      { value: 'f', label: 'F (DLSS 4.5 Gen 2)' },
    ],
    applyTiming: 'reset',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'rr_preset',
    description: 'NVIDIA DLSS Ray Reconstruction preset (recreates NGX RR feature live).',
  },
  {
    key: 'beer_rr_scope',
    label: 'Beer RR Scope',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'reflections',
    options: [
      { value: 'reflections', label: 'Reflections Only' },
      { value: 'reflections_gi', label: 'Reflections + GI' },
      { value: 'full', label: 'Full' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'beer_rr_scope',
    description: 'Controls what Beer RR (DLSS-RR) denoises. Reflections Only prevents static-surface GI flicker.',
  },
  {
    key: 'denoise_skip_title',
    label: 'Skip Title Denoiser',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'spatial',
    options: [
      { value: 'spatial', label: 'Auto (Spatial Only)' },
      { value: 'off', label: 'Off (Keep Title)' },
      { value: 'aggressive', label: 'Aggressive (Spatial + Temporal)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'denoise_skip_title',
    description: 'Bypasses redundant title spatial filters when an external denoiser is active. Auto keeps TemporalResolve2 active for camera matrices.',
  },
  gameRow('upscaler_sharpening', 'Upscaler Sharpening', 'Upscaling & Frame Gen', 'now', 'Low', ['off', '0.1', '0.2', '0.3', '0.4', '0.5', '0.6', '0.7', '0.8', '0.9', '1'], 'Sharpening of the upscaled picture (FSR or NVIDIA Image Scaling).'),
  {
    key: 'frame_generation',
    label: 'Frame Generation Multiplier',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'off',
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
  gameRow('reflex', 'NVIDIA Reflex', 'Upscaling & Frame Gen', 'now', 'Low', ['off', 'on', 'boost'], 'Low-latency pacing mode for NVIDIA GPUs.', true),
  {
    key: 'perf_overlay',
    label: 'Performance Overlay at Start (F3)',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '0',
    recommended: true,
    options: [
      { value: '0', label: 'Off (Press F3 in-game)' },
      { value: 'bar', label: 'Tier 1: Compact Bar' },
      { value: '2', label: 'Tier 2: Standard HUD' },
      { value: '3', label: 'Tier 3: Expert Diagnostics' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'perf_overlay',
    envVar: 'LARP_PERF_OVERLAY',
    description: 'Selects the F3 native frosted-glass performance overlay tier (F3 still cycles in-game).',
  },
  {
    key: 'interface_blur',
    label: 'Interface Blur (Kawase Glass)',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: '1',
    options: [
      { value: '1', label: 'On (Frosted Glass)' },
      { value: '0', label: 'Off (Solid Glass)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'interface_blur',
    description: 'Dual-filter Kawase blur behind Standard HUD, Expert HUD, and Settings modal.',
  },
  {
    key: 'expert_layout',
    label: 'Expert HUD Layout (Tier 3)',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'adjacent',
    options: [
      { value: 'adjacent', label: 'Adjacent (Beside Standard HUD)' },
      { value: 'split', label: 'Split (Top-Right Corner)' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'expert_layout',
    description: 'Docking position for the Tier 3 Diagnostic module.',
  },
  {
    key: 'controller_overlay_shortcuts',
    label: 'Controller Overlay Shortcuts',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: '1',
    options: [
      { value: '1', label: 'On (RB Chords)' },
      { value: '0', label: 'Off' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'controller_overlay_shortcuts',
    description: 'Enables RB + D-Pad Up (F3), RB + D-Pad Down (Settings), and RB + X (CSV log).',
  },
  {
    key: 'perf_overlay_compact',
    label: 'Compact FPS-Only Overlay (F3)',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: '0',
    recommended: true,
    options: [
      { value: '0', label: 'Full Stats Panel' },
      { value: '1', label: 'Compact FPS Only' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'perf_overlay_compact',
    envVar: 'LARP_PERF_OVERLAY_COMPACT',
    description: 'Shows only a tiny single-line FPS & frame-time counter when F3 is open instead of the full stats box.',
  },
  {
    key: 'advisor',
    label: 'In-Game Performance Advisor',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: '1',
    options: [
      { value: '1', label: 'On' },
      { value: '0', label: 'Off' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'advisor',
    envVar: 'LARP_NO_ADVISOR',
    description: 'Shows short in-game tips when a setting or memory limit is holding frame rate back.',
  },
  {
    key: 'stretch',
    label: 'Stretch Aspect Ratio',
    group: 'Display & Picture',
    kind: 'toggle',
    defaultValue: '0',
    options: [
      { value: '0', label: 'Off (Keep Aspect)' },
      { value: '1', label: 'On (Stretch to Fill)' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Display',
    iniKey: 'stretch',
    envVar: 'LARP_STRETCH',
    description: 'Stretches the rendered picture to fill ultrawide or non-16:9 displays instead of letterboxing.',
  },
  {
    key: 'fg_backend',
    label: 'DLSS Frame Gen Backend',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'auto',
    options: [
      { value: 'auto', label: 'Auto' },
      { value: 'ngx', label: 'NGX' },
      { value: 'streamline', label: 'Streamline' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'fg_backend',
    envVar: 'LARP_FG_BACKEND',
    description: 'Selects NGX or Streamline backend for NVIDIA frame generation.',
  },
  {
    key: 'fsr_version',
    label: 'FSR Upscaler Version',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'auto',
    options: [
      { value: 'auto', label: 'Auto' },
      { value: '3.1', label: 'FSR 3.1' },
      { value: '4.0', label: 'FSR 4.0' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'fsr_version',
    envVar: 'LARP_FSR_VERSION',
    description: 'Selects AMD FSR 3.1 or FSR 4.0 when FSR upscaling is active.',
  },
  {
    key: 'fsr_fg_version',
    label: 'FSR Frame Gen Version',
    group: 'Upscaling & Frame Gen',
    kind: 'select',
    defaultValue: 'auto',
    options: [
      { value: 'auto', label: 'Auto' },
      { value: '3.1', label: 'FSR 3.1' },
      { value: '4.0', label: 'FSR 4.0' },
    ],
    applyTiming: 'start',
    perfImpact: 'Low',
    iniSection: 'Upscaling',
    iniKey: 'fsr_fg_version',
    envVar: 'LARP_FSR_FG_VERSION',
    description: 'Selects AMD FSR 3.1 or FSR 4.0 when FSR frame generation is active.',
  },
  {
    key: 'card_budget',
    label: 'GPU VRAM Budget (MiB)',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'default',
    options: [
      { value: 'default', label: 'Default (Auto)' },
      { value: '4096', label: '4096 MiB' },
      { value: '6144', label: '6144 MiB' },
      { value: '8192', label: '8192 MiB' },
      { value: '10240', label: '10240 MiB' },
      { value: '12288', label: '12288 MiB' },
    ],
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'Streaming',
    iniKey: 'card_budget',
    description: 'Overrides the GPU VRAM budget reported to the texture pager.',
  },
  {
    key: 'ds_trigger_strength',
    label: 'DualSense Trigger Strength',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: 'strong',
    options: [
      { value: 'strong', label: 'Strong' },
      { value: 'medium', label: 'Medium' },
      { value: 'weak', label: 'Weak' },
      { value: 'off', label: 'Off' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Input',
    iniKey: 'ds_trigger_strength',
    envVar: 'LARP_DS_TRIGGER_STRENGTH',
    description: 'Adaptive trigger resistance intensity on DualSense controllers.',
  },
  {
    key: 'haptics_gain',
    label: 'DualSense Haptics Gain (dB)',
    group: 'Display & Picture',
    kind: 'select',
    defaultValue: '8',
    options: [
      { value: '0', label: '0 dB' },
      { value: '4', label: '+4 dB' },
      { value: '6', label: '+6 dB' },
      { value: '8', label: '+8 dB (Default)' },
      { value: '10', label: '+10 dB' },
      { value: '12', label: '+12 dB' },
      { value: '14', label: '+14 dB' },
    ],
    applyTiming: 'now',
    perfImpact: 'Low',
    iniSection: 'Input',
    iniKey: 'haptics_gain',
    envVar: 'LARP_HAPTICS_GAIN_DB',
    description: 'Adjusts DualSense haptic actuator audio loudness.',
  },
  {
    key: 'reflex_with_xefg',
    label: 'Force Reflex With XeSS FG',
    group: 'Upscaling & Frame Gen',
    kind: 'toggle',
    defaultValue: '0',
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
  gameRow('scaling_mode', 'Render Scale (Title)', 'Upscaling & Frame Gen', 'reset', 'Low', ['1/1', '1/2', '2/3', '3/4', '4/5', '5/6', '7/8', '9/10', '11/12', '14/15', '29/30'], 'The title\'s own render size ratio when DLSS/FSR is off.'),
  gameRow('taa', 'Temporal Anti-Aliasing', 'Upscaling & Frame Gen', 'reset', 'Medium', ['0', '1', '2'], 'The title\'s TAA2 pass (0 off, above 0 on).'),

  // =========================================================================
  // 3. Camera & FOV
  // =========================================================================
  gameRow('first_person', 'First-Person View', 'Camera & FOV', 'now', 'Low', SW, 'Camera from the character\'s eyes on foot and driving (also F7).'),
  gameRow('fov_third_on_foot', 'FOV: Third Person (On Foot)', 'Camera & FOV', 'now', 'Medium', FOV_C, 'Horizontal FOV at 16:9 behind the character on foot.'),
  gameRow('fov_third_vehicle', 'FOV: Third Person (Vehicle)', 'Camera & FOV', 'now', 'Medium', FOV_C, 'Horizontal FOV at 16:9 behind a vehicle.'),
  gameRow('fov_first_on_foot', 'FOV: First Person (On Foot)', 'Camera & FOV', 'now', 'Medium', FOV_C, 'Horizontal FOV at 16:9 in first-person on foot.'),
  gameRow('fov_first_vehicle', 'FOV: First Person (Vehicle)', 'Camera & FOV', 'now', 'Low', FOV_C, 'Horizontal FOV at 16:9 in first-person in a vehicle.'),

  // =========================================================================
  // 4. World & LOD
  // =========================================================================
  gameRow('draw_scale', 'Draw Distance', 'World & LOD', 'now', 'High', DRAW, 'Scales object/grass distances and raises small-object cull below 100% live.', true),
  gameRow('crowd_density', 'Crowd Density', 'World & LOD', 'now', 'High', DENS, 'Scales ambient and scenario pedestrian density live (0% to 150%).', true),
  gameRow('traffic_density', 'Traffic Density', 'World & LOD', 'now', 'High', DENS, 'Scales road and parked vehicle density live (0% to 150%).'),
  {
    key: 'lod_scale',
    label: 'Object Detail Distance',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'default',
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
    key: 'LARP_HOLD_FPS',
    label: 'Hold 30 FPS (Experimental)',
    group: 'World & LOD',
    kind: 'toggle',
    defaultValue: '0',
    applyTiming: 'start',
    perfImpact: 'High',
    iniSection: 'LauncherEnv',
    iniKey: 'hold_fps',
    envVar: 'LARP_HOLD_FPS',
    description: 'Draws detailed objects less far away while the game runs under 30 FPS, and brings your own distance back when there is time to spare.',
  },
  gameRow('small_cull_threshold', 'Small Object Cull Size', 'World & LOD', 'now', 'Medium', ['0', '0.5', '1', '2', '4'], 'Size under which small objects are not drawn.'),
  gameRow('imposter_quality', 'Imposter Quality', 'World & LOD', 'now', 'Medium', Q, 'Quality of flat stand-ins for distant world objects.'),
  gameRow('vehicle_lod_bias', 'Vehicle Detail Bias', 'World & LOD', 'now', 'Medium', ['-1', '-0.5', '0', '0.5', '1'], 'Detail bias of vehicles.'),
  gameRow('vehicle_hd_count', 'High-Detail Vehicles', 'World & LOD', 'now', 'Medium', ['0', '1', '2', '3', '4', '6', '8'], 'Vehicles rendered in high detail at once.'),
  gameRow('damage_models_enabled', 'Damage Models', 'World & LOD', 'now', 'Low', SW, 'Damage models of vehicles and objects.'),
  gameRow('grass_lod', 'Grass Detail Distance', 'World & LOD', 'now', 'High', LOD_C, 'Distance scale of grass detail.'),
  {
    key: 'LARP_SUBRENDER_WORKERS',
    label: 'Subrender Command Workers',
    group: 'World & LOD',
    kind: 'select',
    defaultValue: 'default',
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
  // 5. Shadows & RT
  // =========================================================================
  {
    key: 'nvapi_cvv',
    label: 'NVAPI CPU-Visible VRAM Pool',
    group: 'Shadows & RT',
    kind: 'toggle',
    defaultValue: 'default',
    applyTiming: 'start',
    perfImpact: 'Medium',
    iniSection: 'RayTracing',
    iniKey: 'nvapi_cvv',
    description: 'Places dynamic BVH upload buffers in ReBAR CPU-visible VRAM.',
  },
  gameRow('rt_directional_shadows', 'Ray-Traced Sun Shadows', 'Shadows & RT', 'now', 'Extreme', Q, 'Ray-traced shadows from the sun.', true),
  gameRow('rt_local_shadows', 'Ray-Traced Local Shadows', 'Shadows & RT', 'now', 'Extreme', Q, 'Ray-traced shadows from local lights.'),
  gameRow('rt_lod_light_shadows', 'Ray-Traced Distant Lights', 'Shadows & RT', 'now', 'High', SW, 'Ray-traced shadows of distant lights.'),
  gameRow('rt_dynamic_shadows', 'Ray-Traced Moving Shadows', 'Shadows & RT', 'now', 'High', SW, 'Ray-traced shadows of moving objects.'),
  gameRow('bvh_quality', 'Ray-Tracing BVH Quality', 'Shadows & RT', 'now', 'High', Q, 'Quality of ray-tracing acceleration structures.'),
  gameRow('directional_shadow_quality', 'Sun Shadow Quality', 'Shadows & RT', 'reset', 'High', Q, 'Quality of directional sun shadows.'),
  gameRow('local_shadow_quality', 'Local Shadow Quality', 'Shadows & RT', 'reset', 'High', Q, 'Quality of rasterized shadows from local lights.'),
  gameRow('directional_screen_space_shadow_quality', 'Sun Screen-Space Shadows', 'Shadows & RT', 'now', 'Low', N03, 'Quality of sun screen-space shadows.'),
  gameRow('shadow_alpha_shadow_quality', 'See-Through Shadow Quality', 'Shadows & RT', 'now', 'Medium', Q, 'Quality of shadows of see-through surfaces.'),
  gameRow('shadow_alpha_tinted_shadows', 'Tinted See-Through Shadows', 'Shadows & RT', 'now', 'Low', SW, 'Tinted shadows of see-through surfaces.'),
  gameRow('shadow_grass_shadows', 'Grass Shadows', 'Shadows & RT', 'now', 'Medium', Q, 'Quality of grass shadows.'),
  gameRow('shadow_long_shadows', 'Long Shadows', 'Shadows & RT', 'now', 'Medium', SW, 'Extended shadows at low sun angles.'),
  gameRow('shadow_particle_shadows', 'Particle Shadows', 'Shadows & RT', 'now', 'Medium', SW, 'Shadows cast by particles.'),
  gameRow('shadow_soft_shadows', 'Soft Shadows', 'Shadows & RT', 'reset', 'Medium', Q, 'Soft shadow filtering quality.'),
  gameRow('world_height_shadow_quality', 'Height-Map Shadow Quality', 'Shadows & RT', 'now', 'Low', N03, 'Quality of world height-map shadows.'),
  gameRow('async_compute_enabled', 'Asynchronous Compute', 'Shadows & RT', 'now', 'Medium', SW, 'Lets the title schedule work on its async compute queue.'),

  // =========================================================================
  // 6. Lighting & Volumetrics
  // =========================================================================
  gameRow('exposure', 'Exposure (EV)', 'Lighting & Volumetrics', 'now', 'Low', ['-2.0', '-1.5', '-1.0', '-0.75', '-0.5', '-0.25', '0.0', '+0.25', '+0.5', '+0.75', '+1.0', '+1.5', '+2.0'], 'Live brightness offset in EV for the finished picture (-2.0 to +2.0 EV).'),
  gameRow('global_illumination_quality', 'Global Illumination', 'Lighting & Volumetrics', 'reset', 'Extreme', Q, 'Quality of indirect global illumination.', true),
  gameRow('reflection_quality', 'Reflection Quality', 'Lighting & Volumetrics', 'reset', 'High', Q, 'Quality of world reflections.'),
  gameRow('volumetrics_quality', 'Volumetrics Quality', 'Lighting & Volumetrics', 'now', 'High', Q, 'Quality of volumetric effects (fog, light shafts).', true),
  gameRow('volumetrics_lighting_quality', 'Volumetric Lighting', 'Lighting & Volumetrics', 'reset', 'Medium', Q, 'Quality of lighting evaluated inside volumetrics.'),
  gameRow('volumetrics_raymarch_quality', 'Fog Detail', 'Lighting & Volumetrics', 'reset', 'Medium', Q, 'Steps taken through fog and light shafts. The game itself uses Medium.'),
  gameRow('volumetrics_raymarch_resolution_unclamped', 'Volumetric Full Resolution', 'Lighting & Volumetrics', 'reset', 'High', SW, 'Ray marching of volumetric effects at unclamped resolution.'),
  gameRow('ambient_lighting_quality', 'Ambient Lighting', 'Lighting & Volumetrics', 'reset', 'Medium', Q, 'Quality of indirect ambient light. The game itself uses Medium.'),
  gameRow('lighting_quality', 'Lighting Quality', 'Lighting & Volumetrics', 'now', 'Medium', Q, 'Quality of direct lighting.'),
  gameRow('particle_lighting_quality', 'Particle Lighting', 'Lighting & Volumetrics', 'reset', 'Medium', Q, 'Quality of the light on smoke, dust and spray. The game itself uses Low.'),
  gameRow('mirror_quality', 'Mirror Quality', 'Lighting & Volumetrics', 'reset', 'Medium', Q, 'Quality of mirror reflections.'),
  gameRow('ssro_sample_count', 'Screen-Space Samples', 'Lighting & Volumetrics', 'now', 'Medium', ['1', '2', '4', '8'], 'Samples for screen-space reflection and occlusion.'),
  gameRow('subsurface_scatter_quality', 'Subsurface Scattering', 'Lighting & Volumetrics', 'reset', 'Low', Q, 'Quality of subsurface scattering on skin and foliage.'),
  gameRow('alpha_transmission', 'Light Through Thin Surfaces', 'Lighting & Volumetrics', 'now', 'Low', Q, 'Quality of light through leaves and cloth.'),
  gameRow('timecycle_quality', 'Time-of-Day Quality', 'Lighting & Volumetrics', 'now', 'Low', Q, 'Quality of time-of-day atmospheric effects.'),
  gameRow('transfer_queues_enabled', 'Transfer Queues', 'Lighting & Volumetrics', 'now', 'Low', SW, 'Lets the title use dedicated transfer queues.'),
  {
    key: 'LARP_DSP_CONVOLVE',
    label: 'Audio Convolution Reverb',
    group: 'Lighting & Volumetrics',
    kind: 'select',
    defaultValue: 'default',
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
  // 7. Textures & Streaming
  // =========================================================================
  {
    key: 'stream_budget',
    label: 'VRAM Texture Stream Budget',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'auto',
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
    key: 'dstorage_disk_cache',
    label: 'Disk Decompression Cache (8 GB)',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'hot_hash',
    recommended: true,
    options: [
      { value: 'hot_hash', label: 'Hot-Hash 8 GB (Recommended)' },
      { value: 'off', label: 'Off (Zero SSD I/O)' },
    ],
    applyTiming: 'now',
    perfImpact: 'High',
    iniSection: 'Memory',
    iniKey: 'dstorage_disk_cache',
    envVar: 'LARP_DSTORAGE_HOT_HASH',
    description: 'Fixed-8 GB one-time hot-hash DirectStorage SSD cache (locks permanently read-only once full).',
  },
  {
    key: 'LARP_STREAM_POOL_RAISE',
    label: 'Larger Texture Pool (Experimental)',
    group: 'Textures & Streaming',
    kind: 'toggle',
    defaultValue: '0',
    applyTiming: 'start',
    perfImpact: 'High',
    iniSection: 'LauncherEnv',
    iniKey: 'stream_pool_raise',
    envVar: 'LARP_STREAM_POOL_RAISE',
    description: 'Keeps more textures loaded than the console does. For cards of 16 GB or more in a PC with 24 GB of RAM or more, with the Series X profile and Stream Budget on Auto. Uses more memory.',
  },
  {
    key: 'texture_detail',
    label: 'Streamed Texture Detail',
    group: 'Textures & Streaming',
    kind: 'select',
    defaultValue: 'default',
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
  gameRow('texture_quality', 'Texture Quality', 'Textures & Streaming', 'now', 'Low', Q, 'Base texture quality tier.'),
  gameRow('texture_streaming_quality', 'Texture Streaming Quality', 'Textures & Streaming', 'now', 'Medium', Q, 'Quality of texture streaming.'),
  gameRow('max_tex_upgrades_per_frame', 'Texture Upgrades / Frame', 'Textures & Streaming', 'now', 'Medium', ['1', '2', '5', '10', '20', '40'], 'Maximum texture upgrades per frame.'),
  gameRow('manual_mip_bias', 'Texture Level Bias', 'Textures & Streaming', 'now', 'Medium', ['-2', '-1', '-0.5', '0', '0.5', '1'], 'Manual mip bias (below 0 sharper, above 0 blurrier).'),
  gameRow('decoration_resolution_shift', 'Decoration Texture Shift', 'Textures & Streaming', 'reset', 'Medium', N03, 'Resolution of decoration textures as a power-of-two shift down.'),
  gameRow('ped_max_texture_quality', 'People Texture Limit', 'Textures & Streaming', 'now', 'Medium', Q, 'Highest texture quality of people.'),
  gameRow('vehicle_max_texture_quality', 'Vehicle Texture Limit', 'Textures & Streaming', 'now', 'Medium', Q, 'Highest texture quality of vehicles.'),
  gameRow('ped_prop_max_texture_quality', 'People Props Texture Limit', 'Textures & Streaming', 'now', 'Low', Q, 'Highest texture quality of people\'s props.'),
  gameRow('weapon_max_texture_quality', 'Weapon Texture Limit', 'Textures & Streaming', 'now', 'High', Q, 'Highest texture quality of weapons.'),
  gameRow('tex_lod_scale_global', 'Texture Distance: All', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale across all textures.'),
  gameRow('tex_lod_scale_mat_high', 'Texture Distance: High Mat.', 'Textures & Streaming', 'now', 'Low', ['0.0625', '0.125', '0.1875', '0.25', '0.375', '0.5', '1'], 'Texture detail distance scale for high-detail materials.'),
  gameRow('tex_lod_scale_mat_med', 'Texture Distance: Med Mat.', 'Textures & Streaming', 'now', 'Low', ['0.125', '0.25', '0.375', '0.5', '0.75', '1', '2'], 'Texture detail distance scale for medium-detail materials.'),
  gameRow('tex_lod_scale_mat_low', 'Texture Distance: Low Mat.', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale for low-detail materials.'),
  gameRow('tex_lod_scale_buildings', 'Texture Distance: Buildings', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale for buildings.'),
  gameRow('tex_lod_scale_objects', 'Texture Distance: Objects', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale for objects.'),
  gameRow('tex_lod_scale_hd', 'Texture Distance: HD Models', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale for high-detail models.'),
  gameRow('tex_lod_scale_orphan_hd', 'Texture Distance: Lone HD', 'Textures & Streaming', 'now', 'Low', LOD_C, 'Texture detail distance scale for unparented HD models.'),
  gameRow('tex_lod_scale_lod', 'Texture Distance: Distant', 'Textures & Streaming', 'now', 'Low', ['0.5', '1', '1.5', '2', '3', '4', '8'], 'Texture detail distance scale for distant models.'),
  gameRow('tex_lod_scale_slod1', 'Texture Distance: Far 1', 'Textures & Streaming', 'now', 'Low', ['1', '2', '3', '4', '6', '8', '16'], 'Texture detail distance scale for far models, level 1.'),
  gameRow('tex_lod_scale_slod2', 'Texture Distance: Far 2', 'Textures & Streaming', 'now', 'Low', ['2', '4', '6', '8', '12', '16', '32'], 'Texture detail distance scale for far models, level 2.'),
  gameRow('tex_lod_scale_slod3', 'Texture Distance: Far 3', 'Textures & Streaming', 'now', 'Low', ['4', '8', '12', '16', '24', '32', '64'], 'Texture detail distance scale for far models, level 3.'),
  gameRow('tex_lod_scale_slod4', 'Texture Distance: Far 4', 'Textures & Streaming', 'now', 'Low', ['8', '16', '24', '32', '48', '64', '128'], 'Texture detail distance scale for far models, level 4.'),

  // =========================================================================
  // 8. Water, Foliage & Adv.
  // =========================================================================
  gameRow('water_quality', 'Water Quality', 'Water, Foliage & Adv.', 'now', 'High', Q, 'Overall water quality.'),
  gameRow('water_lighting_quality', 'Water Lighting Quality', 'Water, Foliage & Adv.', 'reset', 'Medium', Q, 'Quality of water lighting.'),
  gameRow('water_reflection_res_x', 'Water Reflection Width', 'Water, Foliage & Adv.', 'now', 'Medium', ['256', '512', '1024', '2048'], 'Width of water reflections.'),
  gameRow('water_reflection_res_y', 'Water Reflection Height', 'Water, Foliage & Adv.', 'now', 'Medium', ['128', '256', '512', '1024'], 'Height of water reflections.'),
  gameRow('water_reflection_ssr', 'Water Screen-Space Reflection', 'Water, Foliage & Adv.', 'now', 'Low', SW, 'Screen-space reflections on water.'),
  gameRow('water_simulation_quality', 'Water Simulation Quality', 'Water, Foliage & Adv.', 'reset', 'Medium', Q, 'Fluid simulation quality of water.'),
  gameRow('water_surface_wave_sim_quality', 'Water Wave Simulation', 'Water, Foliage & Adv.', 'now', 'Low', Q, 'Surface wave simulation quality.'),
  gameRow('water_tessellation_quality', 'Water Tessellation', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Tessellation quality of water.'),
  gameRow('tree_quality', 'Tree Quality', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Quality of trees.'),
  gameRow('tree_tessellation_enabled', 'Tree Tessellation', 'Water, Foliage & Adv.', 'now', 'Medium', SW, 'Tessellation of trees.'),
  gameRow('particle_quality', 'Particle Quality', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Quality of particles.'),
  gameRow('decal_quality', 'Decal Quality', 'Water, Foliage & Adv.', 'now', 'Low', Q, 'Quality of decals.'),
  gameRow('deepsurface_quality', 'Deep Surface Quality', 'Water, Foliage & Adv.', 'reset', 'Medium', Q, 'Quality of deformable surfaces (mud, sand, snow).'),
  gameRow('tessellation', 'Tessellation', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Hardware tessellation level.'),
  gameRow('pom_quality', 'Parallax Occlusion', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Quality of parallax occlusion mapping.'),
  gameRow('fur_display_quality', 'Fur Display Quality', 'Water, Foliage & Adv.', 'now', 'Low', Q, 'Quality of fur rendering.'),
  gameRow('hair_gpu_memory_budget', 'Hair Memory Budget', 'Water, Foliage & Adv.', 'now', 'High', Q, 'VRAM budget allocated for hair.'),
  gameRow('hair_simulation_quality', 'Hair Simulation Quality', 'Water, Foliage & Adv.', 'now', 'Medium', Q, 'Physics simulation quality of hair.'),
  gameRow('motion_blur', 'Motion Blur', 'Water, Foliage & Adv.', 'reset', 'Low', SW, 'The title\'s motion blur.'),
  gameRow('motion_blur_limit', 'Motion Blur Limit', 'Water, Foliage & Adv.', 'now', 'Low', ['4', '8', '12', '16', '24', '32'], 'Longest motion blur length (default 16).'),
  gameRow('motion_blur_scale', 'Motion Blur Scale', 'Water, Foliage & Adv.', 'now', 'Low', ['0.25', '0.5', '0.75', '1', '1.5', '2'], 'Strength multiplier on motion blur (default 1).'),
  gameRow('lens_flares_screen_res_div_exponent', 'Lens Flare Resolution Shift', 'Water, Foliage & Adv.', 'now', 'Low', N04, 'Lens flare buffer resolution power-of-two shift.'),
  gameRow('sharpen_intensity', 'Sharpening Strength (Adv.)', 'Water, Foliage & Adv.', 'now', 'Low', ['0', '0.25', '0.5', '0.75', '1', '1.25', '1.5', '2'], 'Secondary sharpening strength in advanced block.'),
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

// Cards with 12 GB or more. Only the Performance preset lowers the picture there.
export const FULL_PICTURE_VRAM_GB = 12

export function resolveAutoTier(
  hw?: HardwarePresetContext,
): 'low-spec' | 'balanced' | 'high-1440p' {
  if (!hw) return 'balanced'
  if (hw.vramTotalGb >= FULL_PICTURE_VRAM_GB) {
    // The Series X profile and 1440p also need the memory; the picture stays full either way.
    return hw.systemRamGb >= 24 ? 'high-1440p' : 'balanced'
  }
  const threads = hw.cpuThreads ?? 8
  if (hw.vramTotalGb >= 8 && hw.systemRamGb >= 16 && threads >= 12) return 'balanced'
  if (hw.vramTotalGb <= 8 || hw.systemRamGb <= 16) return 'low-spec'
  return 'balanced'
}

// Rows a preset does not name stay at `default`: the game's own value for the
// console profile. Textures are full in every preset.
export function buildPresetF10Values(
  preset: SpecPresetId,
  hw?: HardwarePresetContext,
): F10Values {
  const base = buildDefaultF10Values()
  const effective = preset === 'auto' ? resolveAutoTier(hw) : preset
  const nvidia = hw?.gpuVendor === 'nvidia'
  const vram = hw?.vramTotalGb ?? 8
  const fastCpu = (hw?.cpuThreads ?? 8) >= 12
  const enableDlssg = Boolean(nvidia && hw?.mfgReady && effective !== 'testing')

  base.stream_budget = 'auto'
  base.texture_detail = 'full'
  base.sync_interval = '0'
  base.dlss_rr = vram <= 8 ? 'off' : 'default'
  base.frame_generator = enableDlssg ? 'dlss' : 'default'
  base.frame_generation = enableDlssg ? '2x' : 'off'
  base.reflex = nvidia ? 'on' : 'default'
  base.upscaler = hw && !nvidia ? 'fsr3' : 'dlss'
  if (effective !== 'testing') base.motion_blur = 'off'

  if (effective === 'low-spec') {
    base.console = 'series-s'
    base.resolution = '1920x1080'
    base.frame_rate = '30'
    base.upscaler_mode = preset === 'auto' ? 'balanced' : 'performance'
    base.lod_scale = '0.5'
    base.grass_lod = '0.5'
    base.small_cull_threshold = '2'
    for (const key of [
      'rt_local_shadows', 'bvh_quality', 'lighting_quality', 'reflection_quality', 'mirror_quality',
      'subsurface_scatter_quality', 'volumetrics_quality', 'water_quality', 'water_lighting_quality',
    ]) {
      base[key] = 'low'
    }
  } else if (effective === 'balanced') {
    base.console = 'series-s'
    base.resolution = '1920x1080'
    base.frame_rate = fastCpu ? '40' : '30'
    base.upscaler_mode = 'balanced'
    if (vram < FULL_PICTURE_VRAM_GB) {
      base.lod_scale = vram <= 8 ? '0.5' : '0.75'
      for (const key of ['bvh_quality', 'reflection_quality', 'volumetrics_quality', 'water_quality']) {
        base[key] = 'low'
      }
    }
  } else if (effective === 'high-1440p') {
    base.console = 'series-x'
    base.resolution = '2560x1440'
    base.frame_rate = '60'
    base.upscaler_mode = 'quality'
    if (vram >= FULL_PICTURE_VRAM_GB) {
      // Each one level above the game's own, which its quality levels never raise.
      base.volumetrics_raymarch_quality = 'high'
      base.ambient_lighting_quality = 'high'
      base.particle_lighting_quality = 'medium'
    }
  } else if (effective === 'testing') {
    // PortWatch Lab's rule: 4K output upscaled from 1440p (DLSS or FSR on Quality),
    // ray tracing on, no frame generation, compared with the Series X picture.
    base.console = 'series-x'
    base.resolution = '3840x2160'
    base.frame_rate = '1000'
    base.upscaler_mode = 'quality'
    base.dlss_rr = 'off'
    base.directional_shadow_quality = 'default'
  }
  base.desired_fps = ['30', '40', '60'].includes(base.frame_rate) ? base.frame_rate : 'default'
  return base
}

/** Goes up when presets change in a way that saved ones should follow. */
export const PRESET_REVISION = 1

/** What presets lowered up to v2.5.0. */
const OLD_PRESET_ROWS: Record<string, string[]> = {
  texture_detail: ['1 level down'],
  texture_quality: ['low'],
  ped_max_texture_quality: ['low'],
  ped_prop_max_texture_quality: ['low'],
  vehicle_max_texture_quality: ['low'],
  graphics_quality_preset: ['1', '2'],
  global_illumination_quality: ['medium'],
  lighting_quality: ['low', 'medium'],
  directional_shadow_quality: ['low', 'medium'],
  local_shadow_quality: ['low'],
  shadow_soft_shadows: ['low'],
  rt_local_shadows: ['low'],
  reflection_quality: ['low'],
  mirror_quality: ['low'],
  particle_quality: ['low'],
  subsurface_scatter_quality: ['low'],
  volumetrics_quality: ['low', 'medium'],
  water_quality: ['low'],
  water_lighting_quality: ['low'],
  water_simulation_quality: ['low'],
  water_surface_wave_sim_quality: ['low'],
  lod_scale: ['0.5', '0.75'],
}

/** The rows still at a value that an older preset set. */
export function oldPresetRows(values: F10Values): string[] {
  return Object.keys(OLD_PRESET_ROWS).filter((key) => OLD_PRESET_ROWS[key].includes(values[key]))
}

/** Gives those rows today's value of `preset`. Rows the player changed stay. */
export function upgradePresetRows(
  values: F10Values,
  preset: SpecPresetId,
  hw?: HardwarePresetContext,
): F10Values {
  const today = buildPresetF10Values(preset, hw)
  const next = { ...values }
  for (const key of oldPresetRows(values)) next[key] = today[key]
  return next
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

const PRESET_FORMAT = 'darlinglucia-preset'

/** What belongs to a PC or its player and not to a set of picture settings. */
const OWN_ROWS = new Set(['language', 'display_mode', 'hdr', 'nvapi_cvv'])

export interface PresetFile {
  values: F10Values
  rayTracing: boolean
  dlssPreset: LauncherSettings['dlssPreset']
}

export function writePresetFile(values: F10Values, settings: LauncherSettings): string {
  const rows: F10Values = {}
  for (const item of F10_SCHEMA) {
    if (!OWN_ROWS.has(item.key)) rows[item.key] = values[item.key] ?? item.defaultValue
  }
  return JSON.stringify(
    {
      format: PRESET_FORMAT,
      version: 1,
      rayTracing: settings.rayTracing,
      dlssPreset: settings.dlssPreset,
      values: rows,
    },
    null,
    2,
  )
}

function isValidRow(item: F10ItemSchema, value: unknown): value is string {
  if (typeof value !== 'string') return false
  if (value === 'default' || value === item.defaultValue) return true
  if (item.kind === 'toggle') return ['on', 'off', 'true', 'false', '1', '0'].includes(value)
  if (item.options) return item.options.some((option) => option.value === value)
  const number = value.trim() === '' ? NaN : Number(value)
  return number >= (item.min ?? -Infinity) && number <= (item.max ?? Infinity)
}

/**
 * The settings of a preset file on top of `current`. Rows the file lacks get
 * their default, so that a preset looks the same on every PC; rows this
 * version does not know, or values it does not have, are left out and counted.
 */
export function readPresetFile(
  text: string,
  current: F10Values,
  settings: LauncherSettings,
): PresetFile & { left: number } {
  let file: Record<string, unknown>
  try {
    file = JSON.parse(text.replace(/^\uFEFF/, ''))
  } catch {
    throw new Error('This file is not a preset.')
  }
  const rows = file?.values
  if (file?.format !== PRESET_FORMAT || !rows || typeof rows !== 'object') {
    throw new Error('This file is not a preset.')
  }
  if (file.version !== 1) throw new Error('This preset needs a newer launcher.')
  const given = new Map(Object.entries(rows))
  const values: F10Values = { ...current }
  let used = 0
  for (const item of F10_SCHEMA) {
    if (OWN_ROWS.has(item.key)) {
      given.delete(item.key)
      continue
    }
    const value = given.get(item.key)
    const valid = isValidRow(item, value)
    values[item.key] = valid ? value : item.defaultValue
    if (valid) used += 1
  }
  if (used === 0) throw new Error('This preset has no settings this version knows.')
  const letter = String(file.dlssPreset)
  return {
    values,
    rayTracing: typeof file.rayTracing === 'boolean' ? file.rayTracing : settings.rayTracing,
    dlssPreset: /^[KJEDCA]$/.test(letter) ? (letter as PresetFile['dlssPreset']) : settings.dlssPreset,
    left: given.size - used,
  }
}

export function serializeSettingsIni(
  values: F10Values,
  settings: LauncherSettings,
): string {
  const bySection = new Map<string, string[]>()
  for (const item of F10_SCHEMA) {
    const val = values[item.key] ?? item.defaultValue
    if (val === 'default') continue // no line: the game keeps its own value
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
