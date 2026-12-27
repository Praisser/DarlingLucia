//! Keeps the GPU awake while the title draws very little (menus, black screens,
//! and scene transitions).
//!
//! During light frames the driver lowers GPU clocks within ~500 ms and takes
//! 200-300 ms to ramp back up when gameplay resumes. This module requests
//! Reflex boost (`crate::reflex::lift`) during light stretches and, on dark
//! screens (few draws), submits a small adaptive compute workload on a
//! dedicated compute queue so core clocks remain responsive.
//!
//! Bounded by [`MOST`] (menu stretches) and [`MOST_DARK`] (dark screens).
//! `LARP_CARD_AWAKE=0` disables both parts; `boost` disables the compute load;
//! `load` enables only the compute load.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_COMMAND_QUEUE_DESC, D3D12_COMPUTE_PIPELINE_STATE_DESC,
    D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_UPLOAD, D3D12_QUERY_HEAP_DESC,
    D3D12_QUERY_HEAP_TYPE_TIMESTAMP, D3D12_QUERY_TYPE_TIMESTAMP, D3D12_RESOURCE_BARRIER,
    D3D12_RESOURCE_BARRIER_TYPE_UAV, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
    D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST,
    D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
    D3D12_ROOT_PARAMETER_TYPE_CBV, D3D12_ROOT_PARAMETER_TYPE_UAV, D3D12_SHADER_BYTECODE,
    D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12CommandAllocator, ID3D12CommandList, ID3D12CommandQueue,
    ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList, ID3D12PipelineState, ID3D12QueryHeap,
    ID3D12Resource, ID3D12RootSignature,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

const LIGHT: u64 = 500;
const BEGINS: u32 = 4;
const ENDS: Duration = Duration::from_millis(1500);
const MOST: Duration = Duration::from_secs(180);
const DARK: u64 = 30;
const MOST_DARK: Duration = Duration::from_secs(60);
const FRAME: Duration = Duration::from_millis(250);
const AIM_US: u64 = 1_300;
const FIRST_ROUNDS: u32 = 16_000;
const LEAST_ROUNDS: u32 = 2_000;
const MOST_ROUNDS: u32 = 125_000;
const STARTING: u32 = 2;

struct Watch {
    light: u32,
    dark: u32,
    world: bool,
    since: Option<Instant>,
    heavy: Option<Instant>,
    awake: bool,
}

impl Watch {
    const fn new() -> Self {
        Self { light: 0, dark: 0, world: false, since: None, heavy: None, awake: false }
    }

    fn frame(&mut self, draws: u64, now: Instant) -> bool {
        self.dark = if draws < DARK { self.dark.saturating_add(1) } else { 0 };
        if draws < LIGHT {
            self.heavy = None;
            self.light = self.light.saturating_add(1);
            let since = *self.since.get_or_insert(now);
            self.awake = (self.awake || self.light >= BEGINS) && now.duration_since(since) < MOST;
        } else {
            self.world = true;
            self.light = 0;
            if now.duration_since(*self.heavy.get_or_insert(now)) >= ENDS {
                (self.awake, self.since) = (false, None);
            }
        }
        self.awake
    }

    fn dark(&self, now: Instant) -> bool {
        self.awake
            && self.dark >= BEGINS
            && self.since.is_some_and(|since| now.duration_since(since) < MOST_DARK)
    }
}

fn fitted(rounds: u32, took_us: u64) -> u32 {
    let most = u64::from(rounds.saturating_mul(2).min(MOST_ROUNDS));
    (u64::from(rounds) * AIM_US / took_us.max(1)).clamp(u64::from(LEAST_ROUNDS), most) as u32
}

const COUNTS: &str = r"
cbuffer Params : register(b0) { uint rounds; };
RWByteAddressBuffer sums : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 at : SV_DispatchThreadID) {
    uint x = at.x;
    [loop] for (uint i = 0; i < rounds; i++) x = x * 1664525u + 1013904223u;
    sums.Store(at.x * 4, x);
}
";

struct Load {
    queue: ID3D12CommandQueue,
    list: ID3D12CommandList,
    fence: ID3D12Fence,
    sent: u64,
    rounds: u32,
    asks: *mut u32,
    times: *const [u64; 2],
    rate: f64,
    _kept: (
        ID3D12CommandAllocator,
        ID3D12RootSignature,
        ID3D12PipelineState,
        [ID3D12Resource; 3],
        ID3D12QueryHeap,
    ),
}

// SAFETY: D3D12 queues, lists, fences, and device children are thread-safe; `Load` is owned solely by `larp-card-awake`.
unsafe impl Send for Load {}

impl Load {
    fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
        let code = crate::host::compile(COUNTS, windows::core::s!("main"), windows::core::s!("cs_5_0"))?;
        let root = crate::host::root_signature_from_params(
            device,
            &[
                crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
                crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
            ],
        )?;
        let buf_desc = |flags| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: 256,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        // SAFETY: plain D3D12 object creation; all objects stay alive in `_kept`.
        unsafe {
            let pso: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let make_buf = |heap_type, flags, state| -> windows::core::Result<ID3D12Resource> {
                let mut res: Option<ID3D12Resource> = None;
                device.CreateCommittedResource(
                    &D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() },
                    D3D12_HEAP_FLAG_NONE,
                    &buf_desc(flags),
                    state,
                    None,
                    &mut res,
                )?;
                res.ok_or_else(windows::core::Error::empty)
            };
            let sums = make_buf(
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            )?;
            let asks_buf = make_buf(D3D12_HEAP_TYPE_UPLOAD, Default::default(), D3D12_RESOURCE_STATE_GENERIC_READ)?;
            let said_buf = make_buf(D3D12_HEAP_TYPE_READBACK, Default::default(), D3D12_RESOURCE_STATE_COPY_DEST)?;
            let mut asks_ptr = std::ptr::null_mut();
            asks_buf.Map(0, None, Some(&mut asks_ptr))?;
            let mut said_ptr = std::ptr::null_mut();
            said_buf.Map(0, None, Some(&mut said_ptr))?;
            let mut marks: Option<ID3D12QueryHeap> = None;
            device.CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: 2,
                    NodeMask: 0,
                },
                &mut marks,
            )?;
            let marks = marks.ok_or_else(windows::core::Error::empty)?;
            let kind = D3D12_COMMAND_LIST_TYPE_COMPUTE;
            let queue: ID3D12CommandQueue =
                device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: kind, ..Default::default() })?;
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, &pso)?;
            list.SetComputeRootSignature(&root);
            list.SetComputeRootConstantBufferView(0, asks_buf.GetGPUVirtualAddress());
            list.SetComputeRootUnorderedAccessView(1, sums.GetGPUVirtualAddress());
            list.EndQuery(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            list.Dispatch(1, 1, 1);
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
                ..Default::default()
            }]);
            list.EndQuery(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&marks, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &said_buf, 0);
            list.Close()?;
            let rate = queue.GetTimestampFrequency()? as f64 / 1e6;
            Ok(Self {
                queue,
                list: list.cast()?,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                sent: 0,
                rounds: FIRST_ROUNDS,
                asks: asks_ptr.cast(),
                times: said_ptr.cast(),
                rate: if rate > 0.0 { rate } else { 1.0 },
                _kept: (allocator, root, pso, [sums, asks_buf, said_buf], marks),
            })
        }
    }

    fn run(&mut self) -> windows::core::Result<Option<u64>> {
        self.sent += 1;
        // SAFETY: previous run completed before `asks` is overwritten and `times` is read.
        unsafe {
            self.asks.write_volatile(self.rounds);
            self.queue.ExecuteCommandLists(&[Some(self.list.clone())]);
            self.queue.Signal(&self.fence, self.sent)?;
            self.fence.SetEventOnCompletion(self.sent, Default::default())?;
            if self.fence.GetCompletedValue() == u64::MAX {
                return Ok(None);
            }
            let [began, ended] = self.times.read_volatile();
            let took = (ended.saturating_sub(began) as f64 / self.rate) as u64;
            if took > 0 {
                self.rounds = fitted(self.rounds, took);
            }
            Ok(Some(took))
        }
    }
}

#[derive(Clone, Copy)]
struct Wish {
    until: Instant,
    drawn: u64,
    counts: u32,
}

impl Wish {
    fn holds(&self, now: Instant, drawn: u64) -> bool {
        self.counts > 0 && now < self.until && drawn < self.drawn + DARK
    }
}

#[derive(Default)]
struct Counts {
    wish: Mutex<Option<Wish>>,
    more: Condvar,
}

impl Counts {
    fn lock(&self) -> MutexGuard<'_, Option<Wish>> {
        self.wish.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wants(&self, wish: Option<Wish>) {
        *self.lock() = wish;
        if wish.is_some() {
            self.more.notify_one();
        }
    }

    fn next(&self, drawn: impl Fn() -> u64) {
        let mut wish = self.lock();
        loop {
            if let Some(w) = wish.as_mut().filter(|w| w.holds(Instant::now(), drawn())) {
                w.counts -= 1;
                return;
            }
            *wish = None;
            wish = self.more.wait(wish).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

static SENT: AtomicU64 = AtomicU64::new(0);
static TOOK: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);

fn counts() -> Option<&'static Counts> {
    static OF: OnceLock<Option<&'static Counts>> = OnceLock::new();
    *OF.get_or_init(|| {
        let of: &'static Counts = Box::leak(Box::<Counts>::default());
        let counting = move || -> windows::core::Result<()> {
            let Some(host) = crate::host::host() else {
                return Ok(());
            };
            let mut load = Load::new(&host.device)?;
            loop {
                let waits = Instant::now();
                of.next(crate::draw::drawn);
                if waits.elapsed() > FRAME {
                    load.rounds = load.rounds.min(FIRST_ROUNDS);
                }
                let Some(took) = load.run()? else {
                    return Ok(());
                };
                SENT.fetch_add(1, Relaxed);
                TOOK.fetch_add(took, Relaxed);
                LONGEST.fetch_max(took, Relaxed);
            }
        };
        std::thread::Builder::new()
            .name("larp-card-awake".into())
            .spawn(move || {
                if let Err(e) = counting() {
                    tracing::warn!(error = %e, "card awake: compute keepalive stopped");
                }
            })
            .ok()?;
        Some(of)
    })
}

fn parts() -> (bool, bool) {
    static PARTS: OnceLock<(bool, bool)> = OnceLock::new();
    *PARTS.get_or_init(|| {
        let (boost, load) = parse(&std::env::var("LARP_CARD_AWAKE").unwrap_or_default());
        tracing::info!(boost, load, "card awake (LARP_CARD_AWAKE)");
        (boost, load)
    })
}

fn parse(value: &str) -> (bool, bool) {
    match value.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => (false, false),
        "boost" => (true, false),
        "load" => (false, true),
        _ => (true, true),
    }
}

/// Called once per present with the number of draws emitted for that frame.
pub(crate) fn frame(draws: u64) {
    static WATCH: Mutex<Watch> = Mutex::new(Watch::new());
    static COUNTING: AtomicBool = AtomicBool::new(false);
    let (boost, load) = parts();
    if !boost && !load {
        return;
    }
    let now = Instant::now();
    let (awake, dark, world) = {
        let mut watch = WATCH.lock().unwrap_or_else(PoisonError::into_inner);
        (watch.frame(draws, now), watch.dark(now), watch.world)
    };
    if boost {
        crate::reflex::lift(awake);
    }
    if !load || !(dark || COUNTING.load(Relaxed)) {
        return;
    }
    if COUNTING.swap(dark, Relaxed) && !dark {
        tracing::info!(
            counts = SENT.swap(0, Relaxed),
            ms = TOOK.swap(0, Relaxed) as f64 / 1000.0,
            longest_ms = LONGEST.swap(0, Relaxed) as f64 / 1000.0,
            "card awake: dark screen keepalive finished"
        );
    }
    let wish = dark.then(|| Wish {
        until: now + FRAME,
        drawn: crate::draw::drawn(),
        counts: if world { u32::MAX } else { STARTING },
    });
    if let Some(of) = counts() {
        of.wants(wish);
    }
}

/// Helper for callers that track cumulative draw counts across presents.
pub(crate) fn frame_from_total(total_draws: u64) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let prev = LAST.swap(total_draws, Relaxed);
    frame(total_draws.saturating_sub(prev));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(w: &mut Watch, at: &mut Instant, draws: u64, ms: u64) -> bool {
        let end = *at + Duration::from_millis(ms);
        let mut awake = w.awake;
        while *at < end {
            awake = w.frame(draws, *at);
            *at += Duration::from_micros(16_667);
        }
        awake
    }

    #[test]
    fn menu_keeps_awake_and_world_releases() {
        let (mut w, mut at) = (Watch::new(), Instant::now());
        assert!(!play(&mut w, &mut at, 6000, 5000));
        assert!(play(&mut w, &mut at, 77, 100));
        assert!(play(&mut w, &mut at, 77, 20_000));
        assert!(play(&mut w, &mut at, 6000, 1000));
        assert!(!play(&mut w, &mut at, 6000, 1000));
        assert!(play(&mut w, &mut at, 3, 2100));
    }

    #[test]
    fn single_empty_frame_does_not_trigger() {
        let (mut w, at) = (Watch::new(), Instant::now());
        assert!(!w.frame(0, at));
        assert!(!w.frame(6000, at + Duration::from_millis(16)));
    }

    #[test]
    fn fitted_adapts_within_bounds() {
        assert_eq!(fitted(16_000, 1_300), 16_000);
        assert_eq!(fitted(16_000, 100_000), LEAST_ROUNDS);
        assert_eq!(fitted(16_000, 1), 32_000);
        assert_eq!(fitted(100_000, 1), MOST_ROUNDS);
    }

    #[test]
    fn parse_supports_individual_modes() {
        assert_eq!(parse(""), (true, true));
        assert_eq!(parse("0"), (false, false));
        assert_eq!(parse("off"), (false, false));
        assert_eq!(parse("boost"), (true, false));
        assert_eq!(parse("load"), (false, true));
    }
}
