import { useMemo, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  ArrowLeft,
  ChevronDown,
  ChevronRight,
  FileCode2,
  Gamepad2,
  HelpCircle,
  Keyboard,
  Lock,
  Monitor,
  RotateCcw,
  Search,
  Sliders,
  Sparkles,
} from 'lucide-react'
import { buildPresetF10Values, F10_GROUPS, F10_SCHEMA } from '@/data/f10Schema'
import { DEFAULT_CONTROLS } from '@/lib/tauriBridge'
import type {
  ConsoleProfileId,
  ControlsConfig,
  DisplayModeId,
  F10FilterCategory,
  F10ItemSchema,
  F10Values,
  FpsCapQuickId,
  HardwareInfo,
  HelpPopoverData,
  LauncherSettings,
  ResolutionQuickId,
  SpecPresetId,
  TuningSubTabId,
  UpscalerQuickId,
} from '@/types/launcher'

interface TuningViewProps {
  subTab: TuningSubTabId
  onSelectSubTab: (tab: TuningSubTabId) => void
  settings: LauncherSettings
  f10Values: F10Values
  controls: ControlsConfig
  hardware: HardwareInfo
  modifiedF10Count: number
  onSelectSpecPreset: (preset: SpecPresetId) => void
  onExportPreset: () => void
  onImportPreset: () => void
  onUpdateQuickDock: (patch: Partial<LauncherSettings>) => void
  onUpdateSettings: (patch: Partial<LauncherSettings>) => void
  onChangeF10Value: (key: string, value: string) => void
  onUpdateControls: (patch: Partial<ControlsConfig>) => void
  onResetControls: () => void
  onOpenIniPreview: () => void
  onOpenHelp: (data: HelpPopoverData) => void
}

const PRESET_CARDS: Array<{
  id: SpecPresetId
  title: string
  subtitle: string
}> = [
  { id: 'auto', title: 'Auto', subtitle: 'Matched to GPU' },
  { id: 'low-spec', title: 'Performance', subtitle: 'Max FPS & headroom' },
  { id: 'balanced', title: 'Balanced', subtitle: 'Sharp 1080p sweet spot' },
  { id: 'high-1440p', title: 'Ultra 1440p', subtitle: 'Full Series X picture' },
  { id: 'testing', title: 'Testing Preset', subtitle: 'PortWatch rule: 1440p to 4K' },
  { id: 'custom', title: 'Custom', subtitle: 'User-defined' },
]

const FILTER_PILLS: F10FilterCategory[] = [
  'Recommended Levers',
  'All',
  ...F10_GROUPS,
]

const LIGHTBAR_COLORS: Record<ControlsConfig['lightbarMode'], string> = {
  Dynamic: 'linear-gradient(90deg, #38bdf8, #f43f5e, #f59e0b)',
  Off: '#262626',
  Blue: '#3b82f6',
  Red: '#ef4444',
  Amber: '#f59e0b',
  Magenta: '#ec4899',
  White: '#fafafa',
}

