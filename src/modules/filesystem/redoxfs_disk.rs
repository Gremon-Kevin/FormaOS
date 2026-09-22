//! RedoxFS `Disk` implementation backed by the AHCI SATA controller.

#![cfg(feature = "redoxfs")]

use crate::ahci;
use alloc::vec::Vec;
use alloc::vec;
use syscall::error::{Error, Result, EINVAL, EIO};

const SECTOR_SIZE: usize = 512;
const SECTORS_PER_BLOCK: u8 = 8;
const BLOCK_SIZE: usize = SECTOR_SIZE * SECTORS_PER_BLOCK as usize;

const CACHE_BLOCKS: usize = 4096; // 16 MiB at 4 KiB per block

use crate::sync::SpinLock;

static PART_OFFSET: SpinLock<u64> = SpinLock::new(0);

fn disk_read(lba: u64, buf: &mut [u8]) -> Result<(), ()> {
    crate::block::read(lba, (buf.len() / SECTOR_SIZE) as u32, buf)
}

pub fn gpt_probe() {
    let mut hdr = [0u8; SECTOR_SIZE];
    if disk_read(1, &mut hdr).is_err() { return; }
    if &hdr[0..8] != b"EFI PART" { return; }
    let num = u32::from_le_bytes([hdr[80], hdr[81], hdr[82], hdr[83]]) as usize;
    let ent_size = u32::from_le_bytes([hdr[84], hdr[85], hdr[86], hdr[87]]) as usize;
    let entries_lba = u64::from_le_bytes([
        hdr[72], hdr[73], hdr[74], hdr[75], hdr[76], hdr[77], hdr[78], hdr[79],
    ]);
    let count = num.min(128);
    let es = if ent_size >= 128 { ent_size } else { 128 };
    let mut raw = vec![0u8; count * es];
    let mut off = 0usize;
    while off < raw.len() {
        let lba = entries_lba + (off / SECTOR_SIZE) as u64;
        let start = (off / SECTOR_SIZE) * SECTOR_SIZE;
        let end = (off + SECTOR_SIZE).min(raw.len());
        let chunk = &mut raw[start..end.min(start + SECTOR_SIZE)];
        if disk_read(lba, chunk).is_err() { return; }
        off = end;
    }
    for i in 0..count {
        let base = i * es;
        let used = raw[base..base + 16].iter().any(|&b| b != 0);
        if used {
            let start_lba = u64::from_le_bytes([
                raw[base + 32], raw[base + 33], raw[base + 34], raw[base + 35],
                raw[base + 36], raw[base + 37], raw[base + 38], raw[base + 39],
            ]);
            *PART_OFFSET.lock() = start_lba;
            crate::idt::serial_line("[GPT] partition found, offset LBA set");
            return;
        }
    }
}

struct CachedBlock {
    number: u64,
    data: [u8; BLOCK_SIZE],
    age: u64,
}

pub struct FormaDisk {
    // A direct-mapped block cache avoids scanning the entire cache for every
    // filesystem read. ELF loading performs many small, repeated reads.
    cache: Vec<Option<CachedBlock>>,
    age: u64,
}

impl FormaDisk {
    pub fn new() -> Self {
        Self { cache: Vec::new(), age: 0 }
    }

    fn cache_slot(number: u64) -> usize {
        // Mix adjacent filesystem blocks before reducing to the cache size.
        number.wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize % CACHE_BLOCKS
    }

    fn check_buffer(buffer: &[u8]) -> Result<()> {
        if buffer.is_empty() || buffer.len() % BLOCK_SIZE != 0 {
            Err(Error::new(EINVAL))
        } else {
            Ok(())
        }
    }
}

