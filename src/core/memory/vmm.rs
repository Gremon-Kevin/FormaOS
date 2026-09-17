//! Virtual-memory facade. Public VMM APIs remain here; implementations are
//! separated by responsibility so callers need read only the relevant file.

use crate::pmm::{PhysAddr, PAGE_SIZE};
use crate::sync::SpinLock;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU16, Ordering};

// Keep user images above the bootstrap physical mapping and kernel low region.
// User page directories retain low identity mappings for kernel entry code.
pub const USER_BASE: u64 = 0x0000_0001_0000_0000;
pub const USER_STACK: u64 = 0x0000_7FFF_FFFF_0000;
pub const USER_STACK_PAGES: usize = 64;
pub const USER_STACK_GUARD_PAGES: usize = 1;
pub const USER_MAX: u64 = USER_STACK;
pub const USER_MMAP_MAX: u64 = USER_MAX;
pub const KERNEL_BASE: u64 = 0xC000_0000;
pub const PHYS_MAP_BASE: u64 = 0xFFFF_8000_0000_0000;
/// The bootstrap page tables permanently identity-map the first GiB.  Keep
/// metadata and early allocations on this path; higher physical memory uses
/// the sparse high-half direct map below.
pub const BOOTSTRAP_IDENTITY_LIMIT: u64 = 0x4000_0000;
/// Temporary uncached 2 MiB kernel MMIO aperture.
pub const MMIO_WINDOW_BASE: u64 = 0x0000_0000_C000_0000;

#[inline(always)]
pub fn phys_win(phys: PhysAddr) -> *mut u8 {
    if phys < BOOTSTRAP_IDENTITY_LIMIT {
        return phys as *mut u8;
    }
    let page = phys & !(PAGE_SIZE as u64 - 1);
    kernel::ensure_phys_mapping(page);
    (PHYS_MAP_BASE + phys) as *mut u8
}

pub fn kern_pml4_phys() -> PhysAddr {
    (&raw const KERN_PML4) as u64
}

pub const PTE_PRESENT: u64 = 1 << 0;
pub const PTE_WRITABLE: u64 = 1 << 1;
pub(super) const PTE_USER: u64 = 1 << 2;
pub const PTE_PWT: u64 = 1 << 3;
pub const PTE_PCD: u64 = 1 << 4;
pub(super) const PTE_HUGE: u64 = 1 << 7;
pub(super) const PTE_GLOBAL: u64 = 1 << 8; // G bit: not flushed by CR3 writes
pub(super) const PTE_COW: u64 = 1 << 9;
pub(super) const PTE_KSHARED: u64 = 1 << 10;

// -----------------------------------------------------------------------
// VMA 闁告牗妞藉Λ璺ㄦ媼閺夎法绉块柨娑樻綈emand paging 闁汇劌瀚▍鍕箯閻旈攱鍕鹃柛褉鍋撻柛蹇撳暞閺嗙喖骞戦鍡欑
//
// 闁告牕鐏濋幃鏇㈠及閻樿尙娈搁柨娑樻桨map / exec 闁告帗绻傞～鎰板冀閸剛绀嗛柛娆樹簽濞呫儳鎷嬮幏灞剧彄闁归鍠庣亸顖炴⒒閺夋垼瀚欑€点倖妞介妴澶屾偘閵娧勭獥鐟滅増娲栭惇浼存晬瀹€鈧晶鍧楁偠閸℃濮?
// 鐎点倖鍎肩换婊堝礆娴兼惌娴曟繛鍠°値鍟忛梻鍌ゅ櫙缁辨瑧绱撳ú顏傗偓澶愭晬婢跺顦ч柛鎺戞閸樸倝濡存穱鍦 闁告帗顨夐妴鍐及?闁告繍浜欑花娲惞濮橆厼鐝柛锔芥緲濞煎啴宕ラ崼鐔恒€婇柕鍡曠劍濠€浣规媴閺囩喐缍€闂?
// 闁汇劌瀚弫顔界▔閳ь剟寮堕崘銊㈡瀱闁挎稒顒ap 闁告劘灏欓悰濠偽涢埀顒€霉鐎ｃ劉鍋撴担鍝勭箒濡炪倕鐏氶崕濂稿箑瑜嶉崹搴ㄦ煀瀹ュ啠鍋撴担绋挎暥闁?copy 闁稿繑绮岀花鎶芥焾閼恒儳鍙€閻庣懓鍟ㄩ埀?// -----------------------------------------------------------------------
pub const VMA_READ: u32 = 1;
pub const VMA_WRITE: u32 = 2;
pub const VMA_EXEC: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VmaKind {
    Stack,
    /// exec 闁告帗绻傞～鎰版偨閵婏箑鐓曢柡宥呯墳缁辨獖uard 濞戞柨顑勭粭鍌炴晬婢跺牃鍋?
    Mmap,
    // mmap 闁告牕鐏濋幃鏇㈠及閻樿尙娈?/ brk 闁割偄妫欐晶璺ㄤ沪閺囨ǚ鍋?
}

#[derive(Clone, Copy, Debug)]
pub struct Vma {
    /// 页对齐起始地址（含）。
    pub base: u64,
    /// 页对齐结束地址（不含）。
    pub end: u64,
    /// VMA_READ | VMA_WRITE | VMA_EXEC。
    pub prot: u32,
    pub kind: VmaKind,
    /// MAP_SHARED：叶帧跨进程/跨 fork 共享（PTE_SHM），写直达共享帧、
    /// 不 COW。false 为 MAP_PRIVATE（匿名 COW / 文件私有副本语义）。
    pub shared: bool,
    /// 匿名共享对象 id（MAP_SHARED|MAP_ANON 时非零）。同一次匿名共享
    /// mmap 的所有页共享同一 id；fork 后父子 VMA 保留同一 id，缺页懒
    /// 分配时经 anon 共享帧登记表解析到同一物理帧（跨 fork 共享，语义
    /// 等价 POSIX shmem）。文件映射与私有映射为 0。
    pub shm: u64,
}

impl Vma {
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.base && addr < self.end
    }
    pub fn overlaps(&self, start: u64, end: u64) -> bool {
        start < self.end && end > self.base
    }
    pub fn writable(&self) -> bool {
        self.prot & VMA_WRITE != 0
    }
}

