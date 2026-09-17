// -----------------------------------------------------------------------
use super::setup::InterruptFrame;
use crate::println;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

// Crash dump helper
// -----------------------------------------------------------------------
// --- Minimal COM1 serial output for crash dumps ---------------------------
// Self-contained (no heap / no VGA / no CR3 dependency) so the panel survives
// even when the faulting context has a broken page table. QEMU is launched
// with `-serial file:...` so this ends up in a log file for headless debugging.
static SERIAL_READY: AtomicBool = AtomicBool::new(false);
unsafe fn serial_init() {
    if SERIAL_READY.load(Ordering::Relaxed) {
    // 闁告瑯浜崢銈囩磾椤旇崵顏辨繛鍡忔缁辨瑥袙韫囨棏鍋?serial_line 闂侇喕绮欓崳鎼佸礃?UART 閻庨潧瀚悺銊╁闯閵婏附笑缂佺虎鍨卞顔炬嫻閻у摜骞EMU 濞?    // 闂佹澘绉堕悿鍡涘触鎼达絽笑闁诡兛妞掔换姘跺箰娴ｉ鐟濋柛娆愶公缁辨繈鎯囬悢椋庢澖缁绢収鍏涘▎銏ゅ触鐏炲墽澹夊┑鈥冲€归婵嬫晬婢跺牃鍋?
        return;
    }
    use crate::io::outb;
    // IER 0x01闁挎稒鑹鹃崢鎴犳媼閸涘﹤澶嶉柡鈧懜鍨闁硅鍠栬ぐ鏌ユ偨閵娿倛鍘柡鍌ゅ弿缁辨┃RQ4 闁?uartchan 闁稿繐褰夐棅鈺呮焻濮樻湹澹曢柨娑橆槶閳?
outb(0x3F8 + 1, 0x01);
    outb(0x3F8 + 3, 0x80);
    outb(0x3F8 + 0, 0x03);
    outb(0x3F8 + 1, 0x00);
    outb(0x3F8 + 3, 0x03);
    outb(0x3F8 + 2, 0xC7);
    outb(0x3F8 + 4, 0x0B);
    SERIAL_READY.store(true, Ordering::Relaxed);
}
unsafe fn serial_byte(b: u8) {
    use crate::io::{inb, outb};
    // A missing or wedged UART must never stop kernel boot or crash handling.
    // QEMU's COM1 normally becomes ready immediately; real hardware may not.
    for _ in 0..100_000u32 {
        if inb(0x3F8 + 5) & 0x20 != 0 {
            outb(0x3F8, b);
            return;
        }
    }
}
unsafe fn serial_str(s: &str) {
    for &b in s.as_bytes() {
        serial_byte(b);
    }
}

/// Mirror console text to COM1. Unlike `serial_line`, this preserves prompts
/// and partial lines so a headless UEFI session remains fully observable.
pub fn serial_write(message: &str) {
    unsafe {
        serial_init();
        serial_str(message);
    }
}

pub fn serial_smp_line(cpu_id: u32, apic_id: u8) {
// SMP闁挎稒顑婸 濞戞挸锕﹂崵搴ㄥ籍閸撲焦鐣卞☉鎾村絻瑜版盯骞嶉幘鍐茬オ闁挎稑鐗呯粭澶屽枈娴煎瓨濮滅紒鎹愭硶閳昏偐鈧懓顦崣蹇涙儍?VGA WRITER闁挎稑顦埀?/// 濠㈣泛绉堕弫?crash_dump 闁汇劌瀚崵婊堝礌閸涱厽鍎撳☉鎾村絻瑜版盯宕㈤悢娲诲殧闁挎稑鐗婂Λ銈夊醇?闁?CR3 濞撴碍绻嗙粋鍡涙晬婢舵稓绀夊〒姘☉椤﹀潡寮界粙鑳珯闁告瑦鍨甸悾銊╁礂閵婏箑鈪甸柛妤勫焽閳?/// 閺夊牊鎸搁崵顓°亹閵忕媭娲?"[SMP] CPU 1 (APIC 1) online\r\n"闁挎稑鏈粊瀵告嫚閺団€冲闁哄牜鍓濋鐗堢▔閹绘帒缍撻柡鍌ゅ弨閳诲牓濡?
    unsafe {
        serial_init();
        serial_str("[SMP] CPU ");
        serial_dec(cpu_id as u64);
        serial_str(" (APIC ");
        serial_dec(apic_id as u64);
        serial_str(") online\r\n");
    }
}

