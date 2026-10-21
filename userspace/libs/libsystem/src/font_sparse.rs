// font_sparse.rs — 按需区间读字体装载器(font.rs 的装载后端;与宿主
// fonttest/src/sparse.rs 同构——2026-10-10 宿主全量 vs 稀疏对照:
// 65535 字形轮廓 + 1.1M cmap 码点 100% 全等)。
//
// 设计(macOS CoreText 式):字体文件**不再整读**。表目录 + cmap +
// CFF 骨架(INDEX 头/偏移数组/charset/FDSelect/FDArray/Private DICT/
// GSubr 数据)启动时读入稀疏缓冲(Noto CJK 实测 ~1.71MB → 现仅 ~0.9MB:
// 各 FD 的 local subr **数据区**也延迟了);CharStrings 数据区(13.98MB)
// 与 local subr 数据区按需 pread——用到哪个字形/哪个 FD 读哪。
// ttf-parser 0.25 的 CFF 路径与此完全匹配(Table::parse 只碰骨架,
// outline 只碰该字形 charstring,local subr 经 FDSelect→FDArray→
// Private 链解析,全部在骨架内)。
//
// 缓冲为匿名 mmap 稀疏零页(sys_mm.rs demand paging:只登记 VMA,
// 物理帧延迟到缺页)——未触碰区间永不驻留,替代整读 16MB + 16MB
// memset 首屏页风暴。写入与 Face 的 &'static 只读切片并存——与
// 文件私有映射的缺页回填同语义(单线程 tty 契约,见 font.rs)。

use core::ops::Range;
use libc::{c_int, c_void, off_t};

extern "C" {
    // libsystem 自身导出的 POSIX 面(动态符号在本 crate 内)。
    // pread = lseek+read+lseek 恢复(impl_x86_64.rs;单线程契约下安全)。
    #[link_name = "pread"]
    fn sys_pread(fd: c_int, buf: *mut c_void, count: usize, offset: off_t) -> isize;
    // 面包屑(write(1) 镜像串口,与 font.rs::trace 同语义;纯 ASCII 不
    // 递归进入字体渲染器)。墙内单调钟已统一走 crate::font::now_ms。
    #[link_name = "write"]
    fn sys_write(fd: c_int, buf: *const c_void, count: usize) -> isize;
}

fn trace(msg: &[u8]) {
    unsafe {
        let _ = sys_write(1, msg.as_ptr() as *const c_void, msg.len());
    }
}

fn trace_num(n: usize) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut v = n;
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    trace(&buf[i..]);
}

// now_ms 统一复用 crate::font::now_ms(2026-10-21 去重:此前两份手抄)。
use crate::font::now_ms;

/// 每拷贝面包屑预算:装载期 ~35 拷贝 + 首批懒窗口;用尽即静默(cjk
/// 全量测试 65535 字形不可刷屏)。单线程契约(Cell 无需原子)。
static TRACE_BUDGET: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(48);

/// [fsio] off=.. len=.. n=.. ms=..:每个真实发起 pread 的拷贝一行。
/// n = 合并后 pread 事务数,ms = 本拷贝墙内耗时——散布骨架的固定
/// 事务开销 vs 字节比例直接可读(2026-10-16 归因仪器)。
fn trace_copy(off: usize, len: usize, preads: usize, ms: u64) {
    if preads == 0 {
        return; // 全命中已载页:零事务,不打
    }
    let budget = TRACE_BUDGET.load(core::sync::atomic::Ordering::Relaxed);
    if budget == 0 {
        return;
    }
    TRACE_BUDGET.fetch_sub(1, core::sync::atomic::Ordering::Relaxed);
    trace(b"[fsio] off=");
    trace_num(off);
    trace(b" len=");
    trace_num(len);
    trace(b" n=");
    trace_num(preads);
    trace(b" ms=");
    trace_num(ms as usize);
    trace(b"\n");
}

// ------------------------------------------------------------------
// I/O 上下文:fd + 稀疏缓冲 + 4K 页已载位图 + 读入字节/事务计数
// ------------------------------------------------------------------

/// 4K 页位图字数:8192 页 × 4K = 32MB(font.rs 的形制上限)。
const PAGES_WORDS: usize = 128;