/// 插入 VMA，保持按 base 升序；与相邻同 prot/kind 区间合并。区间必须
/// 与现有 VMA 不重叠（调用方先做冲突检查）。
pub fn vma_insert(vmas: &mut Vec<Vma>, vma: Vma) {
    if vma.end <= vma.base {
        return;
    }
    let pos = vmas
        .iter()
        .position(|v| v.base >= vma.end)
        .unwrap_or(vmas.len());
    let mut merged = vma;
    let mut idx = pos;
    // 闁告碍鍨甸幃妤呭触閸繆瀚欓柨娑樼墕閹?kind+prot+shared+shm 闁汇劌瀚ù澶愭焽鐠囨彃闅橀梻鍌濇彧缁辨岸濡?
    while idx < vmas.len()
        && vmas[idx].base == merged.end
        && vmas[idx].kind == merged.kind
        && vmas[idx].prot == merged.prot
        && vmas[idx].shared == merged.shared
        && vmas[idx].shm == merged.shm
    {
        merged.end = vmas[idx].end;
        idx += 1;
    }
    vmas.splice(pos..idx, [merged]);
    if pos > 0 {
    // 闁告碍鍨垫晶鐘诲触閸繆瀚欓柨娑樼墛閺屽﹪宕犲ú顏咃紵濞戞挸绨肩粭鍌涚▔閳ь剚绋夐鍕殬闂傚倸顕ù澶愭焽鐠佸磭鐟柛姘焷瀹告繈鏁嶆径鍫氬亾?
        let prev = &mut vmas[pos - 1];
        if prev.kind == merged.kind
            && prev.prot == merged.prot
            && prev.shared == merged.shared
            && prev.shm == merged.shm
            && prev.end == merged.base
        {
            prev.end = merged.end;
            vmas.remove(pos);
        }
    }
}

/// 返回包含 `addr` 的 VMA（若有）。
pub fn vma_find(vmas: &[Vma], addr: u64) -> Option<&Vma> {
    // 线性扫描即可（进程的匿名区间数量级为个位到几十个）。
    vmas.iter().find(|v| v.contains(addr))
}

/// 区间 [start, end) 是否与任一 VMA 重叠。
pub fn vma_overlaps(vmas: &[Vma], start: u64, end: u64) -> bool {
    vmas.iter().any(|v| v.overlaps(start, end))
}

/// munmap 语义：从 [base, end) 裁剪/删除重叠的 VMA 条目。
pub fn vma_remove_range(vmas: &mut Vec<Vma>, base: u64, end: u64) {
    if end <= base {
        return;
    }
    let mut kept: Vec<Vma> = Vec::new();
    for v in vmas.drain(..) {
        if !v.overlaps(base, end) {
            kept.push(v);
            continue;
        }
        if v.base < base {
            kept.push(Vma { base: v.base, end: base, prot: v.prot, kind: v.kind, shared: v.shared, shm: v.shm });
        }
        if v.end > end {
            kept.push(Vma { base: end, end: v.end, prot: v.prot, kind: v.kind, shared: v.shared, shm: v.shm });
        }
    }
    *vmas = kept;
}
// User shared-memory leaf: fork retains this mapping writable and shared,
// unlike ordinary anonymous/private COW pages.
pub(super) const PTE_SHM: u64 = 1 << 11;
pub(super) const PTE_NX: u64 = 1 << 63;
pub(super) const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

#[repr(align(4096))]
#[derive(Clone, Copy)]
pub(super) struct Table(pub(super) [u64; 512]);

pub(super) static mut KERN_PML4: Table = Table([0; 512]);
pub(super) static mut KERN_PDPT: Table = Table([0; 512]);
pub(super) static mut KERN_PD: Table = Table([0; 512]);
pub(super) static mut PHYS_ROOT_PDPT: Table = Table([0; 512]);
pub(super) static mut MMIO_PD: Table = Table([0; 512]);

/// Global PCID counter. PCIDs 1闁?094 are used for user processes.
/// PCID 0 is reserved for the kernel and for any CR3 load that must flush TLB.
/// PCID 4095 (0xFFF) is reserved by Intel.
static PCID_COUNTER: AtomicU16 = AtomicU16::new(1);

/// Allocate the next available PCID, wrapping around (excluding 0 and 4095).
pub(super) fn alloc_pcid() -> u16 {
    loop {
        let v = PCID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let v = v & 0x0FFF; // keep within 12-bit range
        if v != 0 && v != 0xFFF {
            return v;
        }
    }
}

/// Whether the CPU supports PCID (CPUID.01H:ECX[17]).
pub fn cpu_has_pcid() -> bool {
    // Safety: CPUID is always available on x86_64.
    let ecx: u32;
    unsafe {
        core::arch::asm!(
            "push rbx",
            "cpuid",
            "pop rbx",
            inout("eax") 1u32 => _,
            out("ecx") ecx,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ecx & (1 << 17) != 0
}

/// Enable CR4.PCIDE if the CPU supports it. Called once during boot.
pub fn enable_pcid() {
    if !cpu_has_pcid() {
        return;
    }
    unsafe {
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 |= 1 << 17; // PCIDE
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));
    }
}

