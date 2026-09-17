//! zram 瀵繐鍞撮弽绋垮竾缂傗晜鐫滈敍鍫濆З閹浇娅勯幏鐔峰敶鐎涙ɑ鐗宠箛鍐跨礆閵?//!
//! 閺冪姷顥嗛惄?swap閿涙矮绗夊ú鏄忕┈閸栧灝鎮曟い闈涘竾缂傗晛鎮楁す鑽ゆ殌閸愬懏鐗抽崘鍛摠濮圭媴绱濋崶鐐存暪/閹广垹鍙嗛崗銊ユ躬閸愬懎鐡ㄩ崘鍛暚閹存劑鈧?//! - 閹广垹鍤敍姘朵憾閸樺棜绻樼粙瀣閸楃姴灏堕崥宥夈€夐敍鍫ｇ儲鏉?COW/SHM/KSHARED閿涘矂浼╅崗宥呭彙娴滎偄鎶氶幃顒傗敄閿涘绱?
//!   閸樺缂夐崗銉︾潨楠炲爼鍣撮弨鍓у⒖閻炲棗鎶氶敍姹窽E 缂?`PTE_SWAPPED | (slot << 12)`閵?//! - 閹广垹鍙嗛敍姘卞繁妞ょ敻浜?SWAPPED 閺嶅洩顔?閳?濮圭姴褰囬弫鐗堝祦鐟欙絽甯?閳?閸掑棝鍘ょ敮褎浠径宥嗘Ё鐏忓嫨鈧?//! - 鐟欙箑褰傞敍姘▔瀵?sys_swapout(350) / 缂傛椽銆夐崚鍡涘帳婢惰精瑙﹂崥搴㈠床閸戣桨绔存潪顕€鍣哥拠鏇樷偓?//! - 濮圭姳绗傞梽鎰剁窗閹崵澧块悶鍡楁姎閻?1/4閿涘牐鍤︾亸?256 鐢嶇礆閿涘矁绉撮梽鎰珕缂佹繃宕查崙鎭掆偓?
use super::lz4;
use super::{
    leaf_pte_ptr, phys_win, UserPageDir, Vma, VmaKind, PTE_COW, PTE_HUGE, PTE_KSHARED, PTE_NX,
    PTE_PRESENT, PTE_SHM, PTE_USER, PTE_WRITABLE, ADDR_MASK, VMA_EXEC,
};
use crate::pmm::{self, PhysAddr, PAGE_SIZE};
use crate::process::{ProcState, Process};

pub const PTE_SWAPPED: u64 = 1 << 51;
/// SWAPPED 妞ゅ灚鐖ｇ拋甯礄鏉烆垯娆㈡担宥忕礉bit 51閿涘鈧揪TE 缂傛牜鐖滈敍姝歅TE_SWAPPED | (slot << 12)`閵?

const SLOT_COUNT: usize = 2048;
const PASS_LIMIT: usize = 256;
/// 濮ｅ繗鐤嗛幑銏犲毉妞ゅ灚鏆熸稉濠囨閿涘牓浼╅崗宥呭礋濞嗏剝瀵旈柨浣界箖娑斿拑绱氶妴?

#[derive(Clone, Copy)]
struct Slot {
    data: PhysAddr,
    /// 閸樺缂夐弫鐗堝祦閹碘偓閸︺劎澧块悶鍡楁姎閿涘牆宕熺敮褝绱濋崢瀣級閸氬骸绻€妞?< PAGE_SIZE閿涘鈧?
    len: usize,
    in_use: bool,
}

const EMPTY_SLOT: Slot = Slot { data: 0, len: 0, in_use: false };
static mut SLOTS: [Slot; SLOT_COUNT] = [EMPTY_SLOT; SLOT_COUNT];
static mut POOL_FRAMES: usize = 0;
static mut POOL_MAX_FRAMES: usize = 0;

static mut COMP_BUF: [u8; PAGE_SIZE + PAGE_SIZE / 255 + 16] = [0u8; PAGE_SIZE + PAGE_SIZE / 255 + 16];
/// 閸樺缂夋稉瀛樻缂傛挸鍟块敍鍫熷瘮鐞涖劑鏀ｆ稉鑼额攽娴ｈ法鏁ら敍娑㈡饯閹線浼╅崗宥呭敶閺嶅憡鐖ら崢瀣閿涘鈧?

fn pool_ready() {
    unsafe {
        if POOL_MAX_FRAMES == 0 {
            let total = pmm::total_kb() * 1024 / PAGE_SIZE;
            POOL_MAX_FRAMES = (total / 4).max(256);
        }
    }
}

fn alloc_slot() -> Option<u32> {
    unsafe {
        for i in 1..SLOT_COUNT {
            if !SLOTS[i].in_use {
                SLOTS[i].in_use = true;
                return Some(i as u32);
            }
        }
    }
    None
}

