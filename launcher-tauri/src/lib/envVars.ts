export interface ManagedEnvVarSpec {
  key: string;
  label: string;
  description: string;
  kind: 'bool' | 'select';
  choices?: string[];
  recommended?: string;
}

export const MANAGED_ENV_VARS: ManagedEnvVarSpec[] = [
  {
    key: 'LARP_SEND_AS_PREPARED',
    label: 'Send As Prepared',
    description: 'Split dependency-closed command lists for earlier GPU kick.',
    kind: 'bool',
  },
  {
    key: 'LARP_DEFER_LISTS',
    label: 'Deferred Command Lists',
    description: 'Record title commands into deferred thin lists and translate on workers.',
    kind: 'bool',
    recommended: '1',
  },
  {
    key: 'LARP_SUBMIT_AHEAD',
    label: 'Submit Ahead',
    description: 'Decouple ExecuteCommandLists onto dedicated submit-ahead thread.',
    kind: 'bool',
    recommended: '0',
  },
  {
    key: 'LARP_PLACE_MOVE',
    label: 'Shared-RAM Spill Promotion',
    description: 'Promote hot read-only shared-RAM buffers back to dedicated VRAM.',
    kind: 'bool',
  },
  {
    key: 'LARP_ASYNC_COMPUTE',
    label: 'Hardware Async Compute',
    description: 'Use true D3D12_COMMAND_LIST_TYPE_COMPUTE queue with barrier sanitization.',
    kind: 'bool',
    recommended: '0',
  },
  {
    key: 'LARP_OPT_LIST_REUSE',
    label: 'Fast List Reuse',
    description: 'Skip redundant HostList::clear() on clean recycled command lists.',
    kind: 'bool',
    recommended: '1',
  },
  {
    key: 'LARP_OPT_RELEASE_HELD',
    label: 'Non-Blocking Release Held',
    description: 'Offload settled COM/buffer drops via try_lock + larp-reaper.',
    kind: 'bool',
    recommended: '1',
  },
  {
    key: 'LARP_FAST_HEAP_TABLES',
    label: 'Fast Heap Tables',
    description: 'Early (list.id(), heaps) heap-table cache in draw::State.',
    kind: 'bool',
    recommended: '1',
  },
  {
    key: 'LARP_REFLEX_SLEEP',
    label: 'Reflex Pre-Tick Sleep',
    description: 'Enable pre-tick NVIDIA Reflex CPU sleep (Default/0 avoids GPU idle gaps).',
    kind: 'bool',
    recommended: '0',
  },
  {
    key: 'LARP_NVIDIA_SHADOW_REPLACE',
    label: 'NVIDIA Shadow Shader Replace',
    description: 'Structured shadow replacement on NVIDIA 616+ drivers.',
    kind: 'bool',
  },
  {
    key: 'LARP_WEATHER_FIX',
    label: 'Weather Fix',
    description: 'Apply weather/rain visibility fix.',
    kind: 'bool',
  },
  {
    key: 'LARP_PERF_OVERLAY',
    label: 'Performance Overlay',
    description: 'Show built-in in-game performance overlay.',
    kind: 'bool',
  },
  {
    key: 'LARP_COMPILE_ASYNC',
    label: 'Async In-World PSO Compile',
    description: 'Compile non-screen graphics PSOs asynchronously in-world.',
    kind: 'bool',
  },
  {
    key: 'LARP_THIN_THREADS',
    label: 'Thin List Translator Threads',
    description: 'Number of larp-list-* translator worker threads.',
    kind: 'select',
    choices: ['2', '4', '6', '8'],
    recommended: '4',
  },
  {
    key: 'LARP_SUBRENDER_WORKERS',
    label: 'Sub-Renderer Workers',
    description: 'Title sub-renderer worker count (5 avoids oversubscription on 6C/12T).',
    kind: 'select',
    choices: ['2', '4', '5', '6'],
    recommended: '5',
  },
  {
    key: 'LARP_APU_THREADS',
    label: 'APU Audio Threads',
    description: 'XMA/Opus audio decode worker count.',
    kind: 'select',
    choices: ['1', '2', '4'],
    recommended: '2',
  },
  {
    key: 'LARP_DSP_THREADS',
    label: 'DSP Convolution Threads',
    description: 'Audio DSP convolution worker count.',
    kind: 'select',
    choices: ['1', '2'],
    recommended: '1',
  },
];

export const MANAGED_ENV_KEYS = MANAGED_ENV_VARS.map((v) => v.key);
