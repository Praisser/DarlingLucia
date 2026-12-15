import {
  ArrowUpCircle,
  Check,
  Loader2,
  Minus,
  Play,
  Search,
  Square,
  X,
} from 'lucide-react'
import { startWindowDrag } from '@/lib/tauriBridge'
import type { MainTabId } from '@/types/launcher'

interface TitlebarProps {
  activeTab: MainTabId
  newerReleaseTag: string | null
  isSelfUpdating: boolean
  saveStatus: 'idle' | 'saving' | 'saved'
  isGameRunning: boolean
  sessionElapsedFormatted: string
  onOpenCommandPalette: () => void
  onQuickPlayStop: () => void
  onSelfUpdate: () => void
  onMinimizeToTray: () => void
  onClose: () => void
}

export default function Titlebar({
  activeTab,
  newerReleaseTag,
  isSelfUpdating,
  saveStatus,
  isGameRunning,
  sessionElapsedFormatted,
  onOpenCommandPalette,
  onQuickPlayStop,
  onSelfUpdate,
  onMinimizeToTray,
  onClose,
}: TitlebarProps) {
  return (
    <header
      data-tauri-drag-region
      onMouseDown={(e) => {
        if ((e.target as HTMLElement).closest('button')) return
        void startWindowDrag()
      }}
      className={`relative z-30 h-10 min-h-[40px] max-h-[40px] w-full flex items-center justify-between pl-3 pr-0 select-none shrink-0 transition-colors duration-200 ${
        activeTab === 'play'
          ? 'bg-transparent'
          : 'bg-[#0a0a0a]/90 border-b border-[#1c1c1c]'
      }`}
    >
      {/* Left: Compact Command Search Trigger + Optional Update Pill */}
      <div className="flex items-center gap-2 min-w-0">
        <button
          type="button"
          onClick={onOpenCommandPalette}
          className="h-7 w-[178px] px-2.5 rounded-lg bg-[#141414]/85 hover:bg-[#1b1b1b] border border-[#222222] inline-flex items-center justify-between gap-2 text-[11.5px] text-[#8a8a8a] hover:text-[#ededed] transition-colors cursor-pointer"
        >
          <span className="inline-flex items-center gap-2 truncate">
            <Search className="w-3 h-3 shrink-0" />
            <span className="truncate">Search...</span>
          </span>
          <kbd className="font-mono text-[9.5px] px-1.5 py-0.2 rounded bg-[#0a0a0a] border border-[#222222] text-[#6e6e6e] shrink-0">
            Ctrl K
          </kbd>
        </button>

        {newerReleaseTag && (
          <button
            type="button"
            disabled={isSelfUpdating}
            onClick={onSelfUpdate}
            className="h-7 px-2.5 rounded-lg bg-[#141414]/90 hover:bg-[#1e1e1e] border border-[#282828] text-[11.5px] font-medium text-[#ededed] inline-flex items-center gap-1.5 transition-colors cursor-pointer disabled:opacity-60"
          >
            <ArrowUpCircle className="w-3.5 h-3.5 text-emerald-400" />
            <span>
              {isSelfUpdating
                ? 'Updating...'
                : `Update ${newerReleaseTag} available`}
            </span>
          </button>
        )}
      </div>

      {/* Right: Quick Launch (only off Play tab), Save Status, Window Controls */}
      <div className="flex items-center h-full gap-2">
        {saveStatus === 'saving' ? (
          <span className="hidden sm:inline-flex items-center gap-1.5 text-[11px] text-[#888888] px-1">
            <Loader2 className="w-3 h-3 animate-spin" />
            <span>Saving</span>
          </span>
        ) : activeTab !== 'play' ? (
          <span className="hidden sm:inline-flex items-center gap-1 text-[11px] text-[#666666] px-1">
            <Check className="w-3 h-3 text-emerald-400" />
            <span>Saved</span>
          </span>
        ) : null}

        {(activeTab !== 'play' || isGameRunning) && (
          <button
            type="button"
            onClick={onQuickPlayStop}
            style={
              !isGameRunning
                ? {
                    backgroundColor: 'var(--dl-cta-bg)',
                    color: 'var(--dl-cta-text)',
                  }
                : undefined
            }
            className={`h-7 px-3 rounded-lg font-semibold text-[11.5px] inline-flex items-center gap-1.5 transition-all cursor-pointer mr-1 ${
              isGameRunning
                ? 'bg-red-500/15 border border-red-500/35 text-red-300 hover:bg-red-500/25'
                : 'hover:opacity-90'
            }`}
          >
            {isGameRunning ? (
              <>
                <Square className="w-2.5 h-2.5 fill-current" />
                <span className="font-mono tabular-nums">
                  Stop · {sessionElapsedFormatted}
                </span>
              </>
            ) : (
              <>
                <Play className="w-2.5 h-2.5 fill-current" />
                <span>Play</span>
              </>
            )}
          </button>
        )}

        {/* Frameless Window Controls */}
        <div className="flex items-center h-full">
          <button
            type="button"
            onClick={onMinimizeToTray}
            title="Minimize to System Tray"
            aria-label="Minimize to System Tray"
            className="h-full w-11 flex items-center justify-center text-[#888888] hover:text-white hover:bg-white/[0.06] transition-colors cursor-pointer"
          >
            <Minus className="w-3.5 h-3.5" />
          </button>
          <button
            type="button"
            onClick={onClose}
            title="Quit Launcher"
            aria-label="Close Launcher"
            className="h-full w-11 flex items-center justify-center text-[#888888] hover:text-white hover:bg-[#dc2626] transition-colors cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    </header>
  )
}
