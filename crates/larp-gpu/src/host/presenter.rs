use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner { Native, Streamline, XeSs }

// Counts exclude the real frame. Only acknowledged enables own pacing.
// Observations can lag a mode switch and never authorize a transition.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Presentation {
    pub(crate) owner: Owner,
    pub(crate) requested: u32,
    pub(crate) accepted: u32,
    pub(crate) observed: u32,
    pub(crate) generation: u64,
}

static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(super) fn rebuilt() {
    GENERATION.fetch_add(1, Ordering::Release);
}

impl Presentation {
    pub(crate) fn reserve(self) -> u32 {
        self.accepted.max(self.requested)
    }

    pub(crate) fn external(self) -> bool {
        self.accepted != 0
    }

    // Native generation presents its own pictures. Reaching the ordinary
    // swap-chain path means that frame was bypassed (e.g. a readback).
    pub(super) fn proxy_pacing(self) -> bool {
        self.owner != Owner::Native && self.external()
    }
}

pub(crate) fn current() -> Presentation {
    let generation = GENERATION.load(Ordering::Acquire);
    let (owner, requested, accepted, observed) = if crate::xefg::presents() {
        (Owner::XeSs, crate::xefg::configured(), crate::xefg::active(), crate::xefg::observed())
    } else if crate::slfg::live() {
        (Owner::Streamline, crate::dlssfg::asked_count().min(crate::slfg::capacity()),
            crate::slfg::active(), crate::slfg::shown_per_frame().saturating_sub(1))
    } else {
        let running = crate::dlssfg::generated_each();
        let requested = if generation == 0 && crate::xefg::on() {
            crate::xefg::asked_generated_each()
        } else if generation == 0 && crate::slfg::ready() {
            crate::dlssfg::asked_count()
        } else {
            crate::dlssfg::active_or_wanted_generated_each()
        };
        (Owner::Native, requested, running, crate::dlssfg::observed())
    };
    Presentation { owner, requested, accepted, observed, generation }
}

pub(super) fn prepare_resize() -> bool {
    if !crate::slfg::resizing() || !crate::xefg::resizing() {
        return false;
    }
    crate::dlssfg::before_resize();
    crate::framewarp::before_resize();
    true
}

#[test]
fn presentation_uses_acknowledged_pacing_and_pending_reserve() {
    for owner in [Owner::Native, Owner::Streamline, Owner::XeSs] {
        for requested in 0..=3 {
            for accepted in 0..=3 {
                let state = Presentation { owner, requested, accepted, observed: 1, generation: 2 };
                assert_eq!(state.external(), accepted > 0);
                assert_eq!(state.proxy_pacing(), owner != Owner::Native && accepted > 0);
                assert_eq!(state.reserve(), requested.max(accepted));
            }
        }
    }
}

impl Host {
    pub(super) fn presenter(
        &self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> windows::core::Result<Presenter> {
        let hwnd = match title_window() {
            Some(hwnd) => hwnd,
            None => window(width, height)?,
        };
        self.log_video_memory("right before the swap chain is made");
        // SAFETY: plain object creation for our window.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            // Presents that the screen's refresh does not hold, where the
            // system has them ([`TEARING`]).
            let mut tearing = windows::core::BOOL(0);
            let asked = factory.cast::<IDXGIFactory5>().and_then(|f| {
                f.CheckFeatureSupport(
                    DXGI_FEATURE_PRESENT_ALLOW_TEARING,
                    std::ptr::from_mut(&mut tearing).cast(),
                    std::mem::size_of::<windows::core::BOOL>() as u32,
                )
            });
            let no_tearing = larp_core::switch::on("LARP_NO_TEARING");
            let oversized = swap_chain_exceeds_monitor(hwnd, width, height);
            SWAP_OVERSIZED.store(oversized, Ordering::Relaxed);
            // Disable ALLOW_TEARING when LARP_NO_TEARING is set or the swap chain
            // exceeds the monitor's native dimensions (prevents No Signal on DSC displays).
            TEARING.store(!no_tearing && !oversized && asked.is_ok() && tearing.as_bool(), Ordering::Relaxed);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: buffers(),
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: swap_chain_flags().0 as u32,
                ..Default::default()
            };
            // Intel's XeSS frame generation swap chain when requested (`LARP_XESS_FG=2..4`);
            // otherwise Streamline's factory proxy when requested, else our plain swap chain.
            let swap_chain = if let Some(intel) =
                crate::xefg::swap_chain(&factory, &self.device, &self.queues[crate::queues::GRAPHICS], hwnd, &desc)
            {
                intel
            } else {
                let proxied = crate::slfg::swap_chain_factory(&factory).map(|(proxy, queue)| {
                    proxy.CreateSwapChainForHwnd(&queue, hwnd, &desc, None, None).and_then(|s| s.cast::<IDXGISwapChain3>())
                });
                match proxied {
                    Some(Ok(swap_chain)) => {
                        crate::slfg::swap_chain_made(true, None);
                        swap_chain
                    }
                    Some(Err(e)) => {
                        crate::slfg::swap_chain_made(false, Some(&e));
                        factory
                            .CreateSwapChainForHwnd(&self.queues[crate::queues::GRAPHICS], hwnd, &desc, None, None)?
                            .cast::<IDXGISwapChain3>()?
                    }
                    None => factory
                        .CreateSwapChainForHwnd(&self.queues[crate::queues::GRAPHICS], hwnd, &desc, None, None)?
                        .cast::<IDXGISwapChain3>()?,
                }
            };
            crate::hdr::apply_swap_chain(&swap_chain, format);
            // DXGI's own Alt+Enter puts the swap chain into its full-screen
            // state, where a flip-model swap chain presents nothing until
            // its buffers are made again for the screen; ours follow the
            // title's picture. The layer takes the key itself
            // ([`alt_enter`]). On the factory the swap chain names as its
            // parent, which is the one whose association counts.
            let associated = swap_chain
                .GetParent::<IDXGIFactory1>()
                .and_then(|parent| parent.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER));
            if let Err(e) = associated {
                tracing::warn!(error = %e, "window: DXGI still handles Alt+Enter (its full-screen state shows nothing)");
            }
            SHOWN_IN.store(hwnd.0 as usize, Ordering::Release);
            // Apply startup display mode (`LARP_DISPLAY_MODE=borderless|fullscreen|windowed`)
            // asynchronously via PostMessageW to the window thread so we never deadlock the
            // Win32 message loop from the render thread (Issue #31 & Wine PR #23).
            let display_mode = std::env::var("LARP_DISPLAY_MODE")
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            match display_mode.as_str() {
                "borderless" | "borderless-fullscreen" | "borderless_fullscreen" | "fullscreen" | "exclusive" => {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(hwnd),
                        WM_APP_BORDERLESS,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                    tracing::info!(
                        mode = %display_mode,
                        "display mode: borderless fullscreen queued on window thread"
                    );
                }
                _ => {}
            }
            let copy = self.new_list()?;
            copy.close();
            tracing::info!(
                width,
                height,
                format = format.0,
                tearing = TEARING.load(Ordering::Relaxed),
                "swap chain: presenting to a window"
            );
            self.log_video_memory("right after the swap chain is made");
            rebuilt();
            Ok(Presenter {
                swap_chain,
                width,
                height,
                format,
                copy,
                ahead: Vec::new(),
                hwnd,
                meter: Meter::new(),
            })
        }
    }
}
