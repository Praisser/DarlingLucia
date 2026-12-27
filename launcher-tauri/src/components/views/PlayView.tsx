import { useEffect, useMemo, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  CheckCircle2,
  ChevronDown,
  Flame,
  FolderOpen,
  HardDrive,
  Layers,
  Loader2,
  MessageSquare,
  Play,
  SlidersHorizontal,
  Sparkles,
  Square,
} from 'lucide-react'
import SharpSelect, { type SharpSelectOption } from '@/components/SharpSelect'
import ReadinessChecks from '@/components/views/ReadinessChecks'
import type {
  FpsCapQuickId,
  GithubReleaseItem,
  HardwareInfo,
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
  hardware: HardwareInfo
  modifiedF10Count: number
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
  onOpenSavesFolder?: () => void
  onOpenPatchNotes: () => void
  onJumpToTuning: () => void
  onJumpToPerformance: () => void
  onJumpToBuilds: () => void
  onOpenFluxer: () => void
  onOpenLogs: () => void
  onPlayOrStop: () => void
  onWarmShaders: () => void
}

const PRESET_OPTIONS: Array<SharpSelectOption<SpecPresetId>> = [
  { id: 'auto', label: 'Auto (Recommended)', hint: 'Matched to your GPU & VRAM' },
  { id: 'low-spec', label: 'Max Performance', hint: 'Highest FPS & headroom' },
  { id: 'balanced', label: 'Balanced (1080p)', hint: 'Sharp image & smooth pacing' },
  { id: 'high-1440p', label: 'Ultra Quality (1440p)', hint: 'Best visuals for 12+ GB GPUs' },
  { id: 'testing', label: 'Testing Preset', hint: 'PortWatch rule: 1440p to 4K' },
  { id: 'custom', label: 'Custom', hint: 'User-defined settings' },
]

const RES_OPTIONS: Array<SharpSelectOption<ResolutionQuickId>> = [
  { id: '720p', label: '720p', hint: '1280 × 720' },
  { id: '936p', label: '936p', hint: '1664 × 936' },
  { id: '1080p', label: '1080p', hint: '1920 × 1080' },
  { id: '1440p', label: '1440p', hint: '2560 × 1440' },
  { id: '3440x1440', label: 'Ultrawide', hint: '3440 × 1440' },
  { id: '4k', label: '4K UHD', hint: '3840 × 2160' },
]

const UPSCALER_OPTIONS: Array<SharpSelectOption<UpscalerQuickId>> = [
  { id: 'dlss-quality', label: 'DLSS Quality', hint: 'NVIDIA RTX · Sharpest' },
  { id: 'dlss-balanced', label: 'DLSS Balanced', hint: 'NVIDIA RTX · Best mix' },
  { id: 'dlss-perf', label: 'DLSS Performance', hint: 'NVIDIA RTX · Highest FPS' },
  { id: 'dlaa', label: 'DLAA', hint: 'NVIDIA RTX · Native resolution AA' },
  { id: 'fsr3-quality', label: 'FSR 3 Quality', hint: 'AMD / Intel / Any GPU' },
  { id: 'fsr3-balanced', label: 'FSR 3 Balanced', hint: 'AMD / Intel / Any GPU' },
  { id: 'fsr3-perf', label: 'FSR 3 Performance', hint: 'AMD / Intel · Highest FPS' },
  { id: 'off', label: 'Native AA', hint: 'No upscaling' },
]

const FPS_OPTIONS: Array<SharpSelectOption<FpsCapQuickId>> = [
  { id: 0, label: 'Default', hint: 'Game default frame cap' },
  { id: 30, label: '30 FPS', hint: 'Steadiest pacing on 8 GB GPUs' },
  { id: 40, label: '40 FPS', hint: 'Great for 120 Hz displays' },
  { id: 60, label: '60 FPS', hint: 'Smooth standard target' },
  { id: 90, label: '90 FPS', hint: 'High refresh rate' },
  { id: 120, label: '120 FPS', hint: 'High refresh rate' },
  { id: 144, label: '144 FPS', hint: 'High refresh rate' },
  { id: 1000, label: 'Uncapped', hint: 'No frame rate limit' },
]