/// per-FD local subr 表容量。Noto CJK FDArray 实测个位数;超出按形制
/// 异常拒绝装载(不做急读回退——真实字体不会到这里)。
const MAX_FDS: usize = 64;

struct Io {
    fd: c_int,
    buf: *mut u8,
    size: usize,
    /// 4K 页已载位图(位 p = 文件 [p*4096,(p+1)*4096) 已在缓冲)。
    /// copy() 只对缺页的**连续段**发 pread——INDEX 头(2B/1B/偏移数组)、
    /// DICT、表目录这类邻接小读全在少数页内,第二笔起零事务。散布骨架
    /// 实测 ~35 笔 pread → ~8 笔(2026-10-16;每笔固定事务开销主导)。
    pages: [u64; PAGES_WORDS],
    /// 逻辑急读字节(面包屑)
    bytes: usize,
    /// 实际 pread 事务数(面包屑)
    reads: usize,
}

impl Io {
    /// 稀疏缓冲只读视图(读 INDEX 偏移/DICT;与缺页回填同语义)。
    fn view(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.buf, self.size) }
    }
    fn page_test(&self, p: usize) -> bool {
        (self.pages[p >> 6] >> (p & 63)) & 1 == 1
    }
    fn page_set(&mut self, p: usize) {
        self.pages[p >> 6] |= 1 << (p & 63);
    }
    /// 读前扩窗:缺页段的一次 pread 前向扩到该字节数(止于首个已载页/
    /// 文件尾)。交易数是唯一杠杆:redoxfs 每笔事务固定 ~30-60ms
    /// (树走查+单 vCPU 调度往返),字节几乎免费(AHCI 命令层
    /// 0-7ms/128KB,blkcache 已按 128KB 预读)。
    ///
    /// 窗口取 128KiB 而非 1MiB(2026-10-20 复核):内核 sys_read 单段
    /// 上限提到 32KiB(每段一笔事务)后,事务数 ∝ 读字节/32KiB——
    /// 骨架 13 笔请求共 646KiB 分布在 0~450KiB/14.43M/14.73M/15.68M
    /// 四簇:128KiB 窗逐簇覆盖 ≈28 笔(与不扩窗打平,还省 pread 往返);
    /// 1MiB 窗会放大到 ~2.7MiB ≈84 笔,纯伤害。懒字形阶段(每字形
    /// ~213B,散布整个 glyf 区)任何窗宽都收敛到"整文件载入"的等价
    /// 事务数,扩窗保留巨幅合并收益(~3400 笔→~数百笔)。
    /// 多读的只是缓冲里的惰性字节,解析器见到的字节视图与整读全等
    /// (byte-identical 门不破);请求区间外的页在成功后一并标记已载
    /// (位图镜像缓冲真实状态)。
    const READAHEAD_BYTES: usize = 128 * 1024;

    /// [off, off+len) 读满稀疏缓冲对应区间;越界(形制损坏)即失败。
    /// 页粒度去重:命中页零开销,缺页连续段一次 pread 拉满(带读前扩窗)。
    fn copy(&mut self, off: usize, len: usize) -> Option<()> {
        if len == 0 {
            return Some(());
        }
        let end = off.checked_add(len)?;
        if end > self.size {
            return None;
        }
        let t0 = now_ms();
        let p0 = off / 4096;
        let p1 = (end + 4095) / 4096;
        let total_pages = (self.size + 4095) / 4096;
        let mut preads = 0usize;
        let mut p = p0;
        while p < p1 {
            while p < p1 && self.page_test(p) {
                p += 1;
            }
            if p >= p1 {
                break;
            }
            let run = p;
            // 前向扩窗:越过请求区间末页继续吞缺页,直到已载页/窗口
            // 上限/文件尾(位图容量 32MB = 8192 页,双保险钳制)。
            let ra_limit = (run + (Self::READAHEAD_BYTES + 4095) / 4096)
                .min(total_pages)
                .min(PAGES_WORDS * 64);
            p += 1;
            while p < ra_limit && !self.page_test(p) {
                p += 1;
            }
            let roff = run * 4096;
            let rend = (p * 4096).min(self.size);
            let mut done = 0usize;
            while done < rend - roff {
                let dst = unsafe { self.buf.add(roff + done) };
                let n = unsafe {
                    sys_pread(self.fd, dst as *mut c_void, rend - roff - done, (roff + done) as off_t)
                };
                if n <= 0 {
                    return None;
                }
                done += n as usize;
            }
            preads += 1;
            for q in run..p {
                self.page_set(q);
            }
        }
        self.bytes += len;
        self.reads += preads;
        trace_copy(off, len, preads, now_ms().saturating_sub(t0));
        Some(())
    }
}

