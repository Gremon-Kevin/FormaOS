//! blkcache — 块设备缓存 + 回写 + 块级 CoW 快照日志。
//!
//! 与文件系统完全解耦:只认 4 KiB 块号(分区相对),任何 FS 驱动经
//! 此层访问块设备。上层:redoxfs 的 Disk trait 适配(FormaDisk);
//! 下层:ahci/virtio_blk 物理读写(驱动内部含分区偏移)。
//!
//! 锁纪律:所有操作全程持有 CACHE 锁,物理 I/O 在锁内进行
//! (锁序 CACHE → 设备,全内核一致,无死锁);单写者语义下无争用。
#![allow(dead_code)]

use crate::sync::SpinLock;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const BLOCK: usize = 4096;
/// 写穿时单条设备命令覆盖的块数（128 KiB）。一次大写入不再拆成
/// 每 4 KiB 一条同步命令。
const WRITE_BATCH_BLOCKS: usize = 32;
/// 回写合并上限(块):与 WRITE_BATCH_BLOCKS 同量级,留出 PRDT 折半余量。
const WB_BATCH: usize = 32;
/// 回写合并用的暂存区(仅 writeback 路径使用,持 CACHE 时再取它)。
static WB_SCRATCH: crate::sync::SpinLock<[u8; WB_BATCH * BLOCK]> =
    crate::sync::SpinLock::new([0u8; WB_BATCH * BLOCK]);
/// 槽数 8192 ≈ 33.5 MiB。此前 4096 槽在 ~500 块的工作集下撞槽频繁,
/// 而撞槽逐出会触发全量脏块回写(QEMU AHCI 每 4K op ~1-4ms),是启动
/// 期文件系统操作缓慢的主源之一。
const CACHE_BLOCKS: usize = 8192; // ~33.5 MiB
/// 脏块阈值:超过即回写最旧一半(避免无界积累)。
const DIRTY_THRESHOLD: usize = 1024;
const SB_MAGIC: u64 = 0x464F524D_534E5053;

struct Entry {
    /// 宗卷号(0=根卷)。跨卷键隔离,槽位键=(vol, number)。
    /// 宽度 = u32:卷号在存储注册表里是 usize(可 > 255),截成 u8 会让
    /// 高编号卷与别的卷撞键(读出别的卷的块)。
    vol: u32,
    number: u64,
    data: [u8; BLOCK],
    dirty: bool,
    dseq: u64,
}

/// 简易 u64 集合(开放寻址,容量 2^pow2)。
struct BSet {
    keys: Vec<u64>,
    used: Vec<bool>,
    mask: usize,
}

impl BSet {
    fn new(pow2: usize) -> Self {
        let cap = 1usize << pow2;
        let mut keys = Vec::new();
        keys.resize(cap, 0);
        let mut used = Vec::new();
        used.resize(cap, false);
        Self { keys, used, mask: cap - 1 }
    }
    fn slot(&self, v: u64) -> usize {
        (v.wrapping_mul(0x9e37_79b9_7f4a_7c15) as usize) & self.mask
    }
    fn contains(&self, v: u64) -> bool {
        // 探测上限 = 槽数:表满时必须停(否则死循环)。
        let cap = self.keys.len();
        let mut i = self.slot(v);
        for _ in 0..cap {
            if !self.used[i] {
                return false;
            }
            if self.keys[i] == v {
                return true;
            }
            i = (i + 1) & self.mask;
        }
        false
    }
    /// 插入。表满(探测 cap 次仍未找到空槽)返回 false——绝不无限自旋。
    fn insert(&mut self, v: u64) -> bool {
        let cap = self.keys.len();
        let mut i = self.slot(v);
        for _ in 0..cap {
            if !self.used[i] {
                self.used[i] = true;
                self.keys[i] = v;
                return true;
            }
            if self.keys[i] == v {
                return true; // 已存在
            }
            i = (i + 1) & self.mask;
        }
        false // 表满
    }
    fn clear(&mut self) {
        for u in self.used.iter_mut() {
            *u = false;
        }
    }
}

/// 只读快照视图：保存“该快照时点”被改写的块旧内容。
/// 与 rollback 快照不同，视图可以同时打开，读路径按视图取旧块；
/// 当前根 FS 继续读写磁盘，互不影响。
struct SnapView {
    id: u64,
    blocks: BTreeMap<u64, [u8; BLOCK]>,
}

static SNAP_VIEWS: SpinLock<Vec<SnapView>> = SpinLock::new(Vec::new());

/// 打开某快照的只读视图。调用方随后可用 `read_at_view` 读取该时点内容。
pub fn snapshot_view_open(id: u64) -> bool {
    if id == 0 {
        return false;
    }
    if SNAP_VIEWS.lock().iter().any(|v| v.id == id) {
        return true;
    }
    let mut c = CACHE.lock();
    if !c.inited {
        return false;
    }
    let mut map = BTreeMap::new();
    for r in 0..c.log.write_idx {
        let rb = c.log.start + 1 + r * 2;
        let mut hdr = [0u8; BLOCK];
        if !phys_read(0, rb, &mut hdr) {
            break;
        }
        let sid = u64::from_le_bytes(hdr[0..8].try_into().unwrap());
        if sid != id {
            continue;
        }
        let blk = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        let mut data = [0u8; BLOCK];
        if !phys_read(0, rb + 1, &mut data) {
            break;
        }
        map.entry(blk).or_insert(data);
    }
    // CACHE → VIEWS；与写路径的 views_record 同序。
    SNAP_VIEWS.lock().push(SnapView { id, blocks: map });
    true
}

pub fn snapshot_view_close(id: u64) {
    SNAP_VIEWS.lock().retain(|v| v.id != id);
}

fn views_contains(id: u64) -> bool {
    SNAP_VIEWS.lock().iter().any(|v| v.id == id)
}

/// 写路径持 CACHE 锁时为已打开视图记录旧内容（块首次被该快照 CoW 时）。
fn views_record(id: u64, block: u64, data: &[u8; BLOCK]) {
    let mut views = SNAP_VIEWS.lock();
    for v in views.iter_mut() {
        if v.id == id {
            v.blocks.entry(block).or_insert(*data);
        }
    }
}

