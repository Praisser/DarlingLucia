import { useMemo, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  Flame,
  FolderOpen,
  HelpCircle,
  Info,
  Layers,
  MessageSquare,
  Play,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Square,
  X,
} from 'lucide-react'
import ReadinessChecks from '@/components/views/ReadinessChecks'
import type {
  ConsoleProfileId,
  DisplayModeId,
  FpsCapQuickId,
  GithubReleaseItem,
  HelpPopoverData,
  LauncherSettings,
  PreflightReport,
  ResolutionQuickId,
  SpecPresetId,
  TelemetryPoint,
  TelemetryRunSummary,
  UpscalerQuickId,
} from '@/types/launcher'

interface PlayViewProps {
  settings: LauncherSettings
  preflight: PreflightReport
  latestRelease: GithubReleaseItem | null
  lastRun: TelemetryRunSummary | null
  lastRunSamples: TelemetryPoint[]
  isRefreshingPreflight: boolean
  busyPreflightAction: string | null
  isGameRunning: boolean
  launchStage: string | null
  isWarmingShaders: boolean
  sessionElapsedFormatted: string
  onRefreshPreflight: () => void
  onRunPreflightAction: (actionId: string) => void
  onUpdateQuickDock: (patch: Partial<LauncherSettings>) => void
  onSelectSpecPreset: (preset: SpecPresetId) => void
  onEnableWeatherFix: () => void
  onOpenHelp: (data: HelpPopoverData) => void
  onVerifySha256: () => void
  onOpenGameFolder: () => void
  onOpenPatchNotes: () => void
  onJumpToTuning: () => void
  onJumpToPerformance: () => void
  onJumpToBuilds: () => void
  onOpenFluxer: () => void
  onOpenLogs: () => void
  onPlayOrStop: () => void
  onWarmShaders: () => void
}

const PRESET_NAMES: Record<SpecPresetId, string> = {
  auto: 'Auto',
  'low-spec': 'Performance',
  balanced: 'Balanced',
  'high-1440p': 'Ultra 1440p',
  testing: 'Testing Preset',
  custom: 'Custom',
}

const UPSCALER_NAMES: Record<UpscalerQuickId, string> = {
  'dlss-perf': 'DLSS Performance',
  'dlss-balanced': 'DLSS Balanced',
  'dlss-quality': 'DLSS Quality',
  dlaa: 'DLAA',
  'fsr3-perf': 'FSR 3 Performance',
  'fsr3-balanced': 'FSR 3 Balanced',
  'fsr3-quality': 'FSR 3 Quality',
  off: 'Native AA',
}