// ------------------------------------------------------------------
// 大端读取辅助
// ------------------------------------------------------------------

fn u16b(b: &[u8], i: usize) -> Option<u16> {
    Some(((*b.get(i)? as u16) << 8) | *b.get(i + 1)? as u16)
}
fn u32b(b: &[u8], i: usize) -> Option<u32> {
    Some(((*b.get(i)? as u32) << 24)
        | ((*b.get(i + 1)? as u32) << 16)
        | ((*b.get(i + 2)? as u32) << 8)
        | *b.get(i + 3)? as u32)
}
fn intb(b: &[u8], i: usize, n: usize) -> Option<u32> {
    let mut v: u32 = 0;
    for k in 0..n {
        v = (v << 8) | *b.get(i + k)? as u32;
    }
    Some(v)
}

// ------------------------------------------------------------------
// CFF INDEX
// ------------------------------------------------------------------

/// INDEX 结构信息。所有偏移均为文件绝对偏移;数据区通过 ensure_glyph 懒读。
#[derive(Clone, Copy)]
struct IndexInfo {
    count: usize,
    off_size: u8,
    /// INDEX 起始文件偏移(偏移数组位于 [at+3, offsets_end))
    at: usize,
    offsets_end: usize,
    /// 数据区结束(文件绝对)
    data_end: usize,
}

impl IndexInfo {
    /// 第 i 项数据的文件区间(偏移数组已在缓冲中时方可调用)。
    fn obj_range(&self, buf: &[u8], i: usize) -> Option<Range<usize>> {
        if i >= self.count {
            return None;
        }
        let base = self.offsets_end - 1;
        let os = self.off_size as usize;
        let at = self.at + 3;
        let s = base + intb(buf, at + os * i, os)? as usize;
        let e = base + intb(buf, at + os * (i + 1), os)? as usize;
        if e < s {
            return None;
        }
        Some(s..e)
    }
}

/// 读 INDEX 头 + 偏移数组(数据区不动)。count==0 时仅 2 字节。
fn read_index_hdr(io: &mut Io, at: usize) -> Option<IndexInfo> {
    io.copy(at, 2)?;
    let count = u16b(io.view(), at)? as usize;
    if count == 0 {
        return Some(IndexInfo { count, off_size: 0, at, offsets_end: at + 2, data_end: at + 2 });
    }
    io.copy(at + 2, 1)?;
    let off_size = io.view()[at + 2];
    if !(1..=4).contains(&off_size) {
        return None;
    }
    let oe = at + 3 + off_size as usize * (count + 1);
    io.copy(at + 3, oe - (at + 3))?;
    let base = oe - 1;
    let o_last = intb(io.view(), at + 3 + off_size as usize * count, off_size as usize)? as usize;
    let o_first = intb(io.view(), at + 3, off_size as usize)? as usize;
    Some(IndexInfo { count, off_size, at, offsets_end: oe, data_end: base + o_last.max(o_first) })
}

/// 读整个 INDEX(头 + 偏移数组 + 数据区)。用于 Top DICT/GSubr/FDArray/
/// local subr 等结构;CharStrings INDEX 千万不可用本函数。
fn read_index_full(io: &mut Io, at: usize) -> Option<IndexInfo> {
    let ii = read_index_hdr(io, at)?;
    if ii.count > 0 {
        let first = ii.obj_range(io.view(), 0)?.start;
        io.copy(first, ii.data_end - first)?;
    }
    Some(ii)
}

