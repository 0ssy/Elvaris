//! Packet buffer management.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

pub const MAX_PACKET_SIZE: usize = 1518;
pub const PACKET_HEADROOM: usize = 16;
pub const MAX_RX_QUEUE: usize = 256;
pub const MAX_TX_QUEUE: usize = 256;
pub const MAX_PACKET_BUFFERS: usize = 256;
pub const MAX_PACKET_BUFFER_BYTES: usize = 512 * 1024;

static BUFFER_COUNT: AtomicUsize = AtomicUsize::new(0);
static BUFFER_BYTES: AtomicUsize = AtomicUsize::new(0);

pub fn allocation_stats() -> (usize, usize) {
    (
        BUFFER_COUNT.load(Ordering::Relaxed),
        BUFFER_BYTES.load(Ordering::Relaxed),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketError {
    TooLarge,
    OutOfBounds,
    InvalidLength,
    UseAfterRelease,
    DoubleRelease,
    NoSpace,
    QueueFull,
}

#[derive(Debug)]
pub struct PacketBuffer {
    data: Vec<u8>,
    len: usize,
    headroom: usize,
    tailroom: usize,
    owned: bool,
}

impl PacketBuffer {
    pub fn new() -> Result<Self, PacketError> {
        Self::with_capacity(MAX_PACKET_SIZE)
    }

    pub fn with_capacity(cap: usize) -> Result<Self, PacketError> {
        if cap > MAX_PACKET_SIZE {
            return Err(PacketError::TooLarge);
        }
        let allocation_size = cap
            .checked_add(PACKET_HEADROOM)
            .ok_or(PacketError::NoSpace)?;
        reserve_allocation(allocation_size)?;

        let mut data = Vec::new();
        if data.try_reserve_exact(allocation_size).is_err() {
            release_allocation(allocation_size);
            return Err(PacketError::NoSpace);
        }
        data.resize(allocation_size, 0);
        Ok(PacketBuffer {
            data,
            len: 0,
            headroom: PACKET_HEADROOM,
            tailroom: cap,
            owned: true,
        })
    }

    pub fn capacity(&self) -> usize {
        if self.data.len() >= self.headroom { self.data.len() - self.headroom } else { 0 }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<(), PacketError> {
        if !self.owned {
            return Err(PacketError::UseAfterRelease);
        }
        if bytes.len() > self.capacity() {
            return Err(PacketError::TooLarge);
        }
        if self.len + bytes.len() > self.capacity() {
            return Err(PacketError::TooLarge);
        }
        let start = self.headroom;
        self.data[start + self.len..start + self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }

    pub fn data(&self) -> &[u8] {
        if self.len == 0 {
            &[]
        } else {
            &self.data[self.headroom..self.headroom + self.len]
        }
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        let start = self.headroom;
        &mut self.data[start..start + self.len]
    }

    pub fn take(&mut self) -> Option<PacketBuffer> {
        if !self.owned {
            return None;
        }
        reserve_allocation(self.data.len()).ok()?;
        let mut data = Vec::new();
        if data.try_reserve_exact(self.data.len()).is_err() {
            release_allocation(self.data.len());
            return None;
        }
        data.extend_from_slice(&self.data);
        self.owned = false;
        Some(PacketBuffer {
            data,
            len: self.len,
            headroom: self.headroom,
            tailroom: self.tailroom,
            owned: true,
        })
    }

    pub fn release(&mut self) -> Result<(), PacketError> {
        if !self.owned {
            return Err(PacketError::DoubleRelease);
        }
        self.len = 0;
        self.owned = false;
        Ok(())
    }
}

impl Drop for PacketBuffer {
    fn drop(&mut self) {
        release_allocation(self.data.len());
    }
}

fn reserve_allocation(bytes: usize) -> Result<(), PacketError> {
    loop {
        let count = BUFFER_COUNT.load(Ordering::Relaxed);
        if count >= MAX_PACKET_BUFFERS {
            return Err(PacketError::NoSpace);
        }
        if BUFFER_COUNT
            .compare_exchange_weak(count, count + 1, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            break;
        }
    }

    loop {
        let current_bytes = BUFFER_BYTES.load(Ordering::Relaxed);
        let Some(next_bytes) = current_bytes.checked_add(bytes) else {
            BUFFER_COUNT.fetch_sub(1, Ordering::Release);
            return Err(PacketError::NoSpace);
        };
        if next_bytes > MAX_PACKET_BUFFER_BYTES {
            BUFFER_COUNT.fetch_sub(1, Ordering::Release);
            return Err(PacketError::NoSpace);
        }
        if BUFFER_BYTES
            .compare_exchange_weak(
                current_bytes,
                next_bytes,
                Ordering::AcqRel,
                Ordering::Relaxed,
            )
            .is_ok()
        {
            return Ok(());
        }
    }
}

fn release_allocation(bytes: usize) {
    BUFFER_BYTES.fetch_sub(bytes, Ordering::Release);
    BUFFER_COUNT.fetch_sub(1, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_PACKET_BUFFERS, MAX_PACKET_SIZE, PacketBuffer, allocation_stats,
    };
    use std::sync::Mutex;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn allocation_stats_follow_buffer_ownership() {
        let _guard = TEST_LOCK.lock().unwrap();
        let baseline = allocation_stats();
        {
            let mut original = PacketBuffer::new().unwrap();
            let copy = original.take().expect("owned packet buffer");
            let active = allocation_stats();
            assert_eq!(active.0, baseline.0 + 2);
            assert_eq!(
                active.1,
                baseline.1 + 2 * (super::MAX_PACKET_SIZE + super::PACKET_HEADROOM)
            );
            drop(copy);
            assert_eq!(allocation_stats().0, baseline.0 + 1);
        }
        assert_eq!(allocation_stats(), baseline);
    }

    #[test]
    fn packet_buffer_limit_rejects_allocation_and_recovers_on_drop() {
        let _guard = TEST_LOCK.lock().unwrap();
        let baseline = allocation_stats();
        let mut buffers = alloc::vec::Vec::new();
        for _ in 0..MAX_PACKET_BUFFERS {
            buffers.push(PacketBuffer::with_capacity(0).unwrap());
        }
        assert_eq!(
            PacketBuffer::with_capacity(0).unwrap_err(),
            super::PacketError::NoSpace
        );
        drop(buffers);
        assert_eq!(allocation_stats(), baseline);
    }

    #[test]
    fn packet_buffer_rejects_capacity_above_limit() {
        assert_eq!(
            PacketBuffer::with_capacity(MAX_PACKET_SIZE + 1).unwrap_err(),
            super::PacketError::TooLarge
        );
    }
}

