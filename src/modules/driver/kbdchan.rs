// src/modules/driver/kbdchan.rs 閳?闁款喚娲?scancode 閸忓彉闊╅柅姘朵壕閿涘湣4閿涙矮鑵戦弬顓涘晪閻劍鍩涢幀渚婄礆
//
// IRQ1 handler 閹跺﹤甯慨?scancode push 鏉╂稐绔撮崸?閸愬懏鐗虫穱婵堟殌閻椻晝鎮婄敮?娑撳﹦娈?SPSC
// 閻滎垰鑸扮紓鎾冲暱閿涙稓鏁ら幋閿嬧偓渚€鏁惄姗€鈹嶉崝銊︽箛閸斺槄绱檏eybdmgr閿涘绮?SYS_DSM_KBD_ATTACH(358)
// 閹跺﹨顕氱敮褎妲х亸鍕箻閼奉亣闊╅崷鏉挎絻缁屾椽妫块敍鍫濆涧鐠?+ 濞戝牐鍨?head閿涘绱濇潪顔款嚄楠炴儼鍤滅悰宀冃掗惍浣碘偓?//
// 鐢啫鐪敍鍫滅瑢 libdsm RingHeader 鐎靛綊缍堥惃鍕暆閸栨牜澧楅敍澶涚窗
//   [0..4)   head u32  閿涘潏onsumer 閸愭瑱绱濋悽銊﹀煕閹焦甯规潻娑崇礆
//   [4..8)   tail u32  閿涘潷roducer 閸愭瑱绱滻RQ 閹恒劏绻橀敍?//   [8..12)  cap  u32  閿涘牆顔愰柌?= BUF_SIZE閿?//   [12..16) pad
//   [16..)   buf[cap]  scancode 鐎涙濡?
//
// 闁夸焦妫ら崗绛圭窗閸楁洜鏁撴禍褑鈧拑绱橧RQ1閿? 閸楁洘绉风拹纭呪偓鍜冪礄keybdmgr 閸楁洜鍤庣粙瀣剁礆閿涘苯甯€涙劘顕伴崘娆忔躬
// x86 娑撳﹤顕?u32 鐎靛綊缍堢拋鍧楁６閺勵垰甯€涙劗娈戦敍姹璕Q 娑撳﹣绗呴弬鍥︾瑝瀵偓闁夸降鈧?
use core::sync::atomic::{AtomicU32, Ordering};

pub const KBD_BUF_SIZE: usize = 256; // 2 閻ㄥ嫬绠?
const HEADER: usize = 16;

static mut KBD_FRAME: u64 = 0;
/// 閸愬懏鐗虫穱婵堟殌鐢嶇礄boot 閺冣晜婀￠悽?kbdchan::init 閸掑棝鍘ら敍宀€澧块悶鍡楁勾閸р偓閸ュ搫鐣鹃敍澶堚偓?
static mut KBD_SHM: u64 = 0;
/// 閸忓彉闊╃€电钖?id閿涘湧1閿涙岸鈧氨鏁?DSM 閸忓彉闊╅崘鍛摠閿涘eybdmgr 閹稿鎮曠€?"kbdchan" 閺屻儲澹橀崥?attach閿涘鈧?

