import { useEffect, useMemo, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  Activity,
  ArrowRight,
  Boxes,
  Flame,
  Play,
  Search,
  Settings,
  ShieldCheck,
  SlidersHorizontal,
} from 'lucide-react'
import { F10_SCHEMA } from '@/data/f10Schema'

export interface CommandItem {
  id: string
  label: string
  category: string
  icon: typeof Play
  onSelect: () => void
}

interface CommandPaletteProps {
  open: boolean
  onClose: () => void
  actions: CommandItem[]
  onJumpToF10Lever: (leverKey: string) => void
}

export default function CommandPalette({
  open,
  onClose,
  actions,
  onJumpToF10Lever,
}: CommandPaletteProps) {
  const [query, setQuery] = useState('')
  const inputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => {
    if (open) {
      setQuery('')
      setTimeout(() => inputRef.current?.focus(), 30)
    }
  }, [open])

  const results = useMemo(() => {
    const q = query.trim().toLowerCase()
    const matchingActions = actions.filter(
      (a) =>
        !q || `${a.label} ${a.category}`.toLowerCase().includes(q),
    )

    const matchingF10: CommandItem[] = q
      ? F10_SCHEMA.filter((item) =>
          `${item.label} ${item.key} ${item.group}`.toLowerCase().includes(q),
        )
          .slice(0, 8)
          .map((item) => ({
            id: `f10-${item.key}`,
            label: item.label,
            category: `Engine · ${item.group}`,
            icon: SlidersHorizontal,
            onSelect: () => onJumpToF10Lever(item.key),
          }))
      : []

    return [...matchingActions, ...matchingF10].slice(0, 12)
  }, [actions, onJumpToF10Lever, query])

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.12 }}
          onClick={onClose}
          className="fixed inset-0 z-50 bg-black/70 backdrop-blur-xs flex items-start justify-center pt-[14vh] p-4"
        >
          <motion.div
            initial={{ opacity: 0, scale: 0.97, y: -8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: -8 }}
            transition={{ duration: 0.14 }}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-lg rounded-2xl bg-[#141414] border border-[#282828] shadow-[0_28px_80px_rgba(0,0,0,0.9)] overflow-hidden"
          >
            <div className="px-4 py-3 border-b border-[#222222] flex items-center gap-3">
              <Search className="w-4 h-4 text-[#777777]" />
              <input
                ref={inputRef}
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === 'Escape') onClose()
                  if (e.key === 'Enter' && results[0]) {
                    results[0].onSelect()
                    onClose()
                  }
                }}
                placeholder="Jump to any setting, action, or engine parameter..."
                className="flex-1 bg-transparent text-[13.5px] text-white placeholder:text-[#666666] focus:outline-none"
              />
              <kbd className="font-mono text-[10px] px-1.5 py-0.5 rounded bg-[#0a0a0a] border border-[#262626] text-[#777777]">
                Esc
              </kbd>
            </div>

            <div className="max-h-80 overflow-y-auto p-2 space-y-0.5">
              {results.length === 0 ? (
                <div className="py-8 text-center text-[12.5px] text-[#777777]">
                  No matching commands or settings.
                </div>
              ) : (
                results.map((item) => {
                  const Icon = item.icon
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => {
                        item.onSelect()
                        onClose()
                      }}
                      className="w-full px-3 py-2.5 rounded-xl hover:bg-[#1e1e1e] flex items-center justify-between gap-3 text-left transition-colors cursor-pointer group"
                    >
                      <div className="flex items-center gap-3 min-w-0">
                        <Icon className="w-4 h-4 text-[#888888] group-hover:text-white shrink-0" />
                        <span className="text-[13px] font-medium text-[#e5e5e5] group-hover:text-white truncate">
                          {item.label}
                        </span>
                      </div>
                      <div className="flex items-center gap-2 shrink-0">
                        <span className="text-[11px] text-[#6e6e6e]">
                          {item.category}
                        </span>
                        <ArrowRight className="w-3.5 h-3.5 text-[#555555] group-hover:text-white" />
                      </div>
                    </button>
                  )
                })
              )}
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  )
}

export const PALETTE_ICONS = {
  Play,
  Flame,
  ShieldCheck,
  SlidersHorizontal,
  Boxes,
  Activity,
  Settings,
}