/// 按只读快照视图读取：命中视图块用旧内容，否则读当前缓存/磁盘。
pub fn read_at_view(vol: usize, view: u64, block: u64, buffer: &mut [u8]) -> Result<(), ()> {
    if view == 0 || vol != 0 {
        return read_at(vol, block, buffer);
    }
    if buffer.len() % BLOCK != 0 {
        return Err(());
    }
    let nblocks = buffer.len() / BLOCK;
    for i in 0..nblocks {
        let b = block + i as u64;
        let hit = {
            let views = SNAP_VIEWS.lock();
            views
                .iter()
                .find(|v| v.id == view)
                .and_then(|v| v.blocks.get(&b).copied())
        };
        match hit {
            Some(data) => {
                buffer[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(&data);
            }
            None => read_at(vol, b, &mut buffer[i * BLOCK..(i + 1) * BLOCK])?,
        }
    }
    Ok(())
}

struct SnapMap {
    /// 活跃快照 id(创建序)。
    ids: Vec<u64>,
    /// 对应已保存块集合。
    sets: Vec<BSet>,
}

impl SnapMap {
    fn add(&mut self, id: u64) {
        self.ids.push(id);
        self.sets.push(BSet::new(14));
    }
    fn remove(&mut self, id: u64) {
        if let Some(i) = self.ids.iter().position(|&x| x == id) {
            self.ids.remove(i);
            self.sets.remove(i);
        }
    }
    fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
    fn oldest(&self) -> Option<u64> {
        self.ids.first().copied()
    }
    fn saved(&self, i: usize, block: u64) -> bool {
        self.sets.get(i).map(|s| s.contains(block)).unwrap_or(true)
    }
    /// 标记块已存快照。集合表满时返回 false(调用方须优雅失败:
    /// 逐出该快照,不得让该块"绕过快照保护"被改写)。
    fn mark_saved(&mut self, i: usize, block: u64) -> bool {
        match self.sets.get_mut(i) {
            Some(s) => s.insert(block),
            None => true,
        }
    }
}

struct LogState {
    /// 日志区起始块(分区相对 4K 块号)。
    start: u64,
    /// 日志区总块数(含 1 块超级块)。
    blocks: u64,
    /// 记录容量(每记录 2 块:头 + 数据)。
    cap: u64,
    /// 下一条记录写入索引。
    write_idx: u64,
    next_snap_id: u64,
}

struct Cache {
    slots: Vec<Option<Entry>>,
    dseq: u64,
    active: SnapMap,
    log: LogState,
    inited: bool,
    /// 快照式 A/B：当前确认可启动的快照、上一已知良好快照、待确认的新快照
    /// 与已尝试启动次数。存放在超级块尾部（旧内核忽略这些字节）。
    boot_active: u64,
    boot_prev: u64,
    boot_pending: u64,
    boot_tries: u32,
    dirty: Vec<u64>,
    dirty_count: usize,
}

impl Cache {
    #[inline]
    fn mark_dirty(&mut self, slot: usize) {
        let w = slot / 64;
        let b = 1u64 << (slot % 64);
        match self.dirty.get_mut(w) {
            Some(word) => {
                if *word & b == 0 {
                    *word |= b;
                    self.dirty_count += 1;
                }
            }
            None => {}
        }
    }

    #[inline]
    fn clear_dirty(&mut self, slot: usize) {
        let w = slot / 64;
        let b = 1u64 << (slot % 64);
        if let Some(word) = self.dirty.get_mut(w) {
            if *word & b != 0 {
                *word &= !b;
                self.dirty_count -= 1;
            }
        }
    }

    /// 槽位被丢弃/替换后重建位图（极少走，全扫一次无妨）。
    fn rebuild_dirty(&mut self) {
        for w in self.dirty.iter_mut() {
            *w = 0;
        }
        let mut n = 0usize;
        for i in 0..self.slots.len() {
            if self.slots[i].as_ref().is_some_and(|e| e.dirty) {
                let w = i / 64;
                if w < self.dirty.len() {
                    self.dirty[w] |= 1u64 << (i % 64);
                    n += 1;
                }
            }
        }
        self.dirty_count = n;
    }
}

static CACHE: SpinLock<Cache> = SpinLock::new(Cache {
    slots: Vec::new(),
    dseq: 0,
    active: SnapMap { ids: Vec::new(), sets: Vec::new() },
    log: LogState { start: 0, blocks: 0, cap: 0, write_idx: 0, next_snap_id: 1 },
    inited: false,
    boot_active: 0,
    boot_prev: 0,
    boot_pending: 0,
    boot_tries: 0,
    dirty: Vec::new(),
    dirty_count: 0,
});

/// I/O 门:全部公共入口(read_at/write_at/flush/snap_*)先过此门再取
/// CACHE 锁。临界区含阻塞物理 I/O(USB MSC 传输等待),CACHE 自旋锁
/// 本身不能睡——门外阻塞让出,持有者睡眠等 I/O 时等待者也睡眠,
/// IRQ/tick 正常运行(否则"挂载 USB 盘后全系统极卡":每条 USB 命令
/// 期间其他线程的任何块 I/O 都在自旋等一个睡眠者)。所有外部调用
/// 路径都是进程上下文(syscall/FS 进程);IRQ 不触碰 blkcache。
/// 每个卷一把门(按卷号取模),而不是一把全局门。
///
/// 一把全局门会让"挂载 USB 盘时写 USB"阻塞根卷的所有 I/O —— 多盘并发
/// 直接退化成全系统串行。跨卷操作(快照、拔盘、缓存初始化)走独立槽位,
/// 不和任何真实卷互相阻塞。
const IO_GATE_SLOTS: usize = 16;
const IO_GATE_GLOBAL: usize = IO_GATE_SLOTS - 1;

static IO_GATES: [crate::sync::BlockGate; IO_GATE_SLOTS] =
    [const { crate::sync::BlockGate::new() }; IO_GATE_SLOTS];

struct IoGuard {
    slot: usize,
}
impl Drop for IoGuard {
    fn drop(&mut self) {
        IO_GATES[self.slot].release();
    }
}

fn io_gate(vol: usize) -> IoGuard {
    let slot = if vol == usize::MAX {
        IO_GATE_GLOBAL
    } else {
        vol % IO_GATE_GLOBAL
    };
    IO_GATES[slot].acquire();
    IoGuard { slot }
}

/// 取证：全部 I/O 门的持有者（pid<<32|tid，0 = 空闲）。
pub fn io_gate_owners() -> [u64; IO_GATE_SLOTS] {
    let mut out = [0u64; IO_GATE_SLOTS];
    for i in 0..IO_GATE_SLOTS {
        out[i] = IO_GATES[i].owner();
    }
    out
}

fn slot_of(vol: usize, number: u64) -> usize {
    (vol as u64)
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(number.wrapping_mul(0x9e37_79b9_7f4a_7c15) as u64) as usize
        % CACHE_BLOCKS
}

// 诊断计数器:lookup 前后读 reset/read/miss,定位解析路径的物理 I/O。
static DIAG_READS: AtomicU64 = AtomicU64::new(0);
static DIAG_MISSES: AtomicU64 = AtomicU64::new(0);

/// 诊断:清零块读计数。
pub fn diag_reset() {
    DIAG_READS.store(0, Ordering::Relaxed);
    DIAG_MISSES.store(0, Ordering::Relaxed);
}

/// 诊断:(总块读, 缓存脱靶)。
pub fn diag_read() -> (u64, u64) {
    (DIAG_READS.load(Ordering::Relaxed), DIAG_MISSES.load(Ordering::Relaxed))
}

// 取证环:最近 64 次脱靶物理读的 (块号, 首 8 字节)。同一块出现两条不同
// 首字节的记录 = 物理层(驱动/块号换算)间歇返回错误数据;环内一致而
// 上层读错 = 缓存陈旧槽或元数据解析错。命中路径不进环(热路径)。
struct DiagEntry {
    block: u64,
    head: u64,
    valid: bool,
}
static DIAG_RING: SpinLock<[DiagEntry; 64]> = SpinLock::new([const { DiagEntry {
    block: 0,
    head: 0,
    valid: false,
} }; 64]);
static DIAG_RING_IDX: AtomicU64 = AtomicU64::new(0);

fn diag_ring_push(block: u64, data: &[u8; BLOCK]) {
    let head = u64::from_le_bytes(data[0..8].try_into().unwrap_or([0; 8]));
    let idx = DIAG_RING_IDX.fetch_add(1, Ordering::Relaxed) as usize % 64;
    let mut ring = DIAG_RING.lock();
    ring[idx] = DiagEntry { block, head, valid: true };
}


/// 物理读(绕过缓存,分区相对块号)。vol = 存储注册表统一盘号。
/// LBA 偏移:根卷 = 分区头;USB 盘 = MSC 分区基址(base_lba);
/// AHCI 数据盘为整盘直读(0)。
fn phys_read(vol: usize, block: u64, buf: &mut [u8]) -> bool {
    // u16:128KiB 预读 = 256 扇区/命令(READ DMA EXT 是 LBA48,16 位计数)。
    // USB MSC 数据阶段固定 4K 暂存页(xhci::usb_read 内部单命令),超 255
    // 扇区直接失败——USB 路径从不发大读(预读对其旁路,单块回退)。
    let sectors = (buf.len() / 512) as u16;
    let kind = store_kind(vol);
    let backend = store_backend(vol).unwrap_or(0);
    let base = match kind {
        Some(StoreKind::Root) => k_root_partition_lba(),
        Some(StoreKind::Usb) => k_usb_base_lba(backend),
        _ => 0,
    };
    let lba = match block.checked_mul(8).and_then(|v| v.checked_add(base)) {
        Some(v) => v,
        None => {
            phys_fail_diag(false, block, sectors);
            return false;
        }
    };
    let ok = match kind {
        Some(StoreKind::Root) => {
            if k_nvme_present() {
                k_nvme_read(0, lba, sectors as u32, buf)
            } else if k_vblk_present() {
                k_vblk_read(lba, sectors as u32, buf)
            } else {
                k_ahci_read(backend, lba, sectors, buf)
            }
        }
        Some(StoreKind::Ahci) => k_ahci_read(backend, lba, sectors, buf),
        Some(StoreKind::Nvme) => k_nvme_read(backend, lba, sectors as u32, buf),
        Some(StoreKind::Usb) => {
            // 设备未被驱动认领 = 不在位,快速失败
            backend != usize::MAX
                && sectors <= 255
                && k_usb_read(backend, lba, sectors as u8, buf)
        }
        None => false,
    };
    if !ok {
        phys_fail_diag(false, block, sectors);
    }
    ok
}

/// 物理写(绕过缓存)。vol = 存储注册表统一盘号。LBA 偏移同 phys_read。
fn phys_write(vol: usize, block: u64, buf: &[u8]) -> bool {
    let sectors = (buf.len() / 512) as u16;
    let kind = store_kind(vol);
    let backend = store_backend(vol).unwrap_or(0);
    let base = match kind {
        Some(StoreKind::Root) => k_root_partition_lba(),
        Some(StoreKind::Usb) => k_usb_base_lba(backend),
        _ => 0,
    };
    let lba = match block.checked_mul(8).and_then(|v| v.checked_add(base)) {
        Some(v) => v,
        None => {
            phys_fail_diag(true, block, sectors);
            return false;
        }
    };
    let ok = match kind {
        Some(StoreKind::Root) => {
            if k_nvme_present() {
                k_nvme_write(0, lba, sectors as u32, buf)
            } else if k_vblk_present() {
                k_vblk_write(lba, sectors as u32, buf)
            } else {
                k_ahci_write(backend, lba, sectors, buf)
            }
        }
        Some(StoreKind::Ahci) => k_ahci_write(backend, lba, sectors, buf),
        Some(StoreKind::Nvme) => k_nvme_write(backend, lba, sectors as u32, buf),
        Some(StoreKind::Usb) => {
            backend != usize::MAX
                && sectors <= 255
                && k_usb_write(backend, lba, sectors as u8, buf)
        }
        None => false,
    };
    if !ok {
        phys_fail_diag(true, block, sectors);
    }
    ok
}

/// 物理 I/O 失败诊断:仅前 8 次经 dmesg 上报(规约通道),防刷屏。
/// 块级细节由 AHCI 命令路径自行记录,此处只发人读告警。
fn phys_fail_diag(write: bool, _block: u64, _sectors: u16) {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let n = COUNT.fetch_add(1, Ordering::Relaxed);
    if n < 8 {
        crate::dmesg::log(
            crate::dmesg::LOG_ERR,
            if write { "[BLK] phys_write FAIL" } else { "[BLK] phys_read FAIL" },
        );
    }
}

/// 超级块最多内联的活跃快照 id 数(超出则退回日志扫描)。
const SB_MAX_IDS: usize = 64;

/// 持锁写超级块(内联活跃快照 id 列表,挂载时免 O(记录数) 日志扫描)。
fn persist_sb_locked(c: &mut Cache) {
    let mut sb = [0u8; BLOCK];
    sb[0..8].copy_from_slice(&SB_MAGIC.to_le_bytes());
    sb[8..16].copy_from_slice(&c.log.write_idx.to_le_bytes());
    sb[16..24].copy_from_slice(&c.log.cap.to_le_bytes());
    sb[24..32].copy_from_slice(&c.log.next_snap_id.to_le_bytes());
    let ids = &c.active.ids;
    let n = ids.len().min(SB_MAX_IDS);
    sb[32..36].copy_from_slice(&(n as u32).to_le_bytes());
    for (i, id) in ids.iter().take(n).enumerate() {
        sb[40 + i * 8..48 + i * 8].copy_from_slice(&id.to_le_bytes());
    }
    // 快照式 A/B 元数据：放在内联 id 列表之后，旧内核忽略。
    sb[1024..1032].copy_from_slice(&c.boot_active.to_le_bytes());
    sb[1032..1040].copy_from_slice(&c.boot_prev.to_le_bytes());
    sb[1040..1048].copy_from_slice(&c.boot_pending.to_le_bytes());
    sb[1048..1052].copy_from_slice(&c.boot_tries.to_le_bytes());
    phys_write(0, c.log.start, &sb);
}

/// 初始化(挂载时调用一次):total = 分区总 4K 块数,log_blocks = 尾部日志区块数。
// -----------------------------------------------------------------------
// 存储设备注册表:统一编号,一视同仁。
// 盘号 = 注册顺序(0 = 根卷,固定首位;AHCI 数据盘随后;USB 盘在
// usbdrv 登记时动态追加)。任何后端(AHCI/USB/未来的 NVMe/virtio)都
// 走同一张表,块层/卷层只认盘号,不再有固定分段(旧 USB_VOL_BASE=8 已废)。
// -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StoreKind {
    Root,
    Ahci,
    Usb,
    /// NVMe 数据命名空间（backend = 命名空间序号）。
    Nvme,
}

// ---------------------------------------------------------------------------
// kmod 驱动桥接（5 族硬件驱动已迁出内核镜像，经 kmod exports 调用；
// 未装载/缺函数 = absent 语义：块读返回失败、容量 0、盘数 0）。
// ---------------------------------------------------------------------------

pub(crate) fn k_ahci_root_lba() -> u64 {
    crate::kmod::ahci_ops().and_then(|o| o.root_partition_lba).map(|f| unsafe { f() }).unwrap_or(0)
}
pub(crate) fn k_ahci_disk_count() -> usize {
    crate::kmod::ahci_ops().and_then(|o| o.disk_count).map(|f| unsafe { f() }).unwrap_or(0)
}
pub(crate) fn k_ahci_disk_sectors(disk: usize) -> u64 {
    crate::kmod::ahci_ops().and_then(|o| o.disk_sectors).map(|f| unsafe { f(disk) }).unwrap_or(0)
}
pub(crate) fn k_ahci_read(disk: usize, lba: u64, sectors: u16, buf: &mut [u8]) -> bool {
    match crate::kmod::ahci_ops().and_then(|o| o.read_sectors) {
        Some(f) => unsafe { f(disk, lba, sectors, buf.as_mut_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_ahci_write(disk: usize, lba: u64, sectors: u16, buf: &[u8]) -> bool {
    match crate::kmod::ahci_ops().and_then(|o| o.write_sectors) {
        Some(f) => unsafe { f(disk, lba, sectors, buf.as_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_vblk_present() -> bool {
    crate::kmod::vblk_ops().and_then(|o| o.present).map(|f| unsafe { f() } != 0).unwrap_or(false)
}
pub(crate) fn k_vblk_sectors() -> u64 {
    crate::kmod::vblk_ops().and_then(|o| o.disk_sectors).map(|f| unsafe { f() }).unwrap_or(0)
}
pub(crate) fn k_nvme_present() -> bool {
    crate::kmod::nvme_ops().and_then(|o| o.present).map(|f| unsafe { f() } != 0).unwrap_or(false)
}
pub(crate) fn k_nvme_ns_count() -> usize {
    crate::kmod::nvme_ops().and_then(|o| o.namespace_count).map(|f| unsafe { f() }).unwrap_or(0)
}
pub(crate) fn k_nvme_read(ns: usize, lba: u64, count: u32, buf: &mut [u8]) -> bool {
    match crate::kmod::nvme_ops().and_then(|o| o.read_sectors) {
        Some(f) => unsafe { f(ns, lba, count, buf.as_mut_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_nvme_write(ns: usize, lba: u64, count: u32, buf: &[u8]) -> bool {
    match crate::kmod::nvme_ops().and_then(|o| o.write_sectors) {
        Some(f) => unsafe { f(ns, lba, count, buf.as_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_nvme_sectors(ns: usize) -> u64 {
    crate::kmod::nvme_ops().and_then(|o| o.disk_sectors).map(|f| unsafe { f(ns) }).unwrap_or(0)
}
pub(crate) fn k_nvme_root_lba(ns: usize) -> u64 {
    crate::kmod::nvme_ops().and_then(|o| o.root_partition_lba).map(|f| unsafe { f(ns) }).unwrap_or(1024)
}
pub(crate) fn k_nvme_parse_gpt(ns: usize) {
    if let Some(f) = crate::kmod::nvme_ops().and_then(|o| o.parse_root_gpt) {
        unsafe { f(ns) };
    }
}
pub(crate) fn k_nvme_flush(ns: usize) -> Result<(), ()> {
    match crate::kmod::nvme_ops().and_then(|o| o.flush_cache) {
        Some(f) => if unsafe { f(ns) } == 0 { Ok(()) } else { Err(()) },
        None => Ok(()),
    }
}

/// 根盘后端选择：NVMe > virtio-blk > AHCI（真机优先 NVMe）。
/// NVMe 根盘固定用命名空间 0。
pub(crate) fn k_root_disk_sectors() -> u64 {
    if k_nvme_present() {
        k_nvme_sectors(0)
    } else if k_vblk_present() {
        k_vblk_sectors()
    } else {
        k_ahci_disk_sectors(0)
    }
}
pub(crate) fn k_root_partition_lba() -> u64 {
    if k_nvme_present() {
        k_nvme_root_lba(0)
    } else if k_vblk_present() {
        0
    } else {
        k_ahci_root_lba()
    }
}

/// NVMe 数据命名空间（序号 1..）在统一存储注册表中的起始卷号与数量。
/// 0 = 未注册。
static NVME_DATA_BASE: AtomicUsize = AtomicUsize::new(0);
pub fn nvme_data_vol_range() -> (usize, usize) {
    let base = NVME_DATA_BASE.load(Ordering::Acquire);
    if base == 0 {
        (0, 0)
    } else {
        (base, k_nvme_ns_count().saturating_sub(1))
    }
}
pub(crate) fn k_vblk_read(lba: u64, count: u32, buf: &mut [u8]) -> bool {
    match crate::kmod::vblk_ops().and_then(|o| o.read_sectors) {
        Some(f) => unsafe { f(lba, count, buf.as_mut_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_vblk_write(lba: u64, count: u32, buf: &[u8]) -> bool {
    match crate::kmod::vblk_ops().and_then(|o| o.write_sectors) {
        Some(f) => unsafe { f(lba, count, buf.as_ptr(), buf.len()) == 0 },
        None => false,
    }
}
/// 设备 FLUSH CACHE(virtio-blk 优先,AHCI 盘 0 兜底;0 = 成功)。
/// 驱动缺席时视为成功(无缓存可清)。
pub(crate) fn k_flush_cache() -> Result<(), ()> {
    if k_nvme_present() {
        // 逐命名空间 flush（NVMe flush 是 per-namespace 命令）。
        let n = k_nvme_ns_count();
        for ns in 0..n {
            k_nvme_flush(ns)?;
        }
        Ok(())
    } else if k_vblk_present() {
        match crate::kmod::vblk_ops().and_then(|o| o.flush_cache) {
            Some(f) => if unsafe { f() } == 0 { Ok(()) } else { Err(()) },
            None => Ok(()),
        }
    } else {
        match crate::kmod::ahci_ops().and_then(|o| o.flush_cache) {
            Some(f) => if unsafe { f(0) } == 0 { Ok(()) } else { Err(()) },
            None => Ok(()),
        }
    }
}
pub(crate) fn k_usb_base_lba(slot: usize) -> u64 {
    crate::kmod::usb_ops().and_then(|o| o.base_lba).map(|f| unsafe { f(slot) }).unwrap_or(0)
}
pub(crate) fn k_usb_sectors(slot: usize) -> u32 {
    crate::kmod::usb_ops().and_then(|o| o.sectors).map(|f| unsafe { f(slot) }).unwrap_or(0)
}
pub(crate) fn k_usb_read(slot: usize, lba: u64, count: u8, buf: &mut [u8]) -> bool {
    match crate::kmod::usb_ops().and_then(|o| o.read) {
        Some(f) => unsafe { f(slot, lba, count, buf.as_mut_ptr(), buf.len()) == 0 },
        None => false,
    }
}
pub(crate) fn k_usb_write(slot: usize, lba: u64, count: u8, buf: &[u8]) -> bool {
    match crate::kmod::usb_ops().and_then(|o| o.write) {
        Some(f) => unsafe { f(slot, lba, count, buf.as_ptr(), buf.len()) == 0 },
        None => false,
    }
}
/// USB 盘是否已被驱动认领（未认领 = None）。
pub(crate) fn k_usb_vol_id(slot: usize) -> Option<usize> {
    match crate::kmod::usb_ops().and_then(|o| o.vol_id) {
        Some(f) => match unsafe { f(slot) } {
            u64::MAX => None,
            v => Some(v as usize),
        },
        None => None,
    }
}
pub(crate) fn k_usb_disk_count() -> usize {
    crate::kmod::usb_ops().and_then(|o| o.disk_count).map(|f| unsafe { f() }).unwrap_or(0)
}
/// USB 盘卸载后清 registered 标志（reconcile 对账依赖）。
pub(crate) fn k_usb_msc_clear_registered(slot: usize) {
    if let Some(f) = crate::kmod::usb_ops().and_then(|o| o.msc_clear_registered) {
        unsafe { f(slot) }
    }
}

#[derive(Clone, Copy)]
struct StoreDev {
    kind: StoreKind,
    /// 后端索引:Ahci = ahci 盘号;Usb = udrv MSC 槽位。
    backend: usize,
    present: bool,
}

static STORE: SpinLock<Vec<StoreDev>> = SpinLock::new(Vec::new());

/// 登记一块存储设备,返回统一盘号。
pub fn store_register(kind: StoreKind, backend: usize) -> usize {
    let mut s = STORE.lock();
    s.push(StoreDev { kind, backend, present: true });
    s.len() - 1
}

pub fn store_kind(id: usize) -> Option<StoreKind> {
    STORE.lock().get(id).map(|d| d.kind)
}

/// 后端索引:Ahci = ahci 盘号;Usb = udrv MSC 槽位。
pub fn store_backend(id: usize) -> Option<usize> {
    STORE.lock().get(id).map(|d| d.backend)
}

pub fn store_present(id: usize) -> bool {
    STORE.lock().get(id).map(|d| d.present).unwrap_or(false)
}

/// USB 盘号 → udrv MSC 槽位(非 USB 盘 = None)。
pub fn store_usb_slot(id: usize) -> Option<usize> {
    match store_kind(id) {
        Some(StoreKind::Usb) => store_backend(id),
        _ => None,
    }
}

pub fn store_detach(id: usize) {
    if let Some(d) = STORE.lock().get_mut(id) {
        d.present = false;
    }
}

/// 数据盘合法性(mount/FS 层边界检查):根卷不可再挂;AHCI 数据盘须在
/// 枚举范围内;USB 盘须已被驱动认领。
pub fn store_valid_data_vol(id: usize) -> bool {
    if id == 0 {
        return false;
    }
    match store_kind(id) {
        Some(StoreKind::Ahci) => {
            let i = store_backend(id).unwrap_or(0);
            i >= 1 && i < k_ahci_disk_count()
        }
        Some(StoreKind::Nvme) => {
            let ns = store_backend(id).unwrap_or(usize::MAX);
            ns >= 1 && ns < k_nvme_ns_count()
        }
        Some(StoreKind::Usb) => {
            let slot = store_backend(id).unwrap_or(usize::MAX);
            k_usb_vol_id(slot).is_some()
        }
        _ => false,
    }
}

/// 该卷可见的 512B 扇区数(USB 已扣分区基址)。
pub fn store_sectors(id: usize) -> u64 {
    match store_kind(id) {
        Some(StoreKind::Root) => k_root_disk_sectors()
            .saturating_sub(k_root_partition_lba()),
        Some(StoreKind::Ahci) => k_ahci_disk_sectors(store_backend(id).unwrap_or(0)),
        Some(StoreKind::Nvme) => k_nvme_sectors(store_backend(id).unwrap_or(0)),
        Some(StoreKind::Usb) => {
            let slot = store_backend(id).unwrap_or(usize::MAX);
            (k_usb_sectors(slot) as u64)
                .saturating_sub(k_usb_base_lba(slot))
        }
        None => 0,
    }
}

/// 初始化(挂载时调用一次):total = 分区总 4K 块数,log_blocks = 尾部日志区块数。
/// log_blocks == 0(日志区未划出)时返回 Err——快照 CoW 无处落盘,
/// 宁可拒绝挂载也不能让快照日志与数据区重叠。
pub fn init(fs_total_blocks: u64, log_blocks: u64) -> Result<(), ()> {
    // 注册表:0 号固定根卷;AHCI 数据盘按枚举序随后。USB 盘由 xHCI
    // 枚举(configure_msc)动态登记。
    if STORE.lock().is_empty() {
        store_register(StoreKind::Root, 0);
        for i in 1..k_ahci_disk_count() {
            store_register(StoreKind::Ahci, i);
        }
        // NVMe 数据命名空间（序号 1..）登记为数据卷；根盘用命名空间 0。
        if k_nvme_present() {
            let n = k_nvme_ns_count();
            if n > 1 {
                let base = STORE.lock().len();
                for ns in 1..n {
                    store_register(StoreKind::Nvme, ns);
                }
                NVME_DATA_BASE.store(base, Ordering::Release);
            }
        }
    }
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    if log_blocks == 0 {
        // 日志区未划出:无法做快照 CoW。拒绝初始化(调用方挂载失败),
        // 绝不让 write_idx 落到日志区之外(写穿数据区 = 静默损坏)。
        return Err(());
    }
    if c.slots.is_empty() {
        c.slots.resize_with(CACHE_BLOCKS, || None);
    }
    if c.dirty.len() != CACHE_BLOCKS.div_ceil(64) {
        c.dirty = alloc::vec![0u64; CACHE_BLOCKS.div_ceil(64)];
        c.dirty_count = 0;
    }
    // 日志区在 FS extent 之上的尾区(mk 脚本已把 redoxfs extent 缩去日志大小)。
    c.log = LogState {
        start: fs_total_blocks,
        blocks: log_blocks,
        // 每条记录占 2 块(头+数据),超级块占 1 块。saturating_sub 防
        // log_blocks == 0 时的下溢(已在上面拒绝,但此处仍需自洽)。
        cap: log_blocks.saturating_sub(1) / 2,
        write_idx: 0,
        next_snap_id: 1,
    };
    c.inited = true;
    crate::flight::trace(15, c.log.start);
    // 恢复持久化状态:读超级块,重建活跃快照集合(跨重启有效)。
    // remount 重入:先清空上一世代的活跃快照,防 id/集合重复。
    c.active = SnapMap { ids: Vec::new(), sets: Vec::new() };
    c.boot_active = 0;
    c.boot_prev = 0;
    c.boot_pending = 0;
    c.boot_tries = 0;
    let mut sb = [0u8; BLOCK];
    if phys_read(0, c.log.start, &mut sb) && u64::from_le_bytes(sb[0..8].try_into().unwrap()) == SB_MAGIC
    {
        let wi = u64::from_le_bytes(sb[8..16].try_into().unwrap());
        let nid = u64::from_le_bytes(sb[24..32].try_into().unwrap());
        // write_idx 必须落在有效记录区间 [0, cap):== cap 表示"下一条记录
        // 已越出日志区",不是合法记录数(恢复它会让下一条日志写到区外)。
        if wi < c.log.cap {
            c.log.write_idx = wi;
            c.log.next_snap_id = nid;
            // 优先读超级块内联 id 列表(新格式);否则退回逐条扫日志
            // (旧格式/超容量)。逐条扫描是 O(记录数) 次物理读,随使用
            // 线性膨胀,是挂载路径的可观启动开销。
            let id_count = u32::from_le_bytes(sb[32..36].try_into().unwrap()) as usize;
            let mut ids: Vec<u64> = Vec::new();
            if id_count > 0 && id_count <= SB_MAX_IDS {
                for i in 0..id_count {
                    let id = u64::from_le_bytes(sb[40 + i * 8..48 + i * 8].try_into().unwrap());
                    if id != 0 {
                        ids.push(id);
                    }
                }
            } else {
                // 有效记录数 = write_idx(记录只追加不回收);sb[16..24] 存的是 cap,
                // 旧代码误当记录数扫描全部槽位,把未写槽位的 sid=0 当幽灵快照收进 active。
                for r in 0..wi {
                    let rb = c.log.start + 1 + r * 2;
                    let mut hdr = [0u8; BLOCK];
                    if !phys_read(0, rb, &mut hdr) {
                        break;
                    }
                    let sid = u64::from_le_bytes(hdr[0..8].try_into().unwrap());
                    if sid != 0 && !ids.contains(&sid) {
                        ids.push(sid);
                    }
                }
            }
            for id in ids {
                c.active.add(id);
            }
            if sb[1024..1032].iter().any(|b| *b != 0) {
                c.boot_active = u64::from_le_bytes(sb[1024..1032].try_into().unwrap());
                c.boot_prev = u64::from_le_bytes(sb[1032..1040].try_into().unwrap());
                c.boot_pending = u64::from_le_bytes(sb[1040..1048].try_into().unwrap());
                c.boot_tries = u32::from_le_bytes(sb[1048..1052].try_into().unwrap());
            }
        } else if nid != 0 {
            // 日志已满(write_idx >= cap):活跃快照无法恢复,但快照 id
            // 计数器必须单调(否则新快照会复用旧 id,与日志里的记录混淆)。
            c.log.next_snap_id = nid;
        }
    }
    Ok(())
}

/// 持锁追加一条日志记录(写穿)。日志区已满(write_idx >= cap)时返回
/// false——由 write_at 的"逐出最旧快照后重试"循环处理,绝不写到日志区外。
fn log_append_locked(c: &mut Cache, snap_id: u64, block: u64, data: &[u8; BLOCK]) -> bool {
    crate::flight::trace(11, block);
    if c.log.write_idx >= c.log.cap {
        return false;
    }
    let rb = c.log.start + 1 + c.log.write_idx * 2;
    let mut hdr = [0u8; BLOCK];
    hdr[0..8].copy_from_slice(&snap_id.to_le_bytes());
    hdr[8..16].copy_from_slice(&block.to_le_bytes());
    if !phys_write(0, rb, &hdr) {
        return false;
    }
    if !phys_write(0, rb + 1, data) {
        return false;
    }
    c.log.write_idx += 1;
    persist_sb_locked(c);
    true
}

/// 卷容量(4K 块):vol 0 = 根卷(init 时登记);数据卷 = 整盘;
/// vol = 存储注册表统一盘号(USB 盘整盘,扇区扣分区基址)。
/// 越界读会在 AHCI 上产生 5s 级超时并锁存 TFES(端口毒化),必须前置拦截。
fn volume_block_limit(vol: usize) -> u64 {
    static LIMITS: [AtomicU64; MAX_VOLS] = [const { AtomicU64::new(0) }; MAX_VOLS];
    if vol >= MAX_VOLS {
        // 超出缓存表:按注册表现算(不缓存)
        return store_sectors(vol) * 512 / 4096;
    }
    let cached = LIMITS[vol].load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let limit = match store_kind(vol) {
        Some(StoreKind::Usb) => {
            // USB 盘(内核 MSC 驱动):整盘扇区扣掉分区基址;未登记 = 0(不缓存)
            let slot = store_backend(vol).unwrap_or(usize::MAX);
            (k_usb_sectors(slot) as u64).saturating_sub(k_usb_base_lba(slot)) * 512 / 4096
        }
        Some(StoreKind::Root) => {
            // 根卷:必须与 init 登记的 total 一致(扣分区头+快照日志区)——
            // 否则快照日志区会被当作可写块,破坏快照恢复(fsmod 抓到过)
            let secs = k_root_disk_sectors()
                .saturating_sub(k_root_partition_lba());
            let part_bytes = secs * 512;
            part_bytes.saturating_sub(crate::redoxfs_disk::SNAP_LOG_BYTES) / 4096
        }
        Some(StoreKind::Ahci) => {
            k_ahci_disk_sectors(store_backend(vol).unwrap_or(0)) * 512 / 4096
        }
        Some(StoreKind::Nvme) => {
            k_nvme_sectors(store_backend(vol).unwrap_or(0)) * 512 / 4096
        }
        None => 0,
    };
    // 容量 0 不缓存:udrv 盘登记前(驱动枚举中)查询会得到 0,缓存会把
    // 未就绪态永久毒化(重挂/驱动重启后无法恢复)
    if limit == 0 {
        return 0;
    }
    LIMITS[vol].store(limit, Ordering::Release);
    limit
}

const MAX_VOLS: usize = 16;

/// 脱靶预读窗口(4K 块数)。QEMU AHCI 每条命令的固定开销是毫秒级
/// (陷阱进出 + 设备模型),此前脱靶一块 = 一条命令,冷顺序读(ELF/
/// 字体骨架/redoxfs 树)被放大千倍——实测内核→init 12s、fixup 15s 的
/// 主要成分。32 块 = 128KiB 单命令一次带回(READ DMA EXT 是 LBA48,
/// 16 位计数上限 65535;QEMU 单命令 256 扇区实测可用)。USB MSC 数据
/// 阶段落在驱动 4K 暂存页(见 xhci::usb_read),预读会溢出——USB
/// 路径单块回退,不参与预读。
const PREFETCH_BLOCKS: usize = 32;

/// read_at 脱靶路径的预读暂存。只在 CACHE 锁内取用(锁序 CACHE →
/// SCRATCH,单写者语义,无第二处使用),128KiB 静态零页,免逐次堆分配。
static PREFETCH_SCRATCH: SpinLock<[u8; PREFETCH_BLOCKS * BLOCK]> =
    SpinLock::new([0u8; PREFETCH_BLOCKS * BLOCK]);

/// 脱靶填充:一次物理读把 `number..number+want` 连续块带回,目标块经
/// `out` 返回,其余填进各自槽位。规则:①目标块槽不在此处写——调用方
/// 稍后自行插回,防止兄弟块撞同槽把目标顶掉;②脏槽一律跳过(预读不
/// 触发回写放大);③同号已缓存跳过;④干净异号槽直接替换(直映射逐出,
/// 与常规路径同语义)。预读只读不改写,写穿/快照 CoW 语义不受影响。
fn read_fill_readahead(c: &mut Cache, vol: usize, number: u64, out: &mut [u8; BLOCK]) -> bool {
    if matches!(store_kind(vol), Some(StoreKind::Usb) | None) {
        return phys_read(vol, number, out);
    }
    let avail = volume_block_limit(vol).saturating_sub(number);
    let want = (PREFETCH_BLOCKS as u64).min(avail.max(1));
    if want <= 1 {
        return phys_read(vol, number, out);
    }
    let mut scratch = PREFETCH_SCRATCH.lock();
    let len = want as usize * BLOCK;
    if !phys_read(vol, number, &mut scratch[..len]) {
        return phys_read(vol, number, out);
    }
    out.copy_from_slice(&scratch[..BLOCK]);
    let req_slot = slot_of(vol, number);
    for k in 1..want as usize {
        let nb = number + k as u64;
        let s = slot_of(vol, nb);
        if s == req_slot {
            continue;
        }
        let skip = match c.slots[s].as_ref() {
            Some(e) => (e.vol as usize == vol && e.number == nb) || e.dirty,
            None => false,
        };
        if skip {
            continue;
        }
        let mut data = [0u8; BLOCK];
        data.copy_from_slice(&scratch[k * BLOCK..(k + 1) * BLOCK]);
        c.slots[s] = Some(Entry { vol: vol as u32, number: nb, data, dirty: false, dseq: 0 });
    }
    true
}

/// 读(块号 = 分区相对 4K 块;buf 长度须为 4K 倍数)。
pub fn read_at(vol: usize, block: u64, buffer: &mut [u8]) -> Result<(), ()> {
    if buffer.is_empty() || buffer.len() % BLOCK != 0 {
        return Err(());
    }
    // 卷容量边界:越界读会在 AHCI 上超时+锁存 TFES,直接快速失败。
    // 溢出安全的加法:block + nblocks 不得回绕(回绕后 end 变小 → 越界读通过)。
    let nblocks = buffer.len() / BLOCK;
    let end = block.checked_add(nblocks as u64).ok_or(())?;
    if end > volume_block_limit(vol) {
        return Err(());
    }
    let _g = io_gate(vol);
    let mut c = CACHE.lock();
    if !c.inited {
        return if phys_read(vol, block, buffer) { Ok(()) } else { Err(()) };
    }
    DIAG_READS.fetch_add(nblocks as u64, Ordering::Relaxed);
    for i in 0..nblocks {
        let number = block + i as u64;
        let slot = slot_of(vol, number);
        match c.slots[slot].as_ref() {
            Some(e) if e.vol as usize == vol && e.number == number => {
                buffer[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(&e.data);
            }
            _ => {
                DIAG_MISSES.fetch_add(1, Ordering::Relaxed);
                // 撞槽的脏块逐出 = 潜在乱序落盘(若它是 redoxfs header 块,
                // 其数据块还脏着 → 磁盘世代超前于数据 → 元数据永久不一致)。
                // 逐出前按 dseq 序回写 ≤ 被逐块 dseq 的前缀——被逐块的依赖
                // 方写入更晚仍在缓存,前缀即保序,且免去全量回写的放大。
                if let Some(e) = c.slots[slot].as_ref() {
                    if e.dirty {
                        let d = e.dseq;
                        writeback_locked_inner(&mut c, false, Some(d))?;
                    }
                }
                let mut data = [0u8; BLOCK];
                if !read_fill_readahead(&mut c, vol, number, &mut data) {
                    return Err(());
                }
                diag_ring_push(number, &data);
                buffer[i * BLOCK..(i + 1) * BLOCK].copy_from_slice(&data);
                c.slots[slot] = Some(Entry { vol: vol as u32, number, data, dirty: false, dseq: 0 });
            }
        }
    }
    Ok(())
}

/// 写(写回:标脏;快照 CoW 先行)。
pub fn write_at(vol: usize, block: u64, buffer: &[u8]) -> Result<(), ()> {
    if buffer.is_empty() || buffer.len() % BLOCK != 0 {
        return Err(());
    }
    // 卷容量边界(同读路径:越界写会超时+毒化端口);加法溢出安全。
    let nblocks = buffer.len() / BLOCK;
    let end = block.checked_add(nblocks as u64).ok_or(())?;
    if end > volume_block_limit(vol) {
        return Err(());
    }
    let _g = io_gate(vol);
    let mut c = CACHE.lock();
    if !c.inited {
        return if phys_write(vol, block, buffer) { Ok(()) } else { Err(()) };
    }
    // 第一遍：快照 CoW 记账（需要读旧块内容），不落盘。
    for i in 0..nblocks {
        let number = block + i as u64;
        let slot = slot_of(vol, number);
        let cached = matches!(c.slots[slot].as_ref(), Some(e) if e.vol as usize == vol && e.number == number);
        // CoW:为每个未保存该块的活跃快照追加日志记录(同步落盘)。
        // 快照仅限根卷(卷 0);数据卷写穿不参与快照。
        if !c.active.is_empty() && vol == 0 {
            let cur: [u8; BLOCK] = if cached {
                c.slots[slot].as_ref().unwrap().data
            } else {
                let mut old = [0u8; BLOCK];
                if !phys_read(vol, number, &mut old) {
                    return Err(());
                }
                old
            };
            let mut s = 0usize;
            let mut appended: u64 = 0;
            while s < c.active.ids.len() {
                if c.active.saved(s, number) {
                    s += 1;
                    continue;
                }
                let sid = c.active.ids[s];
                if !log_append_locked(&mut c, sid, number, &cur) {
                    // 日志满:逐出最旧**未被只读视图固定**的活跃快照后重试。
                    crate::flight::trace(16, sid);
                    let evict = c.active.ids.iter().copied().find(|id| !views_contains(*id));
                    match evict {
                        Some(id) => c.active.remove(id),
                        None => return Err(()),
                    };
                    continue;
                }
                // 只读视图持有的快照：把被 CoW 的旧内容同步进视图。
                views_record(sid, number, &cur);
                if !c.active.mark_saved(s, number) {
                    // 快照块集合已满(哈希表装不下):无法保证该块被快照
                    // 保护 → 逐出该快照(不逐出会让写绕过快照保护)。
                    crate::flight::trace(17, sid);
                    snapshot_view_close(sid);
                    c.active.remove(sid);
                    continue; // 元素左移,同一下标重新检查
                }
                appended += 1;
                s += 1;
            }
            // 诊断:active 非空却零追加 = 该写完全绕过快照保护。
            if appended == 0 {
                crate::flight::trace(12, number);
            }
        } else {
            crate::flight::trace(13, number);
        }
    }
    // 写回缓存:只更新缓存并标脏,不立刻落盘。
    //
    // 为什么现在可以安全写回:redoxfs 的崩溃一致性要求"磁盘状态 = 调用序
    // 的严格前缀"。只要**事务提交点**之前把所有脏块按 dseq 序刷下去,回退到
    // 任一事务头时数据都还在。为此 `redoxfs::Disk` 增加了 `flush()` 屏障,
    // `Transaction::sync()` 提交前调用它(见 third_party/redoxfs/mod.rs 与
    // transaction.rs)。没有这个屏障就绝不能写回 —— 会出现"头已落盘、数据
    // 还在缓存"的断裂(实测复现过:哈希不匹配、永久无法挂载)。
    //
    // 收益:同一事务内对同一块的多次写合并成一次;相邻块由 writeback 批量
    // 提交;fsync/sync 之外的路径不再每条 4 KiB 一次同步设备往返。
    for i in 0..nblocks {
        let number = block + i as u64;
        let blkbuf = &buffer[i * BLOCK..(i + 1) * BLOCK];
        let slot = slot_of(vol, number);
        c.dseq += 1;
        let dseq = c.dseq;
        let hit = matches!(c.slots[slot].as_ref(), Some(e) if e.vol as usize == vol && e.number == number);
        if !hit {
            // 撞槽:槽里是别的块。它若是脏的,必须先按 dseq 序刷掉这个前缀,
            // 否则替换槽位会静默丢一个脏块(writeback_locked_inner 保证前缀)。
            if c.slots[slot].as_ref().is_some_and(|e| e.dirty) {
                let evicted = c.slots[slot].as_ref().unwrap().dseq;
                if writeback_locked_inner(&mut c, false, Some(evicted)).is_err() {
                    return Err(());
                }
            }
            let mut data = [0u8; BLOCK];
            data.copy_from_slice(blkbuf);
            c.slots[slot] = Some(Entry { vol: vol as u32, number, data, dirty: true, dseq });
            c.mark_dirty(slot);
        } else if let Some(e) = c.slots[slot].as_mut() {
            e.data.copy_from_slice(blkbuf);
            e.dirty = true;
            e.dseq = dseq;
            c.mark_dirty(slot);
        }
    }
    Ok(())
}

/// 持锁回写脏块(保持 dseq 序);all=true 全部,false = 最旧一半。
/// max_dseq = Some(d) 时只回写 dseq ≤ d 的前缀。
///
/// 前缀语义保序:被逐块的依赖方(指向它的头/树块)写入更晚、dseq 更大,
/// 落盘序与事务提交序一致,不会出现"头在盘、数据不在盘"的窗口。
fn writeback_locked_inner(c: &mut Cache, all: bool, max_dseq: Option<u64>) -> Result<(), ()> {
    let mut list: Vec<(u64, usize)> = Vec::new();
    // 只遍历脏位图:8192 bit = 128 个字,而不是 8192 个 4 KiB 槽位。
    if c.dirty_count != 0 {
        for w in 0..c.dirty.len() {
            let mut bits = c.dirty[w];
            while bits != 0 {
                let b = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let i = w * 64 + b;
                let Some(e) = c.slots.get(i).and_then(|s| s.as_ref()) else { continue };
                if !e.dirty {
                    continue;
                }
                if max_dseq.map(|d| e.dseq <= d).unwrap_or(true) {
                    list.push((e.dseq, i));
                }
            }
        }
    }
    if list.is_empty() {
        return Ok(());
    }
    list.sort_by_key(|x| x.0);
    // 前缀模式(max_dseq)必须冲完整个前缀:被逐块自身 dseq=max,若按
    // 半量截断它可能未被冲就替换槽位 = 脏块静默丢弃。
    let take = if all || max_dseq.is_some() || list.len() <= DIRTY_THRESHOLD {
        list.len()
    } else {
        list.len() / 2
    };
    // 连续块合并:顺序写(复制文件、解压、日志)在缓存里就是一段连续块号。
    // 逐块 `phys_write` 意味着每 4 KiB 一条**同步** AHCI 命令,TCG 下每条约
    // 1~3ms —— 一次 1 MiB 写要几百条。按 runs 合并成一条命令(受 AHCI
    // PRDT 8 项限制,失败就折半)。
    let mut k = 0usize;
    while k < take {
        let (_, si) = list[k];
        let vol = c.slots[si].as_ref().unwrap().vol as usize;
        let number = c.slots[si].as_ref().unwrap().number;

        let mut run = 1usize;
        while run < WB_BATCH && k + run < take {
            let (_, sj) = list[k + run];
            let Some(e) = c.slots[sj].as_ref() else { break };
            if e.vol as usize != vol || e.number != number + run as u64 {
                break;
            }
            run += 1;
        }

        if run == 1 {
            let data = c.slots[si].as_ref().unwrap().data;
            if !phys_write(vol, number, &data) {
                return Err(());
            }
        } else {
            let mut scratch = WB_SCRATCH.lock();
            for r in 0..run {
                let (_, sr) = list[k + r];
                scratch[r * BLOCK..(r + 1) * BLOCK]
                    .copy_from_slice(&c.slots[sr].as_ref().unwrap().data);
            }
            let mut off = 0usize;
            while off < run {
                let mut span = run - off;
                let mut done = false;
                while span > 0 {
                    if phys_write(
                        vol,
                        number + off as u64,
                        &scratch[off * BLOCK..(off + span) * BLOCK],
                    ) {
                        off += span;
                        done = true;
                        break;
                    }
                    span /= 2;
                }
                if !done {
                    return Err(());
                }
            }
        }

        for r in 0..run {
            let (_, sr) = list[k + r];
            let mut cleared = false;
            if let Some(e) = c.slots[sr].as_mut() {
                if e.vol as usize == vol && e.number == number + r as u64 && e.dirty {
                    e.dirty = false;
                    cleared = true;
                }
            }
            if cleared {
                c.clear_dirty(sr);
            }
        }
        k += run;
    }
    Ok(())
}

fn writeback_locked(c: &mut Cache, all: bool) -> Result<(), ()> {
    writeback_locked_inner(c, all, None)
}

/// 拔盘:丢弃指定卷的全部缓存块。脏块无处可写一并丢弃——
/// 安全拔出请先 eject/unmount(会先 flush)。
pub fn invalidate_vol(vol: usize) {
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    let mut dropped_dirty = 0usize;
    for slot in c.slots.iter_mut() {
        if let Some(e) = slot {
            if e.vol as usize == vol {
                if e.dirty {
                    dropped_dirty += 1;
                }
                *slot = None;
            }
        }
    }
    if dropped_dirty > 0 {
        c.rebuild_dirty();
    }
    drop(c);
    if dropped_dirty > 0 {
        crate::dmesg::log(
            crate::dmesg::LOG_WARN,
            &alloc::format!(
                "[blkcache] unsafe removal, {} dirty blocks dropped",
                dropped_dirty
            ),
        );
    }
}

/// 只把脏块按序回写到设备，**不**发设备级 FLUSH。
///
/// 供 redoxfs 的事务提交屏障使用：它需要的是"写过的块已到达设备"，
/// 与原来写穿语义同级；设备内部缓存的 FLUSH 留给显式 fsync/unmount
/// （`flush()`）去做——每个事务都发一条 ATA FLUSH CACHE 太贵。
pub fn flush_dirty() -> Result<(), ()> {
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    writeback_locked(&mut c, true)
}

/// flush:全部脏块按序回写 + 设备 FLUSH。
pub fn flush() -> Result<(), ()> {
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    writeback_locked(&mut c, true)?;
    drop(c);
    k_flush_cache()
}

/// 快照式 A/B：开始一次系统更新。先给当前已知良好状态打快照，
/// 之后的写入都带新 snap id；失败时 `snap_restore(prev)` 可整体回退。
pub fn boot_update_begin() -> Result<u64, ()> {
    let id = snap_create()?;
    let mut c = CACHE.lock();
    c.boot_prev = id;
    persist_sb_locked(&mut c);
    Ok(id)
}

/// 更新写入完成：给新状态打快照并标记为“待确认”。
/// 启动成功前 `boot_confirm()` 没调用；连续两次启动失败会回退 prev。
pub fn boot_update_commit() -> Result<u64, ()> {
    let id = snap_create()?;
    let mut c = CACHE.lock();
    c.boot_active = id;
    c.boot_pending = id;
    c.boot_tries = 0;
    persist_sb_locked(&mut c);
    Ok(id)
}

/// 用户态启动自检通过后确认当前槽；清掉 pending。
pub fn boot_confirm() -> bool {
    let mut c = CACHE.lock();
    if c.boot_pending == 0 && c.boot_tries == 0 {
        return false;
    }
    c.boot_pending = 0;
    c.boot_tries = 0;
    persist_sb_locked(&mut c);
    true
}

pub fn boot_status() -> (u64, u64, u64, u32) {
    let c = CACHE.lock();
    (c.boot_active, c.boot_prev, c.boot_pending, c.boot_tries)
}

/// 挂载 root FS 前调用：pending 槽每失败一次 tries+1；
/// 连续第二次仍未确认则回退到 prev 快照并清 pending。
pub fn boot_preflight() -> Result<(), ()> {
    let (pending, prev) = {
        let c = CACHE.lock();
        (c.boot_pending, c.boot_prev)
    };
    if pending == 0 {
        return Ok(());
    }
    let tries = {
        let mut c = CACHE.lock();
        c.boot_tries = c.boot_tries.saturating_add(1);
        persist_sb_locked(&mut c);
        c.boot_tries
    };
    if tries >= 2 {
        if prev != 0 {
            snap_restore(prev)?;
        }
        let mut c = CACHE.lock();
        c.boot_active = prev;
        c.boot_pending = 0;
        c.boot_tries = 0;
        persist_sb_locked(&mut c);
        crate::dmesg::log(crate::dmesg::LOG_WARN, "[BOOT] snapshot slot rolled back");
    }
    Ok(())
}

/// 快照创建(强制 flush 后注册)。返回快照 id。
pub fn snap_create() -> Result<u64, ()> {
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    if !c.inited {
        return Err(());
    }
    writeback_locked(&mut c, true)?;
    let id = c.log.next_snap_id;
    if c.log.write_idx >= c.log.cap {
        return Err(()); // 日志满
    }
    c.log.next_snap_id += 1;
    c.active.add(id);
    persist_sb_locked(&mut c);
    Ok(id)
}

/// 快照删除(空间不回收,仅失效)。
pub fn snap_delete(id: u64) -> Result<(), ()> {
    // 只读视图打开期间不能删除该快照（视图需要继续 CoW 保护）。
    if views_contains(id) {
        return Err(());
    }
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    c.active.remove(id);
    persist_sb_locked(&mut c);
    Ok(())
}

/// 快照列表。
pub fn snap_list() -> Vec<u64> {
    let _g = io_gate(usize::MAX);
    let c = CACHE.lock();
    c.active.ids.clone()
}

/// 快照恢复:受影响块按日志回写磁盘,缓存同步;调用方(syscall 层)
/// 随后必须重挂载文件系统(内存世代/分配器状态作废)。
pub fn snap_restore(id: u64) -> Result<(), ()> {
    let _g = io_gate(usize::MAX);
    let mut c = CACHE.lock();
    if !c.inited {
        return Err(());
    }
    let (start, cap) = (c.log.start, c.log.cap);
    // 扫描全部记录,按块收集最早的 snap_id ≥ id 的记录。
    let mut picked: Vec<(u64, u64, [u8; BLOCK])> = Vec::new();
    for r in 0..cap {
        let rb = start + 1 + r * 2;
        let mut hdr = [0u8; BLOCK];
        if !phys_read(0, rb, &mut hdr) {
            return Err(());
        }
        let sid = u64::from_le_bytes(hdr[0..8].try_into().unwrap());
        let blk = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
        if sid < id {
            continue;
        }
        let mut data = [0u8; BLOCK];
        if !phys_read(0, rb + 1, &mut data) {
            return Err(());
        }
        match picked.iter().position(|x| x.1 == blk) {
            None => picked.push((sid, blk, data)),
            Some(pi) if picked[pi].0 > sid => {
                picked[pi].0 = sid;
                picked[pi].2 = data;
            }
            _ => {}
        }
    }
    crate::flight::trace(9, picked.len() as u64);
    // 回滚必须写穿:每个拾取块都直接落盘 + 同步缓存(清脏)。
    // 只改缓存不够——干净块被撞槽逐出时直接丢弃(逐出仅回写脏块),
    // 磁盘上的快照后内容会静默复活。
    for (sid, blk, data) in &picked {
        crate::flight::trace(10, ((*sid as u64) << 32) | (*blk & 0xFFFFFFFF));
        if !phys_write(0, *blk, data) {
            return Err(());
        }
        let slot = slot_of(0, *blk);
        let mut applied = false;
        let mut was_dirty = false;
        if let Some(e) = c.slots[slot].as_mut() {
            // 快照只覆盖根卷:必须同时匹配卷号(0)与块号,否则别的卷的
            // 同号块会被快照内容覆盖(跨卷数据混淆)。
            if e.vol == 0 && e.number == *blk {
                e.data.copy_from_slice(data);
                if e.dirty {
                    e.dirty = false;
                    was_dirty = true;
                }
                applied = true;
            }
        }
        if was_dirty {
            c.clear_dirty(slot);
        }
        if !applied {
            crate::flight::trace(14, *blk);
        }
    }
    writeback_locked(&mut c, true)?;
    drop(c);
    // 回滚落盘后清设备写缓存,保证 restore 对后续读/重启可见。
    k_flush_cache()
}
