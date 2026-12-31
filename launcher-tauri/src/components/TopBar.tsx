import { motion } from 'framer-motion'
import {
  AlertTriangle,
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Cpu,
  Gauge,
  Loader2,
  Minus,
  Play,
  Search,
  Settings,
  SlidersHorizontal,
  Square,
  Wrench,
  X,
} from 'lucide-react'
import { startWindowDrag } from '@/lib/tauriBridge'
import type { HardwareInfo } from '@/types/launcher'

export type RevampTabId = 'play' | 'graphics' | 'system' | 'virage'

interface TopBarProps {
  activeTab: RevampTabId
  onSelectTab: (tab: RevampTabId) => void
  hardware: HardwareInfo
  versionLabel: string
  actionableChecksCount: number
  newerReleaseTag: string | null
  isSelfUpdating: boolean
  saveStatus: 'idle' | 'saving' | 'saved'
  isGameRunning: boolean
  sessionElapsedFormatted: string
  onQuickPlayStop: () => void
  onSelfUpdate: () => void
  onOpenCommandPalette: () => void
  onOpenSettingsModal: () => void
  onMinimizeToTray: () => void
  onClose: () => void
}

const TABS: Array<{ id: RevampTabId; label: string; icon: typeof Play }> = [
  { id: 'play', label: 'Play', icon: Play },
  { id: 'graphics', label: 'Graphics', icon: SlidersHorizontal },
  { id: 'system', label: 'System', icon: Wrench },
  { id: 'virage', label: 'VIrage', icon: Gauge },
]

