import { useMemo, useState } from 'react'
import { motion } from 'framer-motion'
import { FolderOpen, Puzzle, Search } from 'lucide-react'
import type { ModEntry } from '@/types/launcher'

interface ModsViewProps {
  mods: ModEntry[]
  modsDir: string
  onToggleMod: (modId: string, enabled: boolean) => void
  onOpenModsFolder: () => void
}

export default function ModsView({
  mods,
  modsDir,
  onToggleMod,
  onOpenModsFolder,
}: ModsViewProps) {
  const [query, setQuery] = useState('')
  const activeCount = mods.filter((m) => m.enabled).length

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    if (!q) return mods
    return mods.filter((m) =>
      `${m.name} ${m.author} ${m.category} ${m.description}`
        .toLowerCase()
        .includes(q),
    )
  }, [mods, query])

  return (
    <div className="h-full overflow-y-auto px-6 sm:px-10 py-5">
      <div className="max-w-4xl mx-auto space-y-6">
        {/* Header */}
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div>
            <h1 className="text-[22px] font-semibold tracking-tight text-white">
              Add-ons
            </h1>
            <p className="text-[13px] text-[#888888] mt-0.5">
              {activeCount} of {mods.length} installed add-ons active on next launch.
            </p>
          </div>

          <button
            type="button"
            onClick={onOpenModsFolder}
            title={modsDir}
            className="h-9 px-3.5 rounded-xl bg-[#141414] hover:bg-[#1c1c1c] border border-[#242424] text-[12.5px] font-medium text-[#e5e5e5] inline-flex items-center gap-2 transition-colors cursor-pointer"
          >
            <FolderOpen className="w-3.5 h-3.5 text-[#888888]" />
            <span>Open Add-ons Folder</span>
          </button>
        </div>

        {/* Search Bar */}
        <div className="relative">
          <Search className="w-4 h-4 text-[#666666] absolute left-3.5 top-1/2 -translate-y-1/2 pointer-events-none" />
          <input
            type="text"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter installed add-ons..."
            className="w-full h-10 pl-10 pr-4 rounded-xl bg-[#141414] border border-[#222222] focus:border-[#3c3c3c] text-[13px] text-white placeholder:text-[#666666]"
          />
        </div>

        {/* Clean Consumer Add-on Rows */}
        <section className="rounded-2xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
          {filtered.map((mod) => (
            <div
              key={mod.id}
              className="p-5 flex items-center justify-between gap-4"
            >
              <div className="flex items-start gap-3.5 min-w-0">
                <div className="w-10 h-10 rounded-xl bg-[#0d0d0d] border border-[#242424] flex items-center justify-center shrink-0 mt-0.5">
                  <Puzzle className="w-4.5 h-4.5 text-[#a3a3a3]" />
                </div>
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <h3 className="text-[14px] font-semibold text-white">
                      {mod.name}
                    </h3>
                    <span className="text-[11px] px-2 py-0.5 rounded-md bg-[#0d0d0d] border border-[#242424] text-[#9e9e9e]">
                      {mod.category}
                    </span>
                  </div>
                  <p className="text-[12.5px] text-[#8a8a8a] mt-1">
                    {mod.description}
                  </p>
                  <div className="text-[11px] text-[#666666] mt-1.5">
                    By {mod.author} · {mod.version} · {mod.sizeMb} MB
                  </div>
                </div>
              </div>

              <button
                type="button"
                role="switch"
                aria-checked={mod.enabled}
                onClick={() => onToggleMod(mod.id, !mod.enabled)}
                className={`relative w-10 h-5.5 rounded-full border shrink-0 transition-colors cursor-pointer ${
                  mod.enabled
                    ? 'bg-[#ededed] border-[#ededed]'
                    : 'bg-[#0c0c0c] border-[#2c2c2c]'
                }`}
              >
                <motion.span
                  animate={{ x: mod.enabled ? 19 : 2 }}
                  transition={{ type: 'spring', stiffness: 520, damping: 34 }}
                  className={`block w-4 h-4 rounded-full ${
                    mod.enabled ? 'bg-[#0a0a0a]' : 'bg-[#6e6e6e]'
                  }`}
                />
              </button>
            </div>
          ))}
        </section>
      </div>
    </div>
  )
}
