import { useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  AlertTriangle,
  Check,
  Copy,
  ShieldAlert,
  Terminal,
  Trash2,
  X,
} from 'lucide-react'
import type { GithubReleaseItem } from '@/types/launcher'
import type {
  HelpPopoverData,
  InstalledBuild,
  SdkStatus,
  ToastItem,
} from '@/types/launcher'

interface GlobalModalsProps {
  helpPopover: HelpPopoverData | null
  onCloseHelpPopover: () => void

  iniPreviewText: string | null
  onCloseIniPreview: () => void

  patchNotesOpen: boolean
  releases: GithubReleaseItem[]
  onClosePatchNotes: () => void

  nvHeapModalOpen: boolean
  currentNvHeapMib: 512 | 1024 | 2048
  systemRamGb: number
  onCloseNvHeapModal: () => void
  onApplyNvHeap: (
    mb: 1024 | 2048,
    onStepLog: (line: string) => void,
  ) => Promise<void>

  confirmUninstallSdk: SdkStatus | null
  onCloseUninstallSdk: () => void
  onConfirmUninstallSdk: (sdk: SdkStatus) => void

  confirmDeleteBuild: InstalledBuild | null
  onCloseDeleteBuild: () => void
  onConfirmDeleteBuild: (build: InstalledBuild) => void

  toasts: ToastItem[]
  onDismissToast: (id: string) => void
}