// ------------------------------------------------------------------
// DICT(仅整数操作数;实数按规范跳过)
// ------------------------------------------------------------------

struct DictScan<'a> {
    d: &'a [u8],
    i: usize,
}

impl<'a> DictScan<'a> {
    /// 返回下一个 (operator, 参数个数);参数写入 args。双字节操作数
    /// (12 x)编码为 1200+第二字节(如 ROS=1230、FDArray=1236)。
    fn next_op(&mut self, args: &mut [i64; 8]) -> Option<(u16, usize)> {
        let mut n = 0usize;
        loop {
            let b0 = *self.d.get(self.i)?;
            self.i += 1;
            if b0 <= 21 {
                if b0 == 12 {
                    let b1 = *self.d.get(self.i)?;
                    self.i += 1;
                    return Some((1200 + b1 as u16, n));
                }
                return Some((b0 as u16, n));
            }
            match b0 {
                28 => {
                    args[n] = u16b(self.d, self.i)? as i16 as i64;
                    n += 1;
                    self.i += 2;
                }
                29 => {
                    args[n] = u32b(self.d, self.i)? as i32 as i64;
                    n += 1;
                    self.i += 4;
                }
                30 => {
                    // 实数:双 nibble,直到出现 0xf
                    while let Some(&x) = self.d.get(self.i) {
                        self.i += 1;
                        if (x & 0x0f) == 0x0f || (x >> 4) == 0x0f {
                            break;
                        }
                    }
                }
                32..=246 => {
                    args[n] = b0 as i64 - 139;
                    n += 1;
                }
                247..=250 => {
                    args[n] = (b0 as i64 - 247) * 256 + *self.d.get(self.i)? as i64 + 108;
                    n += 1;
                    self.i += 1;
                }
                251..=254 => {
                    args[n] = -(b0 as i64 - 251) * 256 - *self.d.get(self.i)? as i64 - 108;
                    n += 1;
                    self.i += 1;
                }
                255 => {
                    self.i += 4; // 16.16 定点(约定外,跳过)
                }
                _ => return None, // 22..=27 保留:形制异常
            }
            if n > 8 {
                return None;
            }
        }
    }
}

// ------------------------------------------------------------------
// 装载器
// ------------------------------------------------------------------

/// 装载结果:字形懒读所需的最小状态(fd 常开,缓冲生命期 = 进程)。
pub struct DiskFont {
    fd: c_int,
    buf: *mut u8,
    size: usize,
    /// CharStrings INDEX(头+偏移数组在缓冲中;数据区懒读)
    cs: IndexInfo,
    /// 急读总字节(font.rs 面包屑用)
    pub io_bytes: usize,
    /// 实际 pread 事务数(font.rs 面包屑用)
    pub reads: usize,
    /// 4K 页已载位图(ensure_glyph 与装载期同一机制:缺页段一次 pread)
    pages: [u64; PAGES_WORDS],
    /// 各 FD 的 local subr INDEX(头+偏移数组装载期已入缓冲;数据区
    /// 延迟到该 FD 首个字形经 ensure_glyph 补读)。非 CID 字体用槽 0。
    /// ttf-parser 的 Table::parse 只碰 INDEX 头/偏移(骨架),outline 才
    /// 经 callsubr 解引用数据——补读先于 outline,字节视图与整读全等。
    fd_subrs: [Option<IndexInfo>; MAX_FDS],
    /// 该 FD 的 subr 数据区已补读标记(失败也置位:负缓存,防重试风暴)
    fd_loaded: [bool; MAX_FDS],
    /// FDSelect(仅 CID):(format, 文件偏移)。数据区在骨架内,ensure
    /// 时按 gid 二分查 FD。非 CID 为 None。
    fdsel: Option<(u8, usize)>,
}

impl DiskFont {
    /// 稀疏缓冲只读视图(读 INDEX 偏移;与缺页回填同语义)。
    fn view(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.buf, self.size) }
    }
}

