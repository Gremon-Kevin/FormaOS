//! User page-directory lifecycle and anonymous mappings.

use super::*;
use crate::pmm::{alloc_frame_below, alloc_user_frame, free_frame};

const PAGE_TABLE_LIMIT: u64 = 0x4000_0000;

pub fn create_user_pd() -> Option<UserPageDir> {
    let pml4_phys = alloc_frame_below(PAGE_TABLE_LIMIT)?;
    let created = unsafe {
        under_kern_pd(|| {
            let pml4 = phys_win(pml4_phys) as *mut u64;
            for i in 0..512 {
                *pml4.add(i) = 0;
            }
            let pdpt_phys = match alloc_frame_below(PAGE_TABLE_LIMIT) {
                Some(frame) => frame,
                None => return None,
            };
            let pd_phys = match alloc_frame_below(PAGE_TABLE_LIMIT) {
                Some(frame) => frame,
                None => {
                    free_frame(pdpt_phys);
                    return None;
                }
            };
            let pdpt = phys_win(pdpt_phys) as *mut u64;
            for i in 0..512 {
                *pdpt.add(i) = 0;
            }
            let pd = phys_win(pd_phys) as *mut u64;
            let kpd = (&raw const KERN_PD) as *const u64;
            for i in 0..512 {
                *pd.add(i) = *kpd.add(i) & !PTE_USER;
            }
            *pdpt.add(0) = pd_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            // P6: 闂備胶顭堢换鎰亹婢舵劖顥婇柍鍝勬噹缁€鍐煕濞戝崬鏋ゅ?3-4GiB MMIO 闂備礁鎲￠悧婊呬焊閵娧勵潟婵瀚昉IC 0xFEE0_0000 濠电偠鎻徊鐣岀矓瀹曞洩濮?PML4[0]闂?            // PDPT[3]闂備焦鍓氶崑鍛櫠缁嬬拤O_PD[0x1F7]闂備焦瀵х粙鎴λ囬銏犵劦妞ゆ巻鍋撻柛濠勬嚀椤洭顢涢悙鏉戝壆濡炪倖妫佸畷鐢电不娴犲鐓?supervisor闂備焦瀵х粙鎺楁嚌妤ｅ啫鑸归柟缁㈠枛閸愨偓闂傚倸鐗冮弲婵堢矆閸戞阀L0闂?            // 闂備礁鎲￠悷顖炲垂閻㈠壊鏁婇柡宥庡幗閳锋帗銇勯弴鐐搭棤缂佲偓婢舵劖鐓熸い顐墮婵′粙鏌涢埡鍌滄创妤犵偐鍋撴繛杈剧悼閻℃棃宕箛娑欌拻?闂?#PF闂備焦瀵х粙鎴﹀嫉椤掆偓椤洭濡歌绾惧吋绻濋棃娑氬⒈闁搞倕鍟撮弻锟犲焵椤掑嫮宓侀幖瀛樻尭娴?
*pdpt.add(3) = (&raw const MMIO_PD) as u64 | PTE_WRITABLE | PTE_PRESENT;
            *pml4.add(0) = pdpt_phys as u64 | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
            let kern_pml4 = (&raw const KERN_PML4.0) as *const u64;
            for hi in 256..512 {
                *pml4.add(hi) = *kern_pml4.add(hi) & !PTE_USER;
            }
            Some((pdpt_phys, pd_phys))
        })
    };
    match created {
        Some(_) => {
            Some(UserPageDir { phys: pml4_phys, pcid: super::alloc_pcid() })
        }
        None => {
            free_frame(pml4_phys);
            None
        }
    }
}

/// Return the child table for `index` in a level-`parent_level` table.
///
/// A huge entry has different meaning at each level: a PDPTE maps 1 GiB and
/// must expand into 512 2 MiB PDEs, while a PDE maps 2 MiB and must expand
/// into 512 4 KiB PTEs. Keeping the level explicit prevents accidentally
/// treating a 1 GiB entry as a PTE table.
unsafe fn ensure_table(table_phys: u64, index: usize, parent_level: u32) -> Option<u64> {
    let entry = *(phys_win(table_phys) as *const u64).add(index);
    if entry & PTE_PRESENT != 0 && entry & PTE_HUGE == 0 {
        return Some(entry & ADDR_MASK);
    }
    if entry & PTE_PRESENT != 0 && (parent_level != 3 && parent_level != 2) {
        return None;
    }
    let child = alloc_frame_below(PAGE_TABLE_LIMIT)?;
    let child_table = phys_win(child) as *mut u64;
    if entry & PTE_PRESENT != 0 && entry & PTE_HUGE != 0 {
        let base = entry & ADDR_MASK;
        let (step, child_huge) = if parent_level == 3 {
            (2 * 1024 * 1024, PTE_HUGE)
        } else {
            (PAGE_SIZE as u64, 0)
        };
        // Preserve only flags meaningful on the child entries. The address
        // and HUGE bit belong to the new entry itself.
        let flags = entry & (PTE_WRITABLE | PTE_PWT | PTE_PCD | PTE_NX);
        for page in 0..512 {
            *child_table.add(page) = (base + page as u64 * step)
                | flags | PTE_USER | PTE_KSHARED | PTE_PRESENT | child_huge;
        }
    } else {
        for page in 0..512 {
            *child_table.add(page) = 0;
        }
    }
    *(phys_win(table_phys) as *mut u64).add(index) = child | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
    Some(child)
}

pub fn map_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
    if !pd.is_valid() {
        crate::idt::serial_line("[VMM] user map invalid page directory");
        return false;
    }
    if num_pages == 0 {
        crate::idt::serial_line("[VMM] user map zero pages");
        return false;
    }
    if virt_base % PAGE_SIZE as u64 != 0 {
        crate::idt::serial_line("[VMM] user map unaligned base");
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => {
            crate::idt::serial_line("[VMM] user map span overflow");
            return false;
        }
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => {
            crate::idt::serial_line("[VMM] user map end overflow");
            return false;
        }
    };
    if virt_base < USER_BASE || end > USER_MAX {
        crate::idt::serial_line("[VMM] user map outside user range");
        return false;
    }
    if !unsafe { under_kern_pd(|| range_is_free(pd, virt_base, num_pages)) } {
        crate::idt::serial_line("[VMM] user map occupied range");
        return false;
    }

    let mut mapped = 0;
    for page in 0..num_pages {
        let virt = virt_base + page as u64 * PAGE_SIZE as u64;
        let frame = match alloc_user_frame() {
            Some(frame) => frame,
            None => {
                crate::idt::serial_line("[VMM] user map out of frames");
                return false;
            }
        };
        crate::pmm::inc_refcount(frame);
        let mapped_page = unsafe {
            under_kern_pd(|| {
                let destination = phys_win(frame) as *mut u64;
                for word in 0..PAGE_SIZE / 8 {
                    *destination.add(word) = 0;
                }
                let pml4 = pd.phys;
                let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                    Some(table) => table,
                    None => return false,
                };
                let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                    Some(table) => table,
                    None => return false,
                };
                let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                    Some(table) => table,
                    None => return false,
                };
                *(pt as *mut u64).add(idx(virt, 1)) = frame | PTE_USER | PTE_WRITABLE | PTE_PRESENT;
                true
            })
        };
        if !mapped_page {
            crate::idt::serial_line("[VMM] user map page-table install failed");
            if crate::pmm::dec_refcount(frame) == 0 {
                free_frame(frame);
            }
            if mapped != 0 {
                unmap_user_pages(pd, virt_base, mapped);
            }
            return false;
        }
        mapped += 1;
        unsafe {
            core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
        }
    }
    true
}

pub fn map_user_range_reserve(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
/// 濠电儑绲藉ú锔炬崲閸曨垰姹查柍褜鍓涢埀顒侇問閸犳牜鎹㈤幇顔荤剨闁割偅娲栫憴锔锯偓骞垮劚濡瑨銆栭梺璇茬箰缁绘劗鈧艾鎽滃Σ鎰瀶閸ｂ偓mand paging闂備焦瀵х粙鎴βㄩ埀顒傜磼閸欐ê宓嗙€规洩缍侀、鏃堝礋椤撶姴顦?pml4/pdpt/pd 闂備胶鍎甸弲鈺呭窗閺嶎偆绀婄€广儱娲ｅ▽顏堟煕瀹€瀣洭缂佲偓婢舵劖鐓曟繛鍡楃箳閸╋綁鏌曢崱妤婃Ш闁?/// 濠电偞鍨堕幐绋棵归柨瀣珷闁秆勵殕閸嬬娀鏌涢埄鍐炬畷濠殿喖娴烽埀顒傚仯閸婃牠宕曢懖鈺傚床婵犲﹤鐗嗙粈鍡椕归崗鍏煎剹婵炲瓨娲樼换娑㈠窗鎺抽崐銈夊疮韫囨稒鈷掗柛灞诲€曞▍娆戠磼鏉堛劎鎳呯紒杈ㄦ尭鐓ゆい蹇撳€甸崑鎾村緞閹邦厽娅栨繝銏ｆ硾椤戝棝藝瑜旈弻娑㈠箳閹寸儐妫﹂梺鍛娗滈崐婵囦繆閹绢喖纾兼慨妯稿劙濞寸兘姊洪懖鈺佸付闁哥噥鍋勭叅?mmap 濠电偞鍨堕幐鍝ョ矓閹绢喖鐤柍褜鍓涚槐鎺楀棘濞嗘儳鍓伴悗瑙勬尭濡鍩ユ径鎰唶闁挎繂鍊告禍?/// 闂備胶绮妵娑㈠疾濠靛绠栧┑鐘插閺嗘粎鎲稿畝鈧划顓炵暆閸曨偆鐓戦梺鍓插亝濞插繘鍩€椤掆偓椤﹂亶骞冩导鏉懳╅柍鍨涙櫅娴滈箖鏌￠崒婵勨偓鈧柛? GiB 闂備礁鎼€氼喗鎱ㄩ幘顔藉剭闁绘ê纾々鐑藉箹鏉堝墽鍒版い?1 GiB 闂備胶绮妵娑㈠疾濠靛绠栧┑鐘叉处閳锋梻鈧箍鍎遍幊搴ㄦ偂閸屾粎纾?2 MiB 闂備胶鍎甸弲鈺呭窗閺嶎偆绀婄€广儱娲﹂崑姗€鏌曟繝蹇曞矝闁?
    if !pd.is_valid() {
        return false;
    }
    if num_pages == 0 || virt_base % PAGE_SIZE as u64 != 0 {
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => return false,
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => return false,
    };
    if virt_base < USER_BASE || end > USER_MAX {
        return false;
    }
    unsafe {
        under_kern_pd(|| {
            let mut page = 0usize;
            // 闂?2 MiB 婵犵數鍋涢悧蹇涘极閹间礁鐏虫俊顖濆吹閳?pml4/pdpt/pd 闂佽瀛╃粙鎺楁晪濠电姭鍋撴い蹇撶墛閺咁剟鏌涢锝囩畼闁伙絿鏁哥槐鎺戔槈濮楀棙顎嗙紓浣介哺瀹€鎼佸极瀹ュ憛褏绮?闂佽崵鍋炵粙蹇涘礉鐎ｎ剛绠旂€光偓閸曨偆鐓戦柣鐘烘閸庛倖鎱ㄦ惔锝囩＝闁稿本绋掗妵婵嬫煏閸℃妯€鐎殿噮鍠氶幑鍕惞閸︻厼顦╅梻?
            while page < num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let pml4 = pd.phys;
                let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                    Some(t) => t,
                    None => return false,
                };
                if ensure_table(pdpt, idx(virt, 3), 3).is_none() {
                    return false;
                }
                // 闂佽崵濮撮幖顐︽偪閸モ晜宕查柛鎰靛枛閺嬩胶绱撻崼銏犫枅闁?2 MiB 婵犵數鍋涢悧蹇涖€傞鐐潟婵炲棙鎸婚崕搴亜閺冨洤浜圭紒澶庢硶閳ь剛鎳撻幉陇銇愰崘顏嗙＝闁瑰墽绮弲顒勬倶閻愰潧浜鹃柨鐔村劦濮婂宕堕敐鍛闂傚倷绶￠崑鍛村礉濞嗘挸违濠㈣埖鍔栭弲顒€顭跨捄铏瑰闁?
page += 512 - idx(virt, 1);
            }
            true
        });
    }
    true
}

