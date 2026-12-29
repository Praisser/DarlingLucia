use super::*;

impl Host {
    /// The card's memory as the system accounts it to this process, in
    /// bytes: the budget and the use of the card's own memory, then of the
    /// PC's memory shared with the card (where the system moves what does
    /// not fit on the card).
    pub(crate) fn video_memory(&self) -> Option<[u64; 4]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        static LAST: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
        let now = [own.Budget, own.CurrentUsage, shared.CurrentUsage];
        let last = [0, 1, 2].map(|i| LAST[i].swap(now[i], Ordering::Relaxed));
        if last[0] != 0 && last[0].abs_diff(own.Budget) >= (256u64 << 20) {
            tracing::debug!(
                "card memory: the system changed its budget from {} MB to {} MB (frame {}); at the last look {} MB of \
                 the card's and {} MB of the PC's shared memory were in use",
                last[0] >> 20,
                own.Budget >> 20,
                crate::frame::current(),
                last[1] >> 20,
                last[2] >> 20
            );
            self.log_video_memory("right after that change");
            if own.Budget < last[0] {
                crate::neighbours::say(format!("as the system took the budget from {} to {} MB", last[0] >> 20, own.Budget >> 20));
            }
        }
        Some([own.Budget, own.CurrentUsage, shared.Budget, shared.CurrentUsage])
    }

    /// The host adapter's dedicated video memory in bytes (its physical
    /// size), or 0 where it cannot be asked. Unlike [`Self::video_memory`]'s
    /// budget this does not move with other processes or `--card-budget`.
    pub(crate) fn adapter_memory(&self) -> u64 {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .map_or(0, |d| d.DedicatedVideoMemory as u64)
    }

    /// Whether the host GPU adapter is an AMD GPU (`VendorId == 0x1002`).
    pub(crate) fn is_amd(&self) -> bool {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .is_some_and(|d| d.VendorId == 0x1002)
    }

    /// Whether the host GPU adapter is an AMD RDNA 4 GPU (RX 9000 / Radeon AI PRO R9000),
    /// detected by PCI device ID (`0x1002:0x75xx`) or DXGI adapter description.
    pub(crate) fn is_amd_rdna4(&self) -> bool {
        self.dxgi_adapter_identity()
            .is_some_and(|(vendor, device, name)| is_amd_rdna4_adapter(vendor, device, &name))
    }

    /// Whether the host GPU adapter is a discrete NVIDIA GPU (`VendorId == 0x10de`).
    pub(crate) fn is_discrete_nvidia(&self) -> bool {
        self.adapter
            .as_ref()
            .and_then(|a| unsafe { a.GetDesc1() }.ok())
            .is_some_and(|d| d.VendorId == 0x10de && d.DedicatedVideoMemory > 0)
    }

    /// Returns the adapter's `(VendorId, DeviceId, Description)`.
    pub(super) fn dxgi_adapter_identity(&self) -> Option<(u32, u32, String)> {
        let adapter = self.adapter.as_ref()?;
        // SAFETY: plain DXGI descriptor query on live adapter.
        let desc = unsafe { adapter.GetDesc1() }.ok()?;
        let len = desc
            .Description
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..len]);
        Some((desc.VendorId, desc.DeviceId, name))
    }

    /// Whether the active adapter is a Turing or Ampere NVIDIA GPU (no native FP8 Tensor Cores).
    pub(crate) fn is_pre_ada_nvidia(&self) -> bool {
        static PRE_ADA: OnceLock<bool> = OnceLock::new();
        *PRE_ADA.get_or_init(|| {
            let Some((vendor_id, device_id, name)) = self.dxgi_adapter_identity() else {
                return false;
            };
            is_pre_ada_nvidia_adapter(vendor_id, device_id, &name)
        })
    }

    /// Whether the host GPU adapter is a software or remote rasterizer (`WARP`).
    pub(crate) fn is_software(&self) -> bool {
        self.adapter
            .as_ref()
            .and_then(|a| {
                // SAFETY: plain DXGI descriptor query on a live adapter.
                unsafe { a.GetDesc1() }.ok()
            })
            .is_some_and(|d| crate::adapter::is_software_desc(&d))
    }

    /// NVIDIA display driver version (e.g. `61664` for `616.64`) on native
    /// Windows (`VendorId == 0x10de` and `!on_wine()`), via `IDXGIAdapter::CheckInterfaceSupport`.
    pub(crate) fn nvidia_driver_version(&self) -> Option<u32> {
        static VERSION: OnceLock<Option<u32>> = OnceLock::new();
        *VERSION.get_or_init(|| {
            if on_wine() {
                return None;
            }
            let adapter = self.adapter.as_ref()?;
            // SAFETY: plain DXGI descriptor query on live adapter.
            let desc = unsafe { adapter.GetDesc1() }.ok()?;
            if desc.VendorId != 0x10de {
                return None;
            }
            // SAFETY: queries the UMD version for IDXGIDevice on this adapter.
            let umd = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok()? as u64;
            let c = ((umd >> 16) & 0xffff) as u32;
            let d = (umd & 0xffff) as u32;
            Some((c % 10) * 10_000 + d)
        })
    }

    /// Both of the system's memory groups for this process, in bytes: for
    /// the card's own memory and then for the PC's memory shared with the
    /// card, the budget, the use, what could still be reserved and what
    /// is reserved (`crate::cardmem::reserve`).
    pub(crate) fn video_memory_groups(&self) -> Option<[[u64; 4]; 2]> {
        let adapter = self.adapter.as_ref()?;
        let mut own = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        let mut shared = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: plain queries that fill our structures.
        unsafe {
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut own)
                .ok()?;
            adapter
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &mut shared)
                .ok()?;
        }
        let all = |m: &DXGI_QUERY_VIDEO_MEMORY_INFO| {
            [m.Budget, m.CurrentUsage, m.AvailableForReservation, m.CurrentReservation]
        };
        Some([all(&own), all(&shared)])
    }

    /// Asks the system to keep `bytes` of the card's own memory for this
    /// process.
    pub(crate) fn reserve_video_memory(&self, bytes: u64) -> windows::core::Result<()> {
        let Some(adapter) = self.adapter.as_ref() else { return Ok(()) };
        // SAFETY: a live adapter, its one node, the card's own memory.
        unsafe { adapter.SetVideoMemoryReservation(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, bytes) }
    }

    pub(crate) fn graphics_timestamp_frequency(&self) -> Option<u64> {
        // SAFETY: graphics command queue is live for the host's lifetime.
        unsafe { self.queues[crate::queues::GRAPHICS].GetTimestampFrequency() }.ok()
    }

    /// Logs [`Self::video_memory_groups`], with `when` it is said.
    pub(crate) fn log_video_memory(&self, when: &str) {
        let Some([own, shared]) = self.video_memory_groups() else {
            return;
        };
        if when == "periodic" {
            tracing::info!(
                "video memory as the system counts it, {}: the card's own: budget {} MB, in use {} MB, {} MB could still be \
                 reserved, {} MB reserved; the PC's shared with the card: budget {} MB, in use {} MB, {} MB could still be \
                 reserved, {} MB reserved",
                when,
                own[0] >> 20,
                own[1] >> 20,
                own[2] >> 20,
                own[3] >> 20,
                shared[0] >> 20,
                shared[1] >> 20,
                shared[2] >> 20,
                shared[3] >> 20
            );
        } else {
            tracing::debug!(
                "video memory as the system counts it, {}: the card's own: budget {} MB, in use {} MB, {} MB could still be \
                 reserved, {} MB reserved; the PC's shared with the card: budget {} MB, in use {} MB, {} MB could still be \
                 reserved, {} MB reserved",
                when,
                own[0] >> 20,
                own[1] >> 20,
                own[2] >> 20,
                own[3] >> 20,
                shared[0] >> 20,
                shared[1] >> 20,
                shared[2] >> 20,
                shared[3] >> 20
            );
        }
    }

    #[track_caller]
    pub(crate) fn shared_scratch(&self, pool: Pool, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        if let Some(buffer) = crate::heaps::buffer(
            &self.device,
            crate::heaps::Kind::Shared,
            pool,
            size,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ) {
            let mut data = std::ptr::null_mut();
            // SAFETY: a live buffer in memory the CPU maps, mapped whole.
            if unsafe { buffer.Map(0, None, Some(&mut data)) }.is_ok() {
                return Some((buffer, data.cast()));
            }
        }
        self.shared_buffer(pool, size)
    }

    /// A buffer in system memory the CPU maps and shaders read and write,
    /// counted in `pool` (`crate::hostmem`); committed, so zeroed.
    #[track_caller]
    pub(crate) fn shared_buffer(&self, pool: Pool, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        crate::made::at("shared buffer", size);
        MADE[2].fetch_add(1, Ordering::Relaxed);
        MADE[3].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of a CPU-visible buffer.
        let made = unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                )
                .and_then(|()| {
                    let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                    b.Map(0, None, Some(&mut data))
                })
        };
        match made {
            Ok(()) => Some((
                buffer.inspect(|b| {
                    crate::hostmem::committed(pool, &heap, b);
                    crate::residency::set_resource(&self.device, b, crate::residency::Priority::Low);
                    note_buffer("shared", b, size);
                })?,
                data.cast(),
            )),
            Err(e) => {
                tracing::warn!(error = %e, size, "host buffers: no shared buffer");
                None
            }
        }
    }

    pub(crate) fn card_mapped_buffer(&self, pool: Pool, size: u64) -> Option<(ID3D12Resource, *mut u8)> {
        self.card_mapped_buffer_as(pool, size, false)
    }

    pub(crate) fn card_mapped_buffer_as(
        &self,
        pool: Pool,
        size: u64,
        uav: bool,
    ) -> Option<(ID3D12Resource, *mut u8)> {
        #[derive(Clone, Copy)]
        enum Kind {
            GpuUpload,
            Cvv,
        }
        static KIND: OnceLock<Option<Kind>> = OnceLock::new();
        let kind = (*KIND.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            // SAFETY: a plain query into a struct of its size.
            let asked = unsafe {
                self.device.CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut options).cast(),
                    size_of_val(&options) as u32,
                )
            };
            if asked.is_ok() && options.GPUUploadHeapSupported.as_bool() {
                tracing::info!(supported = true, way = "GPU_UPLOAD", "card memory the CPU maps");
                crate::nvapi::note_status("D3D12 GPU_UPLOAD already active (CVV not needed)");
                Some(Kind::GpuUpload)
            } else if self.is_discrete_nvidia()
                && let Some(total) = crate::nvapi::cpu_visible_vidmem(&self.device)
            {
                if crate::nvapi::has_expanded_bar(total) {
                    let mib = total >> 20;
                    tracing::info!(
                        supported = true,
                        way = "NVAPI CVV",
                        cvv_mib = mib,
                        "card memory the CPU maps"
                    );
                    crate::nvapi::note_status(format!("active: NVAPI CVV ({mib} MiB BAR1)"));
                    Some(Kind::Cvv)
                } else {
                    let mib = total >> 20;
                    tracing::info!(
                        supported = false,
                        cvv_mib = mib,
                        "card memory the CPU maps (NVAPI CVV is not larger than 256 MiB)"
                    );
                    crate::nvapi::note_status(format!("inactive: BAR1 only {mib} MiB (needs > 256 MiB)"));
                    None
                }
            } else {
                tracing::info!(supported = false, "card memory the CPU maps");
                crate::nvapi::note_status("off or unavailable");
                None
            }
        }))?;
        let reported_heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: if uav { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS } else { D3D12_RESOURCE_FLAG_NONE },
            ..Default::default()
        };
        let mut placed_heap: Option<ID3D12Heap> = None;
        let mut buffer: Option<ID3D12Resource> = None;
        let mut data = std::ptr::null_mut();
        // SAFETY: plain creation and mapping of a CPU-visible buffer.
        let made = unsafe {
            let created = match kind {
                Kind::GpuUpload => self.device.CreateCommittedResource(
                    &reported_heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut buffer,
                ),
                Kind::Cvv => {
                    let heap = crate::nvapi::create_cpu_visible_heap(&self.device, size);
                    match heap {
                        Ok(heap) => {
                            let r = self.device.CreatePlacedResource(
                                &heap,
                                0,
                                &desc,
                                D3D12_RESOURCE_STATE_COMMON,
                                None,
                                &mut buffer,
                            );
                            placed_heap = Some(heap);
                            r
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            created.and_then(|()| {
                let b = buffer.as_ref().ok_or_else(windows::core::Error::empty)?;
                if let Some(heap) = &placed_heap {
                    const CVV_HEAP_KEY: windows::core::GUID =
                        windows::core::GUID::from_u128(0x4f78_1c83_9b0a_4d62_a3f1_28e9_6c0d_5a11);
                    b.SetPrivateDataInterface(&CVV_HEAP_KEY, heap)?;
                }
                b.Map(0, None, Some(&mut data))
            })
        };
        match made {
            Ok(()) => Some((
                buffer.inspect(|b| {
                    crate::hostmem::committed(pool, &reported_heap, b);
                    note_buffer("mapped in the card's memory", b, size);
                })?,
                data.cast(),
            )),
            Err(e) => {
                tracing::warn!(error = %e, size, "host buffers: no buffer in the card's memory that the CPU maps");
                None
            }
        }
    }

    #[track_caller]
    pub(crate) fn uav_buffer(&self, pool: Pool, size: u64) -> Option<ID3D12Resource> {
        crate::made::at("card buffer", size);
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a device-local buffer.
        let made = unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut buffer,
            )
        };
        match made {
            Ok(()) => buffer.inspect(|b| {
                crate::hostmem::committed(pool, &heap, b);
                note_buffer("unordered access", b, size);
            }),
            Err(e) => {
                tracing::warn!(error = %e, size, "host buffers: no unordered-access buffer");
                None
            }
        }
    }

    pub(crate) fn owned_title_buffer(
        &self,
        size: u64,
        placement: Option<(&ID3D12Heap, u64)>,
    ) -> Option<ID3D12Resource> {
        let device = self.device.cast::<ID3D12Device10>().ok()?;
        let desc = D3D12_RESOURCE_DESC1 {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: a plain buffer, with a live heap for a placed allocation.
        let made = unsafe {
            if let Some((heap, offset)) = placement {
                device.CreatePlacedResource2(heap, offset, &desc, D3D12_BARRIER_LAYOUT_UNDEFINED, None, None, &mut buffer)
            } else {
                crate::made::at("card buffer", size);
                MADE[4].fetch_add(1, Ordering::Relaxed);
                MADE[5].fetch_add(size, Ordering::Relaxed);
                let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
                device.CreateCommittedResource3(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_BARRIER_LAYOUT_UNDEFINED,
                    None,
                    None,
                    None,
                    &mut buffer,
                ).map(|()| {
                    if let Some(buffer) = &buffer {
                        crate::hostmem::committed(Pool::Copies, &heap, buffer);
                        note_buffer("unordered access", buffer, size);
                    }
                })
            }
        };
        match made {
            Ok(()) => buffer,
            Err(error) => {
                tracing::warn!(%error, size, placed = placement.is_some(), "host buffers: no GPU-owned title buffer");
                None
            }
        }
    }

    /// Whether this device supports CPU-mapped card memory (`D3D12_HEAP_TYPE_GPU_UPLOAD`).
    pub(crate) fn card_mapped_supported(&self) -> bool {
        static SUPPORTED: OnceLock<bool> = OnceLock::new();
        *SUPPORTED.get_or_init(|| {
            let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
            // SAFETY: plain feature query into struct of its size.
            let asked = unsafe {
                self.device.CheckFeatureSupport(
                    D3D12_FEATURE_D3D12_OPTIONS16,
                    (&raw mut options).cast(),
                    size_of_val(&options) as u32,
                )
            };
            asked.is_ok() && options.GPUUploadHeapSupported.as_bool()
        })
    }

    /// Creates a UAV buffer over its own `D3D12_HEAP_TYPE_GPU_UPLOAD` heap and
    /// maps it write-only (`D3D12_RANGE::default()`). Returns `None` when
    /// `GPU_UPLOAD` is unsupported or allocation/mapping fails.
    pub(crate) fn uav_buffer_in_mapped_heap(
        &self,
        pool: Pool,
        size: u64,
        lead: u64,
    ) -> Option<(ID3D12Resource, ID3D12Heap, *mut u8)> {
        if !crate::heapfeed::mapped_heap_allowed(self.card_mapped_supported()) {
            return None;
        }
        crate::made::at("card buffer", size);
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: lead + size.max(1),
            Properties: D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_GPU_UPLOAD,
                ..Default::default()
            },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { self.device.CreateHeap(&desc, &mut heap) };
        let Some(heap) = made.ok().and(heap) else {
            tracing::warn!(size, "host buffers: no heap in card memory the CPU maps for an unordered-access buffer");
            return None;
        };
        let buffer = self.uav_buffer_from(&heap, lead, size)?;
        let read = D3D12_RANGE::default();
        let mut data: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: live buffer in CPU-visible heap; empty read range = write-only PCIe mapping.
        if unsafe { buffer.Map(0, Some(&raw const read), Some(&mut data)) }.is_err() || data.is_null() {
            tracing::warn!(size, "host buffers: a buffer in card memory the CPU maps could not be mapped");
            return None;
        }
        crate::hostmem::heap(pool, &heap);
        crate::residency::set_heap(&self.device, &heap, crate::residency::Priority::Elevated);
        note_buffer("unordered access, over a heap of its own the CPU maps", &buffer, size);
        Some((buffer, heap, data.cast()))
    }

    /// An unordered-access buffer of `size` bytes over a zeroed heap of its
    /// own, `lead` bytes (on 64 KiB) into it.
    pub(crate) fn uav_buffer_in_heap(&self, pool: Pool, size: u64, lead: u64) -> Option<(ID3D12Resource, ID3D12Heap)> {
        crate::made::at("card buffer", size);
        MADE[4].fetch_add(1, Ordering::Relaxed);
        MADE[5].fetch_add(size, Ordering::Relaxed);
        let desc = D3D12_HEAP_DESC {
            SizeInBytes: lead + size.max(1),
            Properties: D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_DEFAULT,
                ..Default::default()
            },
            Alignment: 0,
            Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
        };
        let mut heap: Option<ID3D12Heap> = None;
        // SAFETY: plain creation.
        let made = unsafe { self.device.CreateHeap(&desc, &mut heap) };
        let heap = match made.ok().and(heap) {
            Some(heap) => heap,
            None => {
                tracing::warn!(size, "host buffers: no heap in the card's memory for an unordered-access buffer");
                return None;
            }
        };
        crate::hostmem::heap(pool, &heap);
        crate::residency::set_heap(&self.device, &heap, crate::residency::Priority::Elevated);
        let buffer = self.uav_buffer_from(&heap, lead, size)?;
        note_buffer("unordered access, over a heap of its own", &buffer, size);
        Some((buffer, heap))
    }

    pub(crate) fn uav_buffer_from(&self, heap: &ID3D12Heap, from: u64, size: u64) -> Option<ID3D12Resource> {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        let mut buffer: Option<ID3D12Resource> = None;
        // SAFETY: plain creation in a live heap.
        let made =
            unsafe { self.device.CreatePlacedResource(heap, from, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut buffer) };
        match made {
            Ok(()) => buffer,
            Err(e) => {
                tracing::warn!(error = %e, from, size, "host buffers: no unordered-access buffer placed in its heap");
                None
            }
        }
    }

    /// Default OFF (`LARP_SUBMIT_MERGE=1` to enable): merge consecutive direct-queue
    /// command-list groups strictly within a single `Host::submit` pass.
    pub(crate) fn submit_merge_enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var("LARP_SUBMIT_MERGE")
                .ok()
                .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes"))
        })
    }
}

