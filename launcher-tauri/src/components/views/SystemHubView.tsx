import { useEffect, useState } from 'react'
import {
  Activity,
  Boxes,
  Download,
  FolderOpen,
  ShieldAlert,
  Wrench,
} from 'lucide-react'
import ModsView from '@/components/views/ModsView'
import PerformanceView from '@/components/views/PerformanceView'
import SdkPanel from '@/components/views/SdkPanel'
import type {
  HardwareInfo,
  LauncherSettings,
  LogEntry,
  ModEntry,
  PerformanceSubTabId,
  PortWatchStatus,
  PortWatchValidationReport,
  SdkStatus,
  TelemetryRunDetail,
  TelemetryRunSummary,
} from '@/types/launcher'

export type SystemSectionId = 'sdks' | 'addons' | 'diagnostics'

interface SystemHubViewProps {
  initialSection?: SystemSectionId
  hardware: HardwareInfo
  settings: LauncherSettings
  sdks: SdkStatus[]
  mods: ModEntry[]
  logs: LogEntry[]
  isGameRunning: boolean
  isZippingLogs: boolean
  busyToolCmd: string | null
  rescanningSdks: boolean
  telemetryRuns: TelemetryRunSummary[]
  activeTelemetryRun: TelemetryRunDetail | null
  performanceSubTab: PerformanceSubTabId
  portWatch: PortWatchStatus | null
  validationReport: PortWatchValidationReport | null
  onSelectPerformanceSubTab: (tab: PerformanceSubTabId) => void
  onOpenNvHeapModal: () => void
  onOpenLauncherSettings: () => void
  onRescanSdks: () => void
  onInstallSdk: (sdk: SdkStatus) => void
  onImportLatewarp: () => void
  onRequestUninstallSdk: (sdk: SdkStatus) => void
  onToggleMod: (id: string, enabled: boolean) => void
  onModsChanged: () => Promise<void>
  onOpenFolder: (path: string) => void
  onSelectTelemetryRun: (runId: string) => void
  onRefreshTelemetry: () => void
  onCopyRawTelemetryLog: (runId: string) => Promise<void>
  onZipLogs: () => void
  onClearLogs: () => void
  onUseTestingPreset: () => void
  onRecheckPortWatch: () => void
  onSwitchWindowsRes: (res: '2560x1440' | '3840x2160') => void
  onInstallPresentMon: () => void
  onStartPresentMon: (dur: 60 | 120 | 180) => void
  onStopPresentMon: () => void
  onValidateLog: (fileName: string) => void
}

export default function SystemHubView({
  initialSection = 'sdks',
  hardware,
  settings,
  sdks,
  mods,
  logs,
  isGameRunning,
  isZippingLogs,
  busyToolCmd,
  rescanningSdks,
  telemetryRuns,
  activeTelemetryRun,
  performanceSubTab,
  portWatch,
  validationReport,
  onSelectPerformanceSubTab,
  onOpenNvHeapModal,
  onOpenLauncherSettings,
  onRescanSdks,
  onInstallSdk,
  onImportLatewarp,
  onRequestUninstallSdk,
  onToggleMod,
  onModsChanged,
  onOpenFolder,
  onSelectTelemetryRun,
  onRefreshTelemetry,
  onCopyRawTelemetryLog,
  onZipLogs,
  onClearLogs,
  onUseTestingPreset,
  onRecheckPortWatch,
  onSwitchWindowsRes,
  onInstallPresentMon,
  onStartPresentMon,
  onStopPresentMon,
  onValidateLog,
}: SystemHubViewProps) {
  const [section, setSection] = useState<SystemSectionId>(initialSection)
  useEffect(() => {
    setSection(initialSection)
  }, [initialSection])
  const heapHealthy = hardware.nvShaderHeapMib >= 1024

  return (
    <div className="h-full w-full flex flex-col bg-[#08090e]/88 backdrop-blur-md">
      {/* Unified System Sub-Header (Locked Layout, Sharp Geometry) */}
      <div className="px-8 pt-5 pb-4 border-b border-white/[0.09] flex flex-wrap items-center justify-between gap-4 shrink-0">
        <div
          role="tablist"
          aria-label="System sections"
          className="flex items-center gap-1 p-1 bg-[#0c0e14] border border-white/[0.1]"
        >
          {[
            { id: 'sdks' as const, label: 'SDKs & Drivers', icon: Download },
            { id: 'addons' as const, label: `Add-ons (${mods.filter((m) => m.enabled).length})`, icon: Boxes },
            { id: 'diagnostics' as const, label: 'Logs & Performance', icon: Activity },
          ].map((item) => {
            const Icon = item.icon
            const active = section === item.id
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => setSection(item.id)}
                className={`h-8 px-3.5 inline-flex items-center gap-2 text-[12px] font-semibold uppercase tracking-wide transition-colors cursor-pointer ${
                  active
                    ? 'bg-white/[0.12] text-white border-b-2 border-[var(--dl-accent)]'
                    : 'text-white/60 hover:text-white'
                }`}
              >
                <Icon className="w-3.5 h-3.5" />
                <span>{item.label}</span>
              </button>
            )
          })}
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={() => onOpenFolder(settings.paths.titleFolder)}
            className="dl-chamfer-sm h-8 px-3 bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.12] text-[12px] font-medium text-white/85 inline-flex items-center gap-1.5 cursor-pointer"
          >
            <FolderOpen className="w-3.5 h-3.5 text-white/70" />
            <span>Game Folder</span>
          </button>
          <button
            type="button"
            onClick={onOpenLauncherSettings}
            className="dl-chamfer-sm h-8 px-3 bg-white/[0.06] hover:bg-white/[0.12] border border-white/[0.12] text-[12px] font-medium text-white/85 inline-flex items-center gap-1.5 cursor-pointer"
          >
            <Wrench className="w-3.5 h-3.5 text-white/70" />
            <span>Paths &amp; Theme</span>
          </button>
        </div>
      </div>

      {/* Active Section Content */}
      <div className="flex-1 min-h-0 overflow-hidden flex flex-col">
        {section === 'sdks' && (
          <div className="flex-1 overflow-y-auto">
            {hardware.gpuVendor === 'nvidia' && (
              <div className="px-8 pt-6 max-w-5xl">
                <div className="dl-glass dl-accent-bar p-4 flex items-center justify-between gap-4">
                  <div className="flex items-start gap-3">
                    <ShieldAlert
                      className={`w-5 h-5 mt-0.5 shrink-0 ${
                        heapHealthy ? 'text-emerald-400' : 'text-amber-400'
                      }`}
                    />
                    <div>
                      <div className="text-[13.5px] font-semibold text-white">
                        NVIDIA DX12 Shader Cache ({hardware.nvShaderHeapMib} MiB)
                      </div>
                      <div className="text-[12px] text-white/70 mt-0.5">
                        {heapHealthy
                          ? 'Configured for stutter-free shader caching.'
                          : 'Default 512 MiB ceiling evicts compiled shaders mid-drive. Raise to 1024 or 2048 MiB.'}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={onOpenNvHeapModal}
                    className="dl-chamfer-sm shrink-0 h-9 px-4 bg-white hover:bg-white/90 text-[#09090b] text-[12px] font-bold uppercase tracking-wide cursor-pointer"
                  >
                    Configure
                  </button>
                </div>
              </div>
            )}
            <SdkPanel
              sdks={sdks}
              busyToolCmd={busyToolCmd}
              rescanning={rescanningSdks}
              onRescan={onRescanSdks}
              onInstallSdk={onInstallSdk}
              onImportLatewarp={onImportLatewarp}
              onOpenFolder={onOpenFolder}
              onRequestUninstallSdk={onRequestUninstallSdk}
            />
          </div>
        )}

        {section === 'addons' && (
          <ModsView
            mods={mods}
            modsDir={`${settings.paths.dataFolder}\\mods`}
            onToggleMod={onToggleMod}
            onChanged={onModsChanged}
            onOpenModsFolder={() => onOpenFolder(`${settings.paths.dataFolder}\\mods`)}
          />
        )}

        {section === 'diagnostics' && (
          <PerformanceView
            subTab={performanceSubTab}
            onSelectSubTab={onSelectPerformanceSubTab}
            logs={logs}
            logsFolder={settings.paths.logsFolder}
            isGameRunning={isGameRunning}
            isZippingLogs={isZippingLogs}
            telemetryRuns={telemetryRuns}
            activeTelemetryRun={activeTelemetryRun}
            portWatch={portWatch}
            validationReport={validationReport}
            onSelectTelemetryRun={onSelectTelemetryRun}
            onRefreshTelemetry={onRefreshTelemetry}
            onCopyRawTelemetryLog={onCopyRawTelemetryLog}
            onZipLogs={onZipLogs}
            onOpenFolder={onOpenFolder}
            onClearLogs={onClearLogs}
            onUseTestingPreset={onUseTestingPreset}
            onRecheckPortWatch={onRecheckPortWatch}
            onSwitchWindowsRes={onSwitchWindowsRes}
            onInstallPresentMon={onInstallPresentMon}
            onStartPresentMon={onStartPresentMon}
            onStopPresentMon={onStopPresentMon}
            onValidateLog={onValidateLog}
          />
        )}
      </div>
    </div>
  )
}