pub fn init() {
/// boot 閺冣晜婀￠崚婵嗩潗閸栨牭绱伴崚鍡涘帳閸忓彉闊╃敮褋鈧焦绔婚梿韬测偓浣烘鐠佹澘鍩岄崠鍨倳閸忓彉闊╃悰銊ヨ嫙濞夈劌鍞介崥宥呯摟閵?
    let frame = crate::pmm::alloc_frame_below(0x4000_0000);
    let frame = match frame {
        Some(f) => f,
        None => {
            crate::idt::serial_line("[kbdchan] no low frame");
            return;
        }
    };
    unsafe {
        KBD_FRAME = frame;
    }
    crate::pmm::inc_refcount(frame);
    // 閸忓彉闊╃敮?cache 閻?lookup 鐟曚焦鐪?refcount > 0閿涙艾鍞撮弽绋库偓鐔剁娑擃亜绱╅悽銊ｂ偓?
    let shm = crate::vmm::anon_shm_alloc_id();
    if !crate::vmm::anon_shm_frame_insert(shm, 0, frame) {
        crate::idt::serial_line("[kbdchan] shm insert failed");
        return;
    }
    crate::vmm::anon_shm_name_register(shm, b"kbdchan");
    unsafe {
        KBD_SHM = shm;
    }
    let ptr = frame as *mut u8;
    // 娴ｅ骸婀撮崸鈧幁鎺旂搼閺勭姴鐨犻崠鐚寸窗IRQ 娑撳﹣绗呴弬鍥у讲閻╁瓨甯?`phys as *mut u8` 鐠佸潡妫堕敍?    // 娑撳秶绮℃潻?phys_win閿涘牆鍙?ensure_phys_mapping 娴兼氨顫い浣冦€冮敍瀛朢Q 娑擃厾顩﹀顫礆閵?
    unsafe {
        core::ptr::write_bytes(ptr, 0, crate::pmm::PAGE_SIZE);
        // cap 閸ュ搫鐣炬稉?BUF_SIZE
        *(ptr.add(8) as *mut u32) = KBD_BUF_SIZE as u32;
    }
}

pub fn chan_frame() -> u64 {
/// 閸忓彉闊╃敮褏澧块悶鍡楁勾閸р偓閿涘潊ttach syscall 閻劌鐣犻惂鏄忣唶閸忓彉闊╅弰鐘茬殸閿涘鈧?
    unsafe { KBD_FRAME }
}

pub fn shm_id() -> u64 {
/// 閸忓彉闊╃€电钖?id閿涘牓鈧氨鏁?attach 鐠侯垰绶為幐?id 閺勭姴鐨犻敍澶堚偓?
    unsafe { KBD_SHM }
}

fn header(ptr: *const u8) -> *const u32 {
    ptr as *const u32
}

pub fn push(sc: u8) {
/// IRQ1 handler閿涙ush 娑撯偓娑?scancode閵嗗倹寮ч崚娆庢丢瀵喛绱檋ead 鏉╁€熷垁 tail 閸撳秳绗夌憰鍡欐磰閿涘鈧?
    let frame = unsafe { KBD_FRAME };
    if frame == 0 {
        return;
    }
    let ptr = frame as *const u8;
    // 閹帞鐡戦弰鐘茬殸閸栬櫣娲块幒銉﹀瘻閻椻晝鎮婇崷鏉挎絻鐠佸潡妫堕敍鍫滅秵 1GiB 瀹稿弶妲х亸鍕剁礆閵?
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    let next = (tail + 1) & (KBD_BUF_SIZE as u32 - 1);
    if next == head {
        return; // 濠娾槄绱濇稉銏犵磾
    }
    unsafe {
        // buf[tail & (cap-1)] = sc
        let buf = (ptr as *mut u8).add(HEADER);
        core::ptr::write_volatile(buf.add((tail & (KBD_BUF_SIZE as u32 - 1)) as usize), sc);
        core::ptr::write_volatile(header(ptr).add(1) as *mut u32, next);
        // 閸?tail 韫囧懘銆忛崷銊︽殶閹诡喕绠ｉ崥搴″讲鐟欎緤绱橰elease 鐠囶厺绠熼悽?x86 TSO 娣囨繆鐦夐敍?
    }
}

pub fn pending() -> usize {
/// 娓氭稑鍞撮弽姝岀槚閺傤叏绱拌ぐ鎾冲缁夘垰甯?scancode 閺佽埇鈧?
    let frame = unsafe { KBD_FRAME };
    if frame == 0 {
        return 0;
    }
    let ptr = frame as *const u8;
    let head = unsafe { core::ptr::read_volatile(header(ptr)) };
    let tail = unsafe { core::ptr::read_volatile(header(ptr).add(1)) };
    (tail.wrapping_sub(head)) as usize & (KBD_BUF_SIZE - 1)
}