/// Disables D3D12 driver background shader recompilation unless `LARP_D3D_BG_WORK=1`.
pub(crate) fn disable_d3d_background_work(device: &ID3D12Device) {
    if std::env::var("LARP_D3D_BG_WORK").is_ok_and(|v| v.trim() == "1") {
        return;
    }
    let Ok(d6) = device.cast::<ID3D12Device6>() else {
        return;
    };
    // SAFETY: `d6` is a valid live ID3D12Device6; disabling background shader recompilation.
    let res = unsafe {
        d6.SetBackgroundProcessingMode(
            D3D12_BACKGROUND_PROCESSING_MODE_DISABLE_BACKGROUND_WORK,
            D3D12_MEASUREMENTS_ACTION_KEEP_ALL,
            None,
            None,
        )
    };
    match res {
        Ok(()) => {
            tracing::info!("host device: D3D12 background processing disabled (LARP_D3D_BG_WORK=1 to allow)");
        }
        Err(e) => {
            if e.code() == windows::Win32::Graphics::Dxgi::DXGI_ERROR_SDK_COMPONENT_MISSING {
                tracing::info!(
                    "host device: Windows left the driver's own recompiling of programs on; it can be turned off \
                     only with Windows Developer Mode on (Settings, System, For developers)"
                );
            } else {
                tracing::info!(error = %e, "host device: the driver's own recompiling of programs stays on");
            }
        }
    }
}

/// A window of the given client size, owned by its own message thread.
pub(super) fn window(width: u32, height: u32) -> windows::core::Result<HWND> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("larp-window".into())
        .spawn(move || {
            let made = make_window(width, height);
            let ok = made.is_ok();
            let _ = sender.send(made.map(|h| h.0 as usize));
            if ok {
                pump();
            }
        })
        .map_err(|_| windows::core::Error::empty())?;
    let hwnd = receiver
        .recv()
        .map_err(|_| windows::core::Error::empty())??;
    Ok(HWND(hwnd as *mut _))
}

/// Callback installed by the runtime (`larp-hle`) to observe and optionally
/// consume Win32 messages delivered to the host presenter window.
pub type WindowMessageHandler = fn(*mut std::ffi::c_void, u32, usize, isize) -> bool;

static ON_PRESENTER_MESSAGE: std::sync::atomic::AtomicPtr<()> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[inline]
fn decode_presenter_message_handler(raw: *mut ()) -> Option<WindowMessageHandler> {
    if raw.is_null() {
        None
    } else {
        // SAFETY: `ON_PRESENTER_MESSAGE` only stores null or a valid
        // `WindowMessageHandler` function pointer cast to `*mut ()`.
        Some(unsafe { std::mem::transmute::<*mut (), WindowMessageHandler>(raw) })
    }
}

