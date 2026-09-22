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
// Simple test-and-set spinlock to prevent interleaved output across CPUs.
static SERIAL_LOCK: AtomicBool = AtomicBool::new(false);

#[inline(always)]
unsafe fn serial_lock() {
    while SERIAL_LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        core::arch::asm!("pause");
    }
}

#[inline(always)]
unsafe fn serial_unlock() {
    SERIAL_LOCK.store(false, Ordering::Release);
}
unsafe fn serial_init() {
    if SERIAL_READY.load(Ordering::Relaxed) {
    // 闂佸憡鐟禍顏堝储閵堝洨纾炬い鏃囧吹椤忚鲸绻涢崱蹇旑潐缂佽鲸鐟ヨ闊洦妫忛崑?serial_line 闂備緡鍠曠划娆撳闯閹间礁绀?UART 闁诲酣娼х€氼剟鎮洪妸鈺侀棷闁靛闄勭瑧缂備胶铏庨崹鍗烆潩椤旂偓瀚婚柣褍鎽滈獮顢稥MU 婵?    // 闂備焦婢樼粔鍫曟偪閸℃稑瑙﹂幖杈剧到绗戦梺璇″厸濡炴帞鎹㈠璺虹濞达綁顥撻悷婵嬫煕濞嗘劧鍏紒杈ㄧ箞閹洭鎮㈡搴㈡緰缂佺虎鍙庨崗娑樷枎閵忋倕瑙﹂悘鐐插⒔婢瑰鈹戦垾鍐测偓褰掝敆濠靛鏅璺虹墐閸?
        return;
    }
    use crate::io::outb;
    // IER 0x01闂佹寧绋掗懝楣冨储閹寸姵濯奸柛娑橈工婢跺秹鏌￠埀顒勬嚋閸偅顔嶉梺纭咁嚃閸犳牞銇愰弻銉﹀仺闁靛鍊涢崢顒勬煛閸屻倕寮跨紒杈ㄢ攦RQ4 闂?uartchan 闂佺绻愯ぐ澶愭閳哄懏鐒绘慨妯绘构婢规洟鏌ㄥ☉姗嗘Ф闁?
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
// SMP闂佹寧绋掗濠?婵炴垶鎸搁敃锕傚吹鎼淬劌绫嶉柛鎾茬劍閻ｅ崬鈽夐幘鏉戠祷鐟滅増鐩獮宥夊箻閸愯尙銈梺鎸庣☉閻楀懐绮径灞芥瀳濞寸厧鐡ㄦ慨婊呯磼閹规劖纭堕柍鏄忓亹閳ь剛鎳撻ˇ顖炲矗韫囨稒鍎?VGA WRITER闂佹寧绋戦ˇ顓㈠焵?/// 婵犮垼娉涚粔鍫曞极?crash_dump 闂佹眹鍔岀€氼垶宕靛鍫濈闁告侗鍘介崕鎾斥槈閹炬潙绲荤憸鐗堢洴瀹曘垽鎮㈠ú璇叉闂佹寧绋戦悧濠偽涢妶澶婇唶?闂?CR3 婵炴挻纰嶇换鍡欑矉閸℃稒鏅鑸电〒缁€澶娿€掑顓犫槈妞わ箑娼″鐣岀矙閼愁垰鐝梺鍛婄懄閸ㄧ敻鎮鹃妸鈺佺闁靛绠戦埅鐢告煕濡ゅ嫬鐒介柍?/// 闁哄鐗婇幐鎼佸吹椤撀颁汗闁靛繒濯ú?"[SMP] CPU 1 (APIC 1) online\r\n"闂佹寧绋戦張顒傜矈鐎靛憡瀚氶柡鍥ｂ偓鍐差棝闂佸搫鐗滈崜婵嬵敋閻楀牏鈻旈柟缁樺笒缂嶆捇鏌￠崒銈呭绩闁宠鐗撴俊?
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
// 閻庢鍠栭崐褰掝敆閻愬搫绫嶉柕澶堝劤缁犲爼鎮跺☉妯肩効缂佽京澧楀?dmesg ring + klog pending 缂傚倸鍊归幐鎼佸疮閸ф鏅€光偓閳ь剟寮?PIT tick 闂佸綊娼х紞濠囧闯濞差亜绀冩繛鍡楁唉椤╊偊鏌涘▎娆戠シ闁?/// 闂佹椿娼块崝瀣姳椤掍焦浜ら柟閭﹀灱閺€浠嬫煛閸垹鏋戞繛鍛耿閺屽懎顫濆畷鍥潫闂佸搫鍋嗛崣蹇曟濞嗘挻顥堥柣鎰仛瑜版盯鏌熼鎯у姤闁活厽鍎抽銉╁礋閸撲胶顦梺鎸庣⊕缁嬫垹绮氶崹顔规敠?缂傚倷绀侀悧濠囶敆?闂佺懓绠嶉崹褰掑矗閸℃ê绶為弶鍫亯琚濇繛瀵稿Т缁夌兘鎽?serial_line 闂佸憡鑹鹃張顒勵敆閻愬搫违?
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
    let cpu = crate::percpu::cpu_id();
    let rsp: u64;
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) rsp);
    }

    // 1) Serial first 闂?most robust, unaffected by VGA/CR3 state.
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
        serial_str("  RSP=");
        serial_hex(rsp);
        serial_str("  CPU=");
        serial_dec(cpu as u64);
        serial_str("\r\n");
        // Stack walk: print first 16 qwords at RSP (possible return addresses).
        // Extended from 8 to 16 to give a usable return-address chain for the
        // intermittent low-RIP (0x800a) faults; RSP is already known valid, so
        // this read cannot itself fault.
        serial_str("  stack:");
        for i in 0..16u64 {
            serial_str(" [");
            serial_hex(i);
            serial_str("]=");
            let val: u64 = unsafe { core::ptr::read_volatile((rsp + i * 8) as *const u64) };
            serial_hex(val);
        }
        serial_str("\r\n");
        serial_str("ms\r\n");
    }

    // 3) 缂傚倷鑳堕崰宥囩博閹绢喗鐓ユ繛鍡樺俯閸ゆ牠鎮规担瑙勭凡缂傚秴绉归弫宥夊锤婵夌ざsg闂佹寧绋戦¨鈧紒杈ㄦ緲椤曪綁宕掑鍗炵厬婵炴垶鎸告鎼佸矗閸撗€鍋撻悷鏉挎殭闁靛洦鍨归幏褰掑Ψ閵娧呭敶閻庡灚婢樼€氼剟骞冮幘鏂ユ敠闁规澘澧庣粈澶娿€掑顑句粧缂?syslog(103)
    crate::err::report(code, "kernel exception (crash dump follows)");
    //    闂佽壈椴搁懝楣冨箖鎼粹垾娑㈠焵椤掑倹顫曟い顐厴閸嬫挻绌辩缓鐖巌al dump 閻庣懓鎲¤ぐ鍐储濞戙垺濯伴柣锝呮湰绾炬悂鏌ㄥ☉妯肩劮缂佺粯鐗犻弻宀€浠︽慨鎰澀闁荤姵鍔戦崕鎵箔婢跺簺浜归柛妤冨仦閹瑩鎮归崶褝鏀婚柡灞芥喘婵?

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
    // #BP 鐜板湪璧?trap_common锛坋xc_bp_stub -> trap_handler锛夛紝杩欓噷涓嶅啀浣跨敤銆?
    // 淇濈暀浣滃厹搴曪細鑻ヨ鐩存帴寮曠敤锛屽彧鍋?crash dump銆?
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
        // 闂佸憡鍔曢幊蹇涙偋瀹曞洦宕夋い鏍ㄦ皑缁愮偤鏌熼弶璺ㄧ妞わ箑顭烽幃?FPU闂佹寧绋掔喊宥囩博?TS 闂佺绻嬪ù鍥敊韫囨稒鐓傜€广儱鐗忓Σ鎼佹煥濞戞澧涙い鎺撶矌閺侇噣宕ㄦ繝鍐毣闂佸憡甯熼鎰濮樿埖鏅悘鐐跺亹缁嬪鎮规担瑙勭凡缂傚秴绉电粙澶愬焵椤掆偓閳诲孩骞婇柍?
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
// 闁诲海鏁婚埀顒佺〒閼归箖鎮?error code 闂佹眹鍔岀€氼剛妲愰幘鑸垫殰闂傚牃鏅濈粈濉晆st 闂?`x86-interrupt` ABI 闁荤喐娲戦悞锕傛儑娴兼潙绠?error code
pub(super) extern "x86-interrupt" fn exc_pf(f: InterruptFrame, error_code: u64) {
// 婵犮垹婀辨晶妤€危閹寸偟鈻旈柧蹇曟嚀椤忣亞绱掗弬娆惧剳婵炲牊鍨圭划顓㈩敄鐠恒劎妾舵繛鎴炴惄娴滄粌顕ｉ鍕瀬?`(frame, error_code)`闂佹寧绋戦惉鑲╂椤忓棙瀚氶柟瀛樼箖閻濄倝鏌熼棃娑毿ら柣鎿勭節閺?CPU 婵犮垼鍩栭懝鍓ф暜閸ャ劎顩查柛鈩冩礈椤忓崬鈽?// error code闂佹寧绋戞總鏃傚垝閻樼粯鍤€閻忕偠濮ら煬?`iretq` 闂佸憡鎸哥粔鐢割敆濠婂懏鍏滄い鏃傛櫕椤忔悂鏌″鍛闁逞屽厸妤犲紲c_pf 闂?COW 闁荤喐鐟辩徊楣冩倵娴犲绠ｉ柟閭﹀墮椤娀鏌涘顒佸攭妞?return闂?// 闂佹悶鍎虫慨鐢割敆濠靛洦浜ゆ繛鍡楁捣椤忛亶鏌ｉ幇顔藉殌闁规悶鍔嶇粙澶愬传閸曨偄缍橀梻浣诡儥閸犳捇鍩€?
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
    // demand paging闂佹寧绋掑銊╁极閵堝绠ｉ梺鍨儌閸嬫挻鎷呯粵瀣/闂佸憡鍔栭悷褍顔忔潏銊ｄ簻闁绘劕鍘滈崑?    // 1) 婵＄偑鍊濆褔宕欓敍鍕仏妞ゆ劑鍨圭粩鍓х磽閸屾娅嗛柣顐ｇ矒楠炴垿濮€閻樺弶鐦旈梺鎸庣☉濠€顪欵_SWAPPED闂佹寧绋戦ˇ顐﹀疮?闂佺懓绠嶉崹褰掑矗閸℃瑦鍠嗛柨婵嗘噹缁旈箖鏌熼婊冪仼妞わ附鐓℃俊?    // 2) 闂佽В鍋撻柦妯侯槹闊?VMA 闂佸憡鐗楀钘壩涢崸妤€绀?闂?闂佽鍨虫晶妤呭焵椤戭剙鍟悗濠氭⒑閺夎法孝閻忓繐鐖煎畷銉ヮ吋閸涱喖顫撻梺鎸庣☉濞肩櫩ap 婵烇絽娲︾换鍕汲閳ь剟鏌涢弽銊︺仢婵?/ exec 闂佸憡甯楃换鍌烇綖閹版澘鍐€闁割偁鍎哄ù鏇熺箾閸犅板€ら崯蹇涙⒒閸屻倕娅欑紒杈ㄥ哺婵?    // 3) 闁汇埄鍨庨崘銊р偓濠氭⒑閺夎法孝闁靛洦鍨归幏褰掑Ψ椤栨粎顦╅梺鍛婂姇閹冲酣鎮洪妸鈺佸偍閻庯綆浜滈～鏃堟煥濞戞﹩妲撮柛?闂佺懓绠嶉崹褰掑吹椤撶喓鈻旈柍褜鍓氬顏堫敊閸忕厧鈧敻姊洪幓鎺斝ラ柣锔诲灦婵?
        let pid = crate::sched::current_pid();
        let mut procs = crate::process::table_locked();

        let swapped = procs
        // (1) 闂佺懓绠嶉崹褰掑矗閸℃稒鏅慨婵嗙崐APPED 婵＄偑鍊楅崑锝夊焵?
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
                // 闂佺懓绠嶉崹褰掑矗閸℃ê绶為弶鍫亯琚濋梺鎸庣☉閻楀棝銆呰缁辨捇宕崟顒€顫撻梺鎸庣☉椤р偓缂佸彉鍗冲畷妤呭醇閻斿嘲绨ラ梺鍛婂灱濡椼劎绮╃€涙ɑ濮滄い鏂跨仢閹晠鏌涢幋婵囨儓闁硅埖宀搁弫宥囦沪閽樺娅冮梻浣瑰絻缁夌兘鎯侀娑氣枖闁逞屽墮閳诲孩骞婇柍?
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
    // default action for SIGSEGV is to terminate the offending process 闂?do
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
        // Neighborhood of cr2 plus the RIP page PTE (use-after-munmap vs
        // never-tracked shared/interp frame).
        {
            let cr2_page = cr2 & !0xfffu64;
            for d in -4i64..=4 {
                let a = (cr2_page as i64 + d * 4096) as u64;
                let e = crate::vmm::user_page_entries(&pd, a);
                let mut s = alloc::format!("[#PF]  near {:016x} pte={:016x}", a, e[3]);
                if a == cr2_page {
                    s.push_str(" <==CR2");
                }
                crate::idt::serial_line(&s);
            }
            let rip_page = f.rip & !0xfffu64;
            let re = crate::vmm::user_page_entries(&pd, rip_page);
            let rs = alloc::format!("[#PF]  rip page={:016x} pte={:016x}", rip_page, re[3]);
            crate::idt::serial_line(&rs);
        }
        // Dump the nearest present page after cr2: the faulting slice backs
        // onto a libsystem mmap block (header + payload), so its bytes reveal
        // the path string and the actual block layout.
        {
            let cr2p = cr2 & !0xfffu64;
            let mut done = false;
            for d in 1i64..=4 {
                if done { break; }
                let va = (cr2p as i64 + d * 4096) as u64;
                let ee = crate::vmm::user_page_entries(&pd, va);
                if ee[3] & 1 == 0 { continue; }
                done = true;
                if let Some(phys) = crate::vmm::translate(&pd, va) {
                    for row in 0..10u64 {
                        let bytes = unsafe { crate::vmm::under_kern_pd(|| {
                            let base = crate::vmm::phys_win(phys + row * 16) as *const u8;
                            let mut b = [0u8; 16];
                            for k in 0..16 {
                                b[k] = unsafe { *base.add(k) };
                            }
                            b
                        }) };
                        let mut s = alloc::format!("[#PF]  mem {:016x}  ", va + row * 16);
                        for k in 0..16 {
                            s.push_str(&alloc::format!("{:02x} ", bytes[k]));
                        }
                        s.push(' ');
                        for k in 0..16 {
                            let c = bytes[k];
                            s.push(if (32..127).contains(&c) { c as char } else { '.' });
                        }
                        crate::idt::serial_line(&s);
                    }
                }
            }
        }

        // Diagnostic: dump the faulting process VMA layout so we can see which
        // mapping owns the faulting RIP and where cr2 sits relative to the
        // nearest VMA (use-after-munmap / allocator mismatch). Serial only.
        {
            let procs = crate::process::table_locked();
            if let Some(proc) = procs.iter().find(|p| p.pid == pid) {
                serial_hex_line("[#PF] vma count=", proc.vmas.len() as u64);
                unsafe {
                    serial_init();
                    for v in proc.vmas.iter() {
                        serial_str("[#PF]  vma ");
                        serial_hex(v.base);
                        serial_str("-");
                        serial_hex(v.end);
                        serial_str(" prot=");
                        serial_hex(v.prot as u64);
                        serial_str(" kind=");
                        serial_byte(if v.kind == crate::vmm::VmaKind::Stack { b'S' } else { b'M' });
                        if v.shared {
                            serial_str(if v.shm != 0 { " shm" } else { " fsh" });
                        }
                        if v.contains(cr2) {
                            serial_str(" <==CR2");
                        }
                        if v.contains(f.rip) {
                            serial_str(" <==RIP");
                        }
                        serial_str("\r\n");
                    }
                }
            }
        }
        // NOTE: don't use println! here 鈥?it writes to VGA console which may
        // not be mapped when running under virtio-gpu.  Use serial only.
        crate::syscall::sys_mm::map_log_dump(pid as u64);
        serial_line("[#PF] ring-3 fault -> SIGSEGV terminate");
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

    // Kernel-mode unresolvable fault: a real kernel bug 闂?dump and halt.
    crash_dump(crate::err::Code::ExcPf, "#PF page fault", f.rip, f.cs, f.rflags, Some(error_code));
    loop {
        unsafe { asm!("hlt") }
    }
}

// -----------------------------------------------------------------------