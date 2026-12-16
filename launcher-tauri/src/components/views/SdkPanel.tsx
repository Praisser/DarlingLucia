import { CheckCircle2, Download, FolderOpen, RefreshCw, Trash2, Upload, XCircle } from 'lucide-react'
import type { SdkStatus } from '@/types/launcher'

interface SdkPanelProps {
  sdks: SdkStatus[]
  busyToolCmd: string | null
  rescanning: boolean
  onRescan: () => void
  onInstallSdk: (sdk: SdkStatus) => void
  onImportLatewarp: () => void
  onOpenFolder: (folderPath: string) => void
  onRequestUninstallSdk: (sdk: SdkStatus) => void
}

export default function SdkPanel({
  sdks,
  busyToolCmd,
  rescanning,
  onRescan,
  onInstallSdk,
  onImportLatewarp,
  onOpenFolder,
  onRequestUninstallSdk,
}: SdkPanelProps) {
  const installedCount = sdks.filter((s) => s.installed).length

  return (
    <div className="h-full overflow-y-auto px-8 py-7 space-y-6">
      <div className="flex flex-wrap items-center justify-between gap-4 border-b border-[#1c1c1c] pb-5">
        <div>
          <h1 className="font-display text-[22px] font-bold tracking-tight text-white">
            SDKs &amp; Runtimes
          </h1>
          <p className="text-[13px] text-[#8a8a8a] mt-1">
            Manage upscalers, frame-generation runtimes, Reflex 2 Frame Warp, and controller DLLs ({installedCount}/{sdks.length} installed).
          </p>
        </div>

        <button
          type="button"
          disabled={rescanning}
          onClick={onRescan}
          className="h-9 px-3.5 rounded-xl bg-[#141414] hover:bg-[#1b1b1b] border border-[#262626] text-[12.5px] font-medium text-[#e5e5e5] inline-flex items-center gap-2 transition-colors cursor-pointer disabled:opacity-50"
        >
          <RefreshCw className={`w-3.5 h-3.5 ${rescanning ? 'animate-spin' : ''}`} />
          Re-scan SDKs
        </button>
      </div>

      <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
        {sdks.map((sdk) => {
          const busy = busyToolCmd === sdk.toolCmd
          const canOneClickInstall =
            sdk.id === 'xess' ||
            sdk.id === 'dlss' ||
            sdk.id === 'fsr' ||
            sdk.id === 'd3d12' ||
            sdk.id === 'mfg'
          const canUninstall =
            sdk.installed &&
            (sdk.id === 'xess' ||
              sdk.id === 'dlss' ||
              sdk.id === 'fsr' ||
              sdk.id === 'd3d12' ||
              sdk.id === 'mfg')

          return (
            <div
              key={sdk.id}
              className="rounded-2xl bg-[#111111]/90 border border-[#222222] p-5 flex flex-col justify-between gap-4"
            >
              <div className="space-y-2">
                <div className="flex items-start justify-between gap-3">
                  <div>
                    <div className="flex items-center gap-2">
                      <h2 className="text-[14.5px] font-semibold text-white">
                        {sdk.name}
                      </h2>
                      <span className="text-[10.5px] px-2 py-0.5 rounded-md bg-[#1a1a1a] border border-[#2a2a2a] text-[#a3a3a3] font-mono">
                        {sdk.version}
                      </span>
                    </div>
                    <p className="text-[12px] text-[#8a8a8a] mt-1 leading-relaxed">
                      {sdk.description}
                    </p>
                  </div>

                  <span
                    className={`shrink-0 inline-flex items-center gap-1.5 text-[11.5px] font-medium px-2.5 py-1 rounded-full border ${
                      sdk.installed
                        ? 'bg-emerald-500/10 border-emerald-500/30 text-emerald-300'
                        : 'bg-amber-500/10 border-amber-500/25 text-amber-300'
                    }`}
                  >
                    {sdk.installed ? (
                      <>
                        <CheckCircle2 className="w-3.5 h-3.5" />
                        Installed
                      </>
                    ) : (
                      <>
                        <XCircle className="w-3.5 h-3.5" />
                        Missing
                      </>
                    )}
                  </span>
                </div>

                {sdk.detectedPath && (
                  <div className="text-[11px] font-mono text-[#737373] bg-[#0b0b0b] border border-[#1d1d1d] rounded-lg px-2.5 py-1.5 truncate" title={sdk.detectedPath}>
                    {sdk.detectedPath}
                  </div>
                )}
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 pt-3 border-t border-[#1d1d1d]">
                <span className="text-[11px] text-[#666666] font-mono">
                  ~{sdk.sizeMb} MB
                </span>

                <div className="flex flex-wrap items-center gap-2">
                  {sdk.folderPath && (
                    <button
                      type="button"
                      onClick={() => onOpenFolder(sdk.folderPath!)}
                      className="h-8 px-2.5 rounded-lg bg-[#181818] hover:bg-[#222222] border border-[#282828] text-[12px] text-[#d4d4d4] inline-flex items-center gap-1.5 cursor-pointer"
                    >
                      <FolderOpen className="w-3.5 h-3.5" />
                      {sdk.id === 'latewarp' ? 'Open DLL Folder' : 'Open Folder'}
                    </button>
                  )}

                  {sdk.id === 'latewarp' && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={onImportLatewarp}
                      className="h-8 px-3 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                    >
                      <Upload className="w-3.5 h-3.5" />
                      Browse / Import DLL
                    </button>
                  )}

                  {canOneClickInstall && (
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => onInstallSdk(sdk)}
                      className="h-8 px-3 rounded-lg bg-[#ededed] hover:bg-white text-[#0a0a0a] text-[12px] font-semibold inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-50"
                    >
                      <Download className="w-3.5 h-3.5" />
                      {busy
                        ? 'Installing...'
                        : sdk.id === 'xess'
                          ? sdk.installed
                            ? 'Reinstall XeSS 3.0.2'
                            : 'Install XeSS 3.0.2 SDK'
                          : sdk.installed
                            ? 'Update'
                            : 'Install'}
                    </button>
                  )}

                  {canUninstall && (
                    <button
                      type="button"
                      onClick={() => onRequestUninstallSdk(sdk)}
                      className="h-8 px-2.5 rounded-lg bg-[#1a1a1a] hover:bg-red-500/20 border border-[#282828] text-[12px] text-[#cccccc] hover:text-red-300 inline-flex items-center gap-1 cursor-pointer"
                    >
                      <Trash2 className="w-3.5 h-3.5" />
                      Uninstall
                    </button>
                  )}
                </div>
              </div>
            </div>
          )
        })}
      </div>
    </div>
  )
}
