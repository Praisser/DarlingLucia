import { useEffect, useRef, useState } from 'react'
import { AnimatePresence, motion } from 'framer-motion'
import {
  ChevronDown,
  Cpu,
  Download,
  FolderOpen,
  HardDrive,
  Image,
  Layers,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  ShieldCheck,
  Terminal,
  Trash2,
  Upload,
  Video,
  X,
} from 'lucide-react'
import { DEFAULT_PATHS, formatBytes, pickPathDialog } from '@/lib/tauriBridge'
import DevEnvTab from '@/components/DevEnvTab'
import SaveBackupsCard from '@/components/SaveBackupsCard'
import type {
  AppPaths,
  BackdropPresetId,
  DlssPresetLetter,
  DownloadProgress,
  FgBackendId,
  GithubReleaseItem,
  HardwareInfo,
  InstalledBuild,
  LauncherSettings,
  SdkStatus,
  SettingsSubTabId,
  StorageStats,
  ThemePresetId,
} from '@/types/launcher'

interface LauncherSettingsModalProps {
  open: boolean
  onClose: () => void
  subTab: SettingsSubTabId
  onSelectSubTab: (tab: SettingsSubTabId) => void
  settings: LauncherSettings
  hardware: HardwareInfo
  sdks: SdkStatus[]
  storage: StorageStats | null
  installedBuilds: InstalledBuild[]
  releases: GithubReleaseItem[]
  downloadProgress: DownloadProgress | null
  downloadingTag: string | null
  busyToolCmd: string | null

  onUpdateSettings: (patch: Partial<LauncherSettings>) => void
  onImportMediaFile: (file: File) => void
  onImportMediaPath?: (filePath: string) => void
  onVerifySha256: () => void
  onOpenNvHeapModal: () => void
  onInstallSdk: (sdk: SdkStatus) => void
  onRequestUninstallSdk: (sdk: SdkStatus) => void
  onRescanStorage: () => void
  onCleanPipelines: () => void
  movingCache: boolean
  onMoveCache: () => void
  onClearOldLogs: () => void
  onOpenFolder: (path: string) => void
  onRefreshReleases: () => void
  onDownloadRelease: (rel: GithubReleaseItem) => void
  onCancelDownload: () => void
  onSwitchBuild: (version: string) => void
  onRequestDeleteBuild: (build: InstalledBuild) => void
}

const NAV_ITEMS: Array<{
  id: SettingsSubTabId
  label: string
  icon: typeof Image
}> = [
  { id: 'appearance', label: 'Appearance', icon: Image },
  { id: 'builds', label: 'Updates & Builds', icon: Layers },
  { id: 'device', label: 'Hardware & SDKs', icon: Cpu },
  { id: 'storage', label: 'Storage', icon: HardDrive },
]

const BUCKET_COLORS: Record<string, string> = {
  cache: '#10b981',
  builds: '#f5f5f5',
  logs: '#f59e0b',
  saves: '#a78bfa',
  mods: '#38bdf8',
}