pub fn serial_smp_tick(cpu_id: u32) {
    unsafe {
        serial_init();
        serial_str("[SMP] CPU ");
        serial_dec(cpu_id as u64);
        serial_str(" timer active\r\n");
    }
}

/// Write a short kernel diagnostic line to COM1.
///
/// This path intentionally does not touch VGA or allocation, so it remains
/// useful while diagnosing process startup and address-space transitions.
/// Every line is also mirrored into the dmesg ring buffer (INFO level),
/// giving the running system a readable log via syslog(103).
pub fn serial_line(message: &str) {
    crate::dmesg::log(crate::dmesg::LOG_INFO, message);
    unsafe {
        serial_init();
        serial_str(message);
        serial_str("\r\n");
    }
}

pub fn klog_line(message: &str) {
// 鐎殿喖鍊归鐐哄籍閵夈儳绠堕悶娑樼焿缁辩増娼?dmesg ring + klog pending 缂傚倹鎸搁崯鍧楁晬瀹€鈧弫?PIT tick 闁归潧缍婇崳娲礃濞嗗氦顩柛娆欑祷閳?/// 闁活潿鍔嬬花顒佹交閹邦垼鏀介柡鍫㈠枑濞呮﹢鏌呭宕囨闁哄偆鍙忕槐娆撴閻愬灚褰涢柟顑惧劥閻儳顕ラ崟鍓佺闁挎稒绋戠粚鍨攦?缂備礁鐗婇?闁瑰箍鍨归崣鍡樺緞鏉堫偉袝濞寸姴绉烽摂?serial_line 闁告艾鏈鐐哄Υ?
    crate::klog::log_line(message);
}

/// Emit one labelled hexadecimal value through COM1 without relying on VGA.
pub fn serial_hex_line(label: &str, value: u64) {
    unsafe {
        serial_init();
        serial_str(label);
        serial_hex(value);
        serial_str("\r\n");
    }
}

unsafe fn serial_hex(v: u64) {
    serial_str("0x");
    for i in (0..16).rev() {
        let nib = ((v >> (i * 4)) & 0xF) as u8;
        serial_byte(if nib < 10 {
            b'0' + nib
        } else {
            b'a' + nib - 10
        });
    }
}
unsafe fn serial_dec(mut v: u64) {
    if v == 0 {
        serial_byte(b'0');
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 0;
    while v > 0 {
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        i += 1;
    }
    while i > 0 {
        i -= 1;
        serial_byte(buf[i]);
    }
}

fn crash_dump(code: crate::err::Code, name: &str, rip: u64, cs: u64, rflags: u64, err: Option<u64>) {
    let (cr2, cr3): (u64, u64);
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) cr2);
        core::arch::asm!("mov {}, cr3", out(reg) cr3);
    }
    let pid = crate::sched::current_pid();
    let tid = crate::sched::current_tid();
    let up = crate::time::millis();

    // 1) Serial first 闁?most robust, unaffected by VGA/CR3 state.
    unsafe {
        serial_init();
        serial_str("\r\n*** KERNEL EXCEPTION: ");
        serial_str(name);
        serial_str(" ***\r\n");
        serial_str("  RIP=");
        serial_hex(rip);
        serial_str("  CS=");
        serial_hex(cs);
        serial_str("  RFLAGS=");
        serial_hex(rflags);
        serial_str("\r\n");
        if let Some(e) = err {
            serial_str("  error_code=");
            serial_hex(e);
            serial_str("\r\n");
        }
        serial_str("  CR2=");
        serial_hex(cr2);
        serial_str("  CR3=");
        serial_hex(cr3);
        serial_str("\r\n");
        serial_str("  PID=");
        serial_dec(pid as u64);
        serial_str("  TID=");
        serial_dec(tid as u64);
        serial_str("\r\n");
        serial_str("  Uptime=");
        serial_dec(up as u64);
        serial_str("ms\r\n");
    }

    // 3) 缂備胶鍠嶇粩鎾煥濞嗘帩鍤栭悹浣规緲缂嶅秹鏁嶉崸濉礶sg闁挎稑顧€缁辨澘顕ｉ崒姘卞煑濞戞挸楠搁崣鍓р偓鐟板暙閵囨垹鎷归妷銊х唴鐎垫澘瀚幃鎾斥攦閹板墎绀夊〒姘仒缁?syslog(103)
    crate::err::report(code, "kernel exception (crash dump follows)");
    //    闁艰鲸鑹鹃幃搴∥涢埀顒傛椤兘鍋撴穱绺爎ial dump 鐎瑰憡褰冮崢娑㈡媰閻ｅ本纾搁柨娑樼焷缁绘牠鏌岀仦濮愪杭閻犳劑鍎扮粭澶庛亹閸楃偞鎯欓悹鍥э攻閺屽洭濡?

    // 2) VGA panel (best-effort; may fail if CR3 is broken).
    crate::vga::WRITER
        .get()
        .set_colour(crate::vga::Colour::LightRed, crate::vga::Colour::Black);
    println!();
    println!("*** KERNEL EXCEPTION: {} ***", name);
    println!(
        "  RIP={:#018x}  CS={:#06x}  RFLAGS={:#010x}",
        rip, cs, rflags
    );
    if let Some(e) = err {
        println!("  error_code={:#010x}", e);
    }
    println!("  CR2={:#018x}  CR3={:#018x}", cr2, cr3);
    println!("  PID={}  TID={}", pid, tid);
    println!("  Uptime: {}ms", up);
    crate::vga::WRITER
        .get()
        .set_colour(crate::vga::Colour::White, crate::vga::Colour::Black);
}