/// Whether the CPU supports SMEP (CPUID.07H:EBX[7]).
pub fn cpu_has_smep() -> bool {
    let ebx: u32;
    unsafe {
        core::arch::asm!(
        // rbx 闁?LLVM 濞ｅ洦绻勯弳鈧悗闈涘閻°劑宕抽…鎺旂濞戞挸绉烽崗妯绘媴濠婂嫭鈻旂€殿喖绻戦幖閿嬫媴濠婂嫭娈堕柨娑欐皑閺?push/pop 濞ｅ洦绻冩慨銏ゆ晬?        // 閺夊牊鎸搁崵顓犳導閹峰苯娈伴柣銏犲船閻﹀海鈧稒锚濞呮帡鏁嶉崷鐕M 闁告帒妫濋崢銈夊籍鐠烘亽浜柣鎺戠埣娴尖晛顕ｉ埀?rbx闁挎稑顦埀?
            "push rbx",
            "cpuid",
            "mov {0}, rbx",
            "pop rbx",
            out(reg) ebx,
            inout("eax") 7u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ebx & (1 << 7) != 0
}

/// Enable CR4.SMEP (Supervisor Mode Execution Prevention) if supported.
///
/// 闁轰礁鐗婇悘澶愭晬濮橆剙鏁堕柡宥夋交缁辨PL<3闁挎稑顦版晶鐣屾偘鐏炶偐绉村ù婊冩捣閺併倝骞嬮悜濮愨偓澶愭晬閸?S=1闁挎稑顦卞▓鎴﹀箰閸ワ附濮㈤柡鍐╁劶琚濋柛?page fault闁?/// 闁烩晛鐡ㄧ敮鎾礂閾忣偄绔撮柕鍡楃灱閺併倝骞嬮柨瀣у亾?ROP/JOP 閻犲搫鍟块崺宀勬偨閵婏箑鐓曞纭呭吹閺嗏偓濞寸媴绲块悥婊堝Υ瀹ュ嫮顏辩紒顐ょ帛瑜颁線寮堕崘顔芥〃闁?///
/// SMAP闁挎稑婀慠4.SMAP闁挎稑顦板▓蹇曠磽閹垮嫮绐楅柛鎰噺閻楁娊鎮介妸锕€鐓曢柟椋庢焿缁€澶屾崉椤栨氨绐炵紓?`phys_win` 缂佸鍋撻柣銈呯箲濡惭呬焊閸曨噮鍟忛梻?/// 闁挎稑鐗嗛妵澶愭倿閹壆婀查柛?SMAP闁挎稑顧€缁辨繃鎷呴崱鏇犵煗闁哄牆顦伴弳搴ㄦ倷閸︻厽绾柟鎭掑劥琚欑€殿喗娲滈弫銈夋偨閵婏箑鐓曢柟绋挎喘閹凤繝寮甸鍕伎闂佹彃绻愰鍝ユ媼閳藉懐骞㈢€殿喒鍋撻柛姘煎灠婢?
pub fn enable_smep() {
/// 闂傚洠鍋撻柛蹇撶墕閻ｎ剟骞嬮幇顒夊悁閻犱讲鈧疇瀚欑紓?copy 閻犱警鍨扮欢鐐哄礉?stac/clac闁靛棗鍊介～?docs/SYSTEM-HARDENING.md闁?
    if !cpu_has_smep() {
        crate::err::degrade(
            crate::err::Code::SecSmepUnavail,
            "smep: CPU lacks SMEP, not enabled",
        );
        return;
    }
    unsafe {
        let mut cr4: u64;
        core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
        cr4 |= 1 << 20; // SMEP
        core::arch::asm!("mov cr4, {}", in(reg) cr4, options(nostack, nomem, preserves_flags));
    }
    crate::dmesg::log(crate::dmesg::LOG_INFO, "smep: CR4.SMEP enabled");
}

/// Whether the CPU supports SMAP (CPUID.07H:EBX[20]).
pub fn cpu_has_smap() -> bool {
    let ebx: u32;
    unsafe {
        core::arch::asm!(
        // rbx 闁?LLVM 濞ｅ洦绻勯弳鈧悗闈涘閻°劑宕抽…鎺旂闁?push/pop 濞ｅ洦绻冩慨銏ゆ晬閸繃鍊?cpu_has_smep闁挎稑顦埀?
            "push rbx",
            "cpuid",
            "mov {0}, rbx",
            "pop rbx",
            out(reg) ebx,
            inout("eax") 7u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") _,
            options(nostack, preserves_flags),
        );
    }
    ebx & (1 << 20) != 0
}

/// Whether the CPU supports NX (CPUID.80000001H:EDX[20]).
pub fn cpu_has_nx() -> bool {
    let edx: u32;
    unsafe {
        core::arch::asm!(
        // NX 濞达絽绉村﹢?CPUID.80000001H:EDX[20]闁挎稒鐭燼x/ecx/edx 闁秆冩搐瑜板弶鎷?cpuid 闁?        // 闁哄嫭鍎崇槐锟犲箼瀹ュ嫮绋婇柡浣稿簻缁辨瑩宕ｉ鍛畳 rbx 闁?LLVM 濞ｅ洦绻勯弳鈧悗闈涘閻°劑宕抽…鎺旂闂傚洠鍋撻悷?push/pop 濞ｅ洦绻冩慨銏ゆ晬婢跺牃鍋?
            "cpuid",
            inout("eax") 0x8000_0001u32 => _,
            inout("ecx") 0u32 => _,
            out("edx") edx,
            options(nostack, preserves_flags),
        );
    }
    edx & (1 << 20) != 0
}

pub fn enable_nxe() {
/// 闁告凹鍨抽弫?EFER.NXE闁挎稑鐗撻妴澶嬬▔瀹ュ懎璁查柟绗涘棭鏀藉ù锝呯▌缁辨岸濡撮崒姘暥闁哄秴鎲℃晶宥夊嫉婢跺本鏆忛柟瀵稿厴閵嗗鏁嶉崼鐔哄灲/闁?闁轰胶澧楀畵渚€鏁嶆径瀣灱 PTE_NX闁?/// 闁告瑯浜濆﹢浣圭閿濆洨鍨虫繛鍫ユ涧瑜版煡骞嶈椤㈡垿鏁嶅Ч顤朥 濞戞挸绉甸弫顕€骞愭担绋跨仧濞戞挸锕ユ慨銈夌嵁閸撲焦鍩涚紓渚囧弿缁辨瑦銇勯崗鍝ョ煗闁告瑯鍨辨晶鐣屾偘瀹€瀣閻忕偟鍋ゅ椋庣棯瑜濈槐姘跺Υ?
    if !cpu_has_nx() {
        crate::err::degrade(
            crate::err::Code::SecNxUnavail,
            "nx: CPU lacks NXE, data pages stay executable",
        );
        return;
    }
    let efer = unsafe { crate::percpu::rdmsr(crate::percpu::IA32_EFER) };
    unsafe {
        crate::percpu::wrmsr(crate::percpu::IA32_EFER, efer | (1 << 11)); // NXE
    }
    crate::dmesg::log(crate::dmesg::LOG_INFO, "nx: EFER.NXE enabled");
}

/// SMAP 闁煎疇妫勬慨蹇撐涢埀顒€霉鐎ｂ晝鐟㈤柛鎰－閻°儵鏁嶉崷?-4闁挎稑顦埀?///
pub fn detect_smap() {
/// 濞戞挸绉跺ú鍧楀箳閵夈儲鍎欓柣銏╃厜缁变即宕橀崨顔惧濞寸姴绉撮悺銊╁捶閵婏附娈犻柣鎰贡濞插潡骞掗妷銊愭帒顕ｉ弴鐘虫殢闁活潿鍔嶉崺娑㈠箰閸ヮ剚瀚涢柨娑樼墛濠€顓㈠礂閵娾晛娅ら悗瀛ゃ値鍚€闁挎稑顧€缁辨繄鎷归崫銉ュЁ鐎殿喒鍋撻柛?/// 濞村吋鑹惧﹢顏堝礃閸涱喚澹嬮柟顑挎祰椤旀牠姊婚鐐殢闁规潙鍢查崬瀵糕偓娑櫳戝?#PF闁靛棗鍊搁鍝ユ媼閳ュ磭鏆?copy 閻犱警鍨扮欢鐐烘晬閸х殞ac/clac 閻忓繋娴囬ˉ濠囨晬婢跺﹥鍊甸柨?/// 闁告劕绉垫晶锕€顕ｉ埀?CR4.SMAP闁?
    if !cpu_has_smap() {
        crate::err::degrade(
            crate::err::Code::SecSmapUnavail,
            "smap: CPU lacks SMAP, supervisor reads of user memory stay unchecked",
        );
        return;
    }
    crate::dmesg::log(
        crate::dmesg::LOG_INFO,
        "smap: CPU supports SMAP; deferred until copy paths are audited",
    );
}

#[derive(Clone, Copy)]
pub struct UserPageDir {
    pub phys: PhysAddr,
    /// Process Context Identifier (0 = unassigned / kernel).
    pub pcid: u16,
}

/// Per-process page-table lock stripes (P3).  Page-table writes are
/// serialised per stripe (current pid % PAGE_TABLE_STRIPES) instead of one
/// global lock: distinct processes never contend, and the stripe count
/// bounds worst-case contention for SMP.  Stripe 0 also covers kernel
/// contexts (pid 0).  The global `KMAP_LOCK` for kernel mappings is a P3
/// follow-up when the sparse physical mapper gains its own stripe set.
const PAGE_TABLE_STRIPES: usize = 64;
static PAGE_TABLE_LOCKS: [SpinLock<()>; PAGE_TABLE_STRIPES] =
    [const { SpinLock::new(()) }; PAGE_TABLE_STRIPES];

pub fn with_user_page_tables<R>(f: impl FnOnce() -> R) -> R {
    let stripe = (crate::sched::current_pid() as usize) % PAGE_TABLE_STRIPES;
    let _guard = PAGE_TABLE_LOCKS[stripe].lock();
    let flags: u64;
    unsafe {
        core::arch::asm!("pushfq", "pop {0}", "cli", out(reg) flags);
    }
    let result = f();
    unsafe {
        core::arch::asm!("push {0}", "popfq", in(reg) flags);
    }
    result
}

impl UserPageDir {
    pub const fn invalid() -> Self {
        Self { phys: 0, pcid: 0 }
    }
    pub fn is_valid(&self) -> bool {
        self.phys != 0
    }
}

/// Runs physical page-table writes while the kernel page directory is active.
#[inline(never)]
pub(super) unsafe fn under_kern_pd<R>(f: impl FnOnce() -> R) -> R {
    // Keep all values in compiler-selected registers.  Fixed callee-saved
    // registers are unsafe here: `f` is an ordinary Rust call and LLVM is
    // entitled to use those registers for its own saved state.
    let flags: u64;
    core::arch::asm!(
        "pushfq", "pop {}",
        "cli",
        out(reg) flags,
    );
    let saved: u64;
    core::arch::asm!("mov {}, cr3", out(reg) saved, options(nomem, nostack, preserves_flags));
    let kpml4 = (&raw const KERN_PML4) as u64;
    // Switch to kernel PML4 with NOFLUSH if PCIDE is on.
    let cr4: u64;
    core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nostack, nomem, preserves_flags));
    let kr3 = if cr4 & (1 << 17) != 0 {
        kpml4 | (1u64 << 63) // NOFLUSH | PCID 0
    } else {
        kpml4
    };
    core::arch::asm!(
        "mov cr3, {}",
        in(reg) kr3,
        options(nostack),
    );
    let result = f();
    // Restore the previous CR3. If it had a PCID, restore with NOFLUSH to
    // avoid evicting the user TLB entries we just set up.
    let restore = if cr4 & (1 << 17) != 0 {
        (saved & !0xFFF) | (saved & 0xFFF) | (1u64 << 63) // NOFLUSH | original PCID
    } else {
        saved
    };
    core::arch::asm!(
        "mov cr3, {}",
        in(reg) restore,
        options(nostack),
    );
    core::arch::asm!("push {}", "popfq", in(reg) flags);
    result
}