/// 缂傚倸鍊瑰浠嬪Υ婢舵劕绠氶柣妤€鐗冮崑鎾诡槻闁搞劌閰ｉ弻濠傤吋韫囨洜顦╅梺娲绘娇閸斿秹宕哄☉銏犵畱?#PF 婵炴垶鎸告鎼佸船閹绢喖鍐€?copy 闂佺绻戠划宀€鑺遍幎钘夌閺夊牃鏅滈弳蹇涙煥濞戞﹩妾х紒杈╂珬virt` 闂佽В鍋撻柦妯侯槹闊?VMA
/// 闂佸憡鐗楀钘壩涢崸妤€绀冮柛娑卞枟椤ρ囨煕閹烘垶顥㈤柛妯稿€濆畷鐘诲垂椤旇棄鈧娊鎮介鍡楀暢鐎氭瑥鈹戞径妯轰簻闁告瑥妫欓妵鍕媴閸愶腹鍋撻崘顔嘉ュǎ鍥ㄧ嵁ant_write` 闁荤喐娲戦悞锕傛儑?VMA 闂佸憡鐟崹浼村疮閹剧粯鏅繛鎴娇閳ь剙顦遍幃浼村Ω瑜嶇换浣割熆?
/// 闂佹眹鍔岀€氼喖煤閹峰被浜归柡鍥╁仧濠€鎾煟?ensure_table 闂佺粯绮嶅妯肩磽閹捐违闁稿本绋戦悘鍥煕閺冨倸鏋欑紒缁樺灴瀹?true闂佹寧绋戦悧濠勨偓鍨缁傛帡濡舵径濠冾仧闁荤姴娲﹀ú鏍х暤閸℃稑鐭楁い鏍ュ€楃粈鍡涙煏?

pub fn lazy_alloc_user_page(
    pd: &UserPageDir,
    vmas: &[Vma],
    virt: u64,
    want_write: bool,
) -> bool {
    if !pd.is_valid() || virt < USER_BASE || virt >= USER_MAX {
        return false;
    }
    let vma = match vma_find(vmas, virt) {
        Some(v) => v,
        None => return false,
    };
    if want_write && !vma.writable() {
        return false;
    }
    // 闂備礁鎲￠悧鏇㈡倶濠靛绠?MAP_SHARED闂備焦瀵х粙鎺楁儗椤旂偓顫曟い鎾卞灩缁€鍌炴煕椤愵剙寮烽柟鐑橆殔閸戠娀鏌熼柇锕€澧柛銈嗗浮閺岋綀顦虫俊鍙夊浮椤㈡瑩宕堕浣稿壄闂佸憡娲﹂崑鍕亹濞嗗緷鐟邦煥鎼粹€茬盎闂佺鍩栧畝鎼佸极瀹ュ閱囬柨婵嗘閵?fork 闂備胶顭堢换鎰亹婢舵劖顥婇柍鍝勬噺閺咁剛鈧厜鍋撻柛鎰亾缂?vmm.rs
    let frame = if vma.shared && vma.shm != 0 {
    // 闂備礁鎲￠悧鏇㈡倶濠靛绠栭柡鍥ュ灩缁€鍌炴煕濞嗘劧鑰块柣鎾櫊閺岋綀顦虫俊鍙夊浮椤㈡瑩宕堕埡鍌氫粧濡炪値鍘界敮鐐电矆閸℃稒鐓ユ繛鎴炵懅閳洘绻濋埀顒勵敇閵忕姴绐涢梺鐟扮摠鐢喖宕㈤鍕厱闁圭儤鎸鹃幊鍐煕閵娿儵鍙勯柡灞斤工椤撳ジ宕卞Ο鐓庡笌闂佹眹鍩勯崹搴ㄥ礃椤撶偟褰查梻浣界毇閸曨剦娼″銈嗘煥濞差厽淇婇幘顔肩＜闁绘劖娼欓～锟犳⒑缁嬭法绠扮憸鏉款樀濡懘鍩￠崨顓炲挤闂佺粯顭堢亸娆忊枔閹间焦鐓熼柍杞拌兌閹界娀鎮介娑欏唉鐎规洘宀稿畷鍗炩槈濡缚绁撮梻?
        let page_idx = (virt - vma.base) / PAGE_SIZE as u64;
        match super::anon_shm_frame_lookup(vma.shm, page_idx) {
            Some(shared_frame) => {
                crate::pmm::inc_refcount(shared_frame);
                shared_frame
            }
            None => {
                let fresh = match alloc_user_frame() {
                    Some(f) => f,
                    None => return false,
                };
                // 闂備礁鎲￠悧鏇㈡倶濠靛绠栭柡鍥ュ灩濡﹢鏌℃径瀣嚋濠殿喖閰ｉ悡顐﹀炊瑜庨崵鍥煏閸℃绠伴柕鍡樺浮瀹曘劎鈧稒顭囬妶鈺呮⒑閹稿海鈯曢柣鈥崇M 濠电姰鍨煎▔娑氱矓閸洖鏋侀柕鍫濇处閺嗘粎鎲告惔銊﹀仼妞ゆ劧闄勯崑鈺傜箾閸℃ê濮堥柨娑橆儔瀵爼鍩￠崒婧库偓鎺楁煃鐠囧眰鍋㈢€殿噮鍋婇幃褔宕煎┑鍫涘亰闂備焦瀵х粙鎴︽偋閸℃稑绠氶柛顐犲灪閸嬫牗銇勯幇鍓佸埌閹兼潙锕弻娑㈠箣閻愭番浠㈤梺?
                unsafe {
                // 闂?pattern闂備焦瀵х粙鎴βㄩ埀顒傜磼鏉堛劎绠栫紒瀣槸椤撳ジ宕卞▎妯圭穿闂傚倸鍊稿Λ娆忥耿閸︻厽顫曞ù鐓庣摠閻掑鏌ｅΟ鍝勬毐闁诲繐娲弻鈩冩媴閸濆嫷鏆悗?濠电偛顕刊瀵稿緤閸ф鍋夋繝濠傜墕缁€鍐煕濞戝崬寮鹃柛鐔锋喘濮婃椽骞愭惔锝嗗櫏闁荤姵鍔忛崜婵堢矙婢跺鍎熸繝闈涙噽缁犳岸姊虹拠鈥冲季闁搞劏浜☉鐢告偐瀹割喚鍙鹃棅顐㈡搐椤戝倿宕?
                    let dst = phys_win(fresh) as *mut u64;
                    for word in 0..PAGE_SIZE / 8 {
                        *dst.add(word) = 0;
                    }
                }
                let _ = super::anon_shm_frame_insert(vma.shm, page_idx, fresh);
                // 闂備浇鐨崟顒夋健濡炪倖鏌ㄥú銊╁箖娴兼潙惟闁挎洍鍋撳┑顕呭墴閺岋繝宕橀埡鍌涚€紓浣诡殔椤﹂亶骞夐幘顔煎耿闁哄浄绱曢ˇ鐗堢節閵忊€冲姸缂侇喖澧介幉鎾晝閸屾稒娅栧┑顔矫悘鍫ュ磻閹捐鐒垫い鎺戝缁€宀勬煛瀹ュ繒鐣崇紒鈧€ｎ喗鐓涢柛顐亜婢ц尙绱掔紒姗嗙劷缂侇喗鐟ч埀顒婄秵閸擄箑顭囧畝鍕厸闁割偅绻嶅Σ鎼佹煙閼搁潧鍝洪柡浣哥Ч瀹曞ジ濮€閵忊懣顓㈡煟閻斿摜鎳佺紒韬插€楀Σ鎰攽閸喎鏋?                // vmm.rs 闂備礁鎲￠悧鏇㈡倶濠靛绠栭柡鍥ュ灩缁€鍌炴煕濞嗘劧鑰块柣鎾櫊閺岋綀顦虫俊鍙夊浮椤㈡瑩宕堕埡鍌氫粧闂侀潧顭梽鍕汲閸儲鈷戦柟缁樺俯閻擃厾绱掓潏銊ュ摵濠?
                crate::pmm::inc_refcount(fresh);
                fresh
            }
        }
    } else {
        let fresh = match alloc_user_frame() {
            Some(f) => f,
            None => { crate::idt::serial_line("[LA] fail anon"); return false; }
        };
        unsafe {
        // 闂備礁鎲￠悧鏇㈡倶濠靛绠栭柡鍥ュ灩濡﹢鏌℃径瀣嚋濠殿喖瀛╃换娑㈠箻閾忣偄娈楀┑鐐存綑閸婂潡寮澶婇唶婵犻潧娲ら埀顒€宕埥澶愬箻閹颁胶鍙氱紓浣戒含濞呭儕M 濠电姰鍨煎▔娑氱矓閸洖鏋侀柕鍫濇处閺嗘粎鎲稿澶婄畾闁割偁鍎辩猾宥囨喐瀹ュ鑸归悗鐢电《閸嬫捇宕烽鐕佷户缂備浇椴稿畝鍛婁繆?
            let dst = phys_win(fresh) as *mut u64;
            for word in 0..PAGE_SIZE / 8 {
                *dst.add(word) = 0;
            }
        }
        crate::pmm::inc_refcount(fresh);
        fresh
    };
    let ok = unsafe {
        under_kern_pd(|| {
            let pml4 = pd.phys;
            let pdpt = match ensure_table(pml4, idx(virt, 4), 4) {
                Some(t) => t,
                None => return false,
            };
            let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                Some(t) => t,
                None => return false,
            };
            let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                Some(t) => t,
                None => return false,
            };
            let pte = (pt as *mut u64).add(idx(virt, 1));
            if *pte & super::PTE_SWAPPED != 0 {
                // 闂備胶鎳撶粻宥夊垂瑜版帒鐭楅柛鈩兠欢鐐哄级閸偄浜悮婵嬫⒑?fallthrough 闂備礁鎲＄敮妤佸垔閻ｅ本宕查柡宥庡幗閻撳倻鈧厜鍋撻悗锝庡墰閻涖儲淇婇悙顏勨偓鏇㈠触閳ь剛绱掗鐣屾创鐎?SWAPPED闂備焦瀵х粙鎴︽儔閼测晛鍨濋梺鍨儑閳绘梻鈧箍鍎遍悧鍡涘储鐎涙绠鹃柟鎹愭珪閸ゅ洦绻涢弶鎴濃偓濠氬箟娴兼潙骞㈡繛鍡樺姉閿?
                let e = *pte;
                // 闂備焦瀵х粙鎴︽偋閸涱垱顫曢柣妤€鐗忛埢?GOT/闂佸搫顦弲婊堝蓟閵娿儍娲冀椤撶偞宓嶉梺鍝勵槹鐎笛呭緤?闂?闂備礁婀遍悷鎶藉幢閳哄倹鏉告繝鐢靛仧缁绘繂霉閸ヮ剚鍊?0闂備焦瀵х粙鎴λ囬銏犵劦妞ゆ巻鍋撻柛濠咁嚙鐓ら柛褎顨呯粻鎶芥煏婢跺牆濮€婵炲鐓￠弻鐔肩嵁閸喚浠奸梺鍛婄懃濡繈鐛笟鈧慨鈧柣娆屽亾婵℃彃顭烽弻?
                let (writable, exec) = (vma.writable(), vma.prot & VMA_EXEC != 0);
                if crate::pmm::dec_refcount(frame) == 0 {
                    unsafe { free_frame(frame) };
                }
                return super::swap_in(pd, virt, e, writable, exec);
            }
            if *pte & PTE_PRESENT != 0 {
                if crate::pmm::dec_refcount(frame) == 0 {
                // 缂傚倷鐒﹀濠氬磻閻愬搫鐒垫い鎴ｆ硶缁涘繒绱掗崣妯哄祮鐎规洩缍侀弫鍌滄崉椤垳绱樺┑鐐村灦閹尖晜绂嶉敐澶嬪剹闁诡垎灞芥闂佸憡娲﹂崑鍕吹閹烘垟鏀藉鑸得禍婊堟煙閼搁潧鍝洪柛銊╃畺瀵剛鎮伴垾鍏呭闂佸搫鍟悧鍡椻枍閻愮儤鐓涢柍褜鍓熼幃娆擃敆娴ｇ懓顏伴梺姹囧焺閸ㄥ骸顓奸崶鈺婃Х濠电姰鍨煎▔娑氱矓閸洖鏋侀柕鍫濐槹閸嬫繈鏌ｅΔ鈧悧鍡涙倶閸ヮ剚鐓熼柕濞垮劚椤忋儵鏌?
                    unsafe { free_frame(frame) };
                }
                return true;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if vma.writable() {
                flags |= PTE_WRITABLE;
            }
            if vma.shared {
                // MAP_SHARED 闂備礁鎲￠悧鏇㈡倶濠靛绠栭柡鍥╁枂娴滄粎鐥弶娆炬Ш缂佹劖銆嶵E_SHM 闂備礁鎼粔鏉懨洪埡鍜佹晩闁搞儯鍔嶆刊?fork 闂備礁鎼崯鍐测枖濞戞嚎浜归柛鎾楀嫭娈伴悷婊冪灱閹广垹顫濈捄铏诡唶婵炶揪绲块…鍫ｃ亹濞嗗緷?                // 闂備焦瀵х粙鎴濐焽瀵攷ne_subtree 闂?PTE_SHM 濠电偞鍨堕幐鍝ョ矓閸洘鍋?COW 濠?inc_refcount闂備焦瀵х粙鎴βㄩ埀顒傜磼?
                // 闂備礁鎲￠崝鏍偡瑜嶇叅闁圭瀛╃紞鍥煙椤栧棗鍟紞鎴炵箾鐎涙鐭ら柛瀣楠炲骸顫濋懜鍨珫閻庡厜鍋撻柍褜鍓熷畷鍝勎旈崘锝呬壕婵炴垶鐟ユ慨宀€绱掔紒姗嗙劷缂侇喗鐟ч埀顒婄秵娴滎亪宕曢弴鐔稿弿婵犻潧瀚埀顒佹礉閵囨劙鎳犻浣告瀭婵炶揪绲块。浠嬪磻?
flags |= PTE_SHM;
            }
            if vma.prot & VMA_EXEC == 0 {
                flags |= PTE_NX;
            }
            *pte = frame | flags;
            true
        })
    };
    if !ok {
        if crate::pmm::dec_refcount(frame) == 0 {
            unsafe { free_frame(frame) };
        }
        return false;
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// Map an existing physical frame into a previously unmapped user page.
/// The caller owns one reference to `frame`; this mapping takes an additional
/// reference which is released by `unmap_user_pages` or address-space teardown.
pub fn map_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
    {
        return false;
    }
    let installed = unsafe {
        under_kern_pd(|| {
            if !range_is_free(pd, virt, 1) {
                return false;
            }
            let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) {
                Some(table) => table,
                None => return false,
            };
            let pdt = match ensure_table(pdpt, idx(virt, 3), 3) {
                Some(table) => table,
                None => return false,
            };
            let pt = match ensure_table(pdt, idx(virt, 2), 2) {
                Some(table) => table,
                None => return false,
            };
            // Shared-memory mappings are writable by design; otherwise the
            // first user store is misclassified as a COW fault.
            let mut flags = PTE_USER | PTE_PRESENT | PTE_WRITABLE | PTE_SHM;
            if !executable {
                flags |= PTE_NX;
            }
            *(pt as *mut u64).add(idx(virt, 1)) = frame | flags;
            crate::pmm::inc_refcount(frame);
            true
        })
    };
    if installed {
        true
    } else {
        false
    }
}