pub fn drop_slot(slot: u32) {
/// 鏉╂稓鈻奸柅鈧崙鐑樻闁插﹥鏂佹禒宥夆敆閻ｆ瑥甯囩紓鈺傜潨閻ㄥ嫰銆夐敍鍧抮ee_subtree 閸ョ偞鏁规い浣冦€冮弮鎯扮殶閻㈩煉绱氶妴?/// 閸欘亜顦叉担?in_use 楠炶泛缍婃潻?data 鐢嶇礉娑撳秷袝绾颁即銆夌悰銊︽拱闊偓绱欐い浣冦€冮崡鍐茬殺閺佺繝缍嬮柌濠冩杹閿涘鈧?
    free_slot(slot);
}

fn free_slot(slot: u32) {
    unsafe {
        let i = slot as usize;
        if i < SLOT_COUNT && SLOTS[i].in_use {
            pmm::free_frame(SLOTS[i].data);
            SLOTS[i] = EMPTY_SLOT;
            if POOL_FRAMES > 0 {
                POOL_FRAMES -= 1;
            }
        }
    }
}

pub fn swap_out_pass(procs: &mut [Process]) -> usize {
/// 閹广垹鍤稉鈧潪顔衡偓淇檖rocs` 閻㈣精鐨熼悽銊︽煙閹镐焦婀侀惃鍕箻缁嬪銆冮敍鍫ヤ缉閸忓秹鍣搁崗銉╂敚閿涘鈧?/// 鏉╂柨娲栭張顒冪枂閹广垹鍤い鍨殶閵?
    pool_ready();
    let mut freed = 0usize;
    'outer: for proc in procs.iter() {
        if proc.state != ProcState::Running && proc.state != ProcState::Sleeping {
            continue;
        }
        if !proc.page_dir.is_valid() {
            continue;
        }
        let pd = proc.page_dir;
        for vma in proc.vmas.iter() {
            if freed >= PASS_LIMIT {
                break 'outer;
            }
            // 閸忋劑鍎撮崠鍨倳閻欘剙宕版い闈涙綆閸欘垱宕查崙鐚寸礄Stack 娑?Mmap閿涘鈧倸褰查幑銏♀偓褏鏁?PTE 閺夆€叉
            let mut page = vma.base;
            // 閿涘湧RESENT/USER/閺?COW/SHM/KSHARED/HUGE閿涘绗岄崣顖氬竾缂傗晜鈧勫Ω閸忕偨鈧?
            while page < vma.end {
                if freed >= PASS_LIMIT {
                    break 'outer;
                }
                unsafe {
                // 濮圭姵寮ч敍姘拱鏉烆喕绗夐崘宥嗗床閸戞亽鈧?
                    if POOL_FRAMES >= POOL_MAX_FRAMES {
                        break 'outer;
                    }
                }
                let pte = unsafe { leaf_pte_ptr(pd.phys, page).map(|p| *p) };
                let Some(e) = pte else {
                    page += PAGE_SIZE as u64;
                    continue;
                };
                if e & PTE_PRESENT != 0
                    && e & PTE_USER != 0
                    && e & PTE_COW == 0
                    && e & PTE_SHM == 0
                    && e & PTE_KSHARED == 0
                    && e & PTE_HUGE == 0
                {
                    let frame = e & ADDR_MASK;
                    let src = unsafe { core::slice::from_raw_parts(phys_win(frame), PAGE_SIZE) };
                    // 鐠囪鎶氶崘鍛啇楠炶泛甯囩紓鈹库偓?
                    let clen = unsafe {
                        lz4::compress_max(src, &mut COMP_BUF, COMP_BUF.len())
                    };
                    if clen == 0 || clen >= PAGE_SIZE {
                        page += PAGE_SIZE as u64;
                        }
                        continue; // 娑撳秴褰查崢瀣級閹存牗鏂佹稉宥勭瑓閿涙俺鐑︽潻?
                    if let Some(slot) = alloc_slot() {
                        if let Some(dst) = pmm::alloc_frame() {
                            let d = unsafe {
                                core::slice::from_raw_parts_mut(phys_win(dst), clen)
                            };
                            d.copy_from_slice(unsafe { &COMP_BUF[..clen] });
                            unsafe { SLOTS[slot as usize] = Slot { data: dst, len: clen, in_use: true }; }
                            // 閸忔娊鏁敍姘辨鐠佺増蝎閺佺増宓侀敍鍧塧ta/len閿涘绱濋崥锕€鍨幑銏犲弳鐠囪鍩?data=0 閻ㄥ嫬鐎崷鎯у敶鐎瑰箍鈧?
                            let p = unsafe { leaf_pte_ptr(pd.phys, page) };
                            // 缂?SWAPPED 閺嶅洩顔囬妴?
                            if let Some(pp) = p {
                                unsafe {
                                    *pp = PTE_SWAPPED | ((slot as u64) << 12);
                                    core::arch::asm!(
                                        "invlpg [{0}]",
                                        in(reg) page,
                                        options(nostack)
                                    );
                                }
                                if crate::pmm::dec_refcount(frame) == 0 {
                                // 閺勭姴鐨犲鑼缎掗梽銈忕窗闁帒鍣哄鏇犳暏鐠佲剝鏆熼敍灞界秺闂嗚埖澧犻惇鐔割劀闁插﹥鏂佺敮褋鈧?
                                    pmm::free_frame(frame);
                                }
                                unsafe { POOL_FRAMES += 1; }
                                freed += 1;
                                if freed % 16 == 0 {
                                }
                            } else {
                                unsafe { SLOTS[slot as usize] = EMPTY_SLOT; }
                                // 妞や絻銆冩稉顓⑩偓鏃€绉锋径鎲嬬礄閺嬩胶顏敍澶涚窗閸ョ偞绮撮妴鍌氬帥婢跺秳缍呭Σ鏂ょ礉閸愬秹鍣撮弨鐐拱鐢佲偓?
                                pmm::free_frame(dst);
                            }
                        } else {
                            unsafe { SLOTS[slot as usize] = EMPTY_SLOT; }
                            // 濮圭姴鎶氶崚鍡涘帳婢惰精瑙﹂敍姘亸姘弓閸愭瑥鍙嗛弫鐗堝祦閿涘奔绮庢径宥勭秴閿涘牅绗夊?free_frame(0)閿涘鈧?
                        }
                    }
                }
                page += PAGE_SIZE as u64;
            }
        }
    }
    freed
}