/// 布防稀疏缓冲:表目录 + head/maxp/cmap + CFF 骨架。
/// buf 必须指向尺寸 == file_size 的可写稀疏(匿名 mmap)缓冲;
/// 未读区域保持零页。成功后即可 Face::parse,配合 ensure_glyph
/// 按字形补数据。
pub fn load(fd: c_int, buf: *mut u8, size: usize) -> Option<DiskFont> {
    let mut io = Io { fd, buf, size, pages: [0; PAGES_WORDS], bytes: 0, reads: 0 };
    // 1. sfnt 表目录
    io.copy(0, 12)?;
    let n = u16b(io.view(), 4)? as usize;
    if n == 0 || n > 64 {
        return None;
    }
    let dir_end = 12 + 16 * n;
    io.copy(12, dir_end - 12)?;
    let mut cff = None;
    let mut cmap = None;
    let mut head = None;
    let mut maxp = None;
    for i in 0..n {
        let e = 12 + 16 * i;
        let tag = u32b(io.view(), e)?;
        let off = u32b(io.view(), e + 8)? as usize;
        let len = u32b(io.view(), e + 12)? as usize;
        if off.checked_add(len)? > size {
            return None; // 与 ttf-parser 的 collect_tables 同判定
        }
        match &tag.to_be_bytes() {
            b"CFF " => cff = Some((off, len)),
            b"cmap" => cmap = Some((off, len)),
            b"head" => head = Some((off, len)),
            b"maxp" => maxp = Some((off, len)),
            _ => {}
        }
    }
    let (cff_off, _cff_len) = cff?;

    // 2. 小表 + cmap(整表急读:码点→字形的唯一索引)
    for (off, len) in [head?, maxp?, cmap?] {
        io.copy(off, len)?;
    }

    // 3. CFF 骨架。CFF 头部结构(hdr/Name INDEX/Top DICT/String INDEX/
    // GSubr)全部聚在表首 ~2KB:一次性补入表首 64KB(单 pread),此后
    // 链式小读全部页命中零事务(2026-10-16:链式 2B/1B 级 pread 每笔
    // 都付一次固定 FS 事务开销,是骨架 21s 的主成分)。
    io.copy(cff_off, (64 * 1024).min(size - cff_off))?;
    io.copy(cff_off, 4)?;
    let hdr_size = io.view()[cff_off + 2] as usize;
    if hdr_size < 4 {
        return None;
    }
    let name_idx = read_index_hdr(&mut io, cff_off + hdr_size)?; // ttf-parser 仅 skip,头+偏移即可
    let top_idx = read_index_full(&mut io, name_idx.data_end)?; // Top DICT 极小,全读
    if top_idx.count == 0 {
        return None;
    }
    // 解析 Top DICT(第一份)
    let top_range = top_idx.obj_range(io.view(), 0)?;
    let mut charset = None;
    let mut cs_off = None;
    let mut privd = None;
    let mut fdarray = None;
    let mut fdselect = None;
    let mut has_ros = false;
    {
        let view = io.view();
        let mut scan = DictScan { d: &view[top_range.clone()], i: 0 };
        let mut args = [0i64; 8];
        while let Some((op, n)) = scan.next_op(&mut args) {
            match (op, n) {
                (15, 1) => charset = Some(args[0]),
                (17, 1) => cs_off = Some(args[0]),
                (18, 2) => privd = Some((args[0], args[1])),
                (1230, _) => has_ros = true, // ROS → CID 字体
                (1236, 1) => fdarray = Some(args[0]),
                (1237, 1) => fdselect = Some(args[0]),
                _ => {}
            }
        }
    }
    let cs_off = cs_off? as usize;
    if cs_off == 0 {
        return None;
    }
    // String INDEX(头+偏移)+ Global Subr INDEX(全读,数据供 callgsubr)
    let str_idx = read_index_hdr(&mut io, top_idx.data_end)?;
    let _gsubr = read_index_full(&mut io, str_idx.data_end)?;
    // CharStrings INDEX:只读头+偏移数组(196KB);数据区 13.98MB 懒读
    let cs = read_index_hdr(&mut io, cff_off + cs_off)?;
    if cs.count == 0 {
        return None;
    }
    // charset(CID 字体 glyph→CID;Adobe-Identity 时仅 5B)
    if let Some(ch) = charset {
        let ch = ch as usize;
        if ch > 2 {
            load_charset(&mut io, cff_off + ch, cs.count)?;
        }
    }
    // CID:FDSelect + FDArray + 各 FD 的 Private DICT + local subr INDEX
    // (只读头+偏移;数据区按 FD 懒读,见 DiskFont::fd_subrs)。非 CID:
    // 单 Private 进槽 0。
    let mut fd_subrs = [None; MAX_FDS];
    let mut fdsel = None;
    if has_ros {
        let fds = fdselect? as usize;
        let fda = fdarray? as usize;
        let fds_at = cff_off + fds;
        fdsel = Some((load_fdselect(&mut io, fds_at, cs.count)?, fds_at));
        let fd_idx = read_index_full(&mut io, cff_off + fda)?;
        if fd_idx.count > MAX_FDS {
            return None; // 形制保护:懒表容量外
        }
        for i in 0..fd_idx.count {
            let fd_range = fd_idx.obj_range(io.view(), i)?;
            if let Some((size, poff)) = scan_private_ref(&io.view()[fd_range]) {
                fd_subrs[i] = load_private_and_subrs(&mut io, cff_off, size, poff)?;
            }
        }
    } else if let Some((size, poff)) = privd {
        fd_subrs[0] = load_private_and_subrs(&mut io, cff_off, size, poff)?;
    }
    Some(DiskFont {
        fd,
        buf,
        size,
        cs,
        io_bytes: io.bytes,
        reads: io.reads,
        pages: io.pages,
        fd_subrs,
        fd_loaded: [false; MAX_FDS],
        fdsel,
    })
}

/// charset(format 0/1/2)。
fn load_charset(io: &mut Io, at: usize, glyph_count: usize) -> Option<()> {
    io.copy(at, 1)?;
    let fmt = io.view()[at];
    match fmt {
        0 => {
            let len = 2 * (glyph_count - 1);
            io.copy(at + 1, len)?;
        }
        1 | 2 => {
            let ent = if fmt == 1 { 3 } else { 4 };
            let mut pos = at + 1;
            let mut covered = 0usize;
            while covered < glyph_count - 1 {
                io.copy(pos, ent)?;
                let n_left =
                    if ent == 3 { io.view()[pos + 2] as usize } else { u16b(io.view(), pos + 2)? as usize };
                covered += n_left + 1;
                pos += ent;
                if pos > at + 1 + 4 * glyph_count + 16 {
                    return None; // 形制保护
                }
            }
        }
        _ => return None,
    }
    Some(())
}

/// FDSelect(format 0/3)。返回格式字节(DiskFont 懒读时按 gid 查 FD)。
fn load_fdselect(io: &mut Io, at: usize, glyph_count: usize) -> Option<u8> {
    io.copy(at, 1)?;
    let fmt = io.view()[at];
    match fmt {
        0 => {
            io.copy(at + 1, glyph_count)?;
        }
        3 => {
            io.copy(at + 1, 2)?;
            let nr = u16b(io.view(), at + 1)? as usize;
            let len = 3 * nr + 2; // 末尾 sentinel u16
            io.copy(at + 3, len)?;
        }
        _ => return None,
    }
    Some(fmt)
}

/// Font DICT 中提取 Private DICT 引用 (size, offset)。
fn scan_private_ref(dict: &[u8]) -> Option<(i64, i64)> {
    let mut scan = DictScan { d: dict, i: 0 };
    let mut args = [0i64; 8];
    while let Some((op, n)) = scan.next_op(&mut args) {
        if op == 18 && n == 2 {
            return Some((args[0], args[1]));
        }
    }
    None
}