/// Atomically installs (or clears) the presenter window message handler,
/// returning any previously installed handler.
pub fn on_presenter_message(
    handler: Option<WindowMessageHandler>,
) -> Option<WindowMessageHandler> {
    let next = handler.map_or(std::ptr::null_mut(), |f| f as *mut ());
    decode_presenter_message_handler(ON_PRESENTER_MESSAGE.swap(next, Ordering::AcqRel))
}

/// Dispatches a presenter window message to the registered [`WindowMessageHandler`],
/// returning `true` when the handler consumed the message.
pub fn dispatch_presenter_message(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> bool {
    decode_presenter_message_handler(ON_PRESENTER_MESSAGE.load(Ordering::Acquire))
        .is_some_and(|handler| handler(hwnd, message, wparam, lparam))
}

pub(super) fn handle_presenter_window_proc(
    hwnd: *mut std::ffi::c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> bool {
    if message == WM_SYSCOMMAND && (wparam & 0xFFF0) == SC_KEYMENU as usize {
        return true;
    }
    {
        use windows::Win32::UI::WindowsAndMessaging::{WM_DISPLAYCHANGE, WM_DPICHANGED, WM_WINDOWPOSCHANGED};
        let shown = SHOWN_IN.load(Ordering::Acquire);
        if shown != 0 && hwnd as usize == shown {
            if matches!(message, WM_DISPLAYCHANGE | WM_DPICHANGED) {
                crate::outputrate::display_changed();
            } else if message == WM_WINDOWPOSCHANGED {
                use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
                static LAST_MONITOR: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                // SAFETY: live window handle on its own message thread.
                let monitor = unsafe { MonitorFromWindow(HWND(hwnd), MONITOR_DEFAULTTONEAREST).0 as usize };
                let previous = LAST_MONITOR.swap(monitor, Ordering::Relaxed);
                if previous != 0 && previous != monitor {
                    crate::outputrate::display_changed();
                }
            }
        }
    }
    if alt_enter(hwnd, message, wparam, lparam) {
        return true;
    }
    if message == WM_KEYDOWN && wparam == 0x7B && (lparam & (1 << 30)) == 0 {
        crate::capture::request_screenshot();
    }
    dispatch_presenter_message(hwnd, message, wparam, lparam)
}

pub(super) extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if handle_presenter_window_proc(hwnd.0, message, wparam.0, lparam.0) {
        return LRESULT(0);
    }
    // SAFETY: the default handling for our window.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

pub(super) const WM_APP_BORDERLESS: u32 = 0x8000 + 0x4C;
const WM_APP_WINDOWED: u32 = 0x8000 + 0x4D;

pub fn set_borderless(on: bool) -> bool {
    let hwnd = SHOWN_IN.load(Ordering::Acquire);
    if hwnd == 0 {
        return false;
    }
    let message = if on { WM_APP_BORDERLESS } else { WM_APP_WINDOWED };
    // SAFETY: a plain post to the window the swap chain was made for.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
            Some(HWND(hwnd as *mut std::ffi::c_void)),
            message,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(0),
        )
        .is_ok()
    }
}