export default function PlayView({
  settings,
  hardware,
  modifiedF10Count,
  preflight,
  latestRelease,
  lastRun,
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
  onOpenGameFolder,
  onOpenSavesFolder,
  onOpenPatchNotes,
  onJumpToTuning,
  onJumpToPerformance,
  onOpenFluxer,
  onOpenLogs,
  onPlayOrStop,
  onWarmShaders,
}: PlayViewProps) {
  const [readinessOpen, setReadinessOpen] = useState(false)
  const [moreMenuOpen, setMoreMenuOpen] = useState(false)

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setMoreMenuOpen(false)
        setReadinessOpen(false)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  const actionableChecks = useMemo(
    () => preflight.checks.filter((c) => c.status !== 'pass'),
    [preflight.checks],
  )
  const firstFix = actionableChecks[0] ?? null
  const missingGameFolder = !settings.paths.titleFolder?.trim()
  const shortGpu = hardware.gpuName
    .replace(/^NVIDIA GeForce /i, '')
    .replace(/^AMD Radeon /i, '')

  return (
    <div className="relative h-full w-full flex flex-col justify-between px-8 sm:px-12 pb-9 pt-4 select-none">
      {/* Contrast Scrim for Guaranteed Text Readability Over Any Backdrop */}
      <div
        aria-hidden="true"
        className="pointer-events-none absolute inset-x-0 bottom-0 h-[64%] bg-gradient-to-t from-[#07080c]/96 via-[#07080c]/64 to-transparent -z-10"
      />

      {/* Top Utility Strip (Locked Layout, Metallic Chamfered Chips) */}
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          {latestRelease && (
            <div className="dl-chamfer-frame">
              <button
                type="button"
                onClick={onOpenPatchNotes}
                className="dl-chamfer-sm h-8 px-3.5 bg-[#0e1017]/90 hover:bg-[#171a24] inline-flex items-center gap-2 text-[12px] font-medium text-white/90 hover:text-white transition-colors cursor-pointer"
              >
                <Sparkles className="w-3.5 h-3.5 text-amber-300" />
                <span>What&apos;s new in {latestRelease.tagName}</span>
              </button>
            </div>
          )}
        </div>

        <div className="flex items-center gap-2">
          <div className="dl-chamfer-frame">
            <button
              type="button"
              onClick={onOpenFluxer}
              className="dl-chamfer-sm h-8 px-3.5 bg-[#0e1017]/90 hover:bg-[#171a24] inline-flex items-center gap-1.5 text-[12px] font-medium text-white/85 hover:text-white transition-colors cursor-pointer"
            >
              <MessageSquare className="w-3.5 h-3.5 text-white/70" />
              <span>Community</span>
              <ArrowUpRight className="w-3 h-3 text-white/55" />
            </button>
          </div>

          <div className="dl-chamfer-frame">
            <button
              type="button"
              onClick={() => setReadinessOpen(true)}
              className={`dl-chamfer-sm h-8 px-3.5 bg-[#0e1017]/90 hover:bg-[#171a24] inline-flex items-center gap-2 text-[12px] font-medium transition-colors cursor-pointer ${
                actionableChecks.length > 0 ? 'text-amber-200' : 'text-emerald-200'
              }`}
            >
              {actionableChecks.length > 0 ? (
                <>
                  <AlertTriangle className="w-3.5 h-3.5 text-amber-400" />
                  <span>
                    {actionableChecks.length} item{actionableChecks.length > 1 ? 's' : ''} to fix
                  </span>
                </>
              ) : (
                <>
                  <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400" />
                  <span>Ready to launch</span>
                </>
              )}
            </button>
          </div>
        </div>
      </div>

      {/* Bottom Hero Hub (Locked Layout) */}
      <div className="space-y-6 max-w-5xl">
        {/* Optional 1-Click Fix Banner */}
        {firstFix && (
          <div className="dl-glass dl-accent-bar max-w-2xl px-4 py-3 border-l-2 border-l-amber-400 flex items-center justify-between gap-4">
            <div className="flex items-center gap-3 min-w-0">
              <AlertTriangle className="w-4 h-4 text-amber-400 shrink-0" />
              <div className="min-w-0">
                <div className="text-[13px] font-semibold text-white truncate">
                  {firstFix.label}
                </div>
                <div className="text-[12px] text-white/75 truncate">
                  {firstFix.detail}
                </div>
              </div>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              {firstFix.actionLabel && (
                <button
                  type="button"
                  disabled={busyPreflightAction === firstFix.id}
                  onClick={() => onRunPreflightAction(firstFix.id)}
                  className="dl-chamfer-sm h-8 px-4 bg-amber-400 hover:bg-amber-300 text-[#09090b] font-bold text-[12px] uppercase tracking-wide transition-colors cursor-pointer disabled:opacity-60"
                >
                  {busyPreflightAction === firstFix.id ? 'Fixing...' : firstFix.actionLabel}
                </button>
              )}
              <button
                type="button"
                onClick={() => setReadinessOpen(true)}
                className="h-8 px-3 bg-white/[0.07] hover:bg-white/[0.14] border border-white/[0.12] text-[12px] font-medium text-white/90 transition-colors cursor-pointer"
              >
                Details
              </button>
            </div>
          </div>
        )}

        {/* Title + Primary Launch Pod + Last Session Chip */}
        <div className="flex flex-col md:flex-row md:items-end justify-between gap-6">
          <div className="space-y-3">
            <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[11px] font-mono uppercase tracking-[0.18em] text-white/75">
              <span className="inline-flex items-center gap-2">
                <span
                  style={{ backgroundColor: isGameRunning ? '#34d399' : 'var(--dl-accent-dot)' }}
                  className={`w-2 h-2 ${isGameRunning ? 'animate-pulse' : ''}`}
                />
                <span>DX12 · {settings.activeBuildVersion || 'v2.5.7'}</span>
              </span>
              <span className="text-white/30">|</span>
              <span className="text-white/65">
                {shortGpu} · {hardware.vramTotalGb} GB · RT {settings.rayTracing ? 'ON' : 'OFF'}
              </span>
            </div>

            <h1 className="font-display text-4xl sm:text-5xl font-bold tracking-tight text-white drop-shadow-[0_4px_26px_rgba(0,0,0,0.88)]">
              DarlingLucia
            </h1>

            {/* Split Chamfered Launch CTA with Metallic Sheen */}
            <div className="pt-1 flex items-center gap-2 relative">
              <button
                type="button"
                onClick={onPlayOrStop}
                style={
                  !isGameRunning
                    ? {
                        backgroundColor: 'var(--dl-cta-bg)',
                        color: 'var(--dl-cta-text)',
                        boxShadow: '0 0 40px var(--dl-cta-glow)',
                      }
                    : undefined
                }
                className={`dl-chamfer dl-cta-sheen h-13 px-9 font-display font-bold text-[15px] uppercase tracking-[0.09em] inline-flex items-center gap-3 transition-all active:scale-[0.985] cursor-pointer ${
                  isGameRunning
                    ? 'bg-rose-600 hover:bg-rose-500 text-white shadow-[0_0_32px_rgba(225,29,72,0.44)]'
                    : 'hover:brightness-95'
                }`}
              >
                {launchStage && !isGameRunning ? (
                  <>
                    <Loader2 className="w-4.5 h-4.5 animate-spin" />
                    <span>{launchStage}</span>
                  </>
                ) : isGameRunning ? (
                  <>
                    <Square className="w-4 h-4 fill-current" />
                    <span>Stop Game</span>
                    <span className="font-mono text-[12.5px] opacity-90 tabular-nums">
                      {sessionElapsedFormatted}
                    </span>
                  </>
                ) : missingGameFolder ? (
                  <>
                    <FolderOpen className="w-4.5 h-4.5" />
                    <span>Select Game Folder</span>
                  </>
                ) : (
                  <>
                    <Play className="w-4.5 h-4.5 fill-current" />
                    <span>Launch Game</span>
                  </>
                )}
              </button>

              <div className="relative">
                <div className="dl-chamfer-frame">
                  <button
                    type="button"
                    onClick={() => setMoreMenuOpen((v) => !v)}
                    aria-label="More launch actions"
                    aria-expanded={moreMenuOpen}
                    className="dl-chamfer-sm h-[50px] w-12 bg-[#10121a]/92 hover:bg-[#191d29] flex items-center justify-center text-white/85 hover:text-white transition-colors cursor-pointer"
                  >
                    <ChevronDown
                      className={`w-4.5 h-4.5 transition-transform duration-150 ${
                        moreMenuOpen ? 'rotate-180' : ''
                      }`}
                    />
                  </button>
                </div>

                <AnimatePresence>
                  {moreMenuOpen && (
                    <>
                      <div
                        className="fixed inset-0 z-30"
                        onClick={() => setMoreMenuOpen(false)}
                      />
                      <motion.div
                        initial={{ opacity: 0, y: 6 }}
                        animate={{ opacity: 1, y: 0 }}
                        exit={{ opacity: 0, y: 6 }}
                        transition={{ duration: 0.12 }}
                        role="menu"
                        className="dl-popover dl-accent-bar absolute left-0 bottom-15 z-50 w-60 p-1.5 space-y-0.5"
                      >
                        <button
                          type="button"
                          role="menuitem"
                          disabled={isWarmingShaders || isGameRunning}
                          onClick={() => {
                            setMoreMenuOpen(false)
                            onWarmShaders()
                          }}
                          className="w-full px-3 py-2.5 hover:bg-white/[0.1] flex items-center gap-2.5 text-[12.5px] font-medium text-white/90 disabled:opacity-45 cursor-pointer"
                        >
                          <Flame className="w-4 h-4 text-amber-400" />
                          <span>{isWarmingShaders ? 'Warming Shaders...' : 'Pre-warm Shaders'}</span>
                        </button>
                        <button
                          type="button"
                          role="menuitem"
                          onClick={() => {
                            setMoreMenuOpen(false)
                            onOpenGameFolder()
                          }}
                          className="w-full px-3 py-2.5 hover:bg-white/[0.1] flex items-center gap-2.5 text-[12.5px] font-medium text-white/90 cursor-pointer"
                        >
                          <FolderOpen className="w-4 h-4 text-white/70" />
                          <span>Open Game Folder</span>
                        </button>
                        {onOpenSavesFolder && (
                          <button
                            type="button"
                            role="menuitem"
                            onClick={() => {
                              setMoreMenuOpen(false)
                              onOpenSavesFolder()
                            }}
                            className="w-full px-3 py-2.5 hover:bg-white/[0.1] flex items-center gap-2.5 text-[12.5px] font-medium text-white/90 cursor-pointer"
                          >
                            <HardDrive className="w-4 h-4 text-white/70" />
                            <span>Open Saves Folder</span>
                          </button>
                        )}
                        <button
                          type="button"
                          role="menuitem"
                          onClick={() => {
                            setMoreMenuOpen(false)
                            onOpenLogs()
                          }}
                          className="w-full px-3 py-2.5 hover:bg-white/[0.1] flex items-center gap-2.5 text-[12.5px] font-medium text-white/90 cursor-pointer"
                        >
                          <Layers className="w-4 h-4 text-white/70" />
                          <span>Open Logs Folder</span>
                        </button>
                      </motion.div>
                    </>
                  )}
                </AnimatePresence>
              </div>
            </div>
          </div>

          {/* Compact Sharp Last Session Panel */}
          {lastRun && (
            <button
              type="button"
              onClick={onJumpToPerformance}
              title="View full session telemetry and logs"
              className="dl-glass dl-accent-bar px-4 py-3 hover:border-white/25 transition-colors text-left flex items-center gap-3.5 cursor-pointer shrink-0"
            >
              <div className="dl-chamfer-sm w-9 h-9 bg-emerald-500/15 border border-emerald-400/35 flex items-center justify-center text-emerald-300">
                <Activity className="w-4.5 h-4.5" />
              </div>
              <div>
                <div className="text-[10.5px] uppercase tracking-[0.14em] text-white/65 font-semibold">
                  Last Session
                </div>
                <div className="text-[14.5px] font-bold text-white font-mono tabular-nums">
                  {lastRun.avgFps.toFixed(1)} FPS{' '}
                  <span className="text-white/65 font-sans text-[12px] font-normal">
                    · {Math.max(1, Math.round(lastRun.durationSec / 60))}m
                  </span>
                </div>
              </div>
            </button>
          )}
        </div>

        {/* Inline Sharp Quick Settings Strip (Locked 5-Column Layout + Custom Frosted Dropdowns) */}
        <div className="dl-glass dl-accent-bar p-4 grid grid-cols-2 lg:grid-cols-5 gap-3.5 items-end">
          <SharpSelect
            label="Preset"
            ariaLabel="Graphics preset"
            tooltip="Choose Auto to match your GPU automatically, or pick a target quality level"
            value={settings.specPreset}
            options={PRESET_OPTIONS}
            onChange={onSelectSpecPreset}
          />

          <SharpSelect
            label="Resolution"
            ariaLabel="Output resolution"
            tooltip="Output display resolution"
            value={settings.resolution}
            options={RES_OPTIONS}
            onChange={(resolution) =>
              onUpdateQuickDock({ resolution, specPreset: 'custom' })
            }
          />

          <SharpSelect
            label="Upscaler"
            ariaLabel="Upscaler mode"
            tooltip="DLSS for NVIDIA RTX cards, FSR 3 for AMD / Intel / GTX"
            value={settings.upscaler}
            options={UPSCALER_OPTIONS}
            onChange={(upscaler) =>
              onUpdateQuickDock({ upscaler, specPreset: 'custom' })
            }
          />

          <SharpSelect
            label="FPS Limit"
            ariaLabel="Frame rate limit"
            tooltip="30 FPS gives the smoothest frame pacing on 8 GB GPUs; 60+ FPS for high-end GPUs"
            value={settings.fpsCap}
            options={FPS_OPTIONS}
            onChange={(fpsCap) =>
              onUpdateQuickDock({ fpsCap, specPreset: 'custom' })
            }
          />

          <div className="dl-chamfer-frame col-span-2 lg:col-span-1">
            <button
              type="button"
              onClick={onJumpToTuning}
              className="dl-chamfer-sm w-full h-[36px] px-3 bg-[#141722] hover:bg-[#1d2130] text-[12.5px] font-semibold text-white inline-flex items-center justify-center gap-2 transition-colors cursor-pointer"
            >
              <SlidersHorizontal className="w-3.5 h-3.5 text-white/80" />
              <span>All Graphics</span>
              {modifiedF10Count > 0 && (
                <span className="font-mono text-[10.5px] px-1.5 py-0.2 bg-white/[0.12] text-white/90">
                  {modifiedF10Count}
                </span>
              )}
            </button>
          </div>
        </div>
      </div>

      {/* Slide-Over System Readiness Drawer */}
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