/// Private DICT(急读)+ 其 local subr INDEX 的**头+偏移数组**。poff 相对
/// CFF 表首。返回该 FD 的 subr INDEX(数据区延迟到 ensure_glyph 首用;
/// 无 local subr 返回 None)。ttf-parser 的 parse 只读 INDEX 头/偏移,
/// outline 执行 callsubr 才解引用数据——补读先于 outline,视图全等。
fn load_private_and_subrs(io: &mut Io, cff_off: usize, size: i64, poff: i64) -> Option<Option<IndexInfo>> {
    if size < 0 || poff < 0 {
        return None;
    }
    let p = cff_off + poff as usize;
    let len = size as usize;
    io.copy(p, len)?;
    // 解析 op 19(local subrs offset,相对 Private DICT 首)
    let mut subr = None;
    {
        let view = io.view();
        let mut scan = DictScan { d: &view[p..p + len], i: 0 };
        let mut args = [0i64; 8];
        while let Some((op, n)) = scan.next_op(&mut args) {
            if op == 19 && n == 1 {
                subr = Some(args[0]);
            }
        }
    }
    if let Some(so) = subr {
        if so >= 0 {
            // 只读 INDEX 头+偏移数组(骨架);数据区按 FD 懒读——
            // Noto CJK SC 的 local subr 数据 852KB,启动期首屏用不到的
            // FD 不再急读(2026-10-16 实测该单笔 pread 20.7s)。
            let ii = read_index_hdr(io, p + so as usize)?; // 头损坏 → 装载失败
            return Some(Some(ii));
        }
    }
    Some(None)
}

// ------------------------------------------------------------------
// 字形懒读
// ------------------------------------------------------------------

/// 按需补入字形 gid 的 charstring 数据(平均 213B)+ 该字形所属 FD 的
/// local subr 数据区(首用一次)。调用方保证每字形至多一次(上层 LRU
/// 缓存位图;负缓存覆盖无字形码点)。
/// 页级补读 = mmap 缺页语义:命中已载页零开销,缺页连续段一次 pread
/// ——邻接字形共享 4K 页(平均 ~19 个/页),冷缓存下 FS 事务数 ~1/19。
pub fn ensure_glyph(df: &mut DiskFont, gid: u32) -> bool {
    let range = match df.cs.obj_range(df.view(), gid as usize) {
        Some(r) => r,
        None => return false,
    };
    let mut io = Io {
        fd: df.fd,
        buf: df.buf,
        size: df.size,
        pages: df.pages,
        bytes: 0,
        reads: 0,
    };
    let mut ok = true;
    if !range.is_empty() {
        ok = io.copy(range.start, range.end - range.start).is_some();
    }
    // FD 的 local subr 数据区懒补(先于 outline:ttf-parser 执行 callsubr
    // 时字节必须已在缓冲;与整读的字节视图全等)。非 CID / gid 越界一律
    // 收敛到槽 0(非 CID 字体的 Private/subr 在槽 0)。
    let fd = fd_of(df, gid as usize).unwrap_or(0);
    if fd < MAX_FDS {
        if let Some(ii) = df.fd_subrs[fd] {
            if !df.fd_loaded[fd] && ii.count > 0 {
                let subr_ok = match ii.obj_range(df.view(), 0) {
                    Some(first) => {
                        let data_end = ii.data_end.max(first.start);
                        io.copy(first.start, data_end - first.start).is_some()
                    }
                    None => false,
                };
                df.fd_loaded[fd] = true; // 失败亦置位(负缓存,防重试风暴)
                if !subr_ok {
                    ok = false;
                }
            }
        }
    }
    df.pages = io.pages;
    ok
}

/// FDSelect 查 gid → FD(format 0 直查;format 3 对 (firstGlyph,fd)
/// 区间二分,sentinel = 字形总数)。数据区均在骨架内,零盘开销。
/// 非 CID / 越界 → None(调用方 unwrap_or(0) 收敛到槽 0)。
fn fd_of(df: &DiskFont, gid: usize) -> Option<usize> {
    let (fmt, at) = df.fdsel?;
    let v = df.view();
    match fmt {
        0 => v.get(at + 1 + gid).map(|&b| b as usize),
        3 => {
            let nr = u16b(v, at + 1)? as usize;
            let sentinel_at = at + 3 + 3 * nr;
            if gid >= u16b(v, sentinel_at)? as usize {
                return None;
            }
            let mut lo = 0usize;
            let mut hi = nr;
            while lo < hi {
                let mid = (lo + hi) / 2;
                if gid < u16b(v, at + 3 + 3 * mid)? as usize {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            if lo == 0 {
                return None;
            }
            Some(v[at + 3 + 3 * (lo - 1) + 2] as usize)
        }
        _ => None,
    }
}