#[inline(always)]
pub unsafe fn with_kernel_pd<R>(f: impl FnOnce() -> R) -> R {
    under_kern_pd(f)
}

#[inline(always)]
pub(super) fn idx(virt: u64, level: u32) -> usize {
    ((virt >> (12 + 9 * (level - 1))) & 0x1FF) as usize
}

#[path = "vmm_access.rs"]
mod access;
#[path = "vmm_cow.rs"]
mod cow;
#[path = "vmm_kernel.rs"]
mod kernel;
#[path = "vmm_user.rs"]
mod user;
#[path = "lz4.rs"]
mod lz4;
#[path = "swap.rs"]
mod swap;

pub use access::{
    is_user_page_mapped, leaf_pte_ptr, read_user, translate, user_page_entries, write_user,
};
pub use cow::{clone_user_pd, cow_fault, ensure_user_writable, CowResult};
pub use kernel::{
    aperture_phys, init, init_pat, map_kernel_aperture, map_phys_pages, map_physical_range,
    switch_kernel_pd, switch_pd,
};
pub use user::{
    create_user_pd, find_free_user_range, find_random_free_user_range, free_user_pd,
    lazy_alloc_user_page, map_user_frame, map_user_huge_frame, map_user_pages,
    map_user_range_reserve, protect_user_pages, replace_user_frame, unmap_user_pages,
};
pub use swap::{drop_slot, pool_stats, swap_in, swap_out_pass, PTE_SWAPPED};