export default function TuningView({
  subTab,
  onSelectSubTab,
  settings,
  f10Values,
  controls,
  hardware,
  modifiedF10Count,
  onSelectSpecPreset,
  onExportPreset,
  onImportPreset,
  onUpdateQuickDock,
  onUpdateSettings,
  onChangeF10Value,
  onUpdateControls,
  onResetControls,
  onOpenIniPreview,
  onOpenHelp,
}: TuningViewProps) {
  const [f10Category, setF10Category] =
    useState<F10FilterCategory>('Recommended Levers')
  const [f10Search, setF10Search] = useState('')
  const [modifiedOnly, setModifiedOnly] = useState(false)
  const [advancedInputOpen, setAdvancedInputOpen] = useState(false)

  const vramEstimate = useMemo(() => {
    let gb = f10Values.console === 'series-x' ? 6.4 : 5.1
    const res = f10Values.resolution ?? '1920x1080'
    if (res.includes('3840x2160') || res.includes('5120')) gb += 2.3
    else if (res.includes('2560') || res.includes('3440')) gb += 1.2
    else if (res.includes('1280')) gb -= 0.6
    if (f10Values.rt_directional_shadows && !['off', 'false', 'default', 'low'].includes(f10Values.rt_directional_shadows)) gb += 1.4
    if (f10Values.rt_local_shadows && !['off', 'false', 'default', 'low'].includes(f10Values.rt_local_shadows)) gb += 0.8
    if (['default', 'full'].includes(f10Values.texture_detail ?? 'default')) gb += 1.1
    else if (f10Values.texture_detail === '2 levels down') gb -= 0.7
    const clamped = Math.max(
      3.4,
      Math.min(hardware.vramTotalGb + 1.2, Math.round(gb * 10) / 10),
    )
    const pct = Math.min(100, Math.round((clamped / hardware.vramTotalGb) * 100))
    return { gb: clamped, pct, over: clamped > hardware.vramTotalGb * 0.9 }
  }, [f10Values, hardware.vramTotalGb])

  const dlssActive = (f10Values.upscaler ?? 'dlss') === 'dlss'
  const rtActive = settings.rayTracing
  const dlssRrUnlocked = hardware.dlssdDllPresent && dlssActive && rtActive

  // "Rec" marks what Auto picks for this PC.
  const autoValues = useMemo(() => buildPresetF10Values('auto', hardware), [hardware])
  const recommendedCount = useMemo(
    () => F10_SCHEMA.filter((item) => item.recommended).length,
    [],
  )

  const filteredF10 = useMemo(() => {
    const q = f10Search.trim().toLowerCase()
    return F10_SCHEMA.filter((item) => {
      if (f10Category === 'Recommended Levers' && !item.recommended) return false
      if (
        f10Category !== 'Recommended Levers' &&
        f10Category !== 'All' &&
        item.group !== f10Category
      ) {
        return false
      }
      const cur = f10Values[item.key] ?? item.defaultValue
      const isMod = cur !== 'default' && cur !== item.defaultValue
      if (modifiedOnly && !isMod) return false
      if (q) {
        const hay = `${item.label} ${item.key} ${item.iniKey} ${
          item.envVar ?? ''
        } ${item.description}`.toLowerCase()
        if (!hay.includes(q)) return false
      }
      return true
    })
  }, [f10Category, f10Search, f10Values, modifiedOnly])

  // =========================================================================
  // DEDICATED SUB-VIEW: ADVANCED ENGINE TUNING (F10 LEVERS)
  // =========================================================================
  if (subTab === 'advanced-f10') {
    return (
      <div className="h-full max-w-6xl mx-auto px-6 sm:px-8 py-4 flex flex-col gap-4 overflow-hidden">
        <div className="flex flex-wrap items-center justify-between gap-3 shrink-0">
          <div className="flex items-center gap-3">
            <button
              type="button"
              onClick={() => onSelectSubTab('visuals')}
              className="h-9 px-3 rounded-xl bg-[#141414] hover:bg-[#1c1c1c] border border-[#242424] text-[12.5px] font-medium text-[#d4d4d4] hover:text-white inline-flex items-center gap-1.5 transition-colors cursor-pointer"
            >
              <ArrowLeft className="w-3.5 h-3.5" />
              <span>Back to Visuals</span>
            </button>
            <div>
              <h1 className="text-[17px] font-semibold text-white">
                Advanced Engine Parameters
              </h1>
              <p className="text-[12px] text-[#888888]">
                Engine &amp; environment levers synced with{' '}
                <code className="font-mono text-[#b5b5b5]">settings.ini</code>
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onOpenIniPreview}
              className="h-9 px-3.5 rounded-xl bg-[#141414] hover:bg-[#1c1c1c] border border-[#242424] text-[12.5px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
            >
              <FileCode2 className="w-3.5 h-3.5 text-[#888888]" />
              <span>Preview INI</span>
            </button>
            {(
              [
                ['Export', 'Save these picture settings as a file', onExportPreset],
                ['Import', 'Use the picture settings of a file', onImportPreset],
              ] as const
            ).map(([label, title, onClick]) => (
              <button
                key={label}
                type="button"
                title={title}
                onClick={onClick}
                className="h-9 px-3.5 rounded-xl bg-[#141414] hover:bg-[#1c1c1c] border border-[#242424] text-[12.5px] text-[#dedede] cursor-pointer"
              >
                {label}
              </button>
            ))}
            <button
              type="button"
              onClick={() => onSelectSpecPreset('auto')}
              style={{
                backgroundColor: 'var(--dl-cta-bg)',
                color: 'var(--dl-cta-text)',
              }}
              className="h-9 px-4 rounded-xl text-[12.5px] font-semibold inline-flex items-center gap-1.5 hover:opacity-90 cursor-pointer"
            >
              <Sparkles className="w-3.5 h-3.5" />
              <span>Apply Recommended</span>
            </button>
          </div>
        </div>

        <div className="flex-1 min-h-0 flex gap-5 overflow-hidden">
          {/* Left Category Sidebar */}
          <aside className="hidden md:flex w-52 shrink-0 flex-col justify-between rounded-2xl bg-[#141414] border border-[#222222] p-2.5">
            <div className="space-y-1 overflow-y-auto">
              {FILTER_PILLS.map((pill) => {
                const active = f10Category === pill
                const label =
                  pill === 'Recommended Levers'
                    ? `Recommended (${recommendedCount})`
                    : pill === 'All'
                      ? `All Levers (${F10_SCHEMA.length})`
                      : pill
                return (
                  <button
                    key={pill}
                    type="button"
                    onClick={() => setF10Category(pill)}
                    className={`w-full h-9 px-3 rounded-xl text-left text-[12px] font-medium transition-colors cursor-pointer ${
                      active
                        ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                        : 'text-[#8e8e8e] hover:text-white hover:bg-[#1c1c1c]'
                    }`}
                  >
                    <span className="truncate block">{label}</span>
                  </button>
                )
              })}
            </div>

            <div className="rounded-xl bg-[#0a0a0a] border border-[#222222] p-3 space-y-1.5 mt-2">
              <div className="flex items-center justify-between text-[11px]">
                <span className="text-[#888888]">VRAM Pool</span>
                <span className="font-mono tabular-nums text-white">
                  {vramEstimate.gb} / {hardware.vramTotalGb} GB
                </span>
              </div>
              <div className="h-1.5 rounded-full bg-[#1a1a1a] overflow-hidden">
                <motion.div
                  animate={{ scaleX: vramEstimate.pct / 100 }}
                  style={{ transformOrigin: 'left center' }}
                  className={`h-full w-full ${
                    vramEstimate.over ? 'bg-amber-400' : 'bg-emerald-400'
                  }`}
                />
              </div>
            </div>
          </aside>

          {/* Right Search + Levers */}
          <div className="flex-1 min-w-0 flex flex-col gap-3 overflow-hidden">
            <div className="flex items-center gap-2.5 shrink-0">
              <div className="relative flex-1">
                <Search className="w-3.5 h-3.5 text-[#666666] absolute left-3.5 top-1/2 -translate-y-1/2" />
                <input
                  type="text"
                  value={f10Search}
                  onChange={(e) => setF10Search(e.target.value)}
                  placeholder="Search parameters, INI keys, or environment variables..."
                  className="w-full h-9 pl-9 pr-3 rounded-xl bg-[#141414] border border-[#222222] focus:border-[#404040] text-[12.5px] text-white placeholder:text-[#666666]"
                />
              </div>
              <label className="h-9 px-3.5 rounded-xl bg-[#141414] border border-[#222222] inline-flex items-center gap-2 text-[12px] text-[#cccccc] cursor-pointer">
                <input
                  type="checkbox"
                  checked={modifiedOnly}
                  onChange={(e) => setModifiedOnly(e.target.checked)}
                  className="accent-white cursor-pointer"
                />
                <span>Modified ({modifiedF10Count})</span>
              </label>
            </div>

            <div className="flex-1 min-h-0 overflow-y-auto pr-1 space-y-1.5">
              {filteredF10.map((item) => (
                <AdvancedF10Row
                  key={item.key}
                  item={item}
                  value={f10Values[item.key] ?? item.defaultValue}
                  recommended={autoValues[item.key] ?? item.defaultValue}
                  lockedByDlssRr={Boolean(item.requiresDlssd && !dlssRrUnlocked)}
                  onChange={(v) => onChangeF10Value(item.key, v)}
                  onOpenHelp={onOpenHelp}
                />
              ))}
            </div>
          </div>
        </div>
      </div>
    )
  }

  // =========================================================================
  // DEFAULT CONSUMER GAME TUNING VIEW (VISUALS | CONTROLLER & INPUT)
  // =========================================================================
  return (
    <div className="h-full overflow-y-auto px-6 sm:px-10 py-5">
      <div className="max-w-4xl mx-auto space-y-6">
        {/* Top Header + Segmented Switcher */}
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-[22px] font-semibold tracking-tight text-white">
              Game Tuning
            </h1>
            <p className="text-[13px] text-[#888888] mt-0.5">
              Graphics quality, display output, and controller calibration.
            </p>
          </div>

          <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-[#141414] border border-[#222222]">
            <button
              type="button"
              onClick={() => onSelectSubTab('visuals')}
              className={`h-8.5 px-4 rounded-lg text-[12.5px] font-medium inline-flex items-center gap-2 transition-colors cursor-pointer ${
                subTab === 'visuals'
                  ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                  : 'text-[#8e8e8e] hover:text-white'
              }`}
            >
              <Monitor className="w-3.5 h-3.5" />
              <span>Visuals &amp; Display</span>
            </button>

            <button
              type="button"
              onClick={() => onSelectSubTab('input')}
              className={`h-8.5 px-4 rounded-lg text-[12.5px] font-medium inline-flex items-center gap-2 transition-colors cursor-pointer ${
                subTab === 'input'
                  ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                  : 'text-[#8e8e8e] hover:text-white'
              }`}
            >
              <Gamepad2 className="w-3.5 h-3.5" />
              <span>Controller &amp; Input</span>
            </button>
          </div>
        </div>

        {subTab === 'visuals' ? (
          <div className="space-y-6">
            {/* Focal Point: 5 Visual Preset Cards + Clean VRAM Bar */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] p-5 space-y-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="text-[14px] font-semibold text-white">
                    Overall Quality Profile
                  </h2>
                  <p className="text-[12px] text-[#888888]">
                    Recommended for {hardware.gpuName.replace('NVIDIA GeForce ', '')}:{' '}
                    <span className="text-[#d4d4d4] font-medium">
                      {hardware.recommendedTier}
                    </span>
                  </p>
                </div>

                {/* Clean VRAM Indicator */}
                <div className="flex items-center gap-3">
                  <div className="text-right">
                    <div className="text-[11px] text-[#888888]">
                      Estimated VRAM
                    </div>
                    <div className="font-mono tabular-nums text-[12px] font-medium text-white">
                      {vramEstimate.gb} / {hardware.vramTotalGb} GB
                    </div>
                  </div>
                  <div className="w-28 h-2 rounded-full bg-[#0a0a0a] border border-[#242424] overflow-hidden">
                    <motion.div
                      animate={{ scaleX: vramEstimate.pct / 100 }}
                      style={{ transformOrigin: 'left center' }}
                      className={`h-full w-full ${
                        vramEstimate.over ? 'bg-amber-400' : 'bg-emerald-400'
                      }`}
                    />
                  </div>
                </div>
              </div>

              <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5">
                {PRESET_CARDS.map((card) => {
                  const active = settings.specPreset === card.id
                  return (
                    <button
                      key={card.id}
                      type="button"
                      onClick={() => onSelectSpecPreset(card.id)}
                      className={`p-3.5 rounded-xl border text-left transition-colors cursor-pointer ${
                        active
                          ? 'bg-[#1f1f1f] border-white text-white'
                          : 'bg-[#0e0e0e] border-[#222222] hover:border-[#343434] text-[#bdbdbd]'
                      }`}
                    >
                      <div className="text-[13px] font-semibold text-white">
                        {card.title}
                      </div>
                      <div className="text-[11px] text-[#808080] mt-0.5 leading-snug">
                        {card.subtitle}
                      </div>
                    </button>
                  )
                })}
              </div>
            </section>

            {/* Essential Consumer Display Controls (6 Spacious Rows) */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
              <ConsumerRow
                title="Resolution"
                description="Target display output resolution."
              >
                <CleanSelect
                  value={settings.resolution}
                  onChange={(v) =>
                    onUpdateQuickDock({
                      resolution: v as ResolutionQuickId,
                      specPreset: 'custom',
                    })
                  }
                  options={[
                    { value: '720p', label: '1280 × 720 (720p)' },
                    { value: '936p', label: '1664 × 936 (936p)' },
                    { value: '1080p', label: '1920 × 1080 (1080p)' },
                    { value: '1440p', label: '2560 × 1440 (1440p)' },
                    { value: '3440x1440', label: '3440 × 1440 (Ultrawide)' },
                    { value: '4k', label: '3840 × 2160 (4K UHD)' },
                  ]}
                />
              </ConsumerRow>

              <ConsumerRow
                title="Display Mode"
                description="Borderless supports instant Alt+Tab switching."
              >
                <PillGroup
                  value={settings.displayMode}
                  options={[
                    { value: 'borderless', label: 'Borderless' },
                    { value: 'windowed', label: 'Windowed' },
                    { value: 'fullscreen', label: 'Fullscreen' },
                  ]}
                  onChange={(v) =>
                    onUpdateQuickDock({
                      displayMode: v as DisplayModeId,
                      specPreset: 'custom',
                    })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="Upscaling & Anti-Aliasing"
                description="Reconstructs native sharpness from a lower internal render target."
              >
                <CleanSelect
                  value={settings.upscaler}
                  onChange={(v) =>
                    onUpdateQuickDock({
                      upscaler: v as UpscalerQuickId,
                      specPreset: 'custom',
                    })
                  }
                  options={[
                    { value: 'dlss-perf', label: 'NVIDIA DLSS · Performance' },
                    { value: 'dlss-balanced', label: 'NVIDIA DLSS · Balanced' },
                    { value: 'dlss-quality', label: 'NVIDIA DLSS · Quality' },
                    { value: 'dlaa', label: 'NVIDIA DLAA (Native)' },
                    { value: 'fsr3-perf', label: 'AMD FSR 3 · Performance' },
                    { value: 'fsr3-balanced', label: 'AMD FSR 3 · Balanced' },
                    { value: 'fsr3-quality', label: 'AMD FSR 3 · Quality' },
                    { value: 'off', label: 'Off (TAA)' },
                  ]}
                />
              </ConsumerRow>

              <ConsumerRow
                title="Frame Rate Limit"
                description="Caps frame output for consistent frame pacing and lower thermals."
              >
                <CleanSelect
                  value={String(settings.fpsCap)}
                  onChange={(v) =>
                    onUpdateQuickDock({
                      fpsCap: Number(v) as FpsCapQuickId,
                      specPreset: 'custom',
                    })
                  }
                  options={[
                    { value: '0', label: 'Default' },
                    { value: '30', label: '30 FPS' },
                    { value: '40', label: '40 FPS' },
                    { value: '60', label: '60 FPS' },
                    { value: '90', label: '90 FPS' },
                    { value: '120', label: '120 FPS' },
                    { value: '144', label: '144 FPS' },
                    { value: '1000', label: 'Uncapped' },
                  ]}
                />
              </ConsumerRow>

              <ConsumerRow
                title="Hardware Ray Tracing"
                description="Ray-traced sun shadows and glossy world reflections."
              >
                <CleanSwitch
                  checked={settings.rayTracing}
                  onChange={(v) =>
                    onUpdateQuickDock({ rayTracing: v, specPreset: 'custom' })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="Dynamic Interior Lighting Fix"
                description="Restores natural window bounce light indoors when Ray Tracing is off."
              >
                <CleanSwitch
                  checked={settings.dynamicWeatherFix}
                  onChange={(v) => onUpdateSettings({ dynamicWeatherFix: v })}
                />
              </ConsumerRow>

              <ConsumerRow
                title="Streaming Memory Tier"
                description="Series S reduces VRAM pressure on 8–12 GB GPUs; Series X maximizes distant detail."
              >
                <PillGroup
                  value={settings.consoleProfile}
                  options={[
                    { value: 'series-s', label: 'Series S' },
                    { value: 'series-x', label: 'Series X' },
                  ]}
                  onChange={(v) =>
                    onUpdateQuickDock({
                      consoleProfile: v as ConsoleProfileId,
                      specPreset: 'custom',
                    })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="Skip Startup Intro"
                description="Bypass studio logos and startup cinematics to load straight into the main menu."
              >
                <CleanSwitch
                  checked={settings.skipIntro}
                  onChange={(v) => onUpdateSettings({ skipIntro: v })}
                />
              </ConsumerRow>
            </section>

            {/* Progressive Disclosure Entry to All Engine Levers */}
            <button
              type="button"
              onClick={() => onSelectSubTab('advanced-f10')}
              className="w-full rounded-2xl bg-[#141414] hover:bg-[#181818] border border-[#222222] hover:border-[#323232] p-5 flex items-center justify-between gap-4 text-left transition-colors cursor-pointer"
            >
              <div className="flex items-center gap-3.5">
                <div className="w-10 h-10 rounded-xl bg-[#0e0e0e] border border-[#242424] flex items-center justify-center shrink-0">
                  <Sliders className="w-4.5 h-4.5 text-[#d4d4d4]" />
                </div>
                <div>
                  <div className="flex items-center gap-2">
                    <span className="text-[14px] font-semibold text-white">
                      Advanced Engine Parameters (F10)
                    </span>
                    {modifiedF10Count > 0 && (
                      <span className="font-mono text-[10.5px] px-2 py-0.5 rounded-md bg-[#202020] border border-[#303030] text-[#d4d4d4]">
                        {modifiedF10Count} modified
                      </span>
                    )}
                  </div>
                  <p className="text-[12px] text-[#888888] mt-0.5">
                    Configure granular LOD, shadow, volumetric, texture pool, and worker settings.
                  </p>
                </div>
              </div>
              <ChevronRight className="w-4.5 h-4.5 text-[#777777] shrink-0" />
            </button>
          </div>
        ) : (
          /* =============================================================== */
          /* CONTROLLER & INPUT SUB-TAB (WITH PROGRESSIVE DISCLOSURE)        */
          /* =============================================================== */
          <div className="space-y-6">
            <div className="flex justify-end">
              <button
                type="button"
                onClick={onResetControls}
                disabled={
                  JSON.stringify(controls) === JSON.stringify(DEFAULT_CONTROLS)
                }
                className="h-8 px-3 rounded-lg bg-[#141414] hover:bg-[#1c1c1c] disabled:opacity-40 border border-[#242424] text-[12px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
              >
                <RotateCcw className="w-3.5 h-3.5" />
                <span>Reset Input Defaults</span>
              </button>
            </div>

            {/* Mouse & Keyboard Essentials */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
              <div className="px-5 py-3.5 flex items-center gap-2.5">
                <Keyboard className="w-4 h-4 text-[#9e9e9e]" />
                <h2 className="text-[14px] font-semibold text-white">
                  Mouse &amp; Keyboard
                </h2>
              </div>

              <ConsumerRow
                title="Mouse Sensitivity"
                description="Direct 1:1 look speed multiplier."
              >
                <div className="flex items-center gap-3">
                  <input
                    type="range"
                    min={0.25}
                    max={3.0}
                    step={0.05}
                    value={controls.mouseSensitivity}
                    onChange={(e) =>
                      onUpdateControls({
                        mouseSensitivity: Number(e.target.value),
                      })
                    }
                    className="w-32 accent-white cursor-pointer"
                  />
                  <span className="w-12 text-right font-mono tabular-nums text-[12.5px] text-white">
                    {controls.mouseSensitivity.toFixed(2)}×
                  </span>
                </div>
              </ConsumerRow>

              <ConsumerRow
                title="Keyboard Layout"
                description="Automatic physical key mapping for movement."
              >
                <PillGroup
                  value={controls.keyboardLayout}
                  options={[
                    { value: 'Auto', label: 'Auto' },
                    { value: 'QWERTY', label: 'QWERTY' },
                    { value: 'AZERTY', label: 'AZERTY' },
                    { value: 'QWERTZ', label: 'QWERTZ' },
                  ]}
                  onChange={(v) =>
                    onUpdateControls({
                      keyboardLayout: v as ControlsConfig['keyboardLayout'],
                    })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="Invert Vertical Look"
                description="Reverses vertical mouse pitch."
              >
                <CleanSwitch
                  checked={controls.invertMouseY}
                  onChange={(v) => onUpdateControls({ invertMouseY: v })}
                />
              </ConsumerRow>
            </section>

            {/* DualSense Wireless Controller Essentials */}
            <section className="relative overflow-hidden rounded-2xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
              <div
                aria-hidden="true"
                style={{ background: LIGHTBAR_COLORS[controls.lightbarMode] }}
                className="h-[2px] w-full"
              />
              <div className="px-5 py-3.5 flex items-center gap-2.5">
                <Gamepad2 className="w-4 h-4 text-[#9e9e9e]" />
                <h2 className="text-[14px] font-semibold text-white">
                  Controller &amp; DualSense Features
                </h2>
              </div>

              <ConsumerRow
                title="On-Screen Button Icons"
                description="Choose automatic detection or lock controller glyphs."
              >
                <CleanSelect
                  value={controls.buttonPrompts}
                  onChange={(v) =>
                    onUpdateControls({
                      buttonPrompts: v as ControlsConfig['buttonPrompts'],
                    })
                  }
                  options={[
                    { value: 'Auto', label: 'Auto-Detect' },
                    { value: 'Keyboard & Mouse', label: 'Keyboard & Mouse' },
                    { value: 'Xbox', label: 'Xbox' },
                    { value: 'PlayStation', label: 'PlayStation' },
                  ]}
                />
              </ConsumerRow>

              <ConsumerRow
                title="DualSense Adaptive Triggers"
                description="Weapon trigger resistance and vehicle brake tension."
              >
                <PillGroup
                  value={controls.adaptiveTriggers}
                  options={[
                    { value: 'Auto', label: 'Auto' },
                    { value: 'On', label: 'On' },
                    { value: 'Off', label: 'Off' },
                  ]}
                  onChange={(v) =>
                    onUpdateControls({
                      adaptiveTriggers: v as ControlsConfig['adaptiveTriggers'],
                    })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="Controller Lightbar"
                description="Dynamic game-reactive lighting or static color."
              >
                <div className="flex items-center gap-2.5">
                  <span
                    style={{ background: LIGHTBAR_COLORS[controls.lightbarMode] }}
                    className="w-3.5 h-3.5 rounded-full border border-[#333333]"
                  />
                  <CleanSelect
                    value={controls.lightbarMode}
                    onChange={(v) =>
                      onUpdateControls({
                        lightbarMode: v as ControlsConfig['lightbarMode'],
                      })
                    }
                    options={[
                      { value: 'Dynamic', label: 'Dynamic' },
                      { value: 'Off', label: 'Off' },
                      { value: 'Blue', label: 'Blue' },
                      { value: 'Red', label: 'Red' },
                      { value: 'Amber', label: 'Amber' },
                      { value: 'Magenta', label: 'Magenta' },
                      { value: 'White', label: 'White' },
                    ]}
                  />
                </div>
              </ConsumerRow>

              <ConsumerRow
                title="Input Device Priority"
                description="Choose automatic switching, or lock to Mouse & Keyboard or Controller."
              >
                <PillGroup
                  value={controls.inputPriority}
                  options={[
                    { value: 'Auto', label: 'Auto' },
                    { value: 'Mouse & Keyboard', label: 'M&K' },
                    { value: 'Controller', label: 'Controller' },
                  ]}
                  onChange={(v) =>
                    onUpdateControls({
                      inputPriority: v as ControlsConfig['inputPriority'],
                    })
                  }
                />
              </ConsumerRow>

              <ConsumerRow
                title="DualSense Haptics (USB / Bluetooth)"
                description="Enables PlayStation 5 actuator haptic audio feedback on DualSense controllers."
              >
                <PillGroup
                  value={controls.dualsenseHaptics}
                  options={[
                    { value: 'Auto', label: 'Auto' },
                    { value: 'On', label: 'On' },
                    { value: 'Off', label: 'Off' },
                  ]}
                  onChange={(v) =>
                    onUpdateControls({
                      dualsenseHaptics: v as ControlsConfig['dualsenseHaptics'],
                    })
                  }
                />
              </ConsumerRow>
            </section>

            {/* Progressive Disclosure: Collapsible Advanced Input & HUD Calibration */}
            <section className="rounded-2xl bg-[#141414] border border-[#222222] overflow-hidden">
              <button
                type="button"
                onClick={() => setAdvancedInputOpen((p) => !p)}
                className="w-full px-5 py-4 flex items-center justify-between text-left hover:bg-[#181818] transition-colors cursor-pointer"
              >
                <div>
                  <div className="text-[13.5px] font-semibold text-white">
                    Advanced Input &amp; HUD Calibration
                  </div>
                  <div className="text-[12px] text-[#888888]">
                    Raw mouse mode, vehicle camera auto-center, haptics boost, F3 overlay, and ultrawide HUD.
                  </div>
                </div>
                <ChevronDown
                  className={`w-4 h-4 text-[#888888] transition-transform ${
                    advancedInputOpen ? 'rotate-180' : ''
                  }`}
                />
              </button>

              <AnimatePresence initial={false}>
                {advancedInputOpen && (
                  <motion.div
                    initial={{ opacity: 0 }}
                    animate={{ opacity: 1 }}
                    exit={{ opacity: 0 }}
                    className="border-t border-[#1f1f1f] divide-y divide-[#1f1f1f]"
                  >
                    <ConsumerRow
                      title="Mouse Camera Translation"
                      description="Direct 1:1 raw input vs right-stick curve emulation."
                    >
                      <PillGroup
                        value={controls.mouseCameraMode}
                        options={[
                          { value: 'Direct (1:1)', label: 'Direct (1:1)' },
                          { value: 'Right-Stick', label: 'Right-Stick' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({
                            mouseCameraMode:
                              v as ControlsConfig['mouseCameraMode'],
                          })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Vehicle Camera Auto-Center"
                      description="Delays camera recentering while looking around with the mouse."
                    >
                      <PillGroup
                        value={controls.vehicleAutoCenter}
                        options={[
                          { value: 'Auto (1.5s hold)', label: '1.5s Delay' },
                          { value: 'On', label: 'On' },
                          { value: 'Off', label: 'Off' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({
                            vehicleAutoCenter:
                              v as ControlsConfig['vehicleAutoCenter'],
                          })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Scroll-Wheel Optic Zoom"
                      description="Smooth variable scope magnification on scroll wheel."
                    >
                      <CleanSwitch
                        checked={controls.scrollWheelScopeZoom}
                        onChange={(v) =>
                          onUpdateControls({ scrollWheelScopeZoom: v })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Invert Mouse Wheel"
                      description="Flips scroll wheel weapon selection direction."
                    >
                      <CleanSwitch
                        checked={controls.invertMouseWheel}
                        onChange={(v) =>
                          onUpdateControls({ invertMouseWheel: v })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Trigger Resistance Strength"
                      description="Force level for L2/R2 adaptive triggers."
                    >
                      <PillGroup
                        value={controls.triggerStrength}
                        options={[
                          { value: 'Strong', label: 'Strong' },
                          { value: 'Medium', label: 'Medium' },
                          { value: 'Weak', label: 'Weak' },
                          { value: 'Off', label: 'Off' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({
                            triggerStrength:
                              v as ControlsConfig['triggerStrength'],
                          })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Haptics Pre-Amp Gain"
                      description="Boosts DualSense HD rumble strength (+0 to +14 dB)."
                    >
                      <div className="flex items-center gap-3">
                        <input
                          type="range"
                          min={0}
                          max={14}
                          step={1}
                          value={controls.hapticsGainDb}
                          onChange={(e) =>
                            onUpdateControls({
                              hapticsGainDb: Number(e.target.value),
                            })
                          }
                          className="w-28 accent-white cursor-pointer"
                        />
                        <span className="w-12 text-right font-mono tabular-nums text-[12px] text-white">
                          +{controls.hapticsGainDb} dB
                        </span>
                      </div>
                    </ConsumerRow>

                    <ConsumerRow
                      title="In-Game Performance Overlay (F3)"
                      description="Shows the F3 performance overlay automatically when the game starts."
                    >
                      <CleanSwitch
                        checked={controls.performanceOverlayF3}
                        onChange={(v) =>
                          onUpdateControls({ performanceOverlayF3: v })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Compact FPS-Only Overlay (F3)"
                      description="Shrinks the F3 overlay to a tiny single-line FPS & frame-time counter."
                    >
                      <CleanSwitch
                        checked={controls.performanceOverlayCompact}
                        onChange={(v) =>
                          onUpdateControls({ performanceOverlayCompact: v })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Aim (ADS) Sensitivity"
                      description="Mouse sensitivity multiplier while aiming down sights (0.25 to 2.0)."
                    >
                      <div className="flex items-center gap-3">
                        <input
                          type="range"
                          min={0.25}
                          max={2}
                          step={0.25}
                          value={controls.adsSensitivity}
                          onChange={(e) =>
                            onUpdateControls({ adsSensitivity: Number(e.target.value) })
                          }
                          className="w-28 accent-white cursor-pointer"
                        />
                        <span className="w-12 text-right font-mono tabular-nums text-[12px] text-white">
                          {controls.adsSensitivity.toFixed(2)}×
                        </span>
                      </div>
                    </ConsumerRow>

                    <ConsumerRow
                      title="Walk Speed Scale"
                      description="Movement speed while holding the walk key (20% to 80%)."
                    >
                      <div className="flex items-center gap-3">
                        <input
                          type="range"
                          min={0.2}
                          max={0.8}
                          step={0.1}
                          value={controls.walkScale}
                          onChange={(e) =>
                            onUpdateControls({ walkScale: Number(e.target.value) })
                          }
                          className="w-28 accent-white cursor-pointer"
                        />
                        <span className="w-12 text-right font-mono tabular-nums text-[12px] text-white">
                          {Math.round(controls.walkScale * 100)}%
                        </span>
                      </div>
                    </ConsumerRow>

                    <ConsumerRow
                      title="Toggle Aim"
                      description="Press aim once to stay aimed instead of holding the button."
                    >
                      <CleanSwitch
                        checked={controls.aimToggle}
                        onChange={(v) => onUpdateControls({ aimToggle: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Toggle Sprint"
                      description="Press sprint once to keep sprinting instead of holding Shift."
                    >
                      <CleanSwitch
                        checked={controls.sprintToggle}
                        onChange={(v) => onUpdateControls({ sprintToggle: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Left Mouse Button Melee"
                      description="Allows attacking with LMB when unarmed or holding a melee weapon."
                    >
                      <CleanSwitch
                        checked={controls.lmbMelee}
                        onChange={(v) => onUpdateControls({ lmbMelee: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Keyboard Driving Mode"
                      description="Enables dedicated keyboard throttle/brake/handbrake driving binds."
                    >
                      <CleanSwitch
                        checked={controls.keyboardDriving}
                        onChange={(v) => onUpdateControls({ keyboardDriving: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Vehicle Auto-Center Delay"
                      description="Seconds to wait before recentering the vehicle camera (0.5 to 5.0 s)."
                    >
                      <CleanSelect
                        value={String(controls.vehicleAutoCenterDelay)}
                        options={[
                          { value: '0.5', label: '0.5 s' },
                          { value: '1', label: '1.0 s' },
                          { value: '1.5', label: '1.5 s (Default)' },
                          { value: '2', label: '2.0 s' },
                          { value: '3', label: '3.0 s' },
                          { value: '5', label: '5.0 s' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({ vehicleAutoCenterDelay: Number(v) })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Mouse Flight Controls"
                      description="Steers aircraft pitch and roll using mouse movement."
                    >
                      <CleanSwitch
                        checked={controls.flightMouse}
                        onChange={(v) => onUpdateControls({ flightMouse: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Invert Y in Aircraft"
                      description="Inverts vertical mouse pitch while flying."
                    >
                      <PillGroup
                        value={controls.invertYFlight}
                        options={[
                          { value: 'Auto', label: 'Auto' },
                          { value: 'Off', label: 'Off' },
                          { value: 'On', label: 'On' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({
                            invertYFlight: v as ControlsConfig['invertYFlight'],
                          })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Invert Y in Stick Drag Prompts"
                      description="Inverts vertical mouse direction during stick-drag mini-games and prompts."
                    >
                      <PillGroup
                        value={controls.invertYDrag}
                        options={[
                          { value: 'Auto', label: 'Auto' },
                          { value: 'Off', label: 'Off' },
                          { value: 'On', label: 'On' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({
                            invertYDrag: v as ControlsConfig['invertYDrag'],
                          })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Stick Drag Range"
                      description="Mouse pixel travel for full stick deflection in drag prompts (100 to 1200)."
                    >
                      <CleanSelect
                        value={String(controls.stickDragRange)}
                        options={[
                          { value: '100', label: '100 px' },
                          { value: '200', label: '200 px' },
                          { value: '300', label: '300 px' },
                          { value: '400', label: '400 px (Default)' },
                          { value: '600', label: '600 px' },
                          { value: '800', label: '800 px' },
                          { value: '1200', label: '1200 px' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({ stickDragRange: Number(v) })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Keyboard & Mouse in Menus"
                      description="Enables cursor and keyboard navigation inside in-game menus."
                    >
                      <CleanSwitch
                        checked={controls.menuControls}
                        onChange={(v) => onUpdateControls({ menuControls: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Weapon Wheel Mouse Selection"
                      description="Select weapon wheel sectors by moving the mouse."
                    >
                      <CleanSwitch
                        checked={controls.weaponWheelMouse}
                        onChange={(v) => onUpdateControls({ weaponWheelMouse: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Weapon Wheel Number Keys"
                      description="Allows pressing number keys to jump directly to weapon wheel slots."
                    >
                      <CleanSwitch
                        checked={controls.wheelSlotKeys}
                        onChange={(v) => onUpdateControls({ wheelSlotKeys: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Scroll Cycles Weapon Wheel Slots"
                      description="Uses the mouse wheel to step through items inside the active sector."
                    >
                      <CleanSwitch
                        checked={controls.wheelSlotCycle}
                        onChange={(v) => onUpdateControls({ wheelSlotCycle: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Reverse Weapon Wheel Scroll"
                      description="Flips the scroll direction inside the weapon wheel."
                    >
                      <CleanSwitch
                        checked={controls.wheelScrollReverse}
                        onChange={(v) => onUpdateControls({ wheelScrollReverse: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Mouse Controls on Map"
                      description="Allows panning and zooming the world map with the mouse."
                    >
                      <CleanSwitch
                        checked={controls.mapMouse}
                        onChange={(v) => onUpdateControls({ mapMouse: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Invert Map Zoom Wheel"
                      description="Flips scroll wheel zoom direction on the map."
                    >
                      <CleanSwitch
                        checked={controls.mapWheelInvert}
                        onChange={(v) => onUpdateControls({ mapWheelInvert: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Invert Map Drag"
                      description="Flips click-and-drag panning direction on the map."
                    >
                      <CleanSwitch
                        checked={controls.mapDragInvert}
                        onChange={(v) => onUpdateControls({ mapDragInvert: v })}
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Map Drag Sensitivity"
                      description="Pan speed when dragging the world map (0.5 to 8.0)."
                    >
                      <CleanSelect
                        value={String(controls.mapDragSens)}
                        options={[
                          { value: '0.5', label: '0.5×' },
                          { value: '1', label: '1.0×' },
                          { value: '1.5', label: '1.5×' },
                          { value: '2', label: '2.0×' },
                          { value: '2.5', label: '2.5× (Default)' },
                          { value: '3.5', label: '3.5×' },
                          { value: '5', label: '5.0×' },
                          { value: '8', label: '8.0×' },
                        ]}
                        onChange={(v) =>
                          onUpdateControls({ mapDragSens: Number(v) })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Startup Bottleneck Advisor"
                      description="Shows a brief notice on boot if driver settings limit performance."
                    >
                      <CleanSwitch
                        checked={controls.startupAdvisor}
                        onChange={(v) =>
                          onUpdateControls({ startupAdvisor: v })
                        }
                      />
                    </ConsumerRow>

                    <ConsumerRow
                      title="Ultrawide HUD Stretch"
                      description="Expands HUD edges on 21:9 and 32:9 monitors."
                    >
                      <CleanSwitch
                        checked={controls.stretchToFill}
                        onChange={(v) => onUpdateControls({ stretchToFill: v })}
                      />
                    </ConsumerRow>
                  </motion.div>
                )}
              </AnimatePresence>
            </section>
          </div>
        )}
      </div>
    </div>
  )
}

function ConsumerRow({
  title,
  description,
  children,
}: {
  title: string
  description: string
  children: React.ReactNode
}) {
  return (
    <div className="px-5 py-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
      <div className="min-w-0">
        <div className="text-[13.5px] font-medium text-white">{title}</div>
        <div className="text-[12px] text-[#858585] mt-0.5">{description}</div>
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  )
}

function CleanSelect({
  value,
  options,
  onChange,
}: {
  value: string
  options: Array<{ value: string; label: string }>
  onChange: (next: string) => void
}) {
  return (
    <select
      value={value}
      onChange={(e) => onChange(e.target.value)}
      className="h-9 min-w-[200px] px-3 rounded-xl bg-[#0c0c0c] border border-[#262626] hover:border-[#383838] text-[12.5px] font-medium text-white cursor-pointer"
    >
      {options.map((o) => (
        <option key={o.value} value={o.value} className="bg-[#141414]">
          {o.label}
        </option>
      ))}
    </select>
  )
}

function PillGroup({
  value,
  options,
  onChange,
}: {
  value: string
  options: Array<{ value: string; label: string }>
  onChange: (next: string) => void
}) {
  return (
    <div className="inline-flex items-center gap-1 p-1 rounded-xl bg-[#0c0c0c] border border-[#242424]">
      {options.map((o) => {
        const active = value === o.value
        return (
          <button
            key={o.value}
            type="button"
            onClick={() => onChange(o.value)}
            className={`h-7 px-3 rounded-lg text-[12px] font-medium transition-colors cursor-pointer ${
              active
                ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                : 'text-[#888888] hover:text-white'
            }`}
          >
            {o.label}
          </button>
        )
      })}
    </div>
  )
}

function CleanSwitch({
  checked,
  onChange,
}: {
  checked: boolean
  onChange: (next: boolean) => void
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={`relative w-10 h-5.5 rounded-full border transition-colors cursor-pointer ${
        checked
          ? 'bg-[#ededed] border-[#ededed]'
          : 'bg-[#0c0c0c] border-[#2c2c2c]'
      }`}
    >
      <motion.span
        animate={{ x: checked ? 19 : 2 }}
        transition={{ type: 'spring', stiffness: 520, damping: 34 }}
        className={`block w-4 h-4 rounded-full ${
          checked ? 'bg-[#0a0a0a]' : 'bg-[#6e6e6e]'
        }`}
      />
    </button>
  )
}

function AdvancedF10Row({
  item,
  value,
  recommended,
  lockedByDlssRr,
  onChange,
  onOpenHelp,
}: {
  item: F10ItemSchema
  value: string
  recommended: string
  lockedByDlssRr: boolean
  onChange: (next: string) => void
  onOpenHelp: (data: HelpPopoverData) => void
}) {
  const isModified = value !== 'default' && value !== item.defaultValue
  return (
    <div className="rounded-xl bg-[#141414] border border-[#222222] px-4 py-3 flex flex-col sm:flex-row sm:items-center justify-between gap-3">
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <span className="text-[13px] font-medium text-white">
            {item.label}
          </span>
          {value === recommended && (
            <span className="text-[10px] px-1.5 py-0.2 rounded bg-emerald-500/10 border border-emerald-500/30 text-emerald-300">
              Rec
            </span>
          )}
          <button
            type="button"
            onClick={(e) => {
              const r = e.currentTarget.getBoundingClientRect()
              onOpenHelp({
                title: item.label,
                description: item.description,
                recommended,
                perfImpact: item.perfImpact,
                iniKey: `[${item.iniSection}] ${item.iniKey}`,
                envVar: item.envVar,
                applyTiming: item.applyTiming,
                anchorRect: {
                  top: r.top,
                  left: r.left,
                  width: r.width,
                  height: r.height,
                },
              })
            }}
            className="text-[#666666] hover:text-white cursor-pointer"
          >
            <HelpCircle className="w-3.5 h-3.5" />
          </button>
        </div>
        <p className="text-[11.5px] text-[#808080] truncate mt-0.5">
          {item.description}
        </p>
      </div>

      <div className="flex items-center gap-2 shrink-0">
        {isModified && (
          <button
            type="button"
            title="Reset to default"
            onClick={() => onChange(item.defaultValue)}
            className="h-7 w-7 rounded-lg bg-[#0c0c0c] hover:bg-[#1d1d1d] border border-[#262626] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
          >
            <RotateCcw className="w-3 h-3" />
          </button>
        )}

        {item.kind === 'toggle' && (
          <div className="flex items-center gap-2">
            {lockedByDlssRr && (
              <span className="inline-flex items-center gap-1 text-[11px] text-amber-300">
                <Lock className="w-3 h-3" /> RT+DLSS
              </span>
            )}
            <CleanSwitch
              checked={value === 'on' || value === 'true' || value === '1'}
              onChange={(next) => {
                if (lockedByDlssRr) return
                const isNumericToggle =
                  item.iniSection === 'LauncherEnv' ||
                  (item.options?.some((o) => o.value === '1' || o.value === '0') ?? false)
                onChange(next ? (isNumericToggle ? '1' : 'on') : (isNumericToggle ? '0' : 'off'))
              }}
            />
          </div>
        )}

        {item.kind === 'select' && item.options && (
          <div className="flex items-center gap-2">
            {lockedByDlssRr && (item.key === 'ray_denoiser' || item.key === 'rr_preset') && (
              <span
                title="Only DLSS Ray Reconstruction (DLSS-RR) requires NVIDIA RTX + DLSS + nvngx_dlssd.dll. Raw, NRD ReBLUR, and FidelityFX 1.3 work on all GPUs and upscalers."
                className="inline-flex items-center gap-1 text-[11px] text-amber-300"
              >
                <Lock className="w-3 h-3" /> {item.key === 'rr_preset' ? 'RR locked' : 'DLSS-RR locked'}
              </span>
            )}
            <select
              value={value}
              disabled={lockedByDlssRr && item.key === 'rr_preset'}
              onChange={(e) => {
                if (lockedByDlssRr && item.key === 'ray_denoiser' && e.target.value === 'dlss_rr') {
                  return
                }
                onChange(e.target.value)
              }}
              className="h-8 min-w-[172px] px-2.5 rounded-lg bg-[#0c0c0c] border border-[#262626] text-[12px] text-white cursor-pointer"
            >
              {item.options.map((o) => {
                const disableDlssRr = lockedByDlssRr && item.key === 'ray_denoiser' && o.value === 'dlss_rr'
                return (
                  <option
                    key={o.value}
                    value={o.value}
                    disabled={disableDlssRr}
                    className="bg-[#141414]"
                  >
                    {disableDlssRr ? `${o.label} (RT+DLSS required)` : o.label}
                  </option>
                )
              })}
            </select>
          </div>
        )}

        {item.kind === 'slider' && (
          <div className="flex items-center gap-2.5 w-48 justify-end">
            <input
              type="range"
              min={item.min ?? 0}
              max={item.max ?? 100}
              step={item.step ?? 1}
              value={Number(value)}
              onChange={(e) => onChange(e.target.value)}
              className="w-28 accent-white cursor-pointer"
            />
            <span className="w-14 text-right font-mono tabular-nums text-[11.5px] text-white">
              {value}
              {item.unit ?? ''}
            </span>
          </div>
        )}
      </div>
    </div>
  )
}
