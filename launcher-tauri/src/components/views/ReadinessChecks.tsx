import { useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  RefreshCw,
  Sparkles,
  X,
  XCircle,
} from 'lucide-react'
import type { ReadinessCheckItem } from '@/types/launcher'

interface ReadinessChecksProps {
  open: boolean
  onClose: () => void
  checks: ReadinessCheckItem[]
  isRefreshing: boolean
  busyActionId: string | null
  onRefresh: () => void
  onRunAction: (actionId: string) => void
}

export default function ReadinessChecks({
  open,
  onClose,
  checks,
  isRefreshing,
  busyActionId,
  onRefresh,
  onRunAction,
}: ReadinessChecksProps) {
  const [showAllTechnical, setShowAllTechnical] = useState(false)

  const actionable = checks.filter((c) => c.status !== 'pass')
  const passed = checks.filter((c) => c.status === 'pass')

  return (
    <AnimatePresence initial={false}>
      {open && (
        <>
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.16 }}
            onClick={onClose}
            className="fixed inset-0 z-40 bg-black/60 backdrop-blur-[2px]"
          />
          <motion.aside
            initial={{ opacity: 0, x: 24 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: 24 }}
            transition={{ type: 'spring', stiffness: 420, damping: 36 }}
            className="fixed top-12 right-4 bottom-4 z-50 w-[400px] max-w-[calc(100vw-32px)] rounded-2xl bg-[#111111] border border-[#222222] shadow-[0_24px_80px_rgba(0,0,0,0.9)] flex flex-col overflow-hidden"
          >
            {/* Header */}
            <div className="px-5 py-4 border-b border-[#1f1f1f] flex items-center justify-between gap-3 shrink-0">
              <div>
                <h2 className="text-[15px] font-semibold text-white">
                  System Optimization
                </h2>
                <p className="text-[12px] text-[#888888] mt-0.5">
                  {actionable.length === 0
                    ? 'Your PC is fully tuned for smooth frame pacing.'
                    : `${actionable.length} recommended adjustment${
                        actionable.length > 1 ? 's' : ''
                      } before launch.`}
                </p>
              </div>

              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onClick={onRefresh}
                  disabled={isRefreshing}
                  title="Re-scan hardware & files"
                  className="h-8 w-8 rounded-lg bg-[#181818] hover:bg-[#222222] border border-[#262626] flex items-center justify-center text-[#999999] hover:text-white transition-colors cursor-pointer"
                >
                  <RefreshCw
                    className={`w-3.5 h-3.5 ${
                      isRefreshing ? 'animate-spin' : ''
                    }`}
                  />
                </button>
                <button
                  type="button"
                  onClick={onClose}
                  aria-label="Close"
                  className="h-8 w-8 rounded-lg bg-[#181818] hover:bg-[#222222] border border-[#262626] flex items-center justify-center text-[#999999] hover:text-white transition-colors cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>
            </div>

            {/* Body with Progressive Disclosure */}
            <div className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4">
              {/* Recommended Fixes Up Front */}
              {actionable.length === 0 ? (
                <div className="rounded-xl bg-[#141414] border border-[#222222] p-4 flex items-center gap-3">
                  <CheckCircle2 className="w-5 h-5 text-emerald-400 shrink-0" />
                  <div>
                    <div className="text-[13px] font-medium text-white">
                      All checks passed
                    </div>
                    <div className="text-[11.5px] text-[#888888]">
                      Runtime files, upscaler SDKs, and shader cache are ready.
                    </div>
                  </div>
                </div>
              ) : (
                <div className="space-y-2.5">
                  <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-[#a3a3a3]">
                    <Sparkles className="w-3.5 h-3.5 text-amber-400" />
                    <span>Recommended Fixes</span>
                  </div>

                  {actionable.map((item) => {
                    const isBusy = busyActionId === item.actionId
                    return (
                      <div
                        key={item.id}
                        className="rounded-xl bg-[#141414] border border-[#242424] p-3.5 flex items-center justify-between gap-3"
                      >
                        <div className="flex items-start gap-2.5 min-w-0">
                          {item.status === 'fail' ? (
                            <XCircle className="w-4 h-4 text-red-400 mt-0.5 shrink-0" />
                          ) : (
                            <AlertTriangle className="w-4 h-4 text-amber-400 mt-0.5 shrink-0" />
                          )}
                          <div className="min-w-0">
                            <div className="text-[13px] font-medium text-white">
                              {item.label}
                            </div>
                            <div className="text-[11.5px] text-[#888888] mt-0.5 leading-snug">
                              {item.detail}
                            </div>
                          </div>
                        </div>

                        {item.actionLabel && item.actionId && (
                          <button
                            type="button"
                            disabled={isBusy}
                            onClick={() => onRunAction(item.actionId!)}
                            style={{
                              backgroundColor: 'var(--dl-cta-bg)',
                              color: 'var(--dl-cta-text)',
                            }}
                            className="shrink-0 h-8 px-3 rounded-lg text-[12px] font-semibold hover:opacity-90 transition-opacity cursor-pointer disabled:opacity-50"
                          >
                            {isBusy ? 'Working...' : item.actionLabel}
                          </button>
                        )}
                      </div>
                    )
                  })}
                </div>
              )}

              {/* Collapsible Technical Verification Details (11 Checks) */}
              <div className="pt-2 border-t border-[#1e1e1e]">
                <button
                  type="button"
                  onClick={() => setShowAllTechnical((p) => !p)}
                  className="w-full py-2 flex items-center justify-between text-[12px] font-medium text-[#8a8a8a] hover:text-white transition-colors cursor-pointer"
                >
                  <span>
                    Passed System Checks ({passed.length}/{checks.length})
                  </span>
                  <ChevronDown
                    className={`w-4 h-4 transition-transform ${
                      showAllTechnical ? 'rotate-180' : ''
                    }`}
                  />
                </button>

                <AnimatePresence initial={false}>
                  {showAllTechnical && (
                    <motion.div
                      initial={{ opacity: 0, y: -4 }}
                      animate={{ opacity: 1, y: 0 }}
                      exit={{ opacity: 0, y: -4 }}
                      transition={{ duration: 0.14 }}
                      className="space-y-1.5 pt-2"
                    >
                      {passed.map((item) => (
                        <div
                          key={item.id}
                          className="rounded-lg bg-[#141414] border border-[#1f1f1f] px-3 py-2 flex items-center justify-between gap-2"
                        >
                          <div className="min-w-0">
                            <div className="text-[12px] font-medium text-[#d4d4d4] truncate">
                              {item.label}
                            </div>
                            <div className="text-[11px] text-[#737373] truncate">
                              {item.detail}
                            </div>
                          </div>
                          {item.actionLabel && item.actionId ? (
                            <button
                              type="button"
                              onClick={() => onRunAction(item.actionId!)}
                              className="shrink-0 h-6.5 px-2 rounded bg-[#1d1d1d] hover:bg-[#262626] border border-[#2c2c2c] text-[11px] text-[#cccccc] cursor-pointer"
                            >
                              {item.actionLabel}
                            </button>
                          ) : (
                            <CheckCircle2 className="w-3.5 h-3.5 text-emerald-400 shrink-0" />
                          )}
                        </div>
                      ))}
                    </motion.div>
                  )}
                </AnimatePresence>
              </div>
            </div>
          </motion.aside>
        </>
      )}
    </AnimatePresence>
  )
}