impl redoxfs::Disk for FormaDisk {
    unsafe fn read_at(&mut self, block: u64, buffer: &mut [u8]) -> Result<usize> {
        Self::check_buffer(buffer)?;
        if self.cache.is_empty() {
            self.cache.resize_with(CACHE_BLOCKS, || None);
        }
        // Coalesce consecutive cache-miss blocks into a single AHCI DMA.
        // read_sectors takes a u8 sector count (max 255), so a run is capped
        // at 31 blocks = 248 sectors. Sequential window reads (128 KiB page
        // cache) drop from 32 DMA round-trips per window to 2.
        const MAX_RUN: usize = 31;
        let nblocks = buffer.len() / BLOCK_SIZE;
        let mut i = 0usize;
        while i < nblocks {
            let number = block + i as u64;
            self.age = self.age.wrapping_add(1);
            let slot = Self::cache_slot(number);
            if let Some(cached) = self.cache[slot].as_mut() {
                if cached.number == number {
                    buffer[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE].copy_from_slice(&cached.data);
                    cached.age = self.age;
                    i += 1;
                    continue;
                }
            }
            // Grow the run while the next blocks are also cache misses.
            let mut run = 1usize;
            while run < MAX_RUN && i + run < nblocks {
                let n2 = block + (i + run) as u64;
                let s2 = Self::cache_slot(n2);
                let hit = matches!(self.cache[s2].as_mut(), Some(c) if c.number == n2);
                if hit {
                    break;
                }
                run += 1;
            }
            let poff = *PART_OFFSET.lock();
            let first_sector = (block + i as u64)
                .checked_mul(SECTORS_PER_BLOCK as u64)
                .and_then(|v| v.checked_add(poff))
                .ok_or_else(|| Error::new(EIO))?;
            let sectors = (run * SECTORS_PER_BLOCK as usize) as u8;
            let chunk = &mut buffer[i * BLOCK_SIZE..(i + run) * BLOCK_SIZE];
            if crate::virtio_blk::present() {
                crate::virtio_blk::read_sectors(first_sector, sectors as u32, chunk).map_err(|_| Error::new(EIO))?;
            } else {
                ahci::read_sectors(first_sector, sectors, chunk).map_err(|_| Error::new(EIO))?;
            }
            for k in 0..run {
                let num = block + (i + k) as u64;
                let mut data = [0u8; BLOCK_SIZE];
                data.copy_from_slice(&buffer[(i + k) * BLOCK_SIZE..(i + k + 1) * BLOCK_SIZE]);
                self.age = self.age.wrapping_add(1);
                let sl = Self::cache_slot(num);
                self.cache[sl] = Some(CachedBlock { number: num, data, age: self.age });
            }
            i += run;
        }
        Ok(buffer.len())
    }

    unsafe fn write_at(&mut self, block: u64, buffer: &[u8]) -> Result<usize> {
        Self::check_buffer(buffer)?;
        let poff = *PART_OFFSET.lock();
        let mut current = block
            .checked_mul(SECTORS_PER_BLOCK as u64)
            .and_then(|v| v.checked_add(poff))
            .ok_or_else(|| Error::new(EIO))?;
        for chunk in buffer.chunks_exact(BLOCK_SIZE) {
            if crate::virtio_blk::present() {
                crate::virtio_blk::write_sectors(current, SECTORS_PER_BLOCK as u32, chunk).map_err(|_| Error::new(EIO))?;
            } else {
                ahci::write_sectors(current, SECTORS_PER_BLOCK, chunk).map_err(|_| Error::new(EIO))?;
            }
            let number = current / SECTORS_PER_BLOCK as u64;
            self.age = self.age.wrapping_add(1);
            let slot = Self::cache_slot(number);
            if let Some(cached) = self.cache.get_mut(slot).and_then(Option::as_mut) {
                if cached.number == number {
                    cached.data.copy_from_slice(chunk);
                    cached.age = self.age;
                }
            }
            current = current
                .checked_add(SECTORS_PER_BLOCK as u64)
                .ok_or_else(|| Error::new(EIO))?;
        }
        Ok(buffer.len())
    }

    fn size(&mut self) -> Result<u64> {
        ahci::partition_size().ok_or_else(|| Error::new(EIO))
    }
}