export default function PlayView({
  settings,
  preflight,
  latestRelease,
  lastRun,
  lastRunSamples,
  isRefreshingPreflight,
  busyPreflightAction,
  isGameRunning,
  launchStage,
  isWarmingShaders,
  sessionElapsedFormatted,
  onRefreshPreflight,
  onRunPreflightAction,
  onUpdateQuickDock,
  onSelectSpecPreset,
  onEnableWeatherFix,
  onOpenHelp,
  onVerifySha256,
  onOpenGameFolder,
  onOpenPatchNotes,
  onJumpToTuning,
  onJumpToPerformance,
  onJumpToBuilds,
  onOpenFluxer,
  onOpenLogs,
  onPlayOrStop,
  onWarmShaders,
}: PlayViewProps) {
  const [readinessOpen, setReadinessOpen] = useState(false)
  const [playMenuOpen, setPlayMenuOpen] = useState(false)
  const [quickProfileOpen, setQuickProfileOpen] = useState(false)

  const actionableChecks = useMemo(
    () => preflight.checks.filter((c) => c.status !== 'pass'),
    [preflight.checks],
  )

  const sparklinePoints = useMemo(() => {
    if (!lastRunSamples.length) return ''
    const vals = lastRunSamples.map((s) => s.fps)
    const min = Math.min(...vals) * 0.94
    const max = Math.max(...vals) * 1.04
    const span = Math.max(1, max - min)
    return vals
      .map((v, i) => {
        const x = (i / Math.max(1, vals.length - 1)) * 96
        const y = 26 - ((v - min) / span) * 20
        return `${x.toFixed(1)},${y.toFixed(1)}`
      })
      .join(' ')
  }, [lastRunSamples])

  return (
    <div className="relative h-full w-full flex flex-col justify-between px-8 sm:px-10 pb-8 pt-2 select-none">
      {/* Top-Right: Fluxer Community Pill + Quiet System Health Indicator */}
      <div className="flex items-center justify-end gap-2">
        <button
          type="button"
          onClick={onOpenFluxer}
          className="h-8 px-3 rounded-full bg-[#141414]/88 hover:bg-[#1c1c1c] backdrop-blur-md border border-[#262626] inline-flex items-center gap-1.5 text-[12px] text-[#c4c4c4] hover:text-white transition-colors cursor-pointer"
        >
          <MessageSquare className="w-3.5 h-3.5 text-[#a3a3a3]" />
          <span>Fluxer</span>
          <ArrowUpRight className="w-3 h-3 text-[#777777]" />
        </button>

        <button
          type="button"
          onClick={() => setReadinessOpen(true)}
          className="h-8 px-3.5 rounded-full bg-[#141414]/88 hover:bg-[#1c1c1c] backdrop-blur-md border border-[#262626] inline-flex items-center gap-2 text-[12px] text-[#d4d4d4] hover:text-white transition-colors cursor-pointer"
        >
          {actionableChecks.length > 0 ? (
            <>
              <AlertTriangle className="w-3.5 h-3.5 text-amber-400" />
              <span>
                {actionableChecks.length} system optimization
                {actionableChecks.length > 1 ? 's' : ''}
              </span>
            </>
          ) : (
            <>
              <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400" />
              <span>System ready</span>
            </>
          )}
        </button>
      </div>

      {/* Bottom-Anchored Consumer Game Hub: Clear Single Focal Point + Two Calm Cards */}
      <div className="space-y-8">
        {/* Primary Focal Point: Game Title + Riot/Battle.net Split Play Pod */}
        <div className="space-y-5 max-w-xl">
          <div className="space-y-2">
            <h1 className="font-display text-[50px] sm:text-[62px] font-bold tracking-[-0.035em] leading-[0.94] text-white drop-shadow-[0_8px_28px_rgba(0,0,0,0.75)]">
              Darling Lucia
            </h1>

            <p className="text-[13.5px] text-[#a3a3a3]">
              {launchStage ? (
                <span className="text-white">{launchStage}</span>
              ) : isGameRunning ? (
                <span className="inline-flex items-center gap-2 text-emerald-300 font-medium">
                  <span className="w-2 h-2 rounded-full bg-emerald-400 animate-pulse" />
                  In game · <span className="font-mono tabular-nums">{sessionElapsedFormatted}</span>
                </span>
              ) : (
                <span>
                  Ready to play · Build {settings.activeBuildVersion.replace(/^v/, '')}
                </span>
              )}
            </p>
          </div>

          {/* Split Launch Button + Quick Display Pill */}
          <div className="relative flex flex-wrap items-center gap-3">
            {/* Connected Split Play + Context Menu Pod */}
            <div className="relative inline-flex items-stretch rounded-xl shadow-[0_14px_34px_rgba(0,0,0,0.65)]">
              <motion.button
                type="button"
                whileTap={{ scale: 0.985 }}
                disabled={Boolean(launchStage)}
                onClick={onPlayOrStop}
                style={
                  !isGameRunning
                    ? {
                        backgroundColor: 'var(--dl-cta-bg)',
                        color: 'var(--dl-cta-text)',
                      }
                    : undefined
                }
                className={`h-13 min-w-[168px] px-8 rounded-l-xl font-semibold text-[15px] inline-flex items-center justify-center gap-2.5 transition-opacity cursor-pointer disabled:opacity-75 ${
                  isGameRunning
                    ? 'bg-[#dc2626] hover:bg-[#ef4444] text-white'
                    : 'hover:opacity-92'
                }`}
              >
                {isGameRunning ? (
                  <>
                    <Square className="w-4 h-4 fill-current" />
                    <span>Stop</span>
                  </>
                ) : (
                  <>
                    <Play className="w-4 h-4 fill-current" />
                    <span>{launchStage ? 'Launching...' : 'Play'}</span>
                  </>
                )}
              </motion.button>

              <button
                type="button"
                aria-label="Launch Options"
                onClick={() => {
                  setQuickProfileOpen(false)
                  setPlayMenuOpen((p) => !p)
                }}
                style={
                  !isGameRunning
                    ? {
                        backgroundColor: 'var(--dl-cta-bg)',
                        color: 'var(--dl-cta-text)',
                      }
                    : undefined
                }
                className={`h-13 w-11 rounded-r-xl border-l flex items-center justify-center transition-opacity cursor-pointer ${
                  isGameRunning
                    ? 'bg-[#dc2626] hover:bg-[#ef4444] border-white/20 text-white'
                    : 'border-black/15 hover:opacity-88'
                }`}
              >
                <ChevronDown className="w-4 h-4" />
              </button>

              {/* Battle.net / Riot Context Menu */}
              <AnimatePresence>
                {playMenuOpen && (
                  <>
                    <div
                      className="fixed inset-0 z-30"
                      onClick={() => setPlayMenuOpen(false)}
                    />
                    <motion.div
                      initial={{ opacity: 0, y: 8, scale: 0.98 }}
                      animate={{ opacity: 1, y: 0, scale: 1 }}
                      exit={{ opacity: 0, y: 8, scale: 0.98 }}
                      transition={{ duration: 0.13 }}
                      className="absolute bottom-full left-0 mb-2.5 z-40 w-64 rounded-xl bg-[#141414] border border-[#262626] p-1.5 shadow-2xl space-y-0.5"
                    >
                      <MenuButton
                        icon={Flame}
                        label={
                          preflight.shadersWarm
                            ? 'Shader Cache Ready'
                            : isWarmingShaders
                              ? 'Pre-warming Shaders...'
                              : 'Pre-warm Shaders'
                        }
                        disabled={preflight.shadersWarm || isWarmingShaders}
                        onClick={() => {
                          setPlayMenuOpen(false)
                          onWarmShaders()
                        }}
                      />
                      <MenuButton
                        icon={ShieldCheck}
                        label="Verify Game Files"
                        onClick={() => {
                          setPlayMenuOpen(false)
                          onVerifySha256()
                        }}
                      />
                      <MenuButton
                        icon={Layers}
                        label="Manage Versions & Updates"
                        onClick={() => {
                          setPlayMenuOpen(false)
                          onJumpToBuilds()
                        }}
                      />
                      <MenuButton
                        icon={FolderOpen}
                        label="Show in Explorer"
                        onClick={() => {
                          setPlayMenuOpen(false)
                          onOpenGameFolder()
                        }}
                      />
                      <div className="h-px bg-[#222222] my-1" />
                      <MenuButton
                        icon={SlidersHorizontal}
                        label="Game Tuning"
                        onClick={() => {
                          setPlayMenuOpen(false)
                          onJumpToTuning()
                        }}
                      />
                    </motion.div>
                  </>
                )}
              </AnimatePresence>
            </div>

            {/* Calm Quick-Display Trigger Pill */}
            <button
              type="button"
              onClick={() => {
                setPlayMenuOpen(false)
                setQuickProfileOpen((p) => !p)
              }}
              className="h-13 px-4 rounded-xl bg-[#141414]/90 hover:bg-[#1a1a1a] backdrop-blur-md border border-[#242424] hover:border-[#343434] inline-flex items-center gap-3 text-left transition-colors cursor-pointer"
            >
              <SlidersHorizontal className="w-4 h-4 text-[#888888]" />
              <div>
                <div className="text-[12.5px] font-medium text-white leading-tight">
                  {PRESET_NAMES[settings.specPreset]} · {settings.resolution.toUpperCase()}
                </div>
                <div className="text-[11px] text-[#888888] leading-tight mt-0.5">
                  {UPSCALER_NAMES[settings.upscaler]} ·{' '}
                  {settings.fpsCap === 0
                    ? 'Default Cap'
                    : settings.fpsCap === 1000
                      ? 'Uncapped'
                      : `${settings.fpsCap} FPS`}
                </div>
              </div>
            </button>

            {/* Floating Quick-Profile Popover */}
            <AnimatePresence>
              {quickProfileOpen && (
                <>
                  <div
                    className="fixed inset-0 z-30"
                    onClick={() => setQuickProfileOpen(false)}
                  />
                  <motion.div
                    initial={{ opacity: 0, y: 8, scale: 0.98 }}
                    animate={{ opacity: 1, y: 0, scale: 1 }}
                    exit={{ opacity: 0, y: 8, scale: 0.98 }}
                    transition={{ duration: 0.14 }}
                    className="absolute bottom-full left-0 mb-3 z-40 w-[520px] max-w-[calc(100vw-64px)] rounded-2xl bg-[#141414] border border-[#262626] p-5 shadow-[0_24px_70px_rgba(0,0,0,0.9)] space-y-4"
                  >
                    <div className="flex items-center justify-between">
                      <div>
                        <h3 className="text-[14px] font-semibold text-white">
                          Quick Display Profile
                        </h3>
                        <p className="text-[11.5px] text-[#888888]">
                          Adjust common visuals here or open Game Tuning for all options.
                        </p>
                      </div>
                      <button
                        type="button"
                        onClick={() => setQuickProfileOpen(false)}
                        className="h-7 w-7 rounded-lg hover:bg-[#202020] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
                      >
                        <X className="w-4 h-4" />
                      </button>
                    </div>

                    {/* Presets */}
                    <div className="grid grid-cols-3 gap-1.5 bg-[#0a0a0a] p-1 rounded-xl border border-[#222222]">
                      {(
                        [
                          'auto',
                          'low-spec',
                          'balanced',
                          'high-1440p',
                          'testing',
                          'custom',
                        ] as SpecPresetId[]
                      ).map((p) => {
                        const active = settings.specPreset === p
                        return (
                          <button
                            key={p}
                            type="button"
                            onClick={() => onSelectSpecPreset(p)}
                            className={`h-8 rounded-lg text-[11.5px] font-medium transition-colors cursor-pointer ${
                              active
                                ? 'bg-[#ededed] text-[#0a0a0a] font-semibold'
                                : 'text-[#888888] hover:text-white'
                            }`}
                          >
                            {PRESET_NAMES[p]}
                          </button>
                        )
                      })}
                    </div>

                    <div className="grid grid-cols-2 sm:grid-cols-3 gap-2.5">
                      <PopoverSelect
                        label="Resolution"
                        value={settings.resolution}
                        onChange={(v) =>
                          onUpdateQuickDock({
                            resolution: v as ResolutionQuickId,
                            specPreset: 'custom',
                          })
                        }
                        options={[
                          { value: '720p', label: '720p' },
                          { value: '936p', label: '936p' },
                          { value: '1080p', label: '1080p' },
                          { value: '1440p', label: '1440p' },
                          { value: '3440x1440', label: '3440×1440' },
                          { value: '4k', label: '4K UHD' },
                        ]}
                      />
                      <PopoverSelect
                        label="Upscaling"
                        value={settings.upscaler}
                        onChange={(v) =>
                          onUpdateQuickDock({
                            upscaler: v as UpscalerQuickId,
                            specPreset: 'custom',
                          })
                        }
                        options={[
                          { value: 'dlss-perf', label: 'DLSS Perf' },
                          { value: 'dlss-balanced', label: 'DLSS Balanced' },
                          { value: 'dlss-quality', label: 'DLSS Quality' },
                          { value: 'dlaa', label: 'DLAA' },
                          { value: 'fsr3-perf', label: 'FSR 3 Perf' },
                          { value: 'fsr3-balanced', label: 'FSR 3 Balanced' },
                          { value: 'fsr3-quality', label: 'FSR 3 Quality' },
                          { value: 'off', label: 'Off' },
                        ]}
                      />
                      <PopoverSelect
                        label="Frame Limit"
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
                      <PopoverSelect
                        label="Window Mode"
                        value={settings.displayMode}
                        onChange={(v) =>
                          onUpdateQuickDock({
                            displayMode: v as DisplayModeId,
                            specPreset: 'custom',
                          })
                        }
                        options={[
                          { value: 'borderless', label: 'Borderless' },
                          { value: 'windowed', label: 'Windowed' },
                          { value: 'fullscreen', label: 'Fullscreen' },
                        ]}
                      />
                      <PopoverSelect
                        label="Memory Profile"
                        value={settings.consoleProfile}
                        onChange={(v) =>
                          onUpdateQuickDock({
                            consoleProfile: v as ConsoleProfileId,
                            specPreset: 'custom',
                          })
                        }
                        options={[
                          { value: 'series-s', label: 'Series S (Lean)' },
                          { value: 'series-x', label: 'Series X (High)' },
                        ]}
                      />

                      <div className="rounded-xl bg-[#0a0a0a] border border-[#222222] px-3 py-2 flex flex-col justify-between">
                        <div className="flex items-center justify-between">
                          <span className="text-[11px] text-[#888888]">
                            Ray Tracing
                          </span>
                          <button
                            type="button"
                            onClick={(e) => {
                              const r = e.currentTarget.getBoundingClientRect()
                              onOpenHelp({
                                title: 'Ray Tracing',
                                description:
                                  'Enables hardware ray-traced directional shadows and reflections.',
                                recommended: 'Off for highest FPS',
                                perfImpact: 'Extreme',
                                applyTiming: 'reset',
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
                        <button
                          type="button"
                          onClick={() =>
                            onUpdateQuickDock({
                              rayTracing: !settings.rayTracing,
                              specPreset: 'custom',
                            })
                          }
                          className="flex items-center justify-between pt-1 cursor-pointer"
                        >
                          <span className="text-[12.5px] font-medium text-white">
                            {settings.rayTracing ? 'On' : 'Off'}
                          </span>
                          <span
                            className={`w-8 h-4.5 rounded-full p-0.5 flex items-center transition-colors ${
                              settings.rayTracing
                                ? 'bg-white justify-end'
                                : 'bg-[#262626] justify-start'
                            }`}
                          >
                            <span
                              className={`w-3.5 h-3.5 rounded-full ${
                                settings.rayTracing
                                  ? 'bg-[#0a0a0a]'
                                  : 'bg-[#888888]'
                              }`}
                            />
                          </span>
                        </button>
                      </div>
                    </div>

                    {/* Subtle RT-Off Interior Lighting Tip inside Quick Profile */}
                    {!settings.rayTracing && !settings.dynamicWeatherFix && (
                      <div className="rounded-xl bg-[#0e0e0e] border border-[#242424] px-3.5 py-2.5 flex items-center justify-between gap-2 text-[12px]">
                        <span className="text-[#a3a3a3]">
                          Brighter indoor lighting when Ray Tracing is off
                        </span>
                        <button
                          type="button"
                          onClick={onEnableWeatherFix}
                          className="shrink-0 px-2.5 py-1 rounded-lg bg-[#222222] hover:bg-[#2c2c2c] text-white font-medium text-[11.5px] cursor-pointer"
                        >
                          Enable Weather Fix
                        </button>
                      </div>
                    )}
                  </motion.div>
                </>
              )}
            </AnimatePresence>
          </div>

          {/* Subtle First-Run Shader Compilation Notice (auto-hides once shaders are warm) */}
          {(!preflight.shadersWarm || !lastRun) && !isGameRunning && !launchStage && (
            <div className="inline-flex items-center gap-2 rounded-xl bg-[#141414]/85 backdrop-blur-md border border-[#242424] px-3.5 py-2 text-[12px] text-[#b5b5b5]">
              <Info className="w-3.5 h-3.5 text-amber-400 shrink-0" />
              <span>
                First run compiles shaders and may not feel optimal — performance smooths out from your 2nd session.
              </span>
            </div>
          )}

          {/* Subtle Hairline Pre-Launch Verification Progress */}
          {launchStage && (
            <div className="w-72 h-1 rounded-full bg-[#1a1a1a] overflow-hidden">
              <motion.div
                initial={{ scaleX: 0.1 }}
                animate={{ scaleX: 1 }}
                transition={{ duration: 0.9, ease: 'easeOut' }}
                style={{ transformOrigin: 'left center' }}
                className="h-full w-full bg-white"
              />
            </div>
          )}
        </div>

        {/* Bottom Calm Editorial Cards */}
        <div
          className={`grid grid-cols-1 gap-4 ${
            lastRun ? 'md:grid-cols-3 max-w-4xl' : 'md:grid-cols-2 max-w-3xl'
          }`}
        >
          {/* Card 1: What's New / Patch Highlights */}
          <button
            type="button"
            onClick={onOpenPatchNotes}
            className="group rounded-2xl bg-[#141414]/92 hover:bg-[#181818] border border-[#222222] hover:border-[#303030] p-4 text-left flex flex-col justify-between gap-2.5 transition-colors cursor-pointer"
          >
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-[#9e9e9e]">
                <Sparkles className="w-3.5 h-3.5 text-white" />
                <span>What&apos;s New</span>
              </span>
              <ArrowUpRight className="w-3.5 h-3.5 text-[#666666] group-hover:text-white transition-colors" />
            </div>
            <div>
              <div className="text-[13.5px] font-semibold text-white">
                {latestRelease?.name ?? 'Shader Cache & DualSense Update'}
              </div>
              <p className="text-[12px] text-[#888888] line-clamp-1 mt-0.5">
                {latestRelease?.notes ??
                  'Faster shader pre-warming, refined trigger resistance, and automatic settings sync.'}
              </p>
            </div>
          </button>

          {/* Card 2: Recent Performance Recap */}
          {lastRun && (
            <button
              type="button"
              onClick={onJumpToPerformance}
              className="group rounded-2xl bg-[#141414]/92 hover:bg-[#181818] border border-[#222222] hover:border-[#303030] p-4 text-left flex items-center justify-between gap-4 transition-colors cursor-pointer"
            >
              <div className="space-y-1.5 min-w-0">
                <div className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-[#9e9e9e]">
                  <Activity className="w-3.5 h-3.5 text-emerald-400" />
                  <span>Last Session</span>
                </div>
                <div className="flex items-baseline gap-2">
                  <span className="font-display tabular-nums text-[22px] font-bold text-white leading-none">
                    {lastRun.avgFps} FPS
                  </span>
                  <span className="text-[12px] text-[#888888] truncate">
                    {lastRun.resolution} · {lastRun.upscaler}
                  </span>
                </div>
              </div>

              {sparklinePoints && (
                <svg
                  viewBox="0 0 96 28"
                  className="w-24 h-7 overflow-visible shrink-0"
                >
                  <polyline
                    fill="none"
                    stroke="#10b981"
                    strokeWidth="1.75"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    points={sparklinePoints}
                  />
                </svg>
              )}
            </button>
          )}

          {/* Card 3: Fluxer Community & Log Support */}
          <div className="rounded-2xl bg-[#141414]/92 border border-[#222222] p-4 text-left flex flex-col justify-between gap-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-[#9e9e9e]">
                <MessageSquare className="w-3.5 h-3.5 text-white" />
                <span>Support &amp; Community</span>
              </span>
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={onOpenLogs}
                  className="px-2 py-0.5 rounded-md bg-[#1d1d1d] hover:bg-[#262626] border border-[#2c2c2c] text-[11px] font-medium text-[#d4d4d4] hover:text-white transition-colors cursor-pointer"
                >
                  Logs
                </button>
                <button
                  type="button"
                  onClick={onOpenFluxer}
                  className="px-2 py-0.5 rounded-md bg-white/10 hover:bg-white/18 border border-white/15 text-[11px] font-medium text-white inline-flex items-center gap-1 transition-colors cursor-pointer"
                >
                  <span>Fluxer</span>
                  <ArrowUpRight className="w-3 h-3" />
                </button>
              </div>
            </div>
            <div>
              <div className="text-[13.5px] font-semibold text-white">
                Need help? Contact us on Fluxer
              </div>
              <p className="text-[12px] text-[#888888] line-clamp-2 mt-0.5">
                Hit a crash or bug? Share your session log in our Fluxer server so we can help.
              </p>
            </div>
          </div>
        </div>
      </div>

      {/* Progressive-Disclosure System Readiness Slide-Over */}
      <ReadinessChecks
        open={readinessOpen}
        onClose={() => setReadinessOpen(false)}
        checks={preflight.checks}
        isRefreshing={isRefreshingPreflight}
        busyActionId={busyPreflightAction}
        onRefresh={onRefreshPreflight}
        onRunAction={onRunPreflightAction}
      />
    </div>
  )
}

function MenuButton({
  icon: Icon,
  label,
  disabled,
  onClick,
}: {
  icon: typeof Play
  label: string
  disabled?: boolean
  onClick: () => void
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className="w-full h-9 px-3 rounded-lg hover:bg-[#1f1f1f] disabled:opacity-45 flex items-center gap-2.5 text-[12.5px] text-[#dedede] hover:text-white transition-colors cursor-pointer disabled:cursor-default"
    >
      <Icon className="w-3.5 h-3.5 text-[#888888]" />
      <span>{label}</span>
    </button>
  )
}

function PopoverSelect({
  label,
  value,
  options,
  onChange,
}: {
  label: string
  value: string
  options: Array<{ value: string; label: string }>
  onChange: (v: string) => void
}) {
  return (
    <label className="rounded-xl bg-[#0a0a0a] border border-[#222222] hover:border-[#323232] px-3 py-2 flex flex-col justify-between transition-colors cursor-pointer">
      <span className="text-[11px] text-[#888888]">{label}</span>
      <select
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="mt-1 bg-transparent text-[12.5px] font-medium text-white focus:outline-none cursor-pointer"
      >
        {options.map((o) => (
          <option key={o.value} value={o.value} className="bg-[#141414]">
            {o.label}
          </option>
        ))}
      </select>
    </label>
  )
}