pub fn swap_in(pd: &UserPageDir, virt: u64, pte: u64, writable: bool, exec: bool) -> bool {
/// 閹广垹鍙嗛敍姘承掗崢瀣划婢跺秳绔存い鐐光偓淇檖te` 娑撳搫缍嬮崜宥忕礄SWAPPED閿涘TE 閸婄鈧?/// 婢惰精瑙︽潻鏂挎礀 false閿涘牐鐨熼悽銊︽煙鐠愮喕鐭楃憴锕€褰傞幑銏犲毉閸氬酣鍣哥拠鏇礉閹存牜绮撳銏ｇ箻缁嬪绱氶妴?
    let slot = ((pte >> 12) & 0xFFFF_FFFF) as u32;
    if slot == 0 {
        crate::idt::serial_line("[swap] swap-in: bad slot 0");
        return false;
    }
    let frame = match pmm::alloc_frame() {
        Some(f) => f,
        None => {
            crate::idt::serial_line("[swap] swap-in: alloc failed");
            return false;
        }
    };
    let ok = unsafe {
        let i = slot as usize;
        if i >= SLOT_COUNT || !SLOTS[i].in_use {
            crate::idt::serial_line("[swap] swap-in: bad slot idx");
            pmm::free_frame(frame);
            return false;
        }
        let comp = core::slice::from_raw_parts(phys_win(SLOTS[i].data), SLOTS[i].len);
        let dst = core::slice::from_raw_parts_mut(phys_win(frame), PAGE_SIZE);
        lz4::decompress(comp, dst)
    };
    if !ok {
        crate::idt::serial_line("[swap] swap-in: decompress failed");
        pmm::free_frame(frame);
        return false;
    }
    free_slot(slot);
    let mut flags = PTE_PRESENT | PTE_USER;
    // 閺夊啴妾洪幐?VMA 鐎瑰本鏆ｉ幁銏狀槻閿涙艾褰查崘娆撱€夎箛鍛淬€忛幁銏狀槻 WRITABLE閿涘牅绗夐懗钘夊涧閹稿婀板▎锛勫繁妞?    // 閺勵垵顕版潻妯绘Ц閸愭瑱绱氶敍灞芥儊閸掓瑥鎮楃紒顓炲晸鐟欙箑褰?COW 閸掑棙鏁懓宀冾嚉妞ゅ灚妫?COW 閺嶅洩顔囬敍灞炬殶閹诡喛顫﹂惍鏉戞綎閵?
    if writable {
        flags |= PTE_WRITABLE;
    }
    if !exec {
        flags |= PTE_NX;
    }
    match unsafe { leaf_pte_ptr(pd.phys, virt) } {
        Some(p) => {
            // 鐢嗩潶妞や絻銆冨鏇犳暏閿涙艾绻€妞?inc_refcount閿涘苯鎯侀崚娆撯偓鈧崙?閹广垹鍤弮鎯邦潶閹绘劕澧?
            crate::pmm::inc_refcount(frame);
            // free 婢跺秶鏁ら敍鍫熺暙閻ｆ瑦妫崘鍛啇閿涘绱濈紓娲€夐幆鐗堚偓褍鍨庨柊宥嗗瑏閸掓澘鎮楅崘鍛啇闁挎瑤璐￠妴?
            unsafe {
                *p = flags | frame;
                core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
            }
            true
        }
        None => {
            pmm::free_frame(frame);
            false
        }
    }
}

pub fn pool_stats() -> (usize, usize, usize) {
/// 濮圭姷濮搁幀渚婄礄鐠嬪啳鐦?閹垫挾鍋ｉ悽顭掔礆閿涙俺绻戦崶?(瀹稿弶宕查崙娲€夐弫? 濮圭姴宕伴悽銊ユ姎閺? 濮圭姳绗傞梽?閵?
    pool_ready();
    let mut used_slots = 0usize;
    unsafe {
        for i in 1..SLOT_COUNT {
            if SLOTS[i].in_use {
                used_slots += 1;
            }
        }
        (used_slots, POOL_FRAMES, POOL_MAX_FRAMES)
    }
}