pub fn alt_enter(hwnd: *mut std::ffi::c_void, message: u32, wparam: usize, lparam: isize) -> bool {
    if message == WM_APP_BORDERLESS {
        if WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            switch_borderless(HWND(hwnd));
        }
        return true;
    }
    if message == WM_APP_WINDOWED {
        if WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            switch_borderless(HWND(hwnd));
        }
        return true;
    }
    const ALT: isize = 1 << 29;
    const REPEAT: isize = 1 << 30;
    const VK_RETURN: usize = 0x0D;
    let enter = match message {
        WM_SYSKEYDOWN => wparam == VK_RETURN,
        WM_SYSCHAR => wparam == usize::from(b'\r'),
        _ => false,
    };
    if !enter || lparam & ALT == 0 || hwnd as usize != SHOWN_IN.load(Ordering::Acquire) {
        return false;
    }
    if message == WM_SYSKEYDOWN && lparam & REPEAT == 0 {
        switch_borderless(HWND(hwnd));
    }
    true
}

struct Windowed {
    hwnd: usize,
    style: isize,
    ex_style: isize,
    placement: WINDOWPLACEMENT,
}

// SAFETY: a window's handle as a number and plain values.
unsafe impl Send for Windowed {}

static WINDOWED: Mutex<Option<Windowed>> = Mutex::new(None);