/// 鐎殿喖鎼崺妤侇殗濡⒈浼傞柣妞绘櫇閹﹪寮伴悩鑼妤犵偞鍎肩换鎴﹀炊?PHYS_MAP_BASE+phys 闁汇劌瀚▍鍕箯閻旈攱鍕鹃柛褉鍋撻柕?/// 濞?phys_win 濞戞挸绉撮幃鎾绘晬鐏炶偐鐟濆ù锝堟硶閺併倖鎷?1 GiB identity 闊浂鍋呭畵搴ㄦ晬濮濄兙entity 濞寸姴鎳庡﹢?
pub fn phys_win_high(phys: PhysAddr) -> *mut u8 {
/// CR3=闁告劕鎳忛悧铏亜娴ｅ啨鈧啴寮懜鍨畳闁轰礁鐗炵槐婵嬫嚀?service_fs 闁?rpc 闁革负鍔庨弫銈夊箣閻ゎ垳绠荤紒瀣儔閵嗗鎮伴妸銈囩憪濞戞挸顑嗛弸鍐箥瑜戦、鎴︽晬?/// identity 闁革附婢樺鍐╁濮橆剙鏅搁柛鎺嶅嵆閺佸﹦鎷犻鐐偓澶愬Υ閸屾粍鏆忛柟瀵稿厴閵嗗鎮?PML4[256] 濞戞挸楠搁崬鎾冀缁嬪灝褰欏ù婊庡亜閹挻绋夐埀顒€螞?/// 濡ゅ倹顭囬顒勫及閻樿尙娈搁柡宥嗗煀缁辨繈宕堕悩鎰佸妰濡ゅ倹顭囬顒勫及閻樿尙娈搁柛锔哄妺閹广垺鎷呴弴姘辩憪濞戞挸顑嗛弸鍐焾閽樺鏆旈柛蹇嬪妸閳?
    let page = phys & !(PAGE_SIZE as u64 - 1);
    kernel::ensure_phys_mapping(page);
    (PHYS_MAP_BASE + phys) as *mut u8
}

/// Map the 2 MiB region containing `phys` into the kernel MMIO aperture.
///
/// Device BARs are commonly above the bootstrap identity map's first GiB.
/// This aperture is intentionally single-purpose: callers must keep the
/// returned mapping alive only while they own their device initialization.
pub fn map_mmio_2m(phys: u64) -> *mut u8 {
    let aligned = phys & !0x1F_FFFF;
    unsafe {
        MMIO_PD.0[0] = aligned | PTE_HUGE | PTE_PCD | PTE_WRITABLE | PTE_PRESENT;
        core::arch::asm!("invlpg [{}]", in(reg) MMIO_WINDOW_BASE, options(nostack, preserves_flags));
    }
    (MMIO_WINDOW_BASE + (phys & 0x1F_FFFF)) as *mut u8
}

// -----------------------------------------------------------------------
// 闁哄倸娲ｅ▎?MAP_SHARED 閻㈩垎鍛寸崜闁稿繐褰夐棅鈺冪磽閹惧磭鎽?
//
// 闁圭鍋撻柡鍫濐槹婵℃悂宕ョ仦鑲╊伇闁哄倸娲ｅ▎銏°亜閸偅衼閻忓繐瀚拹?MAP_SHARED 闁汇劌瀚换妯肩矙鐎ｎ亜褰欏ù婊庡亜閹挻绋夐埀顒勬偋閳哄啯鍊為悽顖嗗秶绀勯柛鎰懅濞叉寧娼忛幘鍛
// 濞?COW闁挎稑顦埀顒€鍊瑰顖炴儎椤旇棄鐦柡鍫濐槸閹舵岸鎯冮崟顏嗩伇濞戞搩浜·鍌涘緞閺嵮呯┛闁汇埄鐓夌槐鐗堟交濞戞埃鏌?unmap 闁告瑯浜崳鎾绩閹规劗绠荤紒瀣儓閸ゆ粌顔忔潏鈺傜暠
// 鐎殿喗娲滈弫銈夋晬瀹€鈧槐锔锯偓娑櫭槐鈺呮偨閵娿倗绠介柣锝嗙懃閹舵岸鏁嶅畝鈧ú鍧楀礆閹峰矈鍤夊銈勭祷椤箓寮伴幆褏纭€闁告劖鐟ュú鏍嵁閼哥數顏搁梻鍕╁€戦埀顒€鍊诲杈ㄣ亜閸忓摜鐟愬☉鎾愁儐閺嬪啯绋夊鍫濆幋
// 闁稿姘ㄩˉ鍡涙儎?IO闁挎稑鏈弲鐘诲棘閸ワ附顐介柛蹇撳綁闂娾晜銇勯棃娑欒含 mmap 闁哄啫鐖奸。鈺傜箙椤愩垹甯犻柨娑欑〒缁憋妇鈧稒眉缁楀菐濡宕欓柨娑樼墕椤旀劙鏌岃箛鏂垮К闁?// 闁归攱甯炵划鐑藉棘閻楀牊衼閻忓繐瀚哥槐婊禢OMEM 闁汇垼绮鹃惃鐔兼偨閵婏附鐓欓弶鐑嗗墲閻ρ囨晬婢舵稓绀夐柛鎰懃濞叉牠鎮芥潏顐ゆ闁活潿鍔嶉弻鐔兼晬閸х殧s_munmap 缂佹稑顧€缁?
// 闁革负鍔岄幎姘跺矗椤忓嫬鈷栫紓鍌涙尭閻°劌顕ｉ弴鐘虫殢闁哄啫澧庣划?redoxfs 閻庣懓鏈崹姘跺Υ?// -----------------------------------------------------------------------
const SHARED_FRAME_CACHE_ENTRIES: usize = 256;

