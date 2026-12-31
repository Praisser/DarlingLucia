import { useEffect, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import { Check, ChevronUp } from 'lucide-react'

export interface SharpSelectOption<T extends string | number> {
  id: T
  label: string
  hint?: string
}

interface SharpSelectProps<T extends string | number> {
  label: string
  ariaLabel: string
  tooltip?: string
  value: T
  options: Array<SharpSelectOption<T>>
  onChange: (value: T) => void
}

export default function SharpSelect<T extends string | number>({
  label,
  ariaLabel,
  tooltip,
  value,
  options,
  onChange,
}: SharpSelectProps<T>) {
  const [open, setOpen] = useState(false)
  const containerRef = useRef<HTMLDivElement | null>(null)
  const selected = options.find((o) => o.id === value) ?? options[0]

  useEffect(() => {
    if (!open) return
    const onPointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpen(false)
      }
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation()
        setOpen(false)
      }
    }
    window.addEventListener('mousedown', onPointerDown)
    window.addEventListener('keydown', onKeyDown)
    return () => {
      window.removeEventListener('mousedown', onPointerDown)
      window.removeEventListener('keydown', onKeyDown)
    }
  }, [open])

  return (
    <div ref={containerRef} className="relative space-y-1.5" title={tooltip}>
      <span className="block text-[10.5px] font-semibold uppercase tracking-[0.14em] text-white/70">
        {label}
      </span>
      <button
        type="button"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
        className={`w-full h-9.5 px-3 bg-white/[0.06] hover:bg-white/[0.11] border text-[12.5px] font-medium text-white inline-flex items-center justify-between gap-2 transition-colors cursor-pointer ${
          open ? 'border-[var(--dl-accent)] bg-white/[0.11]' : 'border-white/[0.15]'
        }`}
      >
        <span className="truncate">{selected?.label ?? String(value)}</span>
        <ChevronUp
          className={`w-3.5 h-3.5 text-white/60 shrink-0 transition-transform duration-150 ${
            open ? 'rotate-0 text-white' : 'rotate-180'
          }`}
        />
      </button>

      <AnimatePresence>
        {open && (
          <motion.ul
            role="listbox"
            aria-label={ariaLabel}
            initial={{ opacity: 0, y: 6 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: 6 }}
            transition={{ duration: 0.11 }}
            className="dl-popover dl-accent-bar absolute left-0 right-0 min-w-[205px] bottom-[calc(100%+6px)] z-50 max-h-64 overflow-y-auto p-1"
          >
            {options.map((opt) => {
              const isSelected = opt.id === value
              return (
                <li key={String(opt.id)} role="option" aria-selected={isSelected}>
                  <button
                    type="button"
                    onClick={() => {
                      onChange(opt.id)
                      setOpen(false)
                    }}
                    className={`w-full px-2.5 py-2 text-left flex items-center justify-between gap-2 transition-colors cursor-pointer ${
                      isSelected
                        ? 'bg-white/[0.14] text-white'
                        : 'text-white/80 hover:bg-white/[0.08] hover:text-white'
                    }`}
                  >
                    <div className="min-w-0">
                      <div className="text-[12.5px] font-medium truncate">{opt.label}</div>
                      {opt.hint && (
                        <div className="text-[10.5px] text-white/50 truncate">{opt.hint}</div>
                      )}
                    </div>
                    {isSelected && (
                      <Check className="w-3.5 h-3.5 text-[var(--dl-accent)] shrink-0" />
                    )}
                  </button>
                </li>
              )
            })}
          </motion.ul>
        )}
      </AnimatePresence>
    </div>
  )
}