export default function GlobalModals({
  helpPopover,
  onCloseHelpPopover,
  iniPreviewText,
  onCloseIniPreview,
  patchNotesOpen,
  releases,
  onClosePatchNotes,
  nvHeapModalOpen,
  currentNvHeapMib,
  systemRamGb,
  onCloseNvHeapModal,
  onApplyNvHeap,
  confirmUninstallSdk,
  onCloseUninstallSdk,
  onConfirmUninstallSdk,
  confirmDeleteBuild,
  onCloseDeleteBuild,
  onConfirmDeleteBuild,
  toasts,
  onDismissToast,
}: GlobalModalsProps) {
  const [copiedIni, setCopiedIni] = useState(false)
  const [selectedHeapMib, setSelectedHeapMib] = useState<1024 | 2048>(
    systemRamGb >= 24 ? 2048 : 1024,
  )
  const [heapRunning, setHeapRunning] = useState(false)
  const [heapLogs, setHeapLogs] = useState<string[]>([])

  const handleCopyIni = async () => {
    if (!iniPreviewText) return
    try {
      await navigator.clipboard.writeText(iniPreviewText)
      setCopiedIni(true)
      setTimeout(() => setCopiedIni(false), 1600)
    } catch {
      // ignore
    }
  }

  const handleRunHeapUpdate = async () => {
    setHeapRunning(true)
    setHeapLogs([])
    try {
      await onApplyNvHeap(selectedHeapMib, (line) => {
        setHeapLogs((prev) => [...prev, line])
      })
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err)
      setHeapLogs((prev) => [...prev, `Error: ${msg}`])
    } finally {
      setHeapRunning(false)
    }
  }

  const timingLabel = (t?: HelpPopoverData['applyTiming']) => {
    if (t === 'now') return { text: 'Live (Now)', cls: 'text-teal-400 border-teal-500/30 bg-teal-500/10' }
    if (t === 'reset') return { text: 'On Launch / Device Reset', cls: 'text-amber-300 border-amber-500/30 bg-amber-500/10' }
    if (t === 'start') return { text: 'Process Restart', cls: 'text-[#d4d4d4] border-[#333333] bg-[#1a1a1a]' }
    return null
  }

  return (
    <>
      {/* 1. Floating `?` Help Popover */}
      <AnimatePresence>
        {helpPopover && (
          <>
            <div
              className="fixed inset-0 z-40"
              onClick={onCloseHelpPopover}
            />
            <motion.div
              initial={{ opacity: 0, y: 4, scale: 0.98 }}
              animate={{ opacity: 1, y: 0, scale: 1 }}
              exit={{ opacity: 0, y: 4, scale: 0.98 }}
              transition={{ duration: 0.12 }}
              style={{
                top: Math.min(
                  window.innerHeight - 220,
                  helpPopover.anchorRect.top + helpPopover.anchorRect.height + 6,
                ),
                left: Math.min(
                  window.innerWidth - 340,
                  Math.max(16, helpPopover.anchorRect.left - 140),
                ),
              }}
              className="fixed z-50 w-[320px] rounded-lg bg-[#121212] border border-[#2c2c2c] shadow-2xl p-3.5 space-y-2 text-[11.5px]"
            >
              <div className="flex items-start justify-between gap-2">
                <h4 className="font-semibold text-[#fafafa]">
                  {helpPopover.title}
                </h4>
                {timingLabel(helpPopover.applyTiming) && (
                  <span
                    className={`font-mono text-[9.5px] px-1.5 py-0.5 rounded border shrink-0 ${
                      timingLabel(helpPopover.applyTiming)?.cls
                    }`}
                  >
                    {timingLabel(helpPopover.applyTiming)?.text}
                  </span>
                )}
              </div>
              <p className="text-[#a1a1a1] leading-relaxed">
                {helpPopover.description}
              </p>
              <div className="pt-2 border-t border-[#222222] grid grid-cols-2 gap-1.5 font-mono text-[10px]">
                {helpPopover.recommended && (
                  <div>
                    <span className="text-[#666666]">Rec: </span>
                    <span className="text-teal-400">{helpPopover.recommended}</span>
                  </div>
                )}
                {helpPopover.perfImpact && (
                  <div>
                    <span className="text-[#666666]">Impact: </span>
                    <span className="text-[#e5e5e5]">{helpPopover.perfImpact}</span>
                  </div>
                )}
                {helpPopover.iniKey && (
                  <div className="col-span-2 truncate">
                    <span className="text-[#666666]">INI: </span>
                    <span className="text-[#bdbdbd]">{helpPopover.iniKey}</span>
                  </div>
                )}
                {helpPopover.envVar && (
                  <div className="col-span-2 truncate">
                    <span className="text-[#666666]">ENV: </span>
                    <span className="text-amber-300">{helpPopover.envVar}</span>
                  </div>
                )}
              </div>
            </motion.div>
          </>
        )}
      </AnimatePresence>

      {/* 2. settings.ini Preview Modal */}
      <AnimatePresence>
        {iniPreviewText !== null && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.14 }}
            className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4"
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.97, y: 8 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.97, y: 8 }}
              transition={{ duration: 0.14 }}
              className="w-full max-w-2xl max-h-[82vh] rounded-lg bg-[#121212] border border-[#2a2a2a] flex flex-col overflow-hidden shadow-2xl"
            >
              <div className="px-4 py-3 border-b border-[#222222] flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <Terminal className="w-4 h-4 text-[#bdbdbd]" />
                  <h3 className="text-[13.5px] font-semibold text-[#fafafa]">
                    settings.ini Preview
                  </h3>
                </div>
                <button
                  type="button"
                  onClick={onCloseIniPreview}
                  className="text-[#888888] hover:text-white cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>

              <pre className="flex-1 min-h-0 overflow-y-auto p-4 bg-[#0a0a0a] font-mono text-[11px] text-[#cccccc] leading-relaxed select-text">
                {iniPreviewText}
              </pre>

              <div className="px-4 py-2.5 border-t border-[#222222] flex items-center justify-end gap-2 bg-[#121212]">
                <button
                  type="button"
                  onClick={() => void handleCopyIni()}
                  className="h-8 px-3 rounded bg-[#1c1c1c] hover:bg-[#252525] border border-[#2e2e2e] text-[12px] text-[#ededed] inline-flex items-center gap-1.5 cursor-pointer"
                >
                  {copiedIni ? (
                    <Check className="w-3.5 h-3.5 text-teal-400" />
                  ) : (
                    <Copy className="w-3.5 h-3.5" />
                  )}
                  <span>{copiedIni ? 'Copied INI' : 'Copy INI'}</span>
                </button>
                <button
                  type="button"
                  onClick={onCloseIniPreview}
                  className="h-8 px-4 rounded bg-[#fafafa] hover:bg-white text-[#0a0a0a] font-medium text-[12px] cursor-pointer"
                >
                  Done
                </button>
              </div>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 2b. Patch Notes Reader Modal */}
      <AnimatePresence>
        {patchNotesOpen && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            onClick={onClosePatchNotes}
            className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4"
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.97, y: 8 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.97, y: 8 }}
              onClick={(e) => e.stopPropagation()}
              className="w-full max-w-xl max-h-[78vh] rounded-2xl bg-[#141414] border border-[#262626] flex flex-col overflow-hidden shadow-2xl"
            >
              <div className="px-5 py-4 border-b border-[#202020] flex items-center justify-between">
                <h3 className="text-[15px] font-semibold text-white">
                  Release Notes
                </h3>
                <button
                  type="button"
                  onClick={onClosePatchNotes}
                  className="h-7 w-7 rounded-lg hover:bg-[#202020] flex items-center justify-center text-[#888888] hover:text-white cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>
              <div className="flex-1 min-h-0 overflow-y-auto p-5 space-y-4">
                {releases.slice(0, 4).map((rel, idx) => (
                  <div
                    key={rel.id}
                    className="rounded-xl bg-[#0d0d0d] border border-[#222222] p-4 space-y-1.5"
                  >
                    <div className="flex items-center justify-between">
                      <span className="text-[13.5px] font-semibold text-white">
                        {rel.name}
                      </span>
                      <span className="text-[11px] text-[#777777]">
                        {idx === 0 ? 'Latest' : rel.publishedAt}
                      </span>
                    </div>
                    {rel.highlights && rel.highlights.length > 0 ? (
                      <ul className="space-y-1.5 pt-1">
                        {rel.highlights.map((item, hIdx) => (
                          <li
                            key={hIdx}
                            className="flex items-start gap-2 text-[12.5px] text-[#b0b0b0] leading-relaxed"
                          >
                            <span className="mt-2 w-1 h-1 rounded-full bg-emerald-400 shrink-0" />
                            <span>{item}</span>
                          </li>
                        ))}
                      </ul>
                    ) : (
                      <p className="text-[12.5px] text-[#9e9e9e] leading-relaxed">
                        {rel.notes}
                      </p>
                    )}
                  </div>
                ))}
              </div>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 3. NVIDIA Shader Heap UAC Modal */}
      <AnimatePresence>
        {nvHeapModalOpen && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.14 }}
            className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4"
          >
            <motion.div
              initial={{ opacity: 0, scale: 0.97, y: 8 }}
              animate={{ opacity: 1, scale: 1, y: 0 }}
              exit={{ opacity: 0, scale: 0.97, y: 8 }}
              transition={{ duration: 0.14 }}
              className="w-full max-w-lg rounded-lg bg-[#121212] border border-[#2a2a2a] overflow-hidden shadow-2xl"
            >
              <div className="px-4 py-3 border-b border-[#222222] flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <ShieldAlert className="w-4 h-4 text-amber-400" />
                  <h3 className="text-[13.5px] font-semibold text-[#fafafa]">
                    Configure NVIDIA DX12 Shader Heap (Admin / UAC)
                  </h3>
                </div>
                <button
                  type="button"
                  onClick={onCloseNvHeapModal}
                  className="text-[#888888] hover:text-white cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>

              <div className="p-4 space-y-3.5">
                <p className="text-[12px] text-[#a1a1a1] leading-relaxed">
                  NVIDIA&apos;s default <code className="font-mono text-amber-300">512 MiB</code> DX12
                  shader cache ceiling evicts compiled PSOs mid-drive. Raising this via{' '}
                  <code className="font-mono text-[#e5e5e5]">
                    DarlingLucia.exe nv-profile --mb &lt;N&gt;
                  </code>{' '}
                  eliminates traversal compilation spikes. Current:{' '}
                  <span className="font-mono text-[#fafafa]">{currentNvHeapMib} MiB</span>.
                </p>

                <div className="grid grid-cols-2 gap-2.5">
                  {([1024, 2048] as const).map((mb) => {
                    const active = selectedHeapMib === mb
                    return (
                      <button
                        key={mb}
                        type="button"
                        onClick={() => setSelectedHeapMib(mb)}
                        className={`p-3 rounded-md border text-left transition-colors cursor-pointer ${
                          active
                            ? 'bg-[#1a1a1a] border-[#fafafa]'
                            : 'bg-[#0d0d0d] border-[#242424] hover:border-[#383838]'
                        }`}
                      >
                        <div className="font-mono text-[13px] font-semibold text-[#fafafa]">
                          {mb} MiB
                        </div>
                        <div className="text-[11px] text-[#888888] mt-0.5">
                          {mb === 1024
                            ? 'Recommended for 16 GB System RAM'
                            : 'Recommended for 24+ GB System RAM'}
                        </div>
                      </button>
                    )
                  })}
                </div>

                {/* Live Elevated Command Log Output */}
                <div className="rounded bg-[#0a0a0a] border border-[#222222] p-2.5 h-28 overflow-y-auto font-mono text-[10.5px] text-[#bdbdbd] space-y-1">
                  {heapLogs.length === 0 ? (
                    <span className="text-[#555555]">
                      Ready to invoke: DarlingLucia.exe nv-profile --mb {selectedHeapMib}
                    </span>
                  ) : (
                    heapLogs.map((line, idx) => (
                      <div
                        key={idx}
                        className={line.startsWith('Error:') ? 'text-rose-400' : undefined}
                      >
                        {line}
                      </div>
                    ))
                  )}
                </div>
              </div>

              <div className="px-4 py-2.5 border-t border-[#222222] flex items-center justify-end gap-2">
                <button
                  type="button"
                  onClick={onCloseNvHeapModal}
                  className="h-8 px-3 rounded bg-[#1a1a1a] hover:bg-[#242424] border border-[#2a2a2a] text-[12px] text-[#d4d4d4] cursor-pointer"
                >
                  Close
                </button>
                <button
                  type="button"
                  disabled={heapRunning}
                  onClick={() => void handleRunHeapUpdate()}
                  className="h-8 px-4 rounded bg-[#fafafa] hover:bg-white text-[#0a0a0a] font-medium text-[12px] cursor-pointer disabled:opacity-60"
                >
                  {heapRunning
                    ? 'Applying via UAC...'
                    : `Apply ${selectedHeapMib} MiB (Admin)`}
                </button>
              </div>
            </motion.div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 4. Confirm Uninstall SDK Modal */}
      <AnimatePresence>
        {confirmUninstallSdk && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4"
          >
            <div className="w-full max-w-md rounded-lg bg-[#141414] border border-[#2a2a2a] p-4 space-y-3 shadow-2xl">
              <div className="flex items-center gap-2 text-amber-400">
                <AlertTriangle className="w-4 h-4" />
                <h3 className="text-[13.5px] font-semibold text-[#fafafa]">
                  Uninstall {confirmUninstallSdk.name}?
                </h3>
              </div>
              <p className="text-[12px] text-[#9e9e9e]">
                This removes the {confirmUninstallSdk.name} runtime DLLs ({confirmUninstallSdk.sizeMb} MB). You can reinstall anytime with 1 click.
              </p>
              <div className="flex justify-end gap-2 pt-1">
                <button
                  type="button"
                  onClick={onCloseUninstallSdk}
                  className="h-8 px-3 rounded bg-[#1d1d1d] border border-[#2c2c2c] text-[12px] text-[#d4d4d4] cursor-pointer"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  onClick={() => onConfirmUninstallSdk(confirmUninstallSdk)}
                  className="h-8 px-3.5 rounded bg-red-600 hover:bg-red-500 text-white font-medium text-[12px] inline-flex items-center gap-1.5 cursor-pointer"
                >
                  <Trash2 className="w-3.5 h-3.5" />
                  <span>Uninstall SDK</span>
                </button>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 5. Confirm Delete Cached Build Modal */}
      <AnimatePresence>
        {confirmDeleteBuild && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            className="fixed inset-0 z-50 bg-black/75 flex items-center justify-center p-4"
          >
            <div className="w-full max-w-md rounded-lg bg-[#141414] border border-[#2a2a2a] p-4 space-y-3 shadow-2xl">
              <div className="flex items-center gap-2 text-red-400">
                <Trash2 className="w-4 h-4" />
                <h3 className="text-[13.5px] font-semibold text-[#fafafa]">
                  Delete Cached Build {confirmDeleteBuild.version}?
                </h3>
              </div>
              <p className="text-[12px] text-[#9e9e9e]">
                Permanently removes <code className="font-mono text-[#d4d4d4]">{confirmDeleteBuild.path}</code> from disk. Save files and settings are unaffected.
              </p>
              <div className="flex justify-end gap-2 pt-1">
                <button
                  type="button"
                  onClick={onCloseDeleteBuild}
                  className="h-8 px-3 rounded bg-[#1d1d1d] border border-[#2c2c2c] text-[12px] text-[#d4d4d4] cursor-pointer"
                >
                  Cancel
                </button>
                <button
                  type="button"
                  onClick={() => onConfirmDeleteBuild(confirmDeleteBuild)}
                  className="h-8 px-3.5 rounded bg-red-600 hover:bg-red-500 text-white font-medium text-[12px] cursor-pointer"
                >
                  Delete Build
                </button>
              </div>
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {/* 6. Bottom-Right Toast Stack */}
      <div className="fixed bottom-4 right-4 z-50 flex flex-col gap-2 pointer-events-none">
        <AnimatePresence>
          {toasts.map((t) => {
            const accent =
              t.tone === 'success'
                ? 'border-l-teal-400'
                : t.tone === 'warn'
                  ? 'border-l-amber-400'
                  : t.tone === 'error'
                    ? 'border-l-red-500'
                    : 'border-l-[#fafafa]'
            return (
              <motion.div
                key={t.id}
                initial={{ opacity: 0, x: 18, scale: 0.97 }}
                animate={{ opacity: 1, x: 0, scale: 1 }}
                exit={{ opacity: 0, x: 18, scale: 0.97 }}
                transition={{ duration: 0.15 }}
                className={`pointer-events-auto w-80 rounded-md bg-[#141414]/98 border border-[#282828] border-l-2 ${accent} px-3 py-2.5 shadow-2xl flex items-start justify-between gap-2`}
              >
                <div className="min-w-0">
                  <div className="text-[12px] font-medium text-[#fafafa]">
                    {t.title}
                  </div>
                  {t.detail && (
                    <div className="text-[11px] text-[#8d8d8d] mt-0.5 truncate">
                      {t.detail}
                    </div>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => onDismissToast(t.id)}
                  className="text-[#666666] hover:text-white cursor-pointer shrink-0"
                >
                  <X className="w-3.5 h-3.5" />
                </button>
              </motion.div>
            )
          })}
        </AnimatePresence>
      </div>
    </>
  )
}