#[derive(Clone, Copy)]
struct SharedFrameEntry {
    node: u64,
    page: u64,
    frame: PhysAddr,
    backend: crate::fs_driver::FsBackend,
    in_use: bool,
}

const EMPTY_SHARED_FRAME: SharedFrameEntry =
    SharedFrameEntry { node: 0, page: 0, frame: 0, backend: crate::fs_driver::FsBackend::Redox, in_use: false };

static SHARED_FRAME_CACHE: SpinLock<[SharedFrameEntry; SHARED_FRAME_CACHE_ENTRIES]> =
    SpinLock::new([EMPTY_SHARED_FRAME; SHARED_FRAME_CACHE_ENTRIES]);

pub fn shared_file_frame_lookup(node: u64, page: u64) -> Option<PhysAddr> {
/// 闁哄被鍎撮妤呭棘閸ワ附顐介柛蹇撳綁闂娾晝鏁缁憋妇鈧稒锕槐浼村川閹存帟鍘弶鈺傛煥濞叉牜鏁缁辨瑧鎷崘顏呮殢闁哄倻鎳撶花鏌ュ箮婵犲倻鏆婇柡鍕Т閻ㄧ姵娼诲☉顫偓澶屾偘閵娿儴瀚?inc_refcount闁挎稑顦埀?
    if node == 0 {
        return None;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    cache
        .iter()
        .find(|e| e.in_use && e.node == node && e.page == page)
        .map(|e| e.frame)
}

pub fn shared_file_frame_insert(
// 登记文件共享帧：占用缓存引用（inc_refcount）。容量满返回 false。
    node: u64,
    page: u64,
    frame: PhysAddr,
    backend: crate::fs_driver::FsBackend,
) -> bool {
    if node == 0 || frame == 0 {
        return false;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && e.node == node && e.page == page) {
        crate::pmm::dec_refcount(frame);
        // 鐎规瓕灏欏▍銉ф媼閺夋寧鍊卞☉鎾亾 (node,page)闁挎稒宀搁崳鎾绩閻愵剚鎷辨繛鍡忊偓鎰佹▼濞达絾鐟у▓鎴濐嚕閺囩姵鏆忛柨娑樼墣閻ㄧ喖鎮介妸锔界厵闁归晲鐒﹀﹢渚€鎳撻崨鏉挎闁伙絾鐟辩槐姘跺Υ?
        return true;
    }
    match cache.iter_mut().find(|e| !e.in_use) {
        Some(slot) => {
            *slot = SharedFrameEntry { node, page, frame, backend, in_use: true };
            crate::pmm::inc_refcount(frame);
            true
        }
        None => false,
    }
}

pub fn shared_file_frame_present(node: u64, page: u64) -> bool {
/// 閻?(node,page) 闁哄嫷鍨伴幆浣圭瀹ュ懏韬紓鍌涙尭閻°劍绋夐銊х濞撴碍绋戦崯鎾诲炊閻愭彃鐏查柡?閻㈩垎鍐ㄦ锭闁告挴鏅濈槐锔锯偓娑櫭槐鈺呮偨?闁挎稑顦埀?
    if node == 0 {
        return false;
    }
    SHARED_FRAME_CACHE
        .lock()
        .iter()
        .any(|e| e.in_use && e.node == node && e.page == page)
}

pub fn shared_file_frame_release(node: u64, page: u64) {
/// 闁告劖鐟ュú鏍触鎼淬垻顏搁梻鍕╁€栧顖炴儎椤旇壈瀚欓梺鎻掞攻閺備胶绱撻幘宕囨憼鐎殿喗娲滈弫銈夊Υ閸屾繄娈堕柣顫妽閺岀喓鎷归悢鑽ょ厬鐎圭寮舵俊鍝ユ暜瑜庨弳鐔煎箲椤旂厧鏅搁柣鈺偳滈埀?
    if node == 0 {
        return;
    }
    let mut cache = SHARED_FRAME_CACHE.lock();
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && e.node == node && e.page == page) {
        let frame = slot.frame;
        slot.in_use = false;
        if crate::pmm::dec_refcount(frame) == 0 {
            unsafe { crate::pmm::free_frame(frame) };
        }
    }
}

pub fn shared_file_frame_snapshot() -> Vec<(u64, u64, PhysAddr, crate::fs_driver::FsBackend)> {
/// 闁哄鐭俊鍥礂閵娾晛鍔ョ紓鍌涙尭閻°劑寮堕敍鍕獥闁挎稑鐗呯欢鐢稿礃濞嗗繑绀€闁规鍋呭鎸庢媴鐠恒劍鏆忛柨娑橆槶閳?
    let cache = SHARED_FRAME_CACHE.lock();
    cache
        .iter()
        .filter(|e| e.in_use)
        .map(|e| (e.node, e.page, e.frame, e.backend))
        .collect()
}

// -----------------------------------------------------------------------
// 闁告牕鐏濋幃?MAP_SHARED 閻㈩垎鍛仮閻犱焦濯介妴鍐晬閸絾纭?fork 闁稿繐褰夐棅鈺呮晬?//
// 闁告牕鐏濋幃鏇㈠礂閸欐﹢鐓╅柡鍕Т閻ㄧ姴鈻介埄鍐╃畳闁哄倸娲ｅ▎銏℃媴?backing闁挎稑鐣簅rk 闁哄啳娉涢惃濠氬嫉椤忓棗绻佸銈囨暩濞堟垶銇勯棃娑欒含闁绘牞娉涢崯鎾诲触鎼粹€虫锭闁哄牆顦遍崺?
// 闁汇劌瀚伴妴澶屾偘閵婏附绠掗柡鍕Т閻ㄧ娀鏁嶅☉妯兼憤缂傚倹妞介妴澶愬籍閹澘顏熼柡鍐Х濞呫儳鎷嬮幏灞烩偓鍐╁濮橆剙鐎婚梺鏉跨Х閸ゆ粌顔忔潏鈺傜暠缂佸鐒﹀﹢浣烘暜瑜濈槐婵嬫偉鐠鸿櫣鎽嶉柛姘閸熸捇宕ラ崟顓熺暠闁?// 闁哄牜鍓濋妴鍐╃?(shm 閻庣數顢婇挅?id, 濡炪倝娼х花顓㈠矗? 濞戞挻妞介弫顓㈡儌閺勫浚鍞?閻犲洢鍎遍崣鈩冪椤愶负鈧銇愰幘鍐差枀閻庣數鎳撶花鏌ユ儍閸曨厼鈷栭柣鐐叉閹?闁?// 闁硅櫕甯掗崹搴ㄦ煀瀹ュ棙顦ч悷娆欑稻閻庝粙宕氶弶鎸庡€卞☉鎾亾閻㈩垎宥囩inc_refcount 闁告艾瀛╁Σ褏浜搁崟鍓佺闁挎稑鑻悿鍕偝閹峰本纭?fork 闁稿繐褰夐棅鈺呮晬瀹€鍐惧殧濞?// 缂佹稑顦悳?POSIX shmem闁?//
// 闁汇垻鍠庨幊锟犲川閵婏附鍩傞柨娑欎亢閵嗗啯銇?*濞戞挸绉电€垫棃寮?*閻㈩垎鍐┛闁活潿鍔夐埀顒佹煛閳ь剚鏌ㄩ幎姘嚕閺囩姵鏆忛柣銏犲船閹洦娼诲☉姘ｆ煠闁哄嫮濮撮惃?PTE 闁归晲鐒﹀﹢渚€鏁嶇仦钘夊伎闂?// unmap 闁?refcount 鐟?0闁靛棔绀侀幎姘辨偖椤愶箑娅為柡鈧幘鍛閻炴稏鍔戦妴宥夊矗?stale闁靛棗鍊借闁哄鍔栧鍌炴嚐閵夈儲鍤掑☉鎿冨弮閵嗗秶鏁濞?
// refcount 鐎规瓕寮撶拹?0闁挎稑鐭侀～瀣▔?miss闁挎稑鐗嗛崹搴ㄦ煀瀹ュ棙鐓€閻㈩垎鍐珯闁哄洤鐡ㄩ弻濠勬偘閵娾斂鈧秹鏁嶆径娑氱闁搞儳濮甸?stale 閻炴稏鍔戦妴宥夊籍?// 閻庡湱鍋ㄩ埀顑挎缁楀鈻旈崟顒傜闁告劕鎳庨悺銊╁Υ閸屾凹鍟囬梺鎻掔箲瀵勭▔閺冣偓濡?stale 婵¤尪濮ゅ鍌炲箯閹烘梻鍗滈柡鍌涙緲閸欌剝绂嶉锔衡偓澶愭晬閸垹绻佸銈勭祷椤绋?ENOMEM
// 闁汇劌瀚惃鐔兼偨閵婏附鐓欓悹渚灠缁剁偤鏁嶆径娑氬耿閻庡湱鍋ゅ顖滄喆閸曨儫渚€鏁嶉崷鏈匴 閻㈩垎鍕建/闁绘粠鍨伴懜鎵磽閹惧啿鏆遍柣銊ュ閸欌剝绂嶉锔衡偓澶愬极鐢喚绀嗛弶鈺傜矊閻剚绂嶆惔鈽嗗晣闂佹彃绻堥埀?// -----------------------------------------------------------------------
const ANON_SHM_CACHE_ENTRIES: usize = 1024;
#[derive(Clone, Copy)]
struct AnonShmEntry {
    shm: u64,
    page: u64,
    frame: PhysAddr,
    in_use: bool,
}

const EMPTY_ANON_SHM: AnonShmEntry = AnonShmEntry { shm: 0, page: 0, frame: 0, in_use: false };

static ANON_SHM_CACHE: SpinLock<[AnonShmEntry; ANON_SHM_CACHE_ENTRIES]> =
    SpinLock::new([EMPTY_ANON_SHM; ANON_SHM_CACHE_ENTRIES]);

static ANON_SHM_NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