fn switch_borderless(hwnd: HWND) {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let was = WINDOWED.lock().unwrap_or_else(|e| e.into_inner()).take();
    // SAFETY: our caller's window, on its own thread; plain calls on it.
    unsafe {
        if let Some(was) = was.filter(|w| w.hwnd == hwnd.0 as usize) {
            SetWindowLongPtrW(hwnd, GWL_STYLE, was.style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, was.ex_style);
            let _ = SetWindowPlacement(hwnd, &was.placement);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
            );
            tracing::debug!("Alt+Enter: the window is back as it was");
            return;
        }
        let mut placement = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if GetWindowPlacement(hwnd, &mut placement).is_err()
            || !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut monitor).as_bool()
        {
            tracing::warn!("Alt+Enter: the window's place or its monitor is not known; the window stays as it is");
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let frame = WS_OVERLAPPEDWINDOW.0 as isize;
        let edges = (WS_EX_DLGMODALFRAME | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE).0 as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !frame);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style & !edges);
        let m = monitor.rcMonitor;
        let composed_opt_in = larp_core::switch::on("LARP_BORDERLESS_COMPOSED");
        let borderless_h = borderless_height(m.bottom - m.top, composed_opt_in);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOP),
            m.left,
            m.top,
            m.right - m.left,
            borderless_h,
            SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
        );
        *WINDOWED.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(Windowed { hwnd: hwnd.0 as usize, style, ex_style, placement });
        tracing::debug!(
            left = m.left,
            top = m.top,
            width = m.right - m.left,
            height = borderless_h,
            "Alt+Enter: the window covers its monitor, without a frame"
        );
    }
}

fn make_window(width: u32, height: u32) -> windows::core::Result<HWND> {
    const CLASS: PCWSTR = w!("larp");
    // SAFETY: registers our class once and creates a window of it.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassExW(&class);
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width as i32,
            bottom: height as i32,
        };
        AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false)?;
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("larp"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: the standard message loop of this thread's window.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

/// Whether `(vendor_id, device_id, description)` identifies a Turing or Ampere NVIDIA GPU
/// lacking Ada/Blackwell FP8 Tensor Cores.
pub(crate) fn is_pre_ada_nvidia_adapter(vendor_id: u32, device_id: u32, description: &str) -> bool {
    if vendor_id != 0x10de {
        return false;
    }
    if device_id != 0 {
        return matches!(
            device_id,
            0x1e00..=0x1fff
                | 0x2000..=0x20ff
                | 0x2180..=0x21ff
                | 0x2200..=0x22ff
                | 0x2400..=0x25ff
        );
    }
    let upper = description.to_ascii_uppercase();
    if upper.contains("BLACKWELL")
        || upper.contains("RTX 40")
        || upper.contains("RTX 50")
        || upper.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == "ADA")
    {
        return false;
    }
    upper.contains("RTX 20")
        || upper.contains("RTX 30")
        || upper.contains("TITAN RTX")
        || upper.contains("QUADRO RTX")
        || upper
            .match_indices("RTX A")
            .any(|(i, m)| upper.as_bytes().get(i + m.len()).is_some_and(u8::is_ascii_digit))
}

/// Whether `(vendor_id, device_id)` identifies an AMD RDNA 2 GPU by PCI id.
pub(crate) fn is_amd_rdna2_adapter(vendor_id: u32, device_id: u32) -> bool {
    vendor_id == 0x1002 && matches!(device_id, 0x73a0..=0x73ef | 0x73ff | 0x7420..=0x743f)
}

/// Whether `(vendor_id, device_id)` identifies an AMD RDNA 3 GPU by PCI id.
pub(crate) fn is_amd_rdna3_adapter(vendor_id: u32, device_id: u32) -> bool {
    vendor_id == 0x1002 && matches!(device_id, 0x7440..=0x74ff | 0x73f0)
}

/// Whether `(vendor_id, device_id, description)` identifies an AMD RDNA 4 GPU.
pub(crate) fn is_amd_rdna4_adapter(vendor_id: u32, device_id: u32, description: &str) -> bool {
    if vendor_id != 0x1002 {
        return false;
    }
    if device_id & 0xff00 == 0x7500 {
        return true;
    }
    is_rdna4_name(description)
}

/// Matches "AMD Radeon RX 9070 XT", "RX 9060 XT", "Radeon RX9070", "Radeon AI PRO R9700".
fn is_rdna4_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    let has_num = |marker: &str, len: usize, prefix: &str| {
        up.match_indices(marker).any(|(at, m)| {
            let digits: String = up[at + m.len()..]
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.len() == len && digits.starts_with(prefix)
        })
    };
    has_num("RX", 4, "90") || has_num("AI PRO R", 4, "9")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MipsStep {
    Upload(usize),
    Copy { from: usize, into: usize },
}

#[derive(Clone, Copy)]
struct MipsWaveSlot {
    wave: u32,
    state: D3D12_RESOURCE_STATES,
}

impl MipsWaveSlot {
    fn new(state: D3D12_RESOURCE_STATES) -> Self {
        Self { wave: 0, state }
    }

    #[inline]
    fn conflicts(&self, wave_gen: u32, needed: D3D12_RESOURCE_STATES) -> bool {
        self.wave == wave_gen && self.state != needed
    }

    #[inline]
    fn mark(&mut self, wave_gen: u32, state: D3D12_RESOURCE_STATES) {
        self.wave = wave_gen;
        self.state = state;
    }
}

