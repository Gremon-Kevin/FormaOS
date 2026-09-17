// src/core/arch/ioapic.rs 閳?I/O APIC (x86_64)
//
// P6-1c閿涙艾顦荤拋鍙ヨ厬閺傤厺绮?8259 閻╂挳鈧俺绺奸崚?I/O APIC 鐠侯垳鏁遍妴渚稯APIC 閹?legacy IRQ
// 閿涘牓鏁惄?IRQ1閵嗕椒瑕嗛崣?IRQ4 缁涘绱氭稉?MSI/MSI-X 缂佺喍绔存潪顒€褰傞崚?LAPIC閿涘奔璐熸径姘壋娑擃厽鏌?
// 鐠愮喕娴囬崸鍥€€娑?MSI 閹碘晛鐫嶉幍鎾崇唨绾偓閵?//
// 閺勭姴鐨犻敍娆糘APIC 姒涙顓?MMIO 閸╁搫娼?0xFEC0_0000閿涘奔绗?LAPIC閿?xFEE0_0000閿涘鎮撴径?// 閸愬懏鐗?MMIO 閸栫尨绱橮ML4[0]閳墾DPT[3]閳墷MIO_PD閿涘D 缁便垹绱?0x1F6/0x1F7閿涘绱濋悽銊﹀煕
// 妞や絻銆冮崗鍙橀煩 PDPT[3]閿涘澃upervisor閿涘矁顫?vmm_user/vmm_cow閿涘绱濋崘鍛壋閸欘垰婀禒缁樺壈 CR3
// 娑撳顔栭梻顔衡偓?
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

pub const IOAPIC_DEFAULT_BASE: u32 = 0xFEC0_0000;

const REG_SEL: usize = 0x00;
const REG_WIN: usize = 0x10;
const REG_VER: u8 = 0x01;
const REG_REDIR_BASE: u32 = 0x10;
// IOREDTBL[n]閿涙艾鐦庣€涙ê娅掔€?0x10+2n閿涘牅缍?32閿? 0x10+2n+1閿涘牓鐝?32閿涘鈧?

const REDIR_MASK: u64 = 1 << 16;
const REDIR_TRIGGER_LEVEL: u64 = 1 << 15;
const REDIR_POLARITY_LOW: u64 = 1 << 13;
const REDIR_DM_FIXED: u64 = 0;

static IOAPIC_BASE: AtomicU32 = AtomicU32::new(IOAPIC_DEFAULT_BASE);

fn read_reg(reg: u8) -> u32 {
    let base = IOAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe {
        write_volatile((base + REG_SEL) as *mut u32, reg as u32);
        read_volatile((base + REG_WIN) as *mut u32)
    }
}

fn write_reg(reg: u8, val: u32) {
    let base = IOAPIC_BASE.load(Ordering::Relaxed) as usize;
    unsafe {
        write_volatile((base + REG_SEL) as *mut u32, reg as u32);
        write_volatile((base + REG_WIN) as *mut u32, val);
    }
}

pub fn read_redir(gsi: u32) -> u64 {
/// 鐠囧鍣哥€规艾鎮滅悰銊┿€嶉敍鍧搒i = 閸忋劌鐪化鑽ょ埠娑擃厽鏌囬崣鍑ょ礉閸?gsi_base 閸嬪繒些閿涘鈧?
    let reg = REG_REDIR_BASE + gsi * 2;
    let lo = read_reg(reg as u8) as u64;
    let hi = read_reg((reg + 1) as u8) as u64;
    lo | (hi << 32)
}

/// 閸愭瑩鍣哥€规艾鎮滅悰銊┿€嶉妴鍌氬帥閸愭瑩鐝?32 娴ｅ稄绱欓崥?mask/閻╊喗鐖ｉ敍澶涚礉閸愬秴鍟撴担?32 娴ｅ稄绱欓崥?vector閿涘绱?
pub fn write_redir(gsi: u32, entry: u64) {
// 闁灝鍘ゆ稉顓㈡？閻樿埖鈧焦濡告稉顓熸焽閹舵洖鍩岄柨娆掝嚖閸氭垿鍣洪妴?
    let reg = REG_REDIR_BASE + gsi * 2;
    write_reg((reg + 1) as u8, ((entry >> 32) & 0xFFFF_FFFF) as u32);
    write_reg(reg as u8, (entry & 0xFFFF_FFFF) as u32);
}

pub fn mask_gsi(gsi: u32) {
    write_redir(gsi, read_redir(gsi) | REDIR_MASK);
}

pub fn route(gsi: u32, vector: u8, level: bool, active_high: bool) -> Result<(), ()> {
/// 閹?GSI 鐠侯垳鏁遍崚鐗堟拱 CPU閿涘湐SP閿涘APIC 閻ㄥ嫬娴愮€规艾鎮滈柌蹇嬧偓?/// level / active_high閿涙氨鏁?MADT IRQ source override 閹存牞顔曟径鍥︾皑鐎圭偛鍠呯€规哎鈧?
    let ver = read_reg(REG_VER);
    let max_gsi = ((ver >> 16) & 0xFF) as u32;
    if gsi > max_gsi {
        return Err(());
    }
    let mut entry: u64 = REDIR_DM_FIXED | (vector as u64);
    if level {
        entry |= REDIR_TRIGGER_LEVEL;
    }
    if !active_high {
        entry |= REDIR_POLARITY_LOW;
    }
    // 閻椻晝鎮婇惄顔界垼 = BSP 閻?LAPIC ID閿涘牆缍嬮崜宥呮祼鐎规碍濮囬柅?BSP閿涙奔MP 娴滄彃鎷伴弨褰掆偓鐘叉倵閸愬秵澧跨仦鏇礆閵?
entry |= ((crate::apic::lapic_id() as u64) & 0xFF) << 56;
    write_redir(gsi, entry & !REDIR_MASK);
    Ok(())
}