export default function LauncherSettingsModal({
  open,
  onClose,
  subTab,
  onSelectSubTab,
  settings,
  hardware,
  sdks,
  storage,
  installedBuilds,
  releases,
  downloadProgress,
  downloadingTag,
  busyToolCmd,
  onUpdateSettings,
  onImportMediaFile,
  onImportMediaPath,
  onVerifySha256,
  onOpenNvHeapModal,
  onInstallSdk,
  onRequestUninstallSdk,
  onRescanStorage,
  onCleanPipelines,
  movingCache,
  onMoveCache,
  onClearOldLogs,
  onOpenFolder,
  onRefreshReleases,
  onDownloadRelease,
  onCancelDownload,
  onSwitchBuild,
  onRequestDeleteBuild,
}: LauncherSettingsModalProps) {
  const imageInputRef = useRef<HTMLInputElement | null>(null)
  const videoInputRef = useRef<HTMLInputElement | null>(null)

  const [advAppearanceOpen, setAdvAppearanceOpen] = useState(false)
  const [cachedBuildsOpen, setCachedBuildsOpen] = useState(false)
  const [pathsOpen, setPathsOpen] = useState(() => !settings.paths.titleFolder?.trim())
  const [driverOverridesOpen, setDriverOverridesOpen] = useState(false)

  useEffect(() => {
    if (open && subTab === 'builds' && !settings.paths.titleFolder?.trim()) {
      setPathsOpen(true)
    }
  }, [open, settings.paths.titleFolder, subTab])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [open, onClose])

  const dlssSelected =
    settings.upscaler.startsWith('dlss') || settings.upscaler === 'dlaa'
  const dlssRrEligible =
    hardware.dlssdDllPresent && settings.rayTracing && dlssSelected

  const updatePathField = (field: keyof AppPaths, nextVal: string) => {
    onUpdateSettings({
      paths: { ...settings.paths, [field]: nextVal },
    })
  }

  const handleUseRuntimeFolder = () => {
    const exePath = settings.paths.runtimeExe
    const idx = Math.max(exePath.lastIndexOf('\\'), exePath.lastIndexOf('/'))
    if (idx <= 0) return
    const root = exePath.slice(0, idx)
    onUpdateSettings({
      paths: {
        ...settings.paths,
        dataFolder: `${root}\\Data`,
        savesFolder: `${root}\\Saves`,
        cacheFolder: `${root}\\Cache`,
        logsFolder: `${root}\\Logs`,
      },
    })
  }

  return (
    <AnimatePresence>
      {open && (
        <motion.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.15 }}
          onClick={onClose}
          className="fixed inset-0 z-50 bg-black/75 backdrop-blur-xs flex items-center justify-center p-4 sm:p-6"
        >
          <motion.div
            initial={{ opacity: 0, scale: 0.97, y: 8 }}
            animate={{ opacity: 1, scale: 1, y: 0 }}
            exit={{ opacity: 0, scale: 0.97, y: 8 }}
            transition={{ duration: 0.16, ease: 'easeOut' }}
            onClick={(e) => e.stopPropagation()}
            className="w-full max-w-4xl h-[80vh] max-h-[680px] rounded-2xl bg-[#0e0e0e] border border-[#222222] shadow-[0_32px_90px_rgba(0,0,0,0.92)] flex overflow-hidden"
          >
            {/* Left Settings Navigation */}
            <aside className="w-56 shrink-0 bg-[#0a0a0a] border-r border-[#1e1e1e] p-4 flex flex-col justify-between">
              <div className="space-y-4">
                <div className="px-2 pt-1">
                  <h2 className="text-[14px] font-semibold text-white">
                    Launcher Settings
                  </h2>
                </div>

                <nav className="space-y-1">
                  {[
                    ...NAV_ITEMS,
                    ...(settings.developerMode
                      ? [{ id: 'env' as SettingsSubTabId, label: 'Environment Variables', icon: Terminal }]
                      : []),
                  ].map((item) => {
                    const Icon = item.icon
                    const active = subTab === item.id
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => onSelectSubTab(item.id)}
                        className={`w-full h-9.5 px-3 flex items-center gap-2.5 text-left text-[13px] font-medium transition-colors cursor-pointer ${
                          active
                            ? 'bg-[#181818] text-white border border-[#282828] border-l-2 border-l-[var(--dl-accent)]'
                            : 'text-[#8a8a8a] hover:text-white hover:bg-[#141414]'
                        }`}
                      >
                        <Icon className="w-4 h-4 shrink-0" />
                        <span className="truncate whitespace-nowrap">{item.label}</span>
                      </button>
                    )
                  })}
                </nav>
              </div>

              <div className="px-2 text-[11px] text-[#5c5c5c]">
                Press <kbd className="font-mono">Esc</kbd> to close
              </div>
            </aside>

            {/* Right Settings Content */}
            <div className="flex-1 min-w-0 flex flex-col overflow-hidden">
              <div className="px-6 py-4 border-b border-[#1e1e1e] flex items-center justify-between shrink-0">
                <h3 className="text-[16px] font-semibold text-white">
                  {[
                    ...NAV_ITEMS,
                    ...(settings.developerMode
                      ? [{ id: 'env' as SettingsSubTabId, label: 'Environment Variables', icon: Terminal }]
                      : []),
                  ].find((i) => i.id === subTab)?.label}
                </h3>
                <button
                  type="button"
                  onClick={onClose}
                  aria-label="Close Settings"
                  className="h-8 w-8 rounded-lg hover:bg-[#1a1a1a] flex items-center justify-center text-[#888888] hover:text-white transition-colors cursor-pointer"
                >
                  <X className="w-4 h-4" />
                </button>
              </div>

              <div className="flex-1 min-h-0 overflow-y-auto p-6 space-y-5">
                {/* 1. APPEARANCE */}
                {subTab === 'appearance' && (
                  <>
                    <section className="space-y-3">
                      <div className="text-[13px] font-medium text-[#d4d4d4]">
                        Accent Theme
                      </div>
                      <div className="grid grid-cols-3 gap-2.5">
                        {(
                          [
                            {
                              id: 'pitch-black',
                              label: 'Pitch Black',
                              swatch: '#f5f5f5',
                            },
                            {
                              id: 'twilight-plum',
                              label: 'Twilight Plum',
                              swatch: '#f43f5e',
                            },
                            {
                              id: 'coastal-teal',
                              label: 'Coastal Teal',
                              swatch: '#2dd4bf',
                            },
                          ] as Array<{
                            id: ThemePresetId
                            label: string
                            swatch: string
                          }>
                        ).map((t) => {
                          const active = settings.theme === t.id
                          return (
                            <button
                              key={t.id}
                              type="button"
                              onClick={() => onUpdateSettings({ theme: t.id })}
                              className={`p-3 rounded-xl border text-left flex items-center gap-3 transition-colors cursor-pointer ${
                                active
                                  ? 'bg-[#181818] border-white text-white'
                                  : 'bg-[#141414] border-[#222222] hover:border-[#323232] text-[#b5b5b5]'
                              }`}
                            >
                              <span
                                style={{ backgroundColor: t.swatch }}
                                className="w-4 h-4 rounded-full shrink-0"
                              />
                              <span className="text-[12.5px] font-medium truncate">
                                {t.label}
                              </span>
                            </button>
                          )
                        })}
                      </div>
                    </section>

                    <section className="space-y-3">
                      <div className="flex items-center justify-between">
                        <span className="text-[13px] font-medium text-[#d4d4d4]">
                          Home Screen Artwork
                        </span>
                        <button
                          type="button"
                          onClick={() =>
                            onUpdateSettings({
                              backdropPlaying: !settings.backdropPlaying,
                            })
                          }
                          className="h-7.5 px-2.5 rounded-lg bg-[#141414] hover:bg-[#1c1c1c] border border-[#262626] text-[11.5px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          {settings.backdropPlaying ? (
                            <>
                              <Pause className="w-3 h-3" />
                              <span>Pause Motion</span>
                            </>
                          ) : (
                            <>
                              <Play className="w-3 h-3" />
                              <span>Enable Motion</span>
                            </>
                          )}
                        </button>
                      </div>

                      <div className="grid grid-cols-3 gap-2.5">
                        {(
                          [
                            {
                              id: 'vice-twilight',
                              label: 'Vice Twilight',
                              thumb: '/backdrops/vice-twilight.png',
                            },
                            {
                              id: 'coastal-night',
                              label: 'Coastal Night',
                              thumb: '/backdrops/coastal-night.png',
                            },
                            {
                              id: 'studio-matte',
                              label: 'Minimal Matte',
                              thumb: null,
                            },
                          ] as Array<{
                            id: BackdropPresetId
                            label: string
                            thumb: string | null
                          }>
                        ).map((bp) => {
                          const active = settings.backdropPreset === bp.id
                          return (
                            <button
                              key={bp.id}
                              type="button"
                              onClick={() =>
                                onUpdateSettings({ backdropPreset: bp.id })
                              }
                              className={`relative h-24 rounded-xl overflow-hidden border p-3 flex items-end transition-all cursor-pointer ${
                                active
                                  ? 'border-white ring-1 ring-white/40'
                                  : 'border-[#242424] hover:border-[#3c3c3c]'
                              }`}
                            >
                              {bp.thumb ? (
                                <img
                                  src={bp.thumb}
                                  alt=""
                                  className="absolute inset-0 w-full h-full object-cover"
                                />
                              ) : (
                                <div className="absolute inset-0 bg-[#141414]" />
                              )}
                              <div className="absolute inset-0 bg-gradient-to-t from-black/85 via-black/20 to-transparent" />
                              <span className="relative z-10 text-[12px] font-medium text-white">
                                {bp.label}
                              </span>
                            </button>
                          )
                        })}
                      </div>

                      {/* Custom Media Upload */}
                      <div className="rounded-xl bg-[#141414] border border-[#222222] p-3.5 flex flex-wrap items-center justify-between gap-2">
                        <span className="text-[12px] text-[#8e8e8e] truncate">
                          {settings.customBackdropName
                            ? `Custom media: ${settings.customBackdropName}`
                            : 'Or drag & drop any image or video onto the launcher'}
                        </span>
                        <div className="flex items-center gap-2">
                          <input
                            ref={imageInputRef}
                            type="file"
                            accept=".png,.jpg,.jpeg,.webp"
                            className="hidden"
                            onChange={(e) => {
                              const f = e.target.files?.[0]
                              if (f) onImportMediaFile(f)
                            }}
                          />
                          <input
                            ref={videoInputRef}
                            type="file"
                            accept=".mp4,.webm"
                            className="hidden"
                            onChange={(e) => {
                              const f = e.target.files?.[0]
                              if (f) onImportMediaFile(f)
                            }}
                          />
                          <button
                            type="button"
                            onClick={() => {
                              void pickPathDialog({
                                title: 'Select Custom Backdrop Image',
                                directory: false,
                                filters: [
                                  {
                                    name: 'Images',
                                    extensions: ['png', 'jpg', 'jpeg', 'webp'],
                                  },
                                ],
                              }).then((picked) => {
                                if (picked && onImportMediaPath) {
                                  onImportMediaPath(picked)
                                } else if (!picked && !(window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__) {
                                  imageInputRef.current?.click()
                                }
                              })
                            }}
                            className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                          >
                            <Upload className="w-3.5 h-3.5" />
                            <span>Image</span>
                          </button>
                          <button
                            type="button"
                            onClick={() => {
                              void pickPathDialog({
                                title: 'Select Custom Backdrop Video',
                                directory: false,
                                filters: [
                                  {
                                    name: 'Videos',
                                    extensions: ['mp4', 'webm'],
                                  },
                                ],
                              }).then((picked) => {
                                if (picked && onImportMediaPath) {
                                  onImportMediaPath(picked)
                                } else if (!picked && !(window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__) {
                                  videoInputRef.current?.click()
                                }
                              })
                            }}
                            className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                          >
                            <Video className="w-3.5 h-3.5" />
                            <span>Video</span>
                          </button>
                          {settings.customBackdropUrl && (
                            <button
                              type="button"
                              onClick={() =>
                                onUpdateSettings({
                                  backdropPreset: 'vice-twilight',
                                  customBackdropUrl: null,
                                  customBackdropType: null,
                                  customBackdropName: null,
                                })
                              }
                              className="h-8 px-2.5 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#999999] cursor-pointer"
                            >
                              <RotateCcw className="w-3.5 h-3.5" />
                            </button>
                          )}
                        </div>
                      </div>
                    </section>

                    {/* Collapsible Advanced Appearance & System Tray */}
                    <CollapsibleCard
                      title="Advanced Behavior & System Tray"
                      subtitle="Inner-page blur, dim level, in-game pause, and Low-RAM tray mode."
                      open={advAppearanceOpen}
                      onToggle={() => setAdvAppearanceOpen((p) => !p)}
                    >
                      <ModalSettingRow
                        label="Low-RAM System Tray on Launch"
                        detail="Frees UI memory (~5 MB Rust process) while the game runs."
                      >
                        <ModalSwitch
                          checked={settings.destroyWebviewOnLaunch}
                          onChange={(v) =>
                            onUpdateSettings({ destroyWebviewOnLaunch: v })
                          }
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="Pause Artwork While In-Game"
                        detail="Stops background motion when a game session starts."
                      >
                        <ModalSwitch
                          checked={settings.pauseMediaInGame}
                          onChange={(v) =>
                            onUpdateSettings({ pauseMediaInGame: v })
                          }
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="Menu Background Blur"
                        detail={`${settings.backdropBlur}px`}
                      >
                        <input
                          type="range"
                          min={0}
                          max={24}
                          step={1}
                          value={settings.backdropBlur}
                          onChange={(e) =>
                            onUpdateSettings({
                              backdropBlur: Number(e.target.value),
                            })
                          }
                          className="w-28 accent-white cursor-pointer"
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="Menu Background Dim"
                        detail={`${settings.backdropDim}%`}
                      >
                        <input
                          type="range"
                          min={20}
                          max={80}
                          step={2}
                          value={settings.backdropDim}
                          onChange={(e) =>
                            onUpdateSettings({
                              backdropDim: Number(e.target.value),
                            })
                          }
                          className="w-28 accent-white cursor-pointer"
                        />
                      </ModalSettingRow>
                    </CollapsibleCard>
                  </>
                )}

                {/* 2. UPDATES & BUILDS */}
                {subTab === 'builds' && (
                  <>
                    <section className="rounded-xl bg-[#141414] border border-[#222222] p-4 flex items-center justify-between gap-3">
                      <div>
                        <div className="text-[13.5px] font-semibold text-white">
                          Active Runtime · {settings.activeBuildVersion}
                        </div>
                        <div className="text-[12px] text-[#888888] mt-0.5">
                          SHA-256 verified against release manifest.
                        </div>
                      </div>
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          onClick={onVerifySha256}
                          className="h-8.5 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <ShieldCheck className="w-3.5 h-3.5 text-emerald-400" />
                          <span>Verify Files</span>
                        </button>
                        <button
                          type="button"
                          onClick={onRefreshReleases}
                          className="h-8.5 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#dedede] inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <RefreshCw className="w-3.5 h-3.5" />
                          <span>Check Updates</span>
                        </button>
                      </div>
                    </section>

                    {downloadingTag && downloadProgress && (
                      <div className="rounded-xl bg-[#141414] border border-[#2a2a2a] p-4 space-y-2">
                        <div className="flex items-center justify-between text-[12px]">
                          <span className="text-white font-medium">
                            Downloading {downloadProgress.tag} (
                            {downloadProgress.speedMBps} MB/s)
                          </span>
                          <div className="flex items-center gap-2">
                            <span className="font-mono text-emerald-400">
                              {downloadProgress.progressPct}%
                            </span>
                            <button
                              type="button"
                              onClick={onCancelDownload}
                              className="px-2 py-0.5 rounded bg-red-500/20 text-red-300 text-[11px] cursor-pointer"
                            >
                              Cancel
                            </button>
                          </div>
                        </div>
                        <div className="h-1.5 rounded-full bg-[#0a0a0a] overflow-hidden">
                          <motion.div
                            animate={{
                              scaleX: downloadProgress.progressPct / 100,
                            }}
                            style={{ transformOrigin: 'left center' }}
                            className="h-full w-full bg-white"
                          />
                        </div>
                      </div>
                    )}

                    <section className="rounded-xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
                      {releases.slice(0, 5).map((rel, i) => {
                        const installedBuild = installedBuilds.find(
                          (b) => b.version === rel.tagName,
                        )
                        const isInstalled = Boolean(installedBuild)
                        const isActive =
                          settings.activeBuildVersion === rel.tagName ||
                          Boolean(installedBuild?.active)

                        return (
                          <div
                            key={rel.id}
                            className="p-4 flex items-center justify-between gap-3"
                          >
                            <div className="min-w-0">
                              <div className="flex items-center gap-2">
                                <span className="text-[13.5px] font-semibold text-white">
                                  {rel.tagName}
                                </span>
                                {i === 0 && (
                                  <span className="text-[10.5px] px-2 py-0.2 rounded bg-[#222222] text-[#dedede]">
                                    Latest
                                  </span>
                                )}
                                {isInstalled && !isActive && (
                                  <span className="text-[10.5px] px-2 py-0.2 rounded bg-[#1b1b1b] border border-[#2c2c2c] text-[#a3a3a3]">
                                    Installed
                                  </span>
                                )}
                                <span className="text-[11.5px] text-[#777777]">
                                  {rel.publishedAt} · {formatBytes(rel.sizeBytes)}
                                </span>
                              </div>
                              <p className="text-[12px] text-[#888888] truncate mt-0.5">
                                {rel.notes}
                              </p>
                            </div>

                            {isActive ? (
                              <span className="h-8 px-3 rounded-lg bg-emerald-500/10 border border-emerald-500/30 text-[12px] text-emerald-300 font-medium inline-flex items-center shrink-0">
                                Active
                              </span>
                            ) : isInstalled ? (
                              <button
                                type="button"
                                disabled={Boolean(downloadingTag)}
                                onClick={() => onSwitchBuild(rel.tagName)}
                                className="h-8 px-3.5 rounded-lg bg-[#1f1f1f] hover:bg-[#2a2a2a] border border-[#323232] text-white text-[12px] font-medium inline-flex items-center gap-1.5 shrink-0 transition-colors cursor-pointer disabled:opacity-40"
                              >
                                <span>Switch</span>
                              </button>
                            ) : (
                              <button
                                type="button"
                                disabled={Boolean(downloadingTag)}
                                onClick={() => onDownloadRelease(rel)}
                                className="h-8 px-3 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold inline-flex items-center gap-1.5 shrink-0 cursor-pointer disabled:opacity-40"
                              >
                                <Download className="w-3.5 h-3.5" />
                                <span>Install</span>
                              </button>
                            )}
                          </div>
                        )
                      })}
                    </section>

                    {/* Collapsible Cached Builds */}
                    <CollapsibleCard
                      title={`Manage Local Installs (${installedBuilds.length})`}
                      subtitle="Switch between installed versions or remove unused cached builds."
                      open={cachedBuildsOpen}
                      onToggle={() => setCachedBuildsOpen((p) => !p)}
                    >
                      {installedBuilds.map((b) => {
                        const isRowActive =
                          b.version === settings.activeBuildVersion || b.active
                        return (
                        <div
                          key={b.version}
                          className="px-4 py-3 flex items-center justify-between gap-2 text-[12.5px]"
                        >
                          <div>
                            <span className="font-semibold text-white">
                              {b.version}
                            </span>{' '}
                            <span className="text-[#7c7c7c]">
                              · {formatBytes(b.sizeBytes)}
                            </span>
                          </div>
                          {isRowActive ? (
                            <span className="text-[11.5px] text-emerald-400">
                              Active
                            </span>
                          ) : (
                            <div className="flex items-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => onSwitchBuild(b.version)}
                                className="h-7 px-2.5 rounded-lg bg-[#1d1d1d] hover:bg-[#282828] text-white text-[11.5px] cursor-pointer"
                              >
                                Switch
                              </button>
                              <button
                                type="button"
                                onClick={() => onRequestDeleteBuild(b)}
                                className="h-7 w-7 rounded-lg bg-[#181818] hover:bg-red-500/20 flex items-center justify-center text-[#888888] hover:text-red-300 cursor-pointer"
                              >
                                <Trash2 className="w-3.5 h-3.5" />
                              </button>
                            </div>
                          )}
                        </div>
                        )
                      })}
                    </CollapsibleCard>

                    {/* Collapsible 6 Installation Paths */}
                    <CollapsibleCard
                      title="Installation & Folder Locations"
                      subtitle="Configure game title, runtime executable, saves, cache, and log directories."
                      open={pathsOpen}
                      onToggle={() => setPathsOpen((p) => !p)}
                    >
                      <div className="px-4 py-2.5 flex justify-end gap-2 bg-[#0d0d0d]">
                        <button
                          type="button"
                          onClick={handleUseRuntimeFolder}
                          className="h-7 px-2.5 rounded bg-[#181818] hover:bg-[#222222] border border-[#2a2a2a] text-[11px] text-[#d4d4d4] cursor-pointer"
                        >
                          Use Runtime Folder
                        </button>
                        <button
                          type="button"
                          onClick={() =>
                            onUpdateSettings({ paths: { ...DEFAULT_PATHS } })
                          }
                          className="h-7 px-2.5 rounded bg-[#181818] hover:bg-[#222222] border border-[#2a2a2a] text-[11px] text-[#999999] cursor-pointer"
                        >
                          Reset Subfolders
                        </button>
                      </div>
                      {(
                        [
                          { key: 'titleFolder', label: 'Title Folder' },
                          { key: 'runtimeExe', label: 'Runtime Executable' },
                          { key: 'dataFolder', label: 'Data Folder' },
                          { key: 'savesFolder', label: 'Saves Folder' },
                          { key: 'cacheFolder', label: 'Cache Folder' },
                          { key: 'logsFolder', label: 'Logs Folder' },
                        ] as Array<{ key: keyof AppPaths; label: string }>
                      ).map((row) => (
                        <div
                          key={row.key}
                          className="px-4 py-2.5 flex flex-col sm:flex-row sm:items-center justify-between gap-2"
                        >
                          <span className="text-[12px] text-[#cccccc] w-40 shrink-0">
                            {row.label}
                          </span>
                          <div className="flex-1 flex items-center gap-1.5">
                            <input
                              type="text"
                              value={settings.paths[row.key]}
                              onChange={(e) =>
                                updatePathField(row.key, e.target.value)
                              }
                              className="flex-1 h-7.5 px-2.5 rounded-lg bg-[#0b0b0b] border border-[#262626] font-mono text-[11px] text-white"
                            />
                            <button
                              type="button"
                              onClick={() => {
                                const isExe = row.key === 'runtimeExe'
                                void pickPathDialog({
                                  title: `Select ${row.label}`,
                                  directory: !isExe,
                                  defaultPath: settings.paths[row.key],
                                  filters: isExe
                                    ? [{ name: 'Executable', extensions: ['exe'] }]
                                    : undefined,
                                }).then((picked) => {
                                  if (picked) {
                                    updatePathField(row.key, picked)
                                  }
                                })
                              }}
                              className="h-7.5 px-2 rounded-lg bg-[#181818] border border-[#2a2a2a] text-[11px] text-[#d4d4d4] cursor-pointer"
                            >
                              Browse
                            </button>
                            <button
                              type="button"
                              onClick={() =>
                                onOpenFolder(settings.paths[row.key])
                              }
                              className="h-7.5 px-2 rounded-lg bg-[#181818] border border-[#2a2a2a] text-[11px] text-[#999999] cursor-pointer"
                            >
                              Open
                            </button>
                          </div>
                        </div>
                      ))}
                    </CollapsibleCard>
                  </>
                )}

                {/* 3. HARDWARE & SDKS */}
                {subTab === 'device' && (
                  <>
                    <section className="rounded-xl bg-[#141414] border border-[#222222] p-4 grid grid-cols-2 sm:grid-cols-3 gap-3 text-[12px]">
                      <div>
                        <div className="text-[#7c7c7c]">Graphics</div>
                        <div className="font-medium text-white mt-0.5 truncate">
                          {hardware.gpuName.replace('NVIDIA GeForce ', '')} (
                          {hardware.vramTotalGb} GB)
                        </div>
                      </div>
                      <div>
                        <div className="text-[#7c7c7c]">Processor</div>
                        <div className="font-medium text-white mt-0.5 truncate">
                          {hardware.cpuName}
                        </div>
                      </div>
                      <div>
                        <div className="text-[#7c7c7c]">Memory &amp; Disk</div>
                        <div className="font-medium text-white mt-0.5">
                          {hardware.systemRamGb} GB RAM · {hardware.freeDiskGb} GB free
                        </div>
                      </div>
                    </section>

                    <section className="rounded-xl bg-[#141414] border border-[#222222] p-4 flex items-center justify-between gap-3">
                      <div className="flex items-start gap-3">
                        <ShieldAlert
                          className={`w-4.5 h-4.5 mt-0.5 shrink-0 ${
                            hardware.nvShaderHeapMib >= 1024
                              ? 'text-emerald-400'
                              : 'text-amber-400'
                          }`}
                        />
                        <div>
                          <div className="text-[13.5px] font-semibold text-white">
                            NVIDIA Driver Shader Cache ({hardware.nvShaderHeapMib} MiB)
                          </div>
                          <div className="text-[12px] text-[#888888] mt-0.5">
                            Raising the driver cache limit prevents mid-game shader eviction stutter.
                          </div>
                        </div>
                      </div>
                      <button
                        type="button"
                        onClick={onOpenNvHeapModal}
                        className="shrink-0 h-8.5 px-3.5 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold cursor-pointer"
                      >
                        Configure
                      </button>
                    </section>

                    {/* Runtime SDKs */}
                    <section className="space-y-2.5">
                      <div className="text-[13px] font-medium text-[#d4d4d4]">
                        Graphics &amp; Upscaling SDKs
                      </div>
                      <div className="grid grid-cols-1 sm:grid-cols-2 gap-2.5">
                        {sdks.map((sdk) => {
                          const busy = busyToolCmd === sdk.toolCmd
                          return (
                            <div
                              key={sdk.id}
                              className="rounded-xl bg-[#141414] border border-[#222222] p-3.5 flex flex-col justify-between gap-3"
                            >
                              <div>
                                <div className="flex items-center justify-between">
                                  <span className="text-[13px] font-semibold text-white">
                                    {sdk.name}
                                  </span>
                                  <span
                                    className={`text-[11px] ${
                                      sdk.installed
                                        ? 'text-emerald-400'
                                        : 'text-[#777777]'
                                    }`}
                                  >
                                    {sdk.installed ? `v${sdk.version}` : 'Missing'}
                                  </span>
                                </div>
                                <p className="text-[11.5px] text-[#858585] mt-1">
                                  {sdk.description}
                                </p>
                              </div>
                              <div className="flex items-center justify-between pt-2 border-t border-[#1e1e1e]">
                                <span className="text-[11px] text-[#666666]">
                                  {sdk.sizeMb} MB
                                </span>
                                {sdk.installed ? (
                                  <button
                                    type="button"
                                    onClick={() => onRequestUninstallSdk(sdk)}
                                    className="h-7 px-2.5 rounded-lg bg-[#1d1d1d] hover:bg-red-500/20 text-[11.5px] text-[#cccccc] hover:text-red-300 cursor-pointer"
                                  >
                                    Uninstall
                                  </button>
                                ) : (
                                  <button
                                    type="button"
                                    disabled={busy}
                                    onClick={() => onInstallSdk(sdk)}
                                    className="h-7 px-3 rounded-lg bg-[#ededed] text-[#0a0a0a] text-[11.5px] font-semibold cursor-pointer"
                                  >
                                    {busy
                                      ? 'Installing...'
                                      : sdk.id === 'latewarp'
                                        ? 'Open DLL Folder'
                                        : 'Install'}
                                  </button>
                                )}
                              </div>
                            </div>
                          )
                        })}
                      </div>
                    </section>

                    {/* Collapsible Driver & Low-Latency Overrides */}
                    <CollapsibleCard
                      title="Advanced Driver & Upscaler Overrides"
                      subtitle="DLSS Transformer preset letter, Ray Reconstruction, Reflex sleep, and FG backend."
                      open={driverOverridesOpen}
                      onToggle={() => setDriverOverridesOpen((p) => !p)}
                    >
                      <ModalSettingRow
                        label="DLSS Model Preset"
                        detail="Preset K uses the latest Transformer model."
                      >
                        <select
                          value={settings.dlssPreset}
                          onChange={(e) =>
                            onUpdateSettings({
                              dlssPreset: e.target.value as DlssPresetLetter,
                            })
                          }
                          className="h-8 px-2.5 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[12px] text-white cursor-pointer"
                        >
                          {(['K', 'J', 'E', 'D', 'C', 'A'] as DlssPresetLetter[]).map(
                            (p) => (
                              <option key={p} value={p} className="bg-[#141414]">
                                Preset {p}
                              </option>
                            ),
                          )}
                        </select>
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="DLSS Ray Reconstruction"
                        detail="Requires Ray Tracing On + DLSS."
                      >
                        <ModalSwitch
                          checked={settings.dlssRayReconstruction}
                          disabled={!dlssRrEligible}
                          onChange={(v) =>
                            onUpdateSettings({ dlssRayReconstruction: v })
                          }
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="NVIDIA Reflex Low-Latency Sleep"
                        detail="Reduces render-queue latency."
                      >
                        <ModalSwitch
                          checked={settings.nvidiaReflexSleep}
                          onChange={(v) =>
                            onUpdateSettings({ nvidiaReflexSleep: v })
                          }
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="NVAPI CPU-Visible VRAM (ReBAR)"
                        detail="Maps dynamic upload buffers directly to VRAM."
                      >
                        <ModalSwitch
                          checked={settings.nvapiCpuVisibleVram}
                          onChange={(v) =>
                            onUpdateSettings({ nvapiCpuVisibleVram: v })
                          }
                        />
                      </ModalSettingRow>
                      <ModalSettingRow
                        label="Frame Generation Backend"
                        detail="Swapchain optical-flow provider."
                      >
                        <select
                          value={settings.fgBackend}
                          onChange={(e) =>
                            onUpdateSettings({
                              fgBackend: e.target.value as FgBackendId,
                            })
                          }
                          className="h-8 px-2.5 rounded-lg bg-[#0b0b0b] border border-[#262626] text-[12px] text-white cursor-pointer"
                        >
                          <option value="auto">Automatic</option>
                          <option value="dlss">NVIDIA DLSS-G</option>
                          <option value="fsr">AMD FSR 3</option>
                          <option value="mvfg">MVFG (Built-in)</option>
                          <option value="xess">Intel XeSS 3.0.2 FG</option>
                        </select>
                      </ModalSettingRow>
                    </CollapsibleCard>

                    <div className="pt-2 px-1 flex items-center justify-between text-[11px] text-[#5c5c5c]">
                      <span>Developer Mode (child-process env overrides)</span>
                      <ModalSwitch
                        checked={settings.developerMode}
                        onChange={(v) => onUpdateSettings({ developerMode: v })}
                      />
                    </div>
                  </>
                )}

                {subTab === 'env' && settings.developerMode && (
                  <DevEnvTab settings={settings} onUpdateSettings={onUpdateSettings} />
                )}

                {/* 4. STORAGE */}
                {subTab === 'storage' && storage && (
                  <>
                    <section className="rounded-xl bg-[#141414] border border-[#222222] p-5 space-y-4">
                      <div className="flex items-center justify-between">
                        <div>
                          <div className="text-[15px] font-semibold text-white">
                            {formatBytes(storage.totalBytes)} Used
                          </div>
                          <div className="text-[12px] text-[#888888]">
                            Launcher cache, builds, logs, saves, and add-ons.
                          </div>
                        </div>
                        <button
                          type="button"
                          onClick={onRescanStorage}
                          className="h-8 px-3 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[12px] text-[#cccccc] inline-flex items-center gap-1.5 cursor-pointer"
                        >
                          <RefreshCw className="w-3.5 h-3.5" />
                          <span>Rescan</span>
                        </button>
                      </div>

                      <div className="h-3 rounded-full bg-[#0a0a0a] border border-[#242424] overflow-hidden flex">
                        {storage.buckets.map((b) => {
                          const pct =
                            storage.totalBytes > 0
                              ? Math.max(
                                  2,
                                  (b.bytes / storage.totalBytes) * 100,
                                )
                              : 0
                          return (
                            <div
                              key={b.id}
                              title={`${b.label}: ${formatBytes(b.bytes)}`}
                              style={{
                                width: `${pct}%`,
                                backgroundColor:
                                  BUCKET_COLORS[b.id] ?? '#888888',
                              }}
                              className="h-full border-r border-[#0a0a0a]"
                            />
                          )
                        })}
                      </div>

                      <div className="flex flex-wrap items-center gap-2 pt-1">
                        <button
                          type="button"
                          disabled={movingCache}
                          onClick={onCleanPipelines}
                          className="disabled:opacity-50 h-8.5 px-3.5 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold cursor-pointer"
                        >
                          Clean Shader Cache
                        </button>
                        <button
                          type="button"
                          disabled={movingCache}
                          onClick={onMoveCache}
                          title="Moves the files to a folder you pick, on another drive for example, and uses them from there. This can take minutes."
                          className="h-8.5 px-3.5 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#dedede] disabled:opacity-50 cursor-pointer disabled:cursor-default"
                        >
                          {movingCache ? 'Moving Shader Cache…' : 'Move Shader Cache…'}
                        </button>
                        <button
                          type="button"
                          onClick={onClearOldLogs}
                          className="h-8.5 px-3.5 rounded-lg bg-[#0d0d0d] hover:bg-[#1b1b1b] border border-[#262626] text-[12px] text-[#dedede] cursor-pointer"
                        >
                          Prune Old Logs (Keep 5)
                        </button>
                      </div>
                    </section>

                    <section className="rounded-xl bg-[#141414] border border-[#222222] divide-y divide-[#1f1f1f]">
                      {storage.buckets.map((b) => (
                        <div
                          key={b.id}
                          className="px-4 py-3 flex items-center justify-between gap-3"
                        >
                          <div className="flex items-center gap-2.5 min-w-0">
                            <span
                              style={{
                                backgroundColor:
                                  BUCKET_COLORS[b.id] ?? '#888888',
                              }}
                              className="w-2.5 h-2.5 rounded-full shrink-0"
                            />
                            <div className="min-w-0">
                              <div className="text-[13px] font-medium text-white">
                                {b.label}
                              </div>
                              <div className="text-[11.5px] text-[#7c7c7c]">
                                {formatBytes(b.bytes)} · {b.fileCount} files
                              </div>
                            </div>
                          </div>
                          <button
                            type="button"
                            onClick={() => onOpenFolder(b.path)}
                            className="h-7.5 px-2.5 rounded-lg bg-[#0d0d0d] hover:bg-[#1a1a1a] border border-[#262626] text-[11.5px] text-[#cccccc] inline-flex items-center gap-1 cursor-pointer"
                          >
                            <FolderOpen className="w-3 h-3" />
                            <span>Open</span>
                          </button>
                        </div>
                      ))}
                    </section>

                    <SaveBackupsCard onSavesChanged={onRescanStorage} />
                  </>
                )}
              </div>
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>
  )
}

function CollapsibleCard({
  title,
  subtitle,
  open,
  onToggle,
  children,
}: {
  title: string
  subtitle: string
  open: boolean
  onToggle: () => void
  children: React.ReactNode
}) {
  return (
    <section className="rounded-xl bg-[#141414] border border-[#222222] overflow-hidden">
      <button
        type="button"
        onClick={onToggle}
        className="w-full px-4 py-3.5 flex items-center justify-between text-left hover:bg-[#181818] transition-colors cursor-pointer"
      >
        <div>
          <div className="text-[13px] font-semibold text-white">{title}</div>
          <div className="text-[11.5px] text-[#808080]">{subtitle}</div>
        </div>
        <ChevronDown
          className={`w-4 h-4 text-[#888888] transition-transform ${
            open ? 'rotate-180' : ''
          }`}
        />
      </button>
      <AnimatePresence initial={false}>
        {open && (
          <motion.div
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            className="border-t border-[#1f1f1f] divide-y divide-[#1f1f1f]"
          >
            {children}
          </motion.div>
        )}
      </AnimatePresence>
    </section>
  )
}

function ModalSettingRow({
  label,
  detail,
  children,
}: {
  label: string
  detail: string
  children: React.ReactNode
}) {
  return (
    <div className="px-4 py-3 flex items-center justify-between gap-3">
      <div className="min-w-0">
        <div className="text-[12.5px] font-medium text-white">{label}</div>
        <div className="text-[11.5px] text-[#7c7c7c]">{detail}</div>
      </div>
      <div className="shrink-0">{children}</div>
    </div>
  )
}

function ModalSwitch({
  checked,
  disabled,
  onChange,
}: {
  checked: boolean
  disabled?: boolean
  onChange: (next: boolean) => void
}) {
  return (
    <button
      type="button"
      role="switch"
      disabled={disabled}
      aria-checked={checked}
      onClick={() => onChange(!checked)}
      className={`relative w-9 h-5 rounded-full border transition-colors cursor-pointer disabled:opacity-40 ${
        checked
          ? 'bg-[#ededed] border-[#ededed]'
          : 'bg-[#0b0b0b] border-[#2c2c2c]'
      }`}
    >
      <motion.span
        animate={{ x: checked ? 17 : 2 }}
        transition={{ type: 'spring', stiffness: 520, damping: 34 }}
        className={`block w-3.5 h-3.5 rounded-full ${
          checked ? 'bg-[#0a0a0a]' : 'bg-[#666666]'
        }`}
      />
    </button>
  )
}