pub(super) fn emit_mips_waves(
    states: &mut [D3D12_RESOURCE_STATES],
    steps: &[MipsStep],
    mut on_wave: impl FnMut(&[(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)], &[usize]),
) {
    let mut slots: Vec<MipsWaveSlot> = states.iter().copied().map(MipsWaveSlot::new).collect();
    let mut barriers: Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)> = Vec::new();
    let mut wave_steps: Vec<usize> = Vec::new();
    let mut wave_gen: u32 = 1;

    let move_to = |states: &mut [D3D12_RESOURCE_STATES],
                   barriers: &mut Vec<(usize, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES)>,
                   i: usize,
                   to: D3D12_RESOURCE_STATES| {
        if states[i] != to {
            barriers.push((i, states[i], to));
            states[i] = to;
        }
    };

    for (step_idx, &step) in steps.iter().enumerate() {
        match step {
            MipsStep::Upload(i) => {
                if slots[i].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST) {
                    on_wave(&barriers, &wave_steps);
                    barriers.clear();
                    wave_steps.clear();
                    wave_gen += 1;
                }
                move_to(states, &mut barriers, i, D3D12_RESOURCE_STATE_COPY_DEST);
                slots[i].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST);
                wave_steps.push(step_idx);
            }
            MipsStep::Copy { from, into } => {
                if from == into {
                    continue;
                }
                if slots[from].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_SOURCE)
                    || slots[into].conflicts(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST)
                {
                    on_wave(&barriers, &wave_steps);
                    barriers.clear();
                    wave_steps.clear();
                    wave_gen += 1;
                }
                move_to(states, &mut barriers, from, D3D12_RESOURCE_STATE_COPY_SOURCE);
                move_to(states, &mut barriers, into, D3D12_RESOURCE_STATE_COPY_DEST);
                slots[from].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_SOURCE);
                slots[into].mark(wave_gen, D3D12_RESOURCE_STATE_COPY_DEST);
                wave_steps.push(step_idx);
            }
        }
    }
    if !barriers.is_empty() || !wave_steps.is_empty() {
        on_wave(&barriers, &wave_steps);
    }
}

pub(super) fn dedup_buffers_by_key<T>(
    buffers: impl IntoIterator<Item = T>,
    mut key_of: impl FnMut(&T) -> usize,
    mut bytes_of: impl FnMut(&T) -> usize,
) -> (Vec<T>, usize) {
    let mut seen = FastSet::default();
    let mut unique = Vec::new();
    let mut total_bytes = 0usize;
    for buffer in buffers {
        if seen.insert(key_of(&buffer)) {
            total_bytes = total_bytes.saturating_add(bytes_of(&buffer));
            unique.push(buffer);
        }
    }
    (unique, total_bytes)
}

pub(super) fn retire_unique_upload_buffers(buffers: impl IntoIterator<Item = ID3D12Resource>) {
    let (unique, bytes) = dedup_buffers_by_key(
        buffers,
        |b| b.as_raw() as usize,
        |b| {
            // SAFETY: live D3D12 buffer resource.
            usize::try_from(unsafe { b.GetDesc() }.Width).unwrap_or(usize::MAX)
        },
    );
    if !unique.is_empty() {
        retire_release(bytes, unique);
    }
}

const COMPUTE_RESOURCE_STATES: u32 = 0x1 | 0x8 | 0x40 | 0x200 | 0x400 | 0x800 | 0x40_0000;

pub(super) fn prelude_read_state(on_compute: bool) -> D3D12_RESOURCE_STATES {
    if on_compute {
        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER
            | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
            | D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT
            | D3D12_RESOURCE_STATE_COPY_SOURCE
    } else {
        D3D12_RESOURCE_STATE_GENERIC_READ
    }
}

const CARD_CONST_SPARE_MOST: u64 = 32 << 20;
const CARD_CONST_SLAB_SIZE: u64 = 1 << 20;

static CARD_CONST_SPARE: Mutex<Vec<ID3D12Resource>> = Mutex::new(Vec::new());

pub(super) fn take_card_const_slab(host: &Host, size: u64) -> Option<ID3D12Resource> {
    if size == CARD_CONST_SLAB_SIZE {
        if let Some(slab) = CARD_CONST_SPARE.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Some(slab);
        }
    }
    host.uav_buffer(Pool::Bind, size)
}

pub(super) fn give_card_const_slab(slab: ID3D12Resource) {
    let max_slabs = (CARD_CONST_SPARE_MOST / CARD_CONST_SLAB_SIZE) as usize;
    let excess = {
        let mut pool = CARD_CONST_SPARE.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < max_slabs {
            pool.push(slab);
            None
        } else {
            Some(slab)
        }
    };
    drop(excess);
}

pub(super) fn card_constants_state(on_compute: bool) -> D3D12_RESOURCE_STATES {
    if on_compute {
        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
    } else {
        D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER
            | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE
            | D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE
    }
}

pub(super) fn mask_compute_states(on_compute: bool, from: u32, to: u32) -> Option<(u32, u32)> {
    let (from, to) = if on_compute {
        (from & COMPUTE_RESOURCE_STATES, to & COMPUTE_RESOURCE_STATES)
    } else {
        (from, to)
    };
    (from != to).then_some((from, to))
}