/// Map an existing 2-MiB-aligned physical extent as a writable shared user
/// huge page. The mapping takes one PMM reference per 4-KiB constituent frame.
pub fn map_user_huge_frame(pd: &UserPageDir, virt: u64, frame: u64) -> bool {
    const HUGE: u64 = 2 * 1024 * 1024;
    if !pd.is_valid() || virt % HUGE != 0 || frame % HUGE != 0 || virt < USER_BASE || virt + HUGE > USER_MAX { return false; }
    let installed = unsafe { under_kern_pd(|| {
        if !range_is_free(pd, virt, 512) { return false; }
        let pdpt = match ensure_table(pd.phys, idx(virt, 4), 4) { Some(table) => table, None => return false };
        let pdt = match ensure_table(pdpt, idx(virt, 3), 3) { Some(table) => table, None => return false };
        let pde = (pdt as *mut u64).add(idx(virt, 2));
        if *pde & PTE_PRESENT != 0 { return false; }
        *pde = frame | PTE_USER | PTE_WRITABLE | PTE_SHM | PTE_HUGE | PTE_PRESENT | PTE_NX;
        for page in 0..512 { crate::pmm::inc_refcount(frame + page * PAGE_SIZE as u64); }
        true
    }) };
    if installed { unsafe { core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack)); } }
    installed
}

