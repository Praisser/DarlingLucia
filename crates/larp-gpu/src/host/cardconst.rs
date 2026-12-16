use std::sync::{LazyLock, Mutex};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::hostmem::Pool;

use super::{CardConstants, Host, name};

/// Initial slab size for `HostList::card_constants` (`256 KiB`), avoiding a
/// permanent 1 MiB per-list allocation for lists with a few constant copies.
pub(super) const CARD_CONST_FIRST: u64 = 256 << 10;
/// Overflow slab size for `HostList::card_constants` (`1 MiB`).
pub(super) const CARD_CONST_FULL: u64 = 1 << 20;
/// Global spare VRAM cap for pooled `card_constants` slabs (`32 MiB`).
pub(super) const CARD_CONST_SPARE_MOST: u64 = 32 << 20;

pub(super) struct CardConstPool<T> {
    first: Vec<T>,
    full: Vec<T>,
    bytes: u64,
}

impl<T> CardConstPool<T> {
    pub(super) fn new() -> Self {
        Self {
            first: Vec::with_capacity((CARD_CONST_SPARE_MOST / CARD_CONST_FIRST) as usize),
            full: Vec::with_capacity((CARD_CONST_SPARE_MOST / CARD_CONST_FULL) as usize),
            bytes: 0,
        }
    }

    pub(super) fn take(&mut self, size: u64) -> Option<T> {
        let slab = match size {
            CARD_CONST_FIRST => self.first.pop()?,
            CARD_CONST_FULL => self.full.pop()?,
            _ => return None,
        };
        self.bytes -= size;
        Some(slab)
    }

    pub(super) fn give(&mut self, slabs: &mut Vec<(T, u64)>) {
        let kept = slabs.extract_if(.., |&mut (_, size)| {
            if !matches!(size, CARD_CONST_FIRST | CARD_CONST_FULL)
                || size > CARD_CONST_SPARE_MOST - self.bytes
            {
                return false;
            }
            self.bytes += size;
            true
        });
        for (slab, size) in kept {
            if size == CARD_CONST_FIRST {
                self.first.push(slab);
            } else {
                self.full.push(slab);
            }
        }
    }
}

pub(super) static CARD_CONST_SPARE: LazyLock<Mutex<CardConstPool<ID3D12Resource>>> =
    LazyLock::new(|| Mutex::new(CardConstPool::new()));

pub(super) fn take_card_const_slab(host: &Host, size: u64) -> Option<ID3D12Resource> {
    if let Some(slab) = CARD_CONST_SPARE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(size)
    {
        return Some(slab);
    }
    let buffer = host.uav_buffer(Pool::Bind, size)?;
    name(&buffer, || "list constants on the card".into());
    Some(buffer)
}

pub(super) fn return_card_constants(constants: &Mutex<CardConstants>) {
    let mut slabs = {
        let mut active = constants.lock().unwrap_or_else(|e| e.into_inner());
        active.used = 0;
        active.readable = false;
        std::mem::take(&mut active.slabs)
    };
    if !slabs.is_empty() {
        CARD_CONST_SPARE.lock().unwrap_or_else(|e| e.into_inner()).give(&mut slabs);
    }
}
