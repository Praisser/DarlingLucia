import { useCallback, useEffect, useState } from 'react'
import {
  createSaveBackup,
  formatBytes,
  importSaves,
  listSaveBackups,
  restoreSaveBackup,
} from '@/lib/tauriBridge'
import type { SaveBackup } from '@/types/launcher'

const KIND_LABEL: Record<SaveBackup['kind'], string> = {
  manual: 'Made by you',
  automatic: 'Before a session',
  replaced: 'Before saves were replaced',
}

const BUTTON =
  'h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#cccccc] disabled:opacity-50 cursor-pointer disabled:cursor-default'

export default function SaveBackupsCard({
  onSavesChanged,
}: {
  onSavesChanged: () => void
}) {
  const [backups, setBackups] = useState<SaveBackup[]>([])
  const [busy, setBusy] = useState(false)
  const [confirming, setConfirming] = useState<string | null>(null)
  const [message, setMessage] = useState<{ text: string; failed: boolean } | null>(null)

  const refresh = useCallback(
    () =>
      listSaveBackups()
        .then(setBackups)
        .catch((err) => setMessage({ text: String(err), failed: true })),
    [],
  )
  useEffect(() => void refresh(), [refresh])

  const run = async (action: () => Promise<string | null>) => {
    setBusy(true)
    setConfirming(null)
    setMessage(null)
    try {
      const text = await action()
      if (text) setMessage({ text, failed: false })
    } catch (err) {
      setMessage({ text: String(err), failed: true })
    }
    await refresh()
    onSavesChanged()
    setBusy(false)
  }

  return (
    <section className="rounded-xl bg-[#141414] border border-[#222222]">
      <div className="p-5 space-y-3">
        <div>
          <div className="text-[13px] font-semibold text-white">Save Backups</div>
          <div className="text-[11.5px] text-[#808080]">
            Changed saves are copied before each session, and the last 10 copies are kept.
            Copies you make yourself are never removed.
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            type="button"
            disabled={busy}
            className={BUTTON}
            onClick={() =>
              void run(async () => {
                await createSaveBackup()
                return 'Saves backed up.'
              })
            }
          >
            Back Up Now
          </button>
          <button
            type="button"
            disabled={busy}
            className={BUTTON}
            title="Replaces the saves you have here. They are backed up first."
            onClick={() =>
              void run(async () => {
                const count = await importSaves()
                return count === null
                  ? null
                  : `${count} saves taken over. The ones you had are in the list below.`
              })
            }
          >
            Import From Another Build…
          </button>
        </div>
        {message && (
          <div
            role="status"
            className={`text-[12px] ${message.failed ? 'text-[#f87171]' : 'text-[#34d399]'}`}
          >
            {message.text}
          </div>
        )}
      </div>
      {backups.length > 0 && (
        <div className="border-t border-[#1f1f1f] divide-y divide-[#1f1f1f] max-h-64 overflow-y-auto">
          {backups.map((b) => (
            <div key={b.id} className="px-5 py-2.5 flex items-center justify-between gap-3">
              <div className="min-w-0">
                <div className="text-[12.5px] text-white">
                  {new Date(b.epochS * 1000).toLocaleString()}
                </div>
                <div className="text-[11.5px] text-[#7c7c7c]">
                  {KIND_LABEL[b.kind]} · {formatBytes(b.bytes)}
                </div>
              </div>
              {confirming === b.id ? (
                <div className="flex items-center gap-2 shrink-0">
                  <button
                    type="button"
                    disabled={busy}
                    className={BUTTON}
                    onClick={() =>
                      void run(async () => {
                        await restoreSaveBackup(b.id)
                        return 'Backup restored. The saves you had are in the list too.'
                      })
                    }
                  >
                    Replace My Saves
                  </button>
                  <button type="button" className={BUTTON} onClick={() => setConfirming(null)}>
                    Cancel
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  disabled={busy}
                  className={`${BUTTON} shrink-0`}
                  onClick={() => setConfirming(b.id)}
                >
                  Restore
                </button>
              )}
            </div>
          ))}
        </div>
      )}
    </section>
  )
}
