import { motion } from 'framer-motion'
import {
  Activity,
  ArrowUpRight,
  Boxes,
  Download,
  MessageSquare,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Settings,
  SlidersHorizontal,
} from 'lucide-react'
import type { HardwareInfo, MainTabId } from '@/types/launcher'

interface SidebarProps {
  activeTab: MainTabId
  onSelectTab: (tab: MainTabId) => void
  modifiedF10Count: number
  enabledModsCount: number
  isGameRunning: boolean
  hardware: HardwareInfo
  pinned: boolean
  onTogglePin: () => void
  onOpenFluxer: () => void
  onOpenSettingsModal: () => void
}

interface NavEntry {
  id: MainTabId
  label: string
  icon: typeof Play
}

const NAV_ENTRIES: NavEntry[] = [
  { id: 'play', label: 'Overview', icon: Play },
  { id: 'tuning', label: 'Game Tuning', icon: SlidersHorizontal },
  { id: 'mods', label: 'Add-ons', icon: Boxes },
  { id: 'sdks', label: 'SDKs', icon: Download },
  { id: 'performance', label: 'Performance', icon: Activity },
]

export default function Sidebar({
  activeTab,
  onSelectTab,
  modifiedF10Count,
  enabledModsCount,
  isGameRunning,
  hardware,
  pinned,
  onTogglePin,
  onOpenFluxer,
  onOpenSettingsModal,
}: SidebarProps) {
  const expanded = pinned
  const heapHealthy = hardware.nvShaderHeapMib >= 1024
  const shortGpuName = hardware.gpuName
    .replace(/^NVIDIA GeForce /i, '')
    .replace(/^AMD Radeon /i, '')

  return (
    <aside
      style={{ width: expanded ? 204 : 68 }}
      className="relative z-20 shrink-0 h-full bg-[#0a0a0a] border-r border-[#1e1e1e] transition-[width] duration-200 ease-out flex flex-col justify-between p-3 overflow-hidden select-none"
    >
      {/* Top: Emblem + 4 Calm Consumer Navigation Destinations */}
      <div className="space-y-6">
        <div
          className={`flex items-center px-0.5 ${
            expanded ? 'justify-between' : 'flex-col gap-2.5'
          }`}
        >
          <button
            type="button"
            onClick={() => onSelectTab('play')}
            title="Overview"
            className="relative w-10 h-10 rounded-xl bg-[#141414] border border-[#242424] hover:border-[#363636] flex items-center justify-center shrink-0 font-display text-[13px] font-bold tracking-wider text-white transition-colors cursor-pointer"
          >
            <span>DL</span>
            <span
              style={{ backgroundColor: 'var(--dl-accent-dot)' }}
              className="absolute -bottom-0.5 -right-0.5 w-2.5 h-2.5 rounded-full border-2 border-[#0a0a0a]"
            />
          </button>

          <button
            type="button"
            onClick={onTogglePin}
            title={expanded ? 'Collapse sidebar' : 'Expand sidebar'}
            aria-label={expanded ? 'Collapse sidebar' : 'Expand sidebar'}
            className="h-7 w-7 rounded-lg hover:bg-[#161616] flex items-center justify-center text-[#666666] hover:text-[#d4d4d4] transition-colors cursor-pointer shrink-0"
          >
            {expanded ? (
              <PanelLeftClose className="w-4 h-4" />
            ) : (
              <PanelLeftOpen className="w-4 h-4" />
            )}
          </button>
        </div>

        <nav className="space-y-1.5" aria-label="Main Navigation">
          {NAV_ENTRIES.map((item) => {
            const Icon = item.icon
            const active = activeTab === item.id

            let badgeText: string | null = null
            if (item.id === 'tuning' && modifiedF10Count > 0) {
              badgeText = String(modifiedF10Count)
            } else if (item.id === 'mods' && enabledModsCount > 0) {
              badgeText = String(enabledModsCount)
            }

            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                title={!expanded ? item.label : undefined}
                onClick={() => onSelectTab(item.id)}
                className={`relative w-full h-10 rounded-xl flex items-center gap-3 px-3 transition-colors cursor-pointer ${
                  active
                    ? 'text-white'
                    : 'text-[#888888] hover:text-[#e5e5e5] hover:bg-[#121212]'
                }`}
              >
                {active && (
                  <motion.div
                    layoutId="dl-sidebar-active-pill"
                    transition={{ type: 'spring', stiffness: 480, damping: 36 }}
                    className="absolute inset-0 rounded-xl bg-[#141414] border border-[#242424]"
                  />
                )}

                <span className="relative z-10 w-5 h-5 flex items-center justify-center shrink-0">
                  <Icon
                    className={`w-4 h-4 ${
                      item.id === 'play' && active ? 'fill-current' : ''
                    }`}
                    strokeWidth={1.9}
                  />
                  {item.id === 'play' && isGameRunning && (
                    <span className="absolute -top-0.5 -right-0.5 w-2 h-2 rounded-full bg-emerald-400" />
                  )}
                </span>

                {expanded && (
                  <motion.div
                    initial={{ opacity: 0, x: -4 }}
                    animate={{ opacity: 1, x: 0 }}
                    transition={{ duration: 0.12 }}
                    className="relative z-10 min-w-0 flex-1 flex items-center justify-between gap-1.5"
                  >
                    <span className="text-[13px] font-medium truncate">
                      {item.label}
                    </span>
                    {badgeText && (
                      <span className="font-mono tabular-nums text-[10.5px] px-1.5 py-0.2 rounded-md bg-[#1c1c1c] border border-[#2a2a2a] text-[#a3a3a3] shrink-0">
                        {badgeText}
                      </span>
                    )}
                  </motion.div>
                )}
              </button>
            )
          })}
        </nav>
      </div>

      {/* Bottom: Fluxer Community Link + Launcher Settings Modal Trigger */}
      <div className="pt-3 border-t border-[#1a1a1a] space-y-1">
        <button
          type="button"
          onClick={onOpenFluxer}
          title={!expanded ? 'Join Fluxer — Support & Logs' : undefined}
          className="w-full h-9 rounded-xl hover:bg-[#141414] border border-transparent hover:border-[#242424] px-3 flex items-center gap-3 text-[#888888] hover:text-white transition-colors cursor-pointer"
        >
          <span className="relative w-5 h-5 flex items-center justify-center shrink-0">
            <MessageSquare className="w-4 h-4" strokeWidth={1.9} />
          </span>

          {expanded && (
            <div className="min-w-0 flex-1 flex items-center justify-between gap-1.5 text-left">
              <span className="text-[12.5px] font-medium truncate">Fluxer</span>
              <ArrowUpRight className="w-3.5 h-3.5 text-[#666666] shrink-0" />
            </div>
          )}
        </button>

        <button
          type="button"
          onClick={onOpenSettingsModal}
          title={!expanded ? `Launcher Settings (${shortGpuName})` : undefined}
          className="w-full h-10 rounded-xl hover:bg-[#141414] border border-transparent hover:border-[#242424] px-3 flex items-center gap-3 text-[#9a9a9a] hover:text-white transition-colors cursor-pointer"
        >
          <span className="relative w-5 h-5 flex items-center justify-center shrink-0">
            <Settings className="w-4 h-4" strokeWidth={1.9} />
            {!heapHealthy && (
              <span
                title="Driver shader cache optimization available"
                className="absolute -top-0.5 -right-0.5 w-2 h-2 rounded-full bg-amber-400 border border-[#0a0a0a]"
              />
            )}
          </span>

          {expanded && (
            <div className="min-w-0 flex-1 text-left">
              <div className="text-[13px] font-medium leading-tight truncate">
                Settings
              </div>
              <div className="text-[10.5px] text-[#666666] truncate">
                {shortGpuName}
              </div>
            </div>
          )}
        </button>
      </div>
    </aside>
  )
}