export default function TopBar({
  activeTab,
  onSelectTab,
  hardware,
  versionLabel,
  actionableChecksCount,
  newerReleaseTag,
  isSelfUpdating,
  saveStatus,
  isGameRunning,
  sessionElapsedFormatted,
  onQuickPlayStop,
  onSelfUpdate,
  onOpenCommandPalette,
  onOpenSettingsModal,
  onMinimizeToTray,
  onClose,
}: TopBarProps) {
  const shortGpu = hardware.gpuName
    .replace(/^NVIDIA GeForce /i, '')
    .replace(/^AMD Radeon /i, '')

  return (
    <header
      data-tauri-drag-region
      onMouseDown={(e) => {
        if ((e.target as HTMLElement).closest('button')) return
        void startWindowDrag()
      }}
      className={`relative z-30 h-14 min-h-[56px] w-full flex items-center justify-between px-5 select-none shrink-0 transition-colors duration-200 ${
        activeTab === 'play'
          ? 'bg-gradient-to-b from-[#07080c]/92 via-[#07080c]/55 to-transparent'
          : 'bg-[#090a0f]/95 backdrop-blur-xl border-b border-white/[0.09]'
      }`}
    >
      {/* Left: Chamfered Brand Emblem + Sharp Architectural 3-Tab Navigation */}
      <div className="flex items-center gap-6 min-w-0">
        <button
          type="button"
          onClick={() => onSelectTab('play')}
          aria-label="Go to Play screen"
          className="flex items-center gap-2.5 group cursor-pointer shrink-0"
        >
          <div className="dl-chamfer-frame">
            <div className="dl-chamfer-sm relative w-8 h-8 bg-[#12141c] group-hover:bg-[#191c28] flex items-center justify-center font-display text-[12px] font-bold tracking-wider text-white transition-colors">
              DL
              <span
                style={{ backgroundColor: isGameRunning ? '#34d399' : 'var(--dl-accent-dot)' }}
                className={`absolute bottom-0.5 right-0.5 w-1.5 h-1.5 ${isGameRunning ? 'animate-pulse' : ''}`}
              />
            </div>
          </div>
          <div className="flex flex-col text-left leading-tight">
            <span className="font-display text-[14px] font-bold tracking-tight text-white">
              DarlingLucia
            </span>
            <span className="font-mono text-[10.5px] text-white/60">
              {versionLabel}
            </span>
          </div>
        </button>

        <nav
          aria-label="Primary Navigation"
          role="tablist"
          className="flex items-center gap-1 p-1 bg-[#0c0e14]/85 border border-white/[0.1]"
        >
          {TABS.map((tab) => {
            const Icon = tab.icon
            const active = activeTab === tab.id
            return (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => onSelectTab(tab.id)}
                className={`relative h-8 px-4 inline-flex items-center gap-2 text-[12.5px] font-semibold tracking-wide uppercase transition-colors cursor-pointer ${
                  active ? 'text-white' : 'text-white/60 hover:text-white'
                }`}
              >
                {active && (
                  <motion.div
                    layoutId="dl-topbar-tab-active"
                    transition={{ type: 'spring', stiffness: 540, damping: 40 }}
                    className="absolute inset-0 bg-white/[0.12] border-b-2 border-[var(--dl-accent)]"
                  />
                )}
                <Icon className="relative z-10 w-3.5 h-3.5" strokeWidth={2} />
                <span className="relative z-10">{tab.label}</span>
                {tab.id === 'system' && actionableChecksCount > 0 && (
                  <span
                    aria-label={`${actionableChecksCount} items need attention`}
                    className="relative z-10 ml-0.5 w-1.5 h-1.5 bg-amber-400"
                  />
                )}
              </button>
            )
          })}
        </nav>
      </div>

      {/* Right: Update, Save Status, Quick Launch (off Play), Hardware Chip, Settings & Window Controls */}
      <div className="flex items-center gap-2 shrink-0">
        {newerReleaseTag && (
          <button
            type="button"
            disabled={isSelfUpdating}
            onClick={onSelfUpdate}
            className="dl-chamfer-sm h-8 px-3 bg-emerald-500/20 hover:bg-emerald-500/30 border border-emerald-400/40 text-[11.5px] font-semibold text-emerald-100 inline-flex items-center gap-1.5 transition-colors cursor-pointer disabled:opacity-60"
          >
            <ArrowUpCircle className="w-3.5 h-3.5 text-emerald-300" />
            <span>{isSelfUpdating ? 'Updating...' : `Update ${newerReleaseTag}`}</span>
          </button>
        )}

        {saveStatus === 'saving' ? (
          <span className="hidden md:inline-flex items-center gap-1.5 text-[11.5px] text-white/65 px-2">
            <Loader2 className="w-3 h-3 animate-spin" />
            <span>Saving</span>
          </span>
        ) : activeTab !== 'play' ? (
          <span className="hidden md:inline-flex items-center gap-1 text-[11.5px] text-white/60 px-2">
            <Check className="w-3 h-3 text-emerald-400" />
            <span>Saved</span>
          </span>
        ) : null}

        {activeTab !== 'play' && (
          <button
            type="button"
            onClick={onQuickPlayStop}
            className={`dl-chamfer-sm h-8 px-4 text-[12px] font-bold uppercase tracking-wide inline-flex items-center gap-1.5 transition-colors cursor-pointer ${
              isGameRunning
                ? 'bg-rose-600/90 hover:bg-rose-500 text-white'
                : 'bg-white text-[#09090b] hover:bg-white/90'
            }`}
          >
            {isGameRunning ? (
              <>
                <Square className="w-3 h-3 fill-current" />
                <span className="font-mono tabular-nums">{sessionElapsedFormatted}</span>
              </>
            ) : (
              <>
                <Play className="w-3 h-3 fill-current" />
                <span>Play</span>
              </>
            )}
          </button>
        )}

        <button
          type="button"
          onClick={() => onSelectTab('system')}
          title={`${hardware.gpuName} · ${hardware.vramTotalGb} GB VRAM · ${hardware.systemRamGb} GB RAM`}
          aria-label={`Hardware: ${shortGpu}`}
          className="hidden lg:inline-flex h-8 px-2.5 bg-white/[0.05] hover:bg-white/[0.1] border border-white/[0.1] items-center gap-2 text-[11.5px] text-white/80 transition-colors cursor-pointer"
        >
          <Cpu className="w-3.5 h-3.5 text-white/60" />
          <span className="max-w-[140px] truncate">{shortGpu}</span>
          {actionableChecksCount > 0 ? (
            <AlertTriangle className="w-3.5 h-3.5 text-amber-400" />
          ) : (
            <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400" />
          )}
        </button>

        <button
          type="button"
          onClick={onOpenCommandPalette}
          title="Quick Search (Ctrl+K)"
          aria-label="Quick Search"
          className="h-8 w-8 bg-white/[0.05] hover:bg-white/[0.12] border border-white/[0.1] flex items-center justify-center text-white/75 hover:text-white transition-colors cursor-pointer"
        >
          <Search className="w-3.5 h-3.5" />
        </button>

        <button
          type="button"
          onClick={onOpenSettingsModal}
          title="Launcher Settings (Paths, Theme, Updates)"
          aria-label="Launcher Settings"
          className="h-8 w-8 bg-white/[0.05] hover:bg-white/[0.12] border border-white/[0.1] flex items-center justify-center text-white/75 hover:text-white transition-colors cursor-pointer"
        >
          <Settings className="w-4 h-4" />
        </button>

        <div className="h-4 w-px bg-white/[0.14] mx-1" />

        <button
          type="button"
          onClick={onMinimizeToTray}
          title="Minimize"
          aria-label="Minimize window"
          className="h-8 w-8 hover:bg-white/[0.1] flex items-center justify-center text-white/70 hover:text-white transition-colors cursor-pointer"
        >
          <Minus className="w-4 h-4" />
        </button>
        <button
          type="button"
          onClick={onClose}
          title="Close"
          aria-label="Close launcher"
          className="h-8 w-8 hover:bg-rose-600 flex items-center justify-center text-white/70 hover:text-white transition-colors cursor-pointer"
        >
          <X className="w-4 h-4" />
        </button>
      </div>
    </header>
  )
}