// -----------------------------------------------------------------------
// Exception handlers
// -----------------------------------------------------------------------
pub(super) extern "x86-interrupt" fn exc_de(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcDe, "#DE divide-by-zero", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_db(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcDb, "#DB debug", f.rip, f.cs, f.rflags, None);
}
pub(super) extern "x86-interrupt" fn exc_nmi(_f: InterruptFrame) {
    println!("[NMI] Non-maskable interrupt");
}
pub(super) extern "x86-interrupt" fn exc_bp(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcBp, "#BP breakpoint", f.rip, f.cs, f.rflags, None);
}
pub(super) extern "x86-interrupt" fn exc_of(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcOf, "#OF overflow", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_br(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcBr, "#BR bound-range exceeded", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_ud(f: InterruptFrame) {
    crash_dump(crate::err::Code::ExcUd, "#UD invalid opcode", f.rip, f.cs, f.rflags, None);
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_nm(f: InterruptFrame) {
    // Lazy FPU restore: clear CR0.TS and restore the current thread's
    // saved FXSAVE state so the FPU instruction can be retried.
    //
    // If #NM fires in ring 0 (kernel path), just clear TS and return.
    // Acquiring the process table lock here while already holding it
    // (e.g. inside pick_next) would deadlock. Kernel code that ends up
    // needing the FPU is rare; clearing TS is sufficient.
    if f.cs & 3 == 0 {
        crate::err::warn(
        // 闁告劕鎳忛悧宕囨崉椤栨氨绐為柟鏉跨箰椤﹀鎮?FPU闁挎稒纰嶇粩?TS 闁稿繋娴囬蹇涙煂瀹ュ牏妲搁柨娑樼墛椤掓粎鏁崨濠冪皻闁告帟顔愮槐姘舵晬鐏炶偐绋婚悹浣规緲缂嶅秵绋夐埀顒€鈻庢幊閳?
            crate::err::Code::ExcNm,
            "kernel path used FPU with CR0.TS set, lazy-restore cleared TS",
        );
        unsafe { crate::sched::cr0_clts(); }
        return;
    }
    crate::sched::nm_restore_fpu();
}
pub(super) extern "x86-interrupt" fn exc_df(f: InterruptFrame, error_code: u64) {
    crash_dump(crate::err::Code::ExcDf, "#DF double fault", f.rip, f.cs, f.rflags, Some(error_code));
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_ts(f: InterruptFrame, error_code: u64) {
    crash_dump(crate::err::Code::ExcTs, "#TS invalid TSS", f.rip, f.cs, f.rflags, Some(error_code));
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_np(f: InterruptFrame, error_code: u64) {
    crash_dump(
        crate::err::Code::ExcNp,
        "#NP segment not present",
        f.rip,
        f.cs,
        f.rflags,
        Some(error_code),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_ss(f: InterruptFrame, error_code: u64) {
    crash_dump(
        crate::err::Code::ExcSs,
        "#SS stack-segment fault",
        f.rip,
        f.cs,
        f.rflags,
        Some(error_code),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
pub(super) extern "x86-interrupt" fn exc_gp(f: InterruptFrame, error_code: u64) {
    if f.cs & 3 != 0 {
        let pid = crate::sched::current_pid();
        crate::err::warn(
            crate::err::Code::ExcGp,
            "ring-3 GP fault -> SIGSEGV terminate",
        );
        serial_line("[#GP] ring-3 fault -> SIGSEGV terminate");
        serial_hex_line("[#GP] rip=", f.rip);
        serial_hex_line("[#GP] error=", error_code);
        let _ = crate::process::exit(pid, 128 + crate::process::SIGSEGV as i32);
        crate::sched::zombie_reschedule_from_exception();
    }
    crash_dump(
        crate::err::Code::ExcGp,
        "#GP general protection",
        f.rip,
        f.cs,
        f.rflags,
        Some(error_code),
    );
    loop {
        unsafe { asm!("hlt") }
    }
}
// 閻庣敻鈧稓鑹鹃悽?error code 闁汇劌瀚槐鎾舵暜闂堚晝绀塕ust 闁?`x86-interrupt` ABI 閻熸洑鐒﹂惇浼村箮?error code
pub(super) extern "x86-interrupt" fn exc_pf(f: InterruptFrame, error_code: u64) {
// 濠㈠湱澧楀Σ鎴炵▔閾忕懓顏紒鏂款儑濞堟垹绮璺ㄧ檶濞戞搩浜滃顒勫极?`(frame, error_code)`闁挎稑鐬肩槐顏嗘嫚閹存繃鐝ら柟闈涚Ф閻擄繝鏌?CPU 濠㈣埖鑹剧敮鍥ㄧ閸℃洜顏卞☉?// error code闁挎稑濂旂划鐘绘嚀鐏炶姤韬?`iretq` 闁告挸绉甸婊呮兜椤旂晫顏搁柡宥呯墑閳ь兛楠弜c_pf 闁?COW 閻熸瑱绲鹃悗浠嬪箣閹邦剙顫犻柛姘唉椤?return闁?// 闁搞儳濮甸婵囨交濞嗗海顏遍柣鎰嚀閹搞劍绋夐崫鍕綘闂佹鍠撻埀?
    // error_code bit 1 = write fault, bit 2 = user-mode fault
    let is_write = error_code & 0x2 != 0;
    let is_user = error_code & 0x4 != 0;

    let cr2: u64;
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) cr2);
    }

    // Attempt COW resolution for user-mode write faults.
    if is_write && is_user {
        let pid = crate::sched::current_pid();
        let mut procs = crate::process::table_locked();
        if let Some(proc) = procs.iter().find(|p| p.pid == pid) {
            match crate::vmm::with_user_page_tables(|| {
                crate::vmm::cow_fault(&proc.page_dir, cr2)
            }) {
                crate::vmm::CowResult::Resolved => return, // fault resolved, retry
                crate::vmm::CowResult::Failed => serial_line("[#PF] COW unresolved"),
                crate::vmm::CowResult::NotCow => {} // normal: not a COW page
            }
        }
    }

    if is_user {
    // demand paging闁挎稒姘ㄩ弫銈夊箣闁垮鍋撴担绛嬪殺/闁告劖鐟у杈ㄣ亜閻愬厜鍋?    // 1) 濡炪倝娼ч崙锛勬偖椤愩垹绔剧紓鍌楁櫆閻粓骞戦姀鐘叉瘔闁挎稑婀E_SWAPPED闁挎稑顦崯?闁瑰箍鍨归崣鍡欐喆閿濆懎绔鹃柟顓滃灩椤︽煡濡?    // 2) 闁解偓閽樺韬?VMA 闁告牗妞藉Λ鍧楀礃?闁?闁诡垳澧楅埀顑啫鐎婚梺鏉跨Т鐏忓爼宕ュ鍛闁挎稑娼癿ap 濞ｅ洦绻勯弳鈧柛鏍ㄦそ濡?/ exec 闁告帗绻傞～鎰板冀閸儺娴曟繛鍠°値鍟忛梻鍌ゅ櫙缁辨岸濡?    // 3) 閻㈩垎鍐ㄧ€婚梺鏉跨Т閵囨垹鎷归妷顖滅闁告劕鎳庨悺銊╁储鐎ｎ亜顫旈柨娑橆槴閸?闁瑰箍鍨归崵顓熺▔閳ь剚娼鍏煎€甸梺鎻掔Х閻︻垶濡?
        let pid = crate::sched::current_pid();
        let mut procs = crate::process::table_locked();

        let swapped = procs
        // (1) 闁瑰箍鍨归崣鍡涙晬濮濆獊APPED 濡炪倗鍋ｉ埀?
            .iter()
            .find(|p| p.pid == pid)
            .map(|proc| {
                let pd = proc.page_dir;
                let exec = proc
                    .vmas
                    .iter()
                    .find(|v| v.contains(cr2))
                    .map(|v| v.prot & crate::vmm::VMA_EXEC != 0)
                    .unwrap_or(false);
                let pte = unsafe {
                    crate::vmm::leaf_pte_ptr(pd.phys, cr2).map(|p| *p)
                };
                (pd, pte, exec)
            });
        if let Some((pd, Some(e), exec)) = swapped {
            if e & crate::vmm::PTE_SWAPPED != 0 {
                let (writable, exec2) = match procs.iter().find(|p| p.pid == pid) {
                    Some(p) => match crate::vmm::vma_find(&p.vmas, cr2) {
                        Some(v) => (v.writable(), v.prot & crate::vmm::VMA_EXEC != 0),
                        None => (false, false),
                    },
                    None => (false, false),
                };
                let exec = exec || exec2;
                if crate::vmm::swap_in(&pd, cr2, e, writable, exec) {
                    return; // page restored, retry the instruction
                }
                crate::idt::serial_line("[#PF] swap-in failed, evict+retry");
                if crate::vmm::swap_out_pass(&mut procs) > 0 {
                // 闁瑰箍鍨归崣鍡樺緞鏉堫偉袝闁挎稑鐗嗛々褏绱撻崫鍕闁挎稑顧€缁变即宕楅崼鐔峰簥闁告垼妗ㄧ粩瀛樻姜椤斿灝鎮╅柛鎴濇惈閹舵岸鏁嶇仦钘夋櫃闂佹彃绉烽惁顖涚▔閳ь剙鈻庢幊閳?
                    let e2 = unsafe {
                        crate::vmm::leaf_pte_ptr(pd.phys, cr2).map(|p| *p)
                    };
                    if let Some(e) = e2 {
                        if e & crate::vmm::PTE_SWAPPED != 0 {
                            let (writable2, exec3) = match procs.iter().find(|p| p.pid == pid) {
                                Some(p) => match crate::vmm::vma_find(&p.vmas, cr2) {
                                    Some(v) => (v.writable(), v.prot & crate::vmm::VMA_EXEC != 0),
                                    None => (false, false),
                                },
                                None => (false, false),
                            };
                            if crate::vmm::swap_in(&pd, cr2, e, writable2, exec3) {
                                return;
                            }
                        }
                    }
                }
            }
        }

        // Only demand-paging / swap-retry can fix a fault on an address that
        // has a VMA.  If the address has no VMA at all (wild pointer, or a
        // deliberate ring-3 touch of kernel/low memory as in isotest), swapping
        // pages out cannot help -- skip it and go straight to SIGSEGV.
        let has_vma = procs
            .iter()
            .find(|p| p.pid == pid)
            .map(|proc| crate::vmm::vma_find(&proc.vmas, cr2).is_some())
            .unwrap_or(false);
        if has_vma {
            let ok = procs
                .iter()
                .find(|p| p.pid == pid)
                .map(|proc| {
                    crate::vmm::with_user_page_tables(|| {
                        crate::vmm::lazy_alloc_user_page(
                            &proc.page_dir,
                            &proc.vmas,
                            cr2,
                            is_write,
                        )
                    })
                })
                .unwrap_or(false);
            if ok {
                return; // frame installed, retry the instruction
            }

            if crate::vmm::swap_out_pass(&mut procs) > 0 {
                let ok2 = procs
                    .iter()
                    .find(|p| p.pid == pid)
                    .map(|proc| {
                        crate::vmm::with_user_page_tables(|| {
                            crate::vmm::lazy_alloc_user_page(
                                &proc.page_dir,
                                &proc.vmas,
                                cr2,
                                is_write,
                            )
                        })
                    })
                    .unwrap_or(false);
                if ok2 {
                    return;
                }
            }
        }
    }

    // Unresolvable USER-mode fault (e.g. ring-3 touching kernel memory, or a
    // wild pointer): this is a per-process error, NOT a kernel bug.  POSIX
    // default action for SIGSEGV is to terminate the offending process 闁?do
    // that instead of halting the whole kernel, so a buggy/hostile user task
    // cannot take the system down.  The kernel stays alive; the scheduler
    // picks another runnable thread at the next timer tick.
    if is_user {
        let pid = crate::sched::current_pid();
        crate::err::warn(
            crate::err::Code::ExcPf,
            "ring-3 unresolvable fault -> SIGSEGV terminate",
        );
        serial_line("[#PF] ring-3 fault");
        let active_cr3: u64;
        unsafe {
            core::arch::asm!("mov {}, cr3", out(reg) active_cr3);
        }
        let pd = crate::process::table_locked()
            .iter()
            .find(|proc| proc.pid == pid)
            .map(|proc| proc.page_dir)
            .unwrap_or(crate::vmm::UserPageDir::invalid());
        serial_hex_line("[#PF] cr2=", cr2);
        serial_hex_line("[#PF] rip=", f.rip);
        serial_hex_line("[#PF] error=", error_code);
        serial_hex_line("[#PF] active cr3=", active_cr3);
        serial_hex_line("[#PF] process pd=", pd.phys as u64);
        let entries = crate::vmm::user_page_entries(&pd, cr2);
        serial_hex_line("[#PF] pml4e=", entries[0]);
        serial_hex_line("[#PF] pdpte=", entries[1]);
        serial_hex_line("[#PF] pde=", entries[2]);
        serial_hex_line("[#PF] pte=", entries[3]);
        println!(
            "[#PF] ring-3 fault pid={} cr2={:#x} rip={:#x} err={:#x} -> SIGSEGV terminate",
            pid, cr2, f.rip, error_code
        );
        // Mark the process a zombie (exit code 128+SIGSEGV) and wake its parent.
        let _ = crate::process::exit(pid, 128 + crate::process::SIGSEGV as i32);
        {
            let mut procs = crate::process::table_locked();
            let ppid = procs
                .iter()
                .find(|p| p.pid == pid)
                .map(|p| p.ppid)
                .unwrap_or(0);
            let mut targets = alloc::vec::Vec::new();
            if let Some(parent) = procs.iter_mut().find(|p| p.pid == ppid && p.is_alive()) {
                for t in parent.threads.iter_mut() {
                    if t.state == crate::process::ThreadState::Blocked {
                        targets.push((parent.pid, t.tid));
                    }
                }
                if parent.state == crate::process::ProcState::Sleeping {
                    parent.state = crate::process::ProcState::Running;
                }
            }
            drop(procs);
            for (wpid, wtid) in targets {
                crate::sched::wake_thread(wpid, wtid);
            }
        }
        // Directly switch to the next runnable thread from this x86-interrupt
        // handler.  We cannot use the normal trap_common/pick_next path because
        // x86-interrupt bypasses trap_common.  zombie_reschedule_from_exception
        // restores the next thread's saved trap_common frame and iretq's into it.
        crate::sched::zombie_reschedule_from_exception();
    }

    // Kernel-mode unresolvable fault: a real kernel bug 闁?dump and halt.
    crash_dump(crate::err::Code::ExcPf, "#PF page fault", f.rip, f.cs, f.rflags, Some(error_code));
    loop {
        unsafe { asm!("hlt") }
    }
}

// -----------------------------------------------------------------------