fn mask_all_pic() {
// 8259 閸忋劌鐫嗛拕鏂ょ窗IOAPIC 閹恒儳顓搁崥搴″蓟閹舵洟鈧帊绱版稊渚库偓?
    use crate::io::{io_wait, outb};
    unsafe {
        outb(0x21, 0xFE); // IRQ0 (PIT) 保留 8259，其余 mask（BSP 时钟走 8259）
        io_wait();
        outb(0xA1, 0xFF);
    }
}

/// 閸掓繂顫愰崠?I/O APIC 楠炶埖甯寸粻?legacy 婢舵牞顔曟稉顓熸焽閵?///
/// 鐠侯垳鏁辩悰顭掔礄Q35 閺嶅洤鍣敍灞肩瑢 IDT 閻滅増婀侀崥鎴﹀櫤娑撯偓娑撯偓鐎电懓绨查敍澶涚窗
///   IRQ1 (PS/2 闁款喚娲?       -> GSI1      -> vector 33
///   IRQ4 (COM1 娑撴彃褰涙潏鎾冲弳)   -> GSI4      -> vector 36
///   IRQ9/10/11 (AHCI/virtio 閻╂挳鈧艾顦懗? -> GSI9/10/11 -> vector 41/42/43
///   IRQ0 (PIT) 娑撳秷鐭鹃悽鎲嬬窗P6 鐠х柉鐨熸惔锔炬暠 LAPIC one-shot 妞瑰崬濮╅敍瀛璉T 娑撳秴鍟€闂団偓鐟曚椒鑵戦弬顓溾偓?///   閸忔湹缍?GSI 閸忋劑鍎?mask閵?/// MADT 閺?IRQ source override 閺冭埖瀵滈崗鑸电€幀?鐟欙箑褰傞敍娑欐￥閸掓瑦瀵?legacy 姒涙顓?
pub fn init() {
// 閿涘潒dge閵嗕工ctive-high閿涘鐭鹃悽渚库偓?
    let base = crate::acpi::ioapic_addr();
    if base == 0 {
        crate::err::degrade(
            crate::err::Code::IrqIoapicMissing,
            "no I/O APIC in MADT; keeping 8259 routing",
        );
        return;
    }
    IOAPIC_BASE.store(base, Ordering::Relaxed);

    let ver = read_reg(REG_VER);
    let max_gsi = ((ver >> 16) & 0xFF) as u32;
    crate::println!(
        "[IOAPIC] base={:#010x} ver={:#x} max_gsi={}",
        base,
        ver,
        max_gsi
    );

    for gsi in 0..=max_gsi {
    // 1) 閸?mask閿涘矂浼╅崗宥呭灥婵瀵查張鐔兼？鐠囶垱濮囬柅鎺嬧偓?
        mask_gsi(gsi);
    }

    let mut routed_ok = true;
    // 2) legacy IRQ -> 閸氭垿鍣虹捄顖滄暠閿涘牆鍘涢弻?MADT override 閸愬啿鐣鹃弸浣光偓?鐟欙箑褰傞敍澶堚偓?
    let mut do_route = |irq: u8, vector: u8, def_level: bool, def_high: bool| {
        let (gsi, level, high) = match crate::acpi::irq_override(irq) {
            Some((g, flags)) => {
                let pol = flags & 0b11;
                let trig = (flags >> 2) & 0b11;
                let high = match pol {
                // 閺嬩焦鈧嶇窗1=active-high閿?=active-low閿?=conforms閿涘牏鏁ゆ妯款吇閿涘鈧?
                    1 => true,
                    3 => false,
                    _ => def_high,
                };
                let level = match trig {
                // 鐟欙箑褰傞敍?=edge閿?=level閿?=conforms閿涘牏鏁ゆ妯款吇閿涘鈧?
                    1 => false,
                    3 => true,
                    _ => def_level,
                };
                (g, level, high)
            }
            None => (irq as u32, def_level, def_high),
        };
        match route(gsi, vector, level, high) {
            Ok(()) => {
                crate::dmesg::log(
                    crate::dmesg::LOG_INFO,
                    "ioapic: legacy IRQ routed to IOAPIC",
                );
            }
            Err(()) => {
                routed_ok = false;
                crate::err::report(
                    crate::err::Code::IrqIoapicRoute,
                    "ioapic: redirection entry programming failed",
                );
            }
        }
    };
    do_route(1, 33, false, true);
    // P6-2: BSP 时钟恢复走 PIT（vector 32）：TCG 下 LAPIC one-shot 到期中断
    // 不注入（QEMU TCG 限制），BSP 调度/timer 唤醒必须由 PIT 10ms tick 驱动。
    // AP 仍走 LAPIC one-shot（vector 40）。
    do_route(4, 36, false, true);
    do_route(9, 41, false, true);
    do_route(10, 42, false, true);
    do_route(11, 43, false, true);

    // 3) 8259 閸忋劌鐫嗛拕鏂ょ礉娑擃厽鏌囬崣顏囪泲 IOAPIC閵?
mask_all_pic();

    if routed_ok {
        crate::dmesg::log(
            crate::dmesg::LOG_INFO,
            "ioapic: legacy IRQs routed, 8259 masked",
        );
    }
}