pub fn anon_shm_alloc_id() -> u64 {
/// 闁告帒妫濋崢銈嗙▔閳ь剚绋夐鍛厐闁汇劌瀚亸鍫曞触瀹ュ懎褰欏ù婊庡亜椤曨喚鎸?id闁? 濞ｅ洦绻勯弳鈧紓?闂傚牏鍋涚亸鍫曞触瀹ュ懎褰欏ù?闁挎稑顦埀?
    ANON_SHM_NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

// ---- 闁稿繐褰夐棅鈺冣偓鐢殿攰閽栧嫰宕ュ鍛憻婵炲鍔岄崬鐣屾偘椤帞绀凱1闁挎稒宀搁埀顒佹皑閺?DSM 闁稿繐褰夐棅鈺呭礃閸涱厾鎽?API闁?----
const ANON_SHM_NAME_CAP: usize = 32;
// 闁告劕鎳忛悧铏仚閸楃偛袟闁挎稑鐗嗛々?kbdchan闁挎稑銆僶ot 闁哄啳娉涢崹鍗烆嚈閸濆嫬褰欏ù婊庡亜椤曨喚鎸掗垾瀹犲珯婵炲鍔岄崬浠嬪触瀹ュ懐鎽熼柨娑欑〒閺併倝骞嬮柨瀣у亾娓氣偓閳瑰秹宕濋妸锔界疀闁?// 闁圭顦幃鏇犫偓娑欘殕閻擄繝骞?id 闁?attach闁挎稑鏈Λ銈夋閳ь剟鎯岄妷鈺€澹曢柣妞绘櫇閹﹦绱掗崱姘濋柕鍡楀€搁幃鏇犫偓娑欍仦缁楀瞼鎷嬮幆褜妲甸悶娑栧姀琚欓柤甯缁辨壆鎷嬮幆褜妲甸柡?// "缂?+ 闁绘鍩栭埀?闁挎稑鑻崣鈩冪椤愩埄鍤犻悹鐐╁墲濡?闁轰胶澧楀畵渚€鏌呭鏈靛"闁挎稑濂旂花鈺呮嚀閸涱垰顏紒鏂款儍閳?
#[derive(Clone, Copy)]
struct AnonShmName {
    shm: u64,
    name: [u8; 24],
    in_use: bool,
}
const EMPTY_ANON_SHM_NAME: AnonShmName = AnonShmName { shm: 0, name: [0; 24], in_use: false };
static ANON_SHM_NAMES: SpinLock<[AnonShmName; ANON_SHM_NAME_CAP]> =
    SpinLock::new([EMPTY_ANON_SHM_NAME; ANON_SHM_NAME_CAP]);

pub fn anon_shm_name_register(shm: u64, name: &[u8]) -> bool {
/// 濞戞挸鎼崣鈩冪椤愩埄鍤犻悹鐐╁墲閺佺偤宕樼仦鑺ュ€抽悗娑欘殣缁辨瑩宕橀崨顔惧濡炵懓宕慨鈺呭礆濠靛棭娼楅柛鏍ㄧ墬濡炲倻鎷崘顏呮殢闁挎稑顦埀顒€鍊块崳鎼佸触瀹ュ牜娲柣鈺傜墦閳?
    if shm == 0 || name.is_empty() {
        return false;
    }
    let mut t = ANON_SHM_NAMES.lock();
    let n = name.len().min(23);
    if let Some(slot) = t.iter_mut().find(|e| e.in_use && &e.name[..n] == &name[..n]) {
        slot.shm = shm;
        return true;
    }
    if let Some(slot) = t.iter_mut().find(|e| !e.in_use) {
        slot.name[..n].copy_from_slice(&name[..n]);
        slot.shm = shm;
        slot.in_use = true;
        return true;
    }
    false
}

pub fn anon_shm_lookup(name: &[u8]) -> Option<u64> {
/// 闁圭顦幃鏇犫偓娑欘殕閻擄繝骞嶉幆褍褰欏ù婊庡亜椤曨喚鎸?id闁挎稒绋掑﹢顓炩枖閵娿儱鏂€閺夆晜鏌ㄥú?None闁?
    let t = ANON_SHM_NAMES.lock();
    let n = name.len().min(23);
    t.iter()
        .find(|e| e.in_use && &e.name[..n] == &name[..n])
        .map(|e| e.shm)
}

pub fn anon_shm_pages(shm: u64) -> u64 {
/// 闁稿繐褰夐棅鈺冣偓鐢殿攰閽栧嫬顔忛懠顒侇仮閻犱焦澹嗗▓鎴炪亜閸偅娈堕柨娑樼墛鐎?cache 濞戞搩鍘藉〒鑸靛緞?page 缂佷究鍨圭槐?+1闁挎稒绋掑﹢顓㈡儌閺勫浚鍞堕弶鈺傛煥濞?0闁挎稑顦埀?
    let cache = ANON_SHM_CACHE.lock();
    cache
        .iter()
        .filter(|e| e.in_use && e.shm == shm)
        .map(|e| e.page + 1)
        .max()
        .unwrap_or(0)
}


pub fn anon_shm_frame_lookup(shm: u64, page: u64) -> Option<PhysAddr> {
/// 閻熸瑱绲鹃悗浠嬪礌閸喗鍊抽柛蹇撳綁闂娾晜銇勭喊澶岀獥闁告稒鍨濋懙鎴炵▔閺傛寧濮庡ù鐘茬Х椤箑顕ｉ弴鐘虫殢 闁?閺夆晜鏌ㄥú鏍暜瑜濈槐娆戞嫬閸愵亝鏆忛柡?inc_refcount 闁?/// 闁哄嫮濮撮惃鐘绘晬婢舵稓骞㈤柛姘剧畱閸垱娼婚弬鎸庣 None闁挎稑鐗愰惃鐔兼偨閵婏附鐓欓柛鎺戞閸樸倝寮弶鎸庡妤犵偛澧庡▍銉ф媼鐢喚绀嗛柕鍡楀€搁幎?refcount 濞?0 闁?/// stale 闁哄绱曞ú鎵喆閸℃洝绀?miss闁?
    if shm == 0 {
        return None;
    }
    let cache = ANON_SHM_CACHE.lock();
    cache
        .iter()
        .find(|e| e.in_use && e.shm == shm && e.page == page && crate::pmm::get_refcount(e.frame) > 0)
        .map(|e| e.frame)
}

/// 闁谎勬椤斿洭宕犻崹顔藉€抽柛蹇撳綁闂娾晝鏁缁辨瑧鎲伴崱娆愮０闁告艾鐭傞弫顓㈠籍瑜庡顖炴儎椤曞棛绀嗛柕鍡楀€介妴鍐┿亜闁稓鐟濋柟闀愮缁扁晠鎮介…鎺斿耿鐎瑰憡褰冮悺銊╁捶閵娿儲鍊遍梺娆惧枙缁楁牜鏁缁?
pub fn anon_shm_frame_insert(shm: u64, page: u64, frame: PhysAddr) -> bool {
/// 婵炲弶妲掔粚顒勫籍閼稿灚绾柡鍌滃濡倝宕滈娆戠▕闁汇埄鐓夌槐婕祎ale 闁哄啯鍎奸々顐︽儎閺嶃儮鍋撻崒姘煎晣闂佹彃绻戝褎娼婚弬鎸庣 false闁?
    if shm == 0 || frame == 0 {
        return false;
    }
    let mut cache = ANON_SHM_CACHE.lock();
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && e.shm == shm && e.page == page) {
        slot.frame = frame;
        return true;
    }
    if let Some(slot) = cache.iter_mut().find(|e| !e.in_use) {
        *slot = AnonShmEntry { shm, page, frame, in_use: true };
        return true;
    }
    if let Some(slot) = cache.iter_mut().find(|e| e.in_use && crate::pmm::get_refcount(e.frame) == 0) {
    // 闁稿繈鍔嶅褔鏁嶅顒夋Щ闁?stale 婵″弶鏋荤槐娆戞暜瑜嶉崙锟犳煂婵犲啯鏉归柨娑樻湰濞碱垶鎯勯鑺ユ閻庢稒顨嗗Λ銈夊箛韫囧海鐤呴柨娑橆槶閳?
        *slot = AnonShmEntry { shm, page, frame, in_use: true };
        return true;
    }
    false
}