/// Atomically replace a user leaf mapping with an existing physical frame.
/// This is used by the ELF page cache after a private loader page has been
/// populated.  It must not be expressed as unmap followed by map: the old
/// mapping may sit below an inherited huge PDE, and a transient hole makes
/// the replacement depend on inconsistent range classification.
pub fn replace_user_frame(pd: &UserPageDir, virt: u64, frame: u64, executable: bool) -> bool {
    if !pd.is_valid()
        || virt % PAGE_SIZE as u64 != 0
        || virt < USER_BASE
        || virt >= USER_MAX
        || frame & (PAGE_SIZE as u64 - 1) != 0
    {
        return false;
    }
    let replaced = unsafe {
        under_kern_pd(|| {
            let pdpt = ensure_table(pd.phys, idx(virt, 4), 4)?;
            let pdt = ensure_table(pdpt, idx(virt, 3), 3)?;
            let pt = ensure_table(pdt, idx(virt, 2), 2)?;
            let pte_ref = (pt as *mut u64).add(idx(virt, 1));
            let previous = *pte_ref;
            if previous & PTE_PRESENT == 0 || previous & PTE_KSHARED != 0 {
                return None;
            }
            let mut flags = PTE_USER | PTE_PRESENT;
            if !executable {
                flags |= PTE_NX;
            }
            *pte_ref = frame | flags;
            crate::pmm::inc_refcount(frame);
            Some(previous & ADDR_MASK)
        })
    };
    let Some(previous) = replaced else {
        return false;
    };
    if crate::pmm::dec_refcount(previous) == 0 {
        free_frame(previous);
    }
    unsafe {
        core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
    }
    true
}

/// Find the first page-aligned unmapped range in a user address space.
///
/// Callers keep ownership by mapping the returned range before releasing the
/// process-table lock. `hint` is only a placement preference, never an ABI.
pub fn find_free_user_range(
    pd: &UserPageDir,
    hint: u64,
    num_pages: usize,
    limit: u64,
) -> Option<u64> {
    if !pd.is_valid() || num_pages == 0 || limit > USER_MAX {
        return None;
    }
    let bytes = (num_pages as u64).checked_mul(PAGE_SIZE as u64)?;
    let mut page = hint.max(USER_BASE);
    page = (page + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1);
    while page.checked_add(bytes)? <= limit {
        let mut offset = 0usize;
        while offset < num_pages
            && !is_user_page_mapped(pd, page + offset as u64 * PAGE_SIZE as u64)
        {
            offset += 1;
        }
        if offset == num_pages {
            return Some(page);
        }
        page = page.checked_add((offset as u64 + 1) * PAGE_SIZE as u64)?;
    }
    None
}

/// Choose a randomized page-aligned free range. The seed generation is kept
/// inside the kernel so all user mappings share one replaceable entropy path.
pub fn find_random_free_user_range(
    pd: &UserPageDir,
    lower: u64,
    num_pages: usize,
    limit: u64,
) -> Option<u64> {
    if !pd.is_valid() || num_pages == 0 || lower < USER_BASE || limit > USER_MAX {
        return None;
    }
    let bytes = (num_pages as u64).checked_mul(PAGE_SIZE as u64)?;
    let floor = (lower + PAGE_SIZE as u64 - 1) & !(PAGE_SIZE as u64 - 1);
    let ceiling = limit.checked_sub(bytes)?;
    if ceiling < floor {
        return None;
    }
    let slots = ((ceiling - floor) / PAGE_SIZE as u64).checked_add(1)?;
    let seed = crate::entropy::next_u64()?;
    let hint = floor.checked_add((seed % slots) * PAGE_SIZE as u64)?;
    find_free_user_range(pd, hint, num_pages, limit)
        .or_else(|| find_free_user_range(pd, floor, num_pages, hint))
}

unsafe fn range_is_free(pd: &UserPageDir, virt_base: u64, num_pages: usize) -> bool {
    for page in 0..num_pages {
        let virt = virt_base + page as u64 * PAGE_SIZE as u64;
        let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
        if e4 & PTE_PRESENT == 0 {
            continue;
        }
        let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(idx(virt, 3));
        if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
            continue;
        }
        let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
        if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
            continue;
        }
        let pte = *(phys_win(e2 & ADDR_MASK) as *const u64).add(idx(virt, 1));
        // KSHARED pages are still occupied virtual addresses. Treating them
        // as free lets anonymous mmap overlap live loader buffers and causes
        // later user copies to fault on an apparently unrelated address.
        if pte & PTE_PRESENT != 0 {
            return false;
        }
    }
    true
}

pub fn unmap_user_pages(pd: &UserPageDir, virt_base: u64, num_pages: usize) {
    unsafe {
        under_kern_pd(|| {
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *mut u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                let e3 = *(phys_win(e4 & ADDR_MASK) as *mut u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    continue;
                }
                let e2 = *(phys_win(e3 & ADDR_MASK) as *mut u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue;
                }
                if e2 & PTE_HUGE != 0 {
                    // Low identity huge PDEs are inherited kernel mappings.
                    // Only huge shared-memory leaves own PMM references.
                    if e2 & PTE_SHM == 0 { continue; }
                    // Huge mappings are only removed as whole 2-MiB ranges.
                    if virt & (2 * 1024 * 1024 - 1) != 0 { continue; }
                    * (phys_win(e3 & ADDR_MASK) as *mut u64).add(idx(virt, 2)) = 0;
                    let frame = e2 & ADDR_MASK;
                    for part in 0..512 {
                        let phys = frame + part * PAGE_SIZE as u64;
                        if crate::pmm::dec_refcount(phys) == 0 { free_frame(phys); }
                    }
                    continue;
                }
                let pte_ref = (phys_win(e2 & ADDR_MASK) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue;
                }
                *pte_ref = 0;
                let frame = pte & ADDR_MASK;
                if crate::pmm::dec_refcount(frame) == 0 {
                    free_frame(frame);
                }
            }
        });
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
        }
    }
}