pub(super) fn merge_ask_spans(ranges: &mut Vec<(usize, usize)>) {
    if ranges.len() <= 1 {
        return;
    }
    ranges.sort_unstable();
    let mut write = 0usize;
    for i in 1..ranges.len() {
        let (a, b) = ranges[i];
        if a <= ranges[write].1 {
            ranges[write].1 = ranges[write].1.max(b);
        } else {
            write += 1;
            ranges[write] = (a, b);
        }
    }
    ranges.truncate(write + 1);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VendorKind {
    Amd,
    Nvidia,
    Intel,
    Other(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuArch {
    Rdna2,
    Rdna3,
    Rdna4,
    Turing,
    Ampere,
    Ada,
    Blackwell,
    Arc,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPolicy {
    pub vendor: VendorKind,
    pub arch: GpuArch,
    pub driver_version: u64,
    pub on_wine: bool,
    pub amd_view_heap_cap: Option<u32>,
    pub blackwell_616_620_fast_shadow: bool,
}

impl HostPolicy {
    pub fn resolve(
        vendor_id: u32,
        device_id: u32,
        description: &str,
        driver_version: u64,
        on_wine: bool,
    ) -> Self {
        let vendor = match vendor_id {
            0x1002 => VendorKind::Amd,
            0x10de => VendorKind::Nvidia,
            0x8086 => VendorKind::Intel,
            other => VendorKind::Other(other),
        };
        let upper = description.to_ascii_uppercase();
        let arch = match vendor {
            VendorKind::Amd => {
                if is_amd_rdna4_adapter(vendor_id, device_id, description) {
                    GpuArch::Rdna4
                } else if is_amd_rdna3_adapter(vendor_id, device_id) {
                    GpuArch::Rdna3
                } else if is_amd_rdna2_adapter(vendor_id, device_id) {
                    GpuArch::Rdna2
                } else {
                    GpuArch::Other
                }
            }
            VendorKind::Nvidia => {
                if matches!(device_id, 0x2b00..=0x2fff) || upper.contains("RTX 50") || upper.contains("BLACKWELL") {
                    GpuArch::Blackwell
                } else if matches!(device_id, 0x2600..=0x28ff) || upper.contains("RTX 40") {
                    GpuArch::Ada
                } else if matches!(device_id, 0x2200..=0x25ff) || upper.contains("RTX 30") {
                    GpuArch::Ampere
                } else if matches!(device_id, 0x1e00..=0x21ff) || upper.contains("RTX 20") {
                    GpuArch::Turing
                } else {
                    GpuArch::Other
                }
            }
            VendorKind::Intel => {
                if matches!(device_id, 0x5690..=0x56cf | 0xe200..=0xe2ff) || upper.contains("ARC") {
                    GpuArch::Arc
                } else {
                    GpuArch::Other
                }
            }
            VendorKind::Other(_) => GpuArch::Other,
        };
        let amd_view_heap_cap = if vendor == VendorKind::Amd && !on_wine {
            Some(999_936)
        } else {
            None
        };
        let blackwell_616_620_fast_shadow = vendor == VendorKind::Nvidia
            && arch == GpuArch::Blackwell
            && !on_wine
            && (616..=620).contains(&driver_version);
        Self {
            vendor,
            arch,
            driver_version,
            on_wine,
            amd_view_heap_cap,
            blackwell_616_620_fast_shadow,
        }
    }

    pub fn log_once(&self) {
        tracing::info!(
            vendor = ?self.vendor,
            arch = ?self.arch,
            driver = format_args!("0x{:016x}", self.driver_version),
            on_wine = self.on_wine,
            amd_view_heap_cap = ?self.amd_view_heap_cap,
            blackwell_616_620_fast_shadow = self.blackwell_616_620_fast_shadow,
            "host policy resolved"
        );
    }
}

pub(crate) fn log_host_policy(
    desc: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1,
    driver: u64,
) {
    let end = desc
        .Description
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(desc.Description.len());
    let name = String::from_utf16_lossy(&desc.Description[..end]);
    HostPolicy::resolve(desc.VendorId, desc.DeviceId, &name, driver, on_wine()).log_once();
}

#[cfg(test)]
mod host_policy_tests {
    use super::*;

    #[test]
    fn host_policy_matrix_from_mocked_pci_ids() {
        let rdna2 = HostPolicy::resolve(0x1002, 0x73bf, "AMD Radeon RX 6800 XT", 1, false);
        assert_eq!((rdna2.vendor, rdna2.arch, rdna2.amd_view_heap_cap), (VendorKind::Amd, GpuArch::Rdna2, Some(999_936)));

        let rdna3 = HostPolicy::resolve(0x1002, 0x744c, "AMD Radeon RX 7900 XTX", 1, false);
        assert_eq!((rdna3.vendor, rdna3.arch), (VendorKind::Amd, GpuArch::Rdna3));

        let rdna4 = HostPolicy::resolve(0x1002, 0x7550, "AMD Radeon RX 9060 XT", 1, false);
        assert_eq!((rdna4.vendor, rdna4.arch), (VendorKind::Amd, GpuArch::Rdna4));

        let turing = HostPolicy::resolve(0x10de, 0x1e84, "NVIDIA GeForce RTX 2070 SUPER", 1, false);
        assert_eq!((turing.vendor, turing.arch), (VendorKind::Nvidia, GpuArch::Turing));

        let ampere = HostPolicy::resolve(0x10de, 0x2504, "NVIDIA GeForce RTX 3060", 1, false);
        assert_eq!((ampere.vendor, ampere.arch, ampere.blackwell_616_620_fast_shadow), (VendorKind::Nvidia, GpuArch::Ampere, false));

        let ada = HostPolicy::resolve(0x10de, 0x2684, "NVIDIA GeForce RTX 4090", 1, false);
        assert_eq!((ada.vendor, ada.arch), (VendorKind::Nvidia, GpuArch::Ada));

        let blackwell = HostPolicy::resolve(0x10de, 0x2c02, "NVIDIA GeForce RTX 5070", 616, false);
        assert_eq!((blackwell.vendor, blackwell.arch, blackwell.blackwell_616_620_fast_shadow), (VendorKind::Nvidia, GpuArch::Blackwell, true));

        let arc = HostPolicy::resolve(0x8086, 0x56a0, "Intel(R) Arc(TM) A770 Graphics", 1, false);
        assert_eq!((arc.vendor, arc.arch, arc.blackwell_616_620_fast_shadow), (VendorKind::Intel, GpuArch::Arc, false));

        let wine = HostPolicy::resolve(0x1002, 0x7550, "AMD Radeon RX 9060 XT", 1, true);
        assert_eq!((wine.on_wine, wine.amd_view_heap_cap), (true, None));
    }
}
