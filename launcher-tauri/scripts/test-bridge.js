// In-memory Tauri commands only. No installer, webview, network or user profile.
import assert from 'node:assert/strict'
import { buildSync } from 'esbuild'

const source = buildSync({
  entryPoints: ['src/lib/tauriBridge.ts'], alias: { '@': './src' }, bundle: true,
  external: ['@tauri-apps/*'], format: 'cjs', platform: 'node', write: false,
}).outputFiles[0].text
const events = new Map()
const calls = []
const prefs = new Map()
globalThis.window = { __TAURI_INTERNALS__: {} }
globalThis.localStorage = {
  getItem: key => prefs.get(key) ?? null,
  setItem: (key, value) => prefs.set(key, value),
}
let db = {
  revision: 1, runtimeExe: 'previous.exe', graphics: { upscaler: 'balanced', frameCap: '40' },
  f10Overrides: { frame_rate: '40', frame_generation: '2x' },
}
let result
let rejectSelection = true
const installed = [
  { tag: 'vOld', exePath: 'previous.exe' },
  { tag: 'vNext', exePath: 'next.exe' },
]
const api = {
  async listen(name, callback) {
    events.set(name, callback)
    return () => events.delete(name)
  },
  async invoke(command, args) {
    calls.push(command)
    switch (command) {
      case 'get_app_paths': return null
      case 'load_settings': return structuredClone(db)
      case 'load_f10_all': return structuredClone(db.f10Overrides)
      case 'fetch_github_releases': throw new Error('offline')
      case 'download_release':
        assert.equal(args.kind, args.tag === 'vTest' ? 'installer' : 'exe')
        if (result instanceof Error) throw result
        return result
      case 'cancel_download': return
      case 'list_installed_builds': return structuredClone(installed)
      case 'save_settings':
        assert.equal(args.base.revision, db.revision)
        if (rejectSelection) throw new Error('write failed')
        db = { ...args.settings, revision: db.revision + 1 }
        return structuredClone(db)
      case 'save_f10_all':
        assert.equal(args.base.revision, db.revision)
        assert.deepEqual(Object.keys(args.values), ['frame_rate'])
        db = { ...args.settings, revision: db.revision + 1, f10Overrides: { ...db.f10Overrides, ...args.values } }
        return structuredClone(db)
      case 'launch_game':
        assert.deepEqual(args, { preloadOnly: false })
        return
      case 'trim_working_set': return
      default: throw new Error(command)
    }
  },
}
const mod = { exports: {} }
new Function('module', 'require', source)(mod, () => api)
const bridge = mod.exports
let settings = await bridge.loadSettings()
let overrides = await bridge.loadF10All(settings)
const unsubscribe = await bridge.subscribeSettingsSynced((saved, changes) => {
  settings = saved
  overrides = bridge.applySyncedF10(overrides, changes)
}, assert.fail)
const stale = structuredClone(db)
db.revision++
db.f10Overrides.frame_generation = 'default'
for (const snapshot of [db, stale]) {
  events.get('settings-synced')({ payload: { settings: structuredClone(snapshot) } })
}
assert.equal(overrides.frame_generation, 'default')
const quick = { ...settings, fpsCap: 30 }
const f10 = { ...overrides, frame_rate: '30' }
await Promise.all([
  bridge.saveSettings(quick, f10, settings, overrides),
  bridge.saveSettings(settings, overrides, quick, f10),
  bridge.launchGame(),
])
assert.deepEqual(calls.slice(-4), ['save_f10_all', 'save_f10_all', 'launch_game', 'trim_working_set'])
assert.equal(db.f10Overrides.frame_generation, 'default')
assert.equal(db.revision, 4)
unsubscribe()
assert.equal(events.size, 0)
const original = structuredClone(db)
const originalPrefs = new Map(prefs)
const release = { tagName: 'vTest', downloadUrl: 'test-Setup.exe' }
assert.deepEqual(await bridge.fetchGithubReleases(), [])
await bridge.cancelDownload()
assert.equal(calls.at(-1), 'cancel_download')
for (result of [new Error('offline'), new Error('cancelled'), new Error('spawn failed'), { kind: 'exe' }]) {
  await assert.rejects(bridge.downloadRelease(release))
}
result = { kind: 'installer', message: 'Started', path: 'test-Setup.exe' }
assert.deepEqual(await bridge.downloadRelease(release), { kind: 'installer' })
assert.deepEqual(db, original)
assert.deepEqual(prefs, originalPrefs)
const runtime = { tagName: 'vNext', downloadUrl: 'next.exe' }
result = { kind: 'exe', path: 'next.exe', message: 'Verified' }
await assert.rejects(bridge.downloadRelease(runtime), /write failed/)
assert.deepEqual(db, original)
assert.deepEqual(prefs, originalPrefs)
assert.equal((await bridge.listInstalledBuilds()).find(b => b.active).version, 'vOld')
await bridge.launchGame()
rejectSelection = false
const active = await bridge.downloadRelease(runtime)
assert.equal(active.builds.find(b => b.active).version, 'vNext')
assert.equal(db.runtimeExe, 'next.exe')
await assert.rejects(bridge.switchActiveBuild('vMissing'), /not found/)

const schema = { exports: {} }
new Function('module', 'require', buildSync({
  entryPoints: ['src/data/f10Schema.ts'], alias: { '@': './src' }, bundle: true,
  format: 'cjs', platform: 'node', write: false,
}).outputFiles[0].text)(schema, () => api)
const custom = { ...overrides, upscaler: 'xess', upscaler_mode: 'ultra quality', resolution: 'default', desired_fps: '60' }
const edited = schema.exports.applyQuickDockToF10(custom, { ...settings, fgBackend: 'fsr' }, settings)
assert.deepEqual(edited, { ...custom, frame_generator: 'fsr' })
assert.equal(schema.exports.deriveQuickDockPatchFromF10('frame_generator', 'xess', custom).fgBackend, 'xess')
console.log('Settings revisions, advanced overrides, installer handoff and runtime activation passed')