/// Apply the final leaf-page permissions after an ELF image has been
/// relocated. Read access is implicit on x86_64; this controls write and NX.
pub fn protect_user_pages(
    pd: &UserPageDir,
    virt_base: u64,
    num_pages: usize,
    writable: bool,
    executable: bool,
) -> bool {
    if !pd.is_valid() || num_pages == 0 || virt_base % PAGE_SIZE as u64 != 0 {
        return false;
    }
    let span = match (num_pages as u64).checked_mul(PAGE_SIZE as u64) {
        Some(v) => v,
        None => return false,
    };
    let end = match virt_base.checked_add(span) {
        Some(v) => v,
        None => return false,
    };
    if virt_base < USER_BASE || end > USER_MAX {
        return false;
    }
    // A writable COW mapping must first become private. Re-enabling PTE_W on
    // the shared frame would let one process mutate its sibling's memory.
    // Non-COW pages need no pre-condition: mprotect itself controls the
    // permission bits (including read-only -> writable transitions). Pages
    // with no leaf PTE yet (demand-paging reserve) are skipped: their
    // permissions are decided by the VMA at fault time.
    if writable {
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            let pte = unsafe { under_kern_pd(|| leaf_pte_ptr(pd.phys, virt).map(|p| *p)) };
            match pte {
                Some(e) if e & PTE_PRESENT != 0 && e & PTE_USER != 0 => {
                    if e & PTE_COW != 0 && cow_fault(pd, virt) != CowResult::Resolved {
                        return false;
                    }
                }
                _ => {}
            }
        }
    }
    unsafe {
        under_kern_pd(|| {
            for page in 0..num_pages {
                let virt = virt_base + page as u64 * PAGE_SIZE as u64;
                let e4 = *(phys_win(pd.phys) as *const u64).add(idx(virt, 4));
                if e4 & PTE_PRESENT == 0 {
                    continue;
                }
                let e3 = *(phys_win(e4 & ADDR_MASK) as *const u64).add(idx(virt, 3));
                if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
                    return false;
                }
                let e2 = *(phys_win(e3 & ADDR_MASK) as *const u64).add(idx(virt, 2));
                if e2 & PTE_PRESENT == 0 {
                    continue; // demand-paging reserve: no PT yet, VMA governs
                }
                if e2 & PTE_HUGE != 0 {
                    return false;
                }
                let pte_ref = (phys_win(e2 & ADDR_MASK) as *mut u64).add(idx(virt, 1));
                let pte = *pte_ref;
                if pte & PTE_PRESENT == 0 {
                    continue; // demand-paging reserve: VMA governs fault-time perms
                }
                if pte & PTE_KSHARED != 0 {
                    return false;
                }
                let mut flags = pte;
                if writable {
                    flags |= PTE_WRITABLE;
                } else {
                    flags &= !PTE_WRITABLE;
                }
                if executable {
                    flags &= !PTE_NX;
                } else {
                    flags |= PTE_NX;
                }
                *pte_ref = flags;
            }
            true
        })
    }
    .then(|| {
        for page in 0..num_pages {
            let virt = virt_base + page as u64 * PAGE_SIZE as u64;
            unsafe {
                core::arch::asm!("invlpg [{0}]", in(reg) virt, options(nostack));
            }
        }
    })
    .is_some()
}

unsafe fn free_subtree(table_phys: u64, level: u32) {
    let table = phys_win(table_phys) as *const u64;
    for index in 0..512 {
        if level == 4 && index >= 256 {
            continue;
        }
        let entry = *table.add(index);
        if entry & PTE_PRESENT == 0 {
        // SWAPPED 濠碉紕鍋戦崐妤呫€傞鐐潟婵炲棙鎸搁崒銊╂倵閿濆骸澧扮紒杈ㄧ閹便劑宕烽鐐╂瀰闂佸疇顫夐〃濠囧箖閹€鏋庢繛鍡樺灩椤? 闁荤喐绮庢晶妤冩暜閻旂儤宕查柡鍥╁€ｉ敐澶婄闁圭儤姊婚幉鍧楁⒑閸涘⊕顏堫敄閸モ晝纾藉鑸靛姇閺嬩線鏌ｅΔ鈧悧鍡欑矈閿曞倹鍋ㄦい鏍ф缁夊墎绮堟径濠庢富闁靛牆瀚粊鐑芥煏閸℃鏆ｇ€规洩绻濆畷姗€鎳犻渚囧晥闂備浇妗ㄩ懗鍓佹崲濠靛牏绀婇悗锝庡枟閻撳倸鈹戦悩鎻掓殲闁哄缍婇弻?
            if entry & PTE_SWAPPED != 0 {
                let slot = ((entry >> 12) & 0xFFFF_FFFF) as u32;
                crate::vmm::drop_slot(slot);
            }
            continue;
        }
        if entry & PTE_KSHARED != 0 {
            continue;
        }
        if entry & PTE_HUGE != 0 {
            // User page directories inherit kernel identity huge mappings.
            // They have no PTE_SHM marker and must never be returned to PMM.
            if level == 2 && entry & PTE_SHM != 0 {
                let base = entry & ADDR_MASK;
                for page in 0..512 {
                    let frame = base + page * PAGE_SIZE as u64;
                    if crate::pmm::dec_refcount(frame) == 0 { free_frame(frame); }
                }
            }
            continue;
        }
        let child = entry & ADDR_MASK;
        if level == 1 {
            if crate::pmm::dec_refcount(child) == 0 {
                free_frame(child);
            }
        } else {
            free_subtree(child, level - 1);
            free_frame(child);
            crate::pmm::count_table_page(-1);
        }
    }
}

pub fn free_user_pd(pd: &UserPageDir) {
    if !pd.is_valid() {
        return;
    }
    unsafe {
        under_kern_pd(|| free_subtree(pd.phys, 4));
    }
    free_frame(pd.phys);
    crate::pmm::count_table_page(-1);
}
