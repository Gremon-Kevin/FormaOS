// src/subsystem/syscall/syscall.rs：POSIX 系统调用分发器（int 0x80 / syscall-sysret）。
//
// Convention (int 0x80, widened to 64-bit registers):
//   RAX = syscall number
//   RBX, RCX, RDX, RSI, RDI, RBP = arguments 1-6
//   Return: RAX (negative errno on error)
//
// This file contains only the common plumbing:
//   闂?errno constants
//   闂?user-memory helpers (copy_from/to_user, copy_user_str)
//   闂?fd-table helpers (alloc_fd, fd_entry, current_proc_slot 闂?
//   闂?block_and_restart_syscall
//   闂?dispatch()
//
// Syscall implementations live in included sub-files:
//   sys_io.rs      闂?pipe / dup2 / fd-table lifecycle (init_stdio 闂?
//   sys_fs.rs      闂?read / write / open / close / creat / unlink / 闂?//   sys_mm.rs      闂?mmap / munmap / getenv / setenv / unsetenv
//   sys_signal.rs  闂?kill / sigaction / sigprocmask / sigreturn / deliver_signals
//   sys_proc.rs    闂?exit / fork / exec / wait / waitpid / getprocs

use crate::idt::TrapFrame;
use crate::{elf, pipe, pmm, process, sched, vfs, vmm};
use process::ProcState;
use vfs::{O_APPEND, O_CREAT, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY};
use core::sync::atomic::{AtomicU32, Ordering};

// ABI 编号来自独立 crate（阶段一收敛）；保留 abi 局部名，syscall 模块树
// 内 159+ 处 abi::SYS_* 引用零改动。
pub use forma_abi as abi;

// -----------------------------------------------------------------------
// Current trap frame pointer
// -----------------------------------------------------------------------
fn sys_swapout() -> i64 {
        let _r = process::with_table(|procs| crate::vmm::swap_out_pass(procs) as i64);
        _r
}

fn sys_schedstat(pid: i32) -> u64 {
/// SSM watchdog 闂傚倸鍊峰ù鍥ь浖閵娾晜鍤勯柤绋跨仛濞呯姵淇婇妶鍌氫壕闂佷紮绲介悘姘跺箯閸涱垰瀵查柡鍥╁枑閺嗗﹪姊绘担绛嬫綈婵犮垺蓱閺呰埖鎯旈敐鍥╁箵濠德板€曢幊搴ｇ棯瑜旈弻宥夊传閸曨偀鍋撹ぐ鎺撳亗闁靛濡囩粻楣冩煕濞嗗浚妲哄褍鐏氶〃銉╂倷閺夋垵顫掗悗瑙勬礃閸庡ジ藝閹绢喗鐓?pid 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傛噽閻瑩鏌熼幑鎰靛殭闁绘挻绻傞埞鎴﹀磼濮橆厼鏆堥梺绋块缁夊綊寮诲☉銏犲嵆闁靛鍎遍獮瀣⒑?CPU runtime闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀛樼箥閻斿棝鏌涘Δ浣虹厴k 缂傚倸鍊搁崐椋庢閿熺姴绐楁俊銈呭暞閺嗘粓鏌熼悜妯荤厸闁?10ms闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮?/// 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傛噽閻瑩鏌熼幑鎰靛殭闁绘挻绻堥弻娑滅疀濮橆兛姹楅梺宕囩帛濮婂鍩€椤掆偓缁犲秹宕曢柆宥呯疇闁圭増婢樼粻娲煟濡偐甯涢柣鎾存礋閺屻劑寮幐搴㈠創婵犵鈧尙鐭欓柡?pid<=0 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傜墕閽冪喖鏌曟繛鍨壄?0闂傚倸鍊风欢姘焽瑜嶈灋婵°倕鎳庣壕鐟邦渻鐎ｎ亪顎楅柛銊︾箞楠炴牗娼忛崜褎鍋х紒鐐劤閵堟悂寮婚敐澶婄睄闁逞屽墮椤啴宕稿Δ鈧憴锕傛煃瑜滈崜鐔奉潖閸濆嫅褔宕惰閸旀挳姊虹紒妯诲碍妞わ箑宕嵄闁归偊鍏橀弨浠嬫煕閵夈垺鏉归柡瀣墵閹鐛崹顔煎闁诲孩鍑归崣鍐ㄧ暦閿濆牏鐤€婵炴垶鐟ч崢鎼佹⒑闁偛鑻晶鎾煛鐏炶姤鍣归柍钘夘槸閳诲氦绠涢幘璺烘惛濠电姷鏁搁崑鐘诲箵椤忓棗绶ら柟顖ｇ亹閸濆嫷鐓ラ柛鏇ㄥ墮瀵潡姊鸿ぐ鎺擄紵缂佲偓娴ｈ櫣涓嶉柟瀛樼贩瑜版帗鏅查柛銉ㄥ煐濮ｅ矂姊?
    if pid <= 0 {
        return 0;
    }
    let pid = pid as u32;
    process::with_table(|procs| {
        for p in procs.iter() {
            if p.pid == pid {
                let mut sum = 0u64;
                for t in p.threads.iter() {
                    sum = sum.wrapping_add(t.runtime_ticks);
                }
                return sum;
            }
        }
        0
    })
}

fn sys_last_sched(pid: i32) -> u64 {
/// SYS_LAST_SCHED(384): init 看门狗活性判定——返回进程所有线程最近一??
/// 被调度器选中的时刻（time::ticks()）的最大值。轻负载服务（tty/sysmgr
/// ??10ms 醒来一次）每次运行不足一 ?tick，runtime_ticks 不推进但
/// last_sched_tick 必推进，看门狗以此判僵死避免误杀。pid<=0 返 ??0??
    if pid <= 0 {
        return 0;
    }
    let pid = pid as u32;
    process::with_table(|procs| {
        for p in procs.iter() {
            if p.pid == pid {
                let mut last = 0u64;
                for t in p.threads.iter() {
                    if t.state == process::ThreadState::Free { continue; }
                    if t.last_sched_tick > last {
                        last = t.last_sched_tick;
                    }
                }
                return last;
            }
        }
        0
    })
}

fn sys_sched_setaffinity(pid: i32, _len: u64, mask_ptr: u64) -> i32 {
/// SYS_SCHED_SETAFFINITY(378)/GETAFFINITY(379): CPU 濠电姷鏁搁崑娑㈡偤閵娧冨灊鐎广儱鐗勬禍褰掓煕閹伴潧鏋涚紒鐙€鍨伴湁闁稿繐鍚嬬紞鎴犵磼閻樺啿鈻曢柡灞界Ч瀹曨偊宕熼锝嗩啀闂備焦鎮堕崝宥嗙箾婵犲洤钃?/// 濠?Linux 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟缁㈠枛绾惧鏌熼崜褏甯涢柣鎾跺█閺岋綁濡舵惔锛勪画閻熸粍濡搁崨顖滐紲闁哄鐗冮弲娑€傛總鍛婄厵鐎瑰嫮澧楅崳瑙勩亜椤撴粌濮傜€规洏鍔戦、娆撴嚍閵夘喖鎮呭┑鐘垫暩閸嬫盯鎮洪妸褍鍨濈€光偓閳ь剟鍩€椤掍胶鈻撻柡鍛箞閸┾偓妞ゆ巻鍋撻柣蹇旇壘椤繈濡搁埡浣哄姦?pid 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傛噽閻瑩鏌熼幑鎰靛殭闁绘挻绻傞埞鎴﹀磼濮橆厼鏆堥梺绋块缁夊綊寮诲☉銏犲嵆闁靛鍎扮花濠氭倵濞堝灝鏋涙繛灏栤偓鎰佹綎婵炲樊浜堕弫濠囨煕濠靛棗顏╂い顒€顑夊娲箹閻愭祴鍋撻弴鐏昏顦版惔鈥崇亰濠电偛妫欓崹鐔煎磻閹剧粯鏅查柛娑卞弾閺嗐垹螖閻橀潧鍓遍柡鍛交d=0 闂傚倷娴囧畷鐢稿磻閻愮數鐭欓煫鍥ㄧ☉缁€澶愬箹濞ｎ剙濡煎鍛攽椤旂瓔鐒介柛瀣ㄥ妽缁傚秷銇愰幒鎾跺幍闂佽鍨庨崘鈺傜槪婵＄偑鍊戦崐鏇㈠箠濡警鍤曢柛顐ｆ礀閻撴盯鏌涚仦鎯ф疇闁逞屽墯鐢繝寮诲鍥ㄥ珰閻忕偛鍊告禒顔界節?/// mask 濠电姷鏁搁崑鐐哄垂閸洖绠插ù锝囩《閺嬪秹鏌ㄥ┑鍡╂Ц闁哄绶氶弻鏇㈠醇濠垫劖笑缂備胶濯寸紞浣割潖濞差亜鍨傛い鏇炴噹閸擃剟姊?u64 濠电姷鏁搁崑鐘诲箵椤忓棗绶ら柣锝呯灱閻捇鏌℃径瀣闁荤喖鍋婂銊╂煃瑜滈崜鐔奉嚕椤愩埄鍚嬪璺猴躬閺佹粓姊洪崫銉ヤ粶鐎?i = 闂傚倸鍊烽懗鍫曗€﹂崼銏″床閻庯綆鈧垹缍婂畷鍫曨敆婢跺娅撻梻濠庡亜濞诧妇绮欓幋锕€绀冮柍?i闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻⒒閻瑩鏌熼崜褏甯涢柛?0 闂傚倸鍊烽懗鍫曗€﹂崼銏″床闁割偁鍎辩粈澶愭倵閿濆骸澧扮紒鈧繝鍥ㄧ厱婵炴垵宕悘锟犳煕鐎ｎ偓鑰块柡灞炬礃缁绘稖顦辨俊鐐村笧閸掓帡宕归銈囶啎闂佺懓顕崑鐐典焊椤撶姷纾煎璺烘湰閸も偓濡炪値鍓欓敃銈囧弲濡炪倕绻愰幊蹇撯枍閺嶃劎绡€闁靛骏绲剧涵楣冩煟濡も偓閸熸潙鐣?/// 闂傚倸鍊风粈渚€骞夐敓鐘茬闁哄洢鍨圭粻鐘荤叓閸ャ劎鈯曢柛瀣儔閺岀喖骞嗛悧鍫闂佹椿鍘介〃鍡涘Φ閸曨喚鐤€闁规儳顕妶鈺呮⒑閸涘﹨澹樻繛宸弮瀵?online_cpus 濠电姷鏁搁崑鐘诲箵椤忓棗绶ら柣锝呯灱閻瑩鏌涢弴銊ュ箺妞ゎ偅娲樼换婵嬫濞戞艾顤€闂佽鍨崕鐢稿蓟濞戞ǚ妲堥柛妤冨仜缁犵懓鈹戦鍡欏埌妞わ箓娼ч～蹇撁洪宥嗘櫓闂佸憡绻傜€氼剟鈥栭崼銉︹拺闁硅偐鍋涙俊鍏肩箾閹绢噮妫戞俊鍙夊姍瀵噣宕奸锝嗘珦闂備胶鍘ч～鏇㈠磹濡も偓閻☆參姊绘担钘夊惞闁稿鍋ゅ畷娆掋亹閹烘垹锛涢梺鍛婃处閸ㄦ壆绮婚鐐寸厽闁硅揪绲借闂佺顑傞弲鐘诲蓟閺囩喎绶炴俊顖濇娴狀垳绱撴担鎻掍壕闂佸憡娲﹂崑鈧俊鎻掔墦閺岀喖骞嗚閿涘秹寮介埄鍐瘈婵炲牆鐏濋弸鏃堟煕婵犲啰绠炵€殿喖顭锋俊鎼佸Ψ閵忥紕鈧鈹戦悙鍙夘棡闁搞劌缍婅棟妞ゆ劧闄勯埛?
    let mut buf = [0u8; 8];
    if copy_from_user(mask_ptr, &mut buf).is_err() {
        return EFAULT;
    }
    let mask = u64::from_ne_bytes(buf);
    let mut any = false;
    // 闂傚倸鍊烽懗鍫曘€佹繝鍥ラ柍褜鍓熼弻锟犲川椤斿墽鐤勯梺璇″枔閸庨亶鈥﹂妸鈺佸耿婵炲棙鍨跺鎴︽⒒娴ｅ憡鍟炵紒瀣浮閹箖顢旈崼婵堝姦濡炪倖宸婚崑鎾剁磼缂佹﹫鑰挎鐐诧工閳藉濮€閻樻妲伴梻浣藉亹閳峰牓宕滃鑸靛剨婵犲﹤鐗婇悡鐔兼煟閺傛寧鍟炵紒鈧埀顒€鈹戦埥鍡椾簼缂佸鍨归崣鍛節閻㈤潧孝闁哥喍鍗抽崺銏ゅ籍閸喓鍘撻悷婊勭矒瀹曟粌顫濇潏鈺冪厯婵犮垼鍩栭崝锕傚极閸岀偞鐓曢柡鍥ュ妼婢ф煡鏌涘鐓庝簽缂佽鲸鎸婚幏鍛村传閸曨亜顥氶梺璇叉捣閻熸娊宕堕妸銉ょ綍闂備浇顫夐崕鍏兼叏閵堝鐤炬い鎺戝閸婂爼鏌ｉ幇顖涚【鐞氭岸姊虹粙鍧楊€楅柨鏇ㄤ邯瀵鈽夐姀鐘殿唺闂佽宕橀崺鏍闯閵夆晜鈷戦柣鐔稿閻ｎ參鏌涢妸锔姐仢妤犵偛绻樺畷銊╁级閹存繂绁梻浣虹帛閺屻劑骞栭位澶愬箛閻楀牃鎷绘繛鎾磋壘濞层倝寮搁悢鍏肩厱闁靛濡囩粻妯肩磼椤曞懎骞楃€垫澘瀚伴獮鍥敆閸屻倖袧婵犵數鍋犻幓顏嗗緤閸ф鍋ら柡鍐ㄧ墕閻ゎ噣鏌涘☉妯兼憼闁稿缍侀弻娑㈠Ψ閿濆懎濮庨梺鍛婃煟閸婃繈寮诲☉銏犖ч柛娑卞枟瀹曞磭绱撴笟鍥ф灍闁荤啙鍥х劦妞ゆ帒锕︾粔鐢告煕濡搫鈷旂紒顔碱煼婵＄兘鍩￠崒姘摋婵犵數鍋為崹鍫曗€﹂崼銉稏闁挎洖鍊归悡?
    for c in 0..crate::smp::online_cpus() {
        if (mask >> c) & 1 == 1 {
            any = true;
            break;
        }
    }
    if !any {
        return EINVAL;
    }
    let target = if pid <= 0 { crate::sched::current_pid() } else { pid as u32 };
    let ok = process::with_table(|procs| {
        let Some(p) = procs.iter_mut().find(|p| p.pid == target && p.is_alive()) else {
            return false;
        };
        for t in p.threads.iter_mut() {
            t.affinity = mask;
        }
        true
    });
    if !ok {
        return ESRCH;
    }
    0
}

fn sys_sched_getaffinity(pid: i32, _len: u64, mask_ptr: u64) -> i32 {
    if check_user_ptr(mask_ptr, 8).is_err() {
        return EFAULT;
    }
    let target = if pid <= 0 { crate::sched::current_pid() } else { pid as u32 };
    let mask = process::with_table(|procs| {
        procs
            .iter()
            .find(|p| p.pid == target && p.is_alive())
            .and_then(|p| p.threads.first())
            .map(|t| t.affinity)
            .unwrap_or(u64::MAX)
    });
    if mask == u64::MAX {
        return ESRCH;
    }
    let out = if mask == 0 {
    // 0 = 濠电姷鏁搁崑鐐哄垂閸洖绠伴柛婵勫劤閻捇鏌ｉ悢鐓庝喊闁?闂?闂傚倷娴囬褔鏌婇敐鍜佺劷鐟滃秹鏁冮姀銈嗙劶鐎广儱鎳忛悗顒勬⒑闂堟稓澧曟い锔诲灣缁鏁愰崶锝呬壕闁荤喐婢橀顐㈩熆瑜庨〃濠傜暦椤栨埃妲堥柕蹇ョ磿閸樿棄鈹戦悩璇у伐婵☆偅顨婇幃鐐寸鐎ｎ偆鍘撻悷婊勭矒瀹曟粌鈻庨幘鏉戞濡炪倖鐗滈崑娑㈡儗濡ゅ懐鍙撻柛銉ｅ妿閳洟鏌ｉ幒妤冪暫闁哄本娲樼换娑㈠垂椤旂厧顫氶梻鍌氼煬閸擄箓宕滃☉姘潟闁圭儤顨嗛崐閿嬨亜閹哄棗浜惧銈嗘礃缁捇寮婚敐鍛傛梹鎷呯化鏇熺亞濠电姷顣介崜婵嗩焽濞嗘搩鏁囬柤瑙勫閻も偓闂佸搫娲ㄦ刊顓炍ｉ崡鐐╂斀?Linux 濠电姵顔栭崰妤冩暜濡ゅ啰鐭欓柟鐑樸仜閳ь剨绠撳畷濂稿Ψ椤旇姤娅嶉梻浣哄帶椤洟宕愰弽顓炵；婵せ鍋撻柟顔斤耿閹瑧鎹勬笟顖涱棈缂傚倷璁查崑鎾绘倵閿濆簼绨存俊鎻掔墦閺岀喓绱掗姀鐘典哗婵炲瓨绮撶粻鏍ь潖濞差亝鍤冮柍鍝勫€婚崝褰掓⒑鐟欏嫭銇熷ù婊呭仜鍗遍柟閭﹀墻濞尖晠鎮规潪鎵Э?
        let mut m = 0u64;
        for c in 0..crate::smp::online_cpus() {
            m |= 1u64 << c;
        }
        m
    } else {
        mask
    };
    if copy_to_user(mask_ptr, &out.to_ne_bytes()).is_err() {
        return EFAULT;
    }
    0
}

fn sys_syslog(kind: i32, buf: u64, len: usize) -> i32 {
    if kind != 3 || len == 0 {
        return EINVAL;
    }
    if check_user_ptr(buf, len as u64).is_err() {
        return EFAULT;
    }
    let mut tmp = [0u8; 512];
    let chunk = len.min(512);
    let n = crate::dmesg::read_all(&mut tmp[..chunk]);
    if n == 0 {
        return 0;
    }
    if copy_to_user(buf, &tmp[..n]).is_err() {
        return EFAULT;
    }
    n as i32
}

/// SYS_DSM_DEVLIST(351): DSM 闂傚倷娴囧畷鍨叏閹惰姤鍊块柨鏇炲€哥壕鍧楁煙鐠哄搫顥為柛銉墻閺佸棝鏌涚仦鍓р槈濞寸姵甯″娲濞戣京鍙氭繝纰樷偓铏缂佸倸绉归弫鎰板川椤忓拋娼旈梻浣告贡閸嬫捁銇愰崘顏佸亾濮橆剟鍙勯柡灞界Х椤т線鏌涜箛鏃傘€掗柟骞垮灲瀵數娆㈤幁瀹?闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ婵¤埖寰勬繝鍕毇婵犵數濮撮敃銈夋偋婵犲洤纾婚柕濞炬櫆閻撳繐鈹戦悩鑼闁伙綁浜堕弻锝夊箻鐎涙顦紓浣介哺閹瑰洤鐣烽幒鎴旀婵炲棗绻掗。鏌ユ⒒娴ｅ憡鎲搁柛鐘查椤洭鏁撻悩鍙夌€?///   [0..4)   u32 count闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鏌涢埄鍐槈闁汇値鍣ｉ弻鐔煎箲閹伴潧娈紓浣插亾闁稿瞼鍋為悡蹇擃熆鐠団€崇仩閻庢凹鍣ｅ鎶芥偐缂佹ǚ鎷洪梺鍛婄箓鐎氬嘲顬婅缁辨帗娼忛妸锔绢槬闁绘挶鍊曢湁闁稿繐鍚嬬紞鎴︽煛?= 闂備浇宕甸崰鎰垝鎼淬垺娅犳俊銈呮噹缁犱即鏌涘☉姗堟敾婵炲懐濞€閺岋絽螣閾忛€涚驳婵犳鍨伴妶鎼佸蓟閻旂⒈鏁嶉柛鈩冾殕濠€浼村冀閿熺姵鈷戦柤濮愬€曟禒锔剧磼鐎ｎ亞绠荤€规洘绻傞悾婵嬪礋閸偅娅撻梻浣筋潐婢瑰棙鏅跺Δ鍛亗闁稿瞼鍋熼崣鎾绘煕閵夛絽鍔氶柛鏂诲€楃槐鎺楀焵椤掍礁绶為柟閭﹀幘閸樺崬鈹戦绛嬬劷闁告鍕洸闁绘劗鍎ら悡鍐偡濞嗗繐顏褜浜畷锟犳焼瀹ュ棛鍘搁梺绋挎湰閿氶柍褜鍓氶〃鍫㈠垝?
///   [4..)    婵犵數濮甸鏍闯椤栨粌绶ら柣锝呮湰瀹曟煡鏌熺€涙绠ラ柣?44 闂傚倷娴囬褏鈧稈鏅濈划娆撳箳濡炲皷鍋撻崘鈺佺窞閻庯絺鏅濈粻姘渻閵堝棙灏柛銊︽そ瀵煡顢楁担鐟板伎濠电娀娼ч悧濠囁夐弨宸圼24] + class u32 + state u32 + kernel u32
///            + active u32 + slot u32
fn sys_dsm_devlist(buf: u64, max: u32) -> i32 {
/// `max` 濠电姷鏁搁崑鐐哄垂閸洖绠插ù锝囩《閺嬪秹鏌ㄥ┑鍡樺妞ゎ偅娲熼弻銊╁即閻愭祴鍋撻崫銉х焼闁告劦鍠楅悡鐘绘煠閸︻厼顣肩痪顓㈢畺閺屾稑螣缂佹ê鍞夐梺璇″枟椤ㄥ﹪骞冮悜鑺ュ亱闁割偓绲块、鍛存⒒娴ｇ瓔娼愰柛搴㈠▕婵″爼骞栨担鍝ョ暰闂佸憡鍔﹂崰鏍矆鐎ｎ偁浜滈柟鍝勭У椤﹂绱掗鍛仭缂佺粯绻堟慨鈧柣姗€娼ч悘顕€姊洪崨濠冨闁告挻绻堥獮蹇涱敃閿旇В鎷洪梺缁樺灍閺呮粌鈻嶉幘缁樼厱闁绘ɑ鍓氬▓婊呪偓娈垮枟婵炲﹪骞冮姀銈嗗亗妤犵儐鍏欓崕鐢稿蓟濞戞矮娌柛鎾楀懐鏆紓鍌欒兌婵敻鎮￠敓鐘茶摕婵炴垯鍨瑰敮閻熸粌绉电粋鎺楁晜閻ｅ瞼顔曠紒鐐緲瀹曨剟鎮橀敃鍌涚厵妞ゆ牗鑹鹃顓熴亜閵忥紕鎳囬柟宕囧仱婵＄兘鏁傜拠鍙夋珒闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟鐑樻⒒閻瑩鏌熼幑鎰厫妞ゎ偅娲熼弻銊╁即閻愭祴鍋撻崫銉х焼闁告劦鍠楅ˉ濠冦亜閹伴潧浜滄鐐达耿閺岋綁鎮㈤崫銉х杽闂佽鍠楀浠嬬嵁閹烘鍗抽柣鏂挎惈濞懷勭節绾板纾块柛瀣洴瀹曟劙宕稿Δ鍐ㄧウ闁诲函缍嗛崳顕€寮崒鐐寸厱婵炴垵宕弸銈夋煕閺冨倸鍘存慨?/// 婵犵數濮烽。浠嬪焵椤掆偓閸熻法鐥閺屾盯濡搁敂鍓х暭缂備浇浜崑銈呯暦閵娾晛绾ч柟瀵稿仜缁佸爼姊绘笟鈧褑澧濋梺鍝勫€风欢姘嚕閵娾晛绠柤鎭掑劤閸橀亶姊洪崫鍕偓浠嬵敋瑜庢穱濠囧锤濡や胶鍘告繛杈剧秬椤鐣峰畝鈧埀顒冾潐濞插繘宕濋幋锕€绠板┑鐘插暙缁剁偤鎮楅敐搴濈凹闁绘繍鍨跺缁樻媴閸涘﹥鍎撻梺缁橆殔缁绘ê鐣烽悧鍫熷劅闁靛鍎撮崺鐐烘煟鎼淬劍娑ч柟鑺ョ矒閹苯鈻庨幘瀵稿幈闂佸綊鍋婇崹浼存儍濞差亝鐓涢柛鈩冩礀瀹撳棝鏌＄仦璇插闁宠棄顦埢搴ㄥ箣椤撶喐顔愮紓鍌氬€风粈渚€藝閻㈡潌澶愬箻鐠囪尙顔嗛梺闈╁瘜閸樹粙宕楀鍫熺厱婵炴垵褰夌花璇裁瑰鍫㈢暫闁哄本绋戦埥澶愬础閻愬浜梻浣风串缁犳垿鈥﹂悜钘夌畺閻熸瑥瀚刊鎾偡濞嗗繐顏柛鎴磿缁辨捇宕掑姣欍垻绱掓径濠勭Ш妤?slot 缂傚倸鍊搁崐宄邦渻閹烘梻鐭氶柛顐ｆ礀閸ㄥ倿鏌涢敂璇插箺妞ゎ偅娲熼弻宥夊传閸曨剙娅ら梺鍝勬媼閸撴盯鍩€椤掆偓閸樻粓宕戦幘缁樼厓鐟滄粓宕滈悢鐓庢槬闁绘劕鎼崘鈧?active=0 闂傚倷娴囧畷鍨叏閹绢喖绠规い鎰堕檮閸嬵亪鏌涢妷銏℃珕鐎规洘鐓￠弻娑㈠箛闂堟稒鐏堥弶?
    if buf == 0 {
        return EINVAL;
    }
    let max = max as usize;
    let total = 4usize.saturating_add(max.saturating_mul(44));
    if check_user_ptr(buf, total as u64).is_err() {
        return EFAULT;
    }
    let cap = crate::driver::driver_capacity();
    let mut hdr = [0u8; 4];
    hdr.copy_from_slice(&(cap as u32).to_le_bytes());
    if copy_to_user(buf, &hdr).is_err() {
        return EFAULT;
    }
    if max == 0 {
        return 0;
    }
    let count = cap.min(max);
    let entries = crate::driver::driver_snapshot_all();
    let n = entries.len();
    let mut rec = [0u8; 44];
    for i in 0..n.min(count) {
        let e = &entries[i];
        rec[..24].copy_from_slice(&e.name);
        rec[24..28].copy_from_slice(&(e.class as u32).to_le_bytes());
        rec[28..32].copy_from_slice(&(e.state as u32).to_le_bytes());
        rec[32..36].copy_from_slice(&(e.kernel as u32).to_le_bytes());
        rec[36..40].copy_from_slice(&(e.active as u32).to_le_bytes());
        rec[40..44].copy_from_slice(&e.slot.to_le_bytes());
        if copy_to_user(buf + 4 + i as u64 * 44, &rec).is_err() {
            return EFAULT;
        }
    }
    n as i32
}

fn sys_dsm_driver_register(name_ptr: u64, class: u32) -> i32 {
/// SYS_DSM_DRIVER_REGISTER(352): 闂傚倸鍊烽悞锕€顪冮崹顕呯劷闁秆勵殔缁€澶屸偓骞垮劚椤︻垶寮伴妷锔剧闁瑰瓨鐟ラ悘鈺冪磼閻樺啿鐏ラ柕鍡樺笒椤繈鏁愰崨顒€顥氶梻鍌欑绾绢參骞婇幘鍓佺煋闁荤喐澹嗛弳锔界節闂堟侗鍎忛幆鐔兼⒑閹稿孩顥嗗┑顔哄€曢埢鎾愁潨閳ь剙顫忓ú顏勫窛濠电姴鍊搁～宀勬煟閻愭潙鍤柛瀣躬瀹曟椽鍩€?/// `name_ptr` 闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ婵¤埖寰勬繝鍕毇?NUL 缂傚倸鍊搁崐鎼佸磹閻戣姤鍊块柨鏇炲€哥粻浼存煙闂傚鍔嶉柛瀣閵囧嫰骞掗幋婵愪患闁荤喐鐟辨俊鍥焵椤掆偓缁犲秹宕曢崡鐐╂灃闁挎洖鍊归崐鐑芥煟閹寸倖鎴濃枍閺嶎厽鈷戦柛鎾村絻娴滄繈鏌よぐ鎺旂暫闁?4 闂傚倷娴囬褏鈧稈鏅濈划娆撳箳濡炲皷鍋撻崘鈺佺窞閻庯絺鏅濈粻姘渻閵堝棙灏柛銊︽そ瀵煡顢楅埀顒勨€﹂崸妤佸殝闁汇垻鍋ｉ埀顒佸笧缁辨帡鍩€椤掍胶绠欐い鈺併€坅ss` 濠?DeviceClass u32闂?/// 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傜墕閽冪喖鏌曟繛鍨壄婵炲樊浜滈崘鈧銈嗗姧缁蹭粙顢撳☉銏♀拺閻犲洠鈧磭鈧鎮橀悙鏉戠彑闁挎繂顦伴悡鐔兼煟閹邦剦鍤熼柍绗哄€濋弻娑㈠棘鐠恒剱銉︾箾閸忓吋绀冪紒缁樼⊕濞煎繘宕滆閸╁瞼绱撴担鍓插剰閻庢凹鍠栧嵄闁归偊鍏橀弸搴ㄦ煙閹咃紞闁?闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆″眰鍔戦崺鈧い鎺戝€荤壕濂稿级閸稑濡跨紒鐘崇墱閳ь剙鐏氬妯尖偓姘煎幖椤洩绠涘☉杈ㄦ櫇闂侀潧顦伴崝鏍洪悢濂夊殨闁割偅娲栭悡娑㈡煕鐏炲墽銆掗柛娆忔閳规垿鎮欓幓鎺旈獓闂佺粯顨嗙划鎾荤嵁?errno闂?
    if name_ptr == 0 || check_user_ptr(name_ptr, 24).is_err() {
        return EFAULT;
    }
    let mut name = [0u8; 24];
    if copy_from_user(name_ptr, &mut name).is_err() {
        return EFAULT;
    }
    crate::driver::driver_register_user(&name, class)
}

fn sys_dsm_heartbeat(slot: usize) -> i32 {
/// SYS_DSM_DRIVER_HEARTBEAT(353): 濠碉紕鍋熼幊鎾崇暦椤掍焦鍙忛柍鍝勫閻も偓闂佸憡鍔﹂崢楣冨磿?touch??
    crate::driver::driver_heartbeat(slot)
}

/// SYS_DSM_EVENTS(354): 闂傚倸鍊风粈渚€骞夐敓鐘冲仭闁挎洖鍊归崑瀣煟閹邦亣顒熼柡浣革躬閺岋繝宕堕埡浣圭€荤紓浣稿閸嬨倝寮诲☉銏犖ㄦい鏍ㄥ嚬濞差參姊哄Ч鍥у闁搞劎鏁诲﹢渚€姊虹紒姗嗙劸閻忓繑鐟╁畷娲晲閸℃洜绠氶柣鐘叉厂閸涱垱娈奸柣搴ゎ潐濞叉﹢鎳濇ィ鍐ｂ偓鏃堝礃椤忓啰鍓ㄩ梺鍝勮癁閸屾凹妫?/// `buf` 闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ婵¤埖寰勬繝鍕毇婵犵數濮撮敃銈団偓姘煎櫍閵嗗懘寮婚妷锕€鈧敻鏌ㄥ┑鍡椻偓鐟扳枍閸℃ǜ浜滈柟閭﹀枟濞呮洜绱掓潏銊﹀磳鐎规洘甯掗埥澶娾枎韫囨洦鏆￠梻鍌欑閹芥粓宕版惔鈽嗙劷闁跨喓濮撮弸浣衡偓骞垮劚濞茬娀宕戦幘缁樺仭闁瑰嘲鐬煎瓭ax` 濠电姷鏁搁崑鐐哄垂閸洖绠板Δ锝呭暙绾惧潡鏌曢崼婵囧櫡闁逞屽墯鐢繝骞婂鍫燁棃婵炴垶姘ㄩ悰顔界節濞堝灝鏋熼柨鏇楁櫊瀹曟粌鈻庨幋婵堢瓘闂佺鍕垫畷闁绘挻娲熼弻鐔衡偓鐢殿焾瀛濋柡宥佲偓鏂ユ斀闁绘劗顣介幏锟犳煕閵娿儳鍩ｇ€殿噮鍋勯濂稿川椤忓拋娼旀繝鐢靛仜濡瑩宕归幆閭︽澔闂?24 闂傚倷娴囬褏鈧稈鏅濈划娆撳箳濡炲皷鍋撻崘鈺佺窞閻庯絺鏅濈粻姘渻閵堝棙灏柛銊︽そ瀵?///   [0..4) kind u32闂? Added / 1 Removed / 2 StateChanged / 3 Faulted闂?///   [4..8) slot u32
///   [8..12) pid u32
///   [12..16) pad
fn sys_dsm_events(buf: u64, max: u32) -> i32 {
///   [16..24) ts u64闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟瀛樼箥閻掍粙鎮楅崷顓熺t ticks闂?/// 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傜墕閽冪喖鏌曟繛鍨壄婵炲樊浜滈崘鈧銈嗘尵閸嬬喖顢欓崱娑欌拺婵懓娲ら埀顑惧€濆畷褰掑箮閸撳灝娲、姘跺焵椤掑嫬钃熼柍鈺佸暙缁剁偤鏌涢埄鍐炬當闁冲嘲顦靛娲传閸曨剦妫ら梺鍝ュУ閻楃姴顕ｉ銏╁悑闁告侗浜濋～宥夋⒑闂堟稓绠氶悗娈垮墴瀵挳濮€閿涘嫬骞堥梻浣告贡閸庛倝骞栭埡浣叉灁婵炲棙鍔戞禍婊勩亜閹伴潧澧伴柣锝変憾閺屾洟宕卞Ο鐑樿癁閻庤娲忛崝鎴︺€佸☉妯滄梹鎷呯憴鍕綀闂?
    if buf == 0 || max == 0 {
        return 0;
    }
    let max = max as usize;
    let total = max.saturating_mul(24);
    if check_user_ptr(buf, total as u64).is_err() {
        return EFAULT;
    }
    let mut evs = [crate::driver::DevEvent::empty(); crate::driver::EV_CAP];
    let n = crate::driver::driver_events(&mut evs[..max.min(crate::driver::EV_CAP)]);
    let mut rec = [0u8; 24];
    for i in 0..n {
        rec[..4].copy_from_slice(&evs[i].kind.to_le_bytes());
        rec[4..8].copy_from_slice(&evs[i].slot.to_le_bytes());
        rec[8..12].copy_from_slice(&evs[i].pid.to_le_bytes());
        rec[12..16].copy_from_slice(&0u32.to_le_bytes());
        rec[16..24].copy_from_slice(&evs[i].ts.to_le_bytes());
        if copy_to_user(buf + i as u64 * 24, &rec).is_err() {
            return EFAULT;
        }
    }
    n as i32
}

fn sys_dsm_hb_age(slot: usize) -> i64 {
/// SYS_DSM_HB_AGE(355): 濠电姷顣槐鏇㈠磻閻旂厧绠犻柟鎯х－閺嗭附銇勯幒宥囧妽闁告瑥绻橀弻宥夊传閸曨偒浼€闂佹眹鍊愰崑鎾绘⒒娴ｅ憡鍟為柛鏃撶畵瀹曘垺銈ｉ崘銊э紵闂佸憡鐟ラˇ钘夆枔娴犲鐓熼柟閭﹀墰閹界娀鎮樿箛銉ヮ洭缂佽鲸甯″畷婊勬媴闂€鎰潟闂備浇妗ㄧ粈浣虹矓閻熸壆鏆﹂柟闂寸閼稿湱鈧懓鎲￠幃?ticks闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮︽俊鐐€栧濠氬磻閹剧粯鐓曞┑鐘插閸も偓闁捐崵鍋ら弻鏇㈠醇濠靛洤顎涘┑鐐烘？閸楁娊寮婚弴銏犻唶婵犻潧娲ㄩ崢鎰渻閵堝棗濮х紒鑼亾缁傚秹濡舵径瀣幐闂佺鏈粙鎴︻敋濠婂懐纾奸柍褜鍓熼崺鈧い鎺戝閻?errno闂?
    crate::driver::driver_hb_age(slot)
}

fn sys_dsm_driver_unregister(slot: usize) -> i32 {
/// SYS_DSM_DRIVER_UNREGISTER(356): 闂傚倸鍊烽悞锕€顪冮崹顕呯劷闁秆勵殔缁€澶屸偓骞垮劚椤︻垶寮伴妷锔剧闁瑰瓨鐟ラ悘鈺冪磼閻樺啿鐏ラ柕鍡樺笒椤繈鏁愰崨顒€顥氶梻鍌欑绾绢參骞婇幘鍓佺煋闁荤喐澹嗛弳锔界節闂堟侗鍎忛幆鐔兼⒑閹稿孩顥嗗┑顔哄€曢埢鎾愁潨閳ь剙顫忕紒妯诲闁告縿鍎查惃鎴︽⒑缁嬫鍎愰柟鐟版喘瀵?
    crate::driver::driver_unregister(slot)
}

fn sys_dsm_set_state(slot: usize, state: u32) -> i32 {
/// SYS_DSM_SET_STATE(357): 濠电姷顣槐鏇㈠磻閻旂厧绠犻柟鎯х－閺嗭附銇勯幒宥囧妽闁告瑥绻橀弻宥夊传閸曨偀鍋撴繝姘厺闁哄倸绨遍弨浠嬫煟濡绲婚柡鍡樼懅閹喖顫濋懜纰樻嫼闂佺粯鎸哥€垫帒鈻撻悩瑁佺懓顭ㄩ幇顔拘滃┑鈽嗗亜閹虫﹢宕洪敓鐘插窛妞ゆ棃妫垮Ч妤呮⒒娴ｅ搫甯堕柟鑺ョ矒閵嗗倹绂掔€ｎ亞锛涢梺瑙勫劤椤曨參鎮烽悷鎵虫斀闁绘ɑ褰冮顐ｃ亜閿斿搫绲篹ady/Faulted 缂傚倸鍊搁崐鐑芥倿閿斿墽鐭欓柟娆″眰鍔戦崺鈧い鎺戝€荤壕濂稿级閸稑濡奸柛婵嗘惈閳?
    let state = match state {
        0 => crate::driver::DriverState::Present,
        1 => crate::driver::DriverState::Bound,
        2 => crate::driver::DriverState::Ready,
        3 => crate::driver::DriverState::Faulted,
        _ => return EINVAL,
    };
    crate::driver::driver_set_state(slot, state);
    0
}

pub fn set_current_trapframe(ptr: u64) {
    crate::percpu::set_current_trapframe(ptr);
}
pub(crate) fn caller_user_rip() -> u64 {
    let fr = crate::percpu::current_trapframe() as *mut TrapFrame;
    if fr.is_null() { 0 } else { unsafe { (*fr).rip } }
}
fn current_trapframe() -> *mut TrapFrame {
    crate::percpu::current_trapframe() as *mut TrapFrame
}

// -----------------------------------------------------------------------
// ERESTART: rewind saved RIP so the syscall is re-executed on next schedule.
// Returns the original syscall number (trap_handler writes it back to rax).
// syscall,rpc 闂傚倸鍊搁崐鐑芥倿閿曚降浜归柛鎰典簽閻挸顪冪€ｎ亝鎹ｉ柣婊冾煼閺屾盯濡烽鐓庮潻缂備緡鍋勭粔褰掑蓟閵堝绠瑰ù锝堫潐闁款參姊烘导娆戠暠妞ゎ厾鍏橀獮鍐亹閹烘垹鍊炲銈嗗笂閻掞箓寮抽悩缁樷拺婵炶尪顔婄花鐑芥煕濡も偓閸熷潡鎮惧畡閭︽建闁逞屽墮閻ｇ兘濡搁埡濠冩櫍閻熸粌绉瑰?
// pub(crate): service_fs rpc 闂傚倸鍊风欢姘焽閼姐倖瀚婚柣鏃傚帶缁€澶愬箹濞ｎ剙濡介柛瀣ㄥ€濋弻鐔衡偓娑欘焽缁犮儵鏌?/dev /sys 闂傚倷绀侀幖顐λ囬柆宥呯？闁圭増婢樼粈鍫熺箾閸℃ê绔惧ù婊冪秺閺屾稑鐣濋埀顒勫磻濞戞瑥顕遍柣妯碱暯閸嬫捇鐛崹顔煎闂佺娅曢崝妤呭焵椤掑倹鍤€妞わ妇鏁诲濠氭晸閻樿尙顦ㄥ銈嗘尵閸犳捇濡撮幇顒夋富闁靛牆绻樺顕€鏌ｉ幙鍕瘈妤犵偛鍟粋鎺斺偓锝庘偓顓涙櫊閺屻劑寮崶璺烘婵犵鈧彃宓嗘慨濠冩そ瀹曨偊宕熼鐑嗘毇闂備礁婀遍埛鍫ュ磻婵犲倻鏆﹂柛婵嗗珋閺冨牆宸濇い鎾跺С缁辨粓姊绘担鍛婃儓闁稿﹣绮欐俊鎾焵椤掑嫭鐓?// 闂?1 tick(闂傚倷娴囬褍顫濋敃鍌︾稏濠㈣泛鑻弸鍫⑩偓骞垮劚閹峰銆掓繝姘厱鐎光偓閳ь剟宕戝☉銏♀拻妞ゆ牜鍋為悡蹇撯攽閻愯尙浠㈤柛鏃€绮撻弻锟犲幢濡や礁娈楀┑?闂傚倸鍊风粈渚€骞夐敓鐘冲殞闁诡垎灞惧兊闂佹寧娲栭崑鍡涘极婵犲洦鐓冪憸婊堝礈閻旂厧钃熼柨婵嗩檧缂嶆牗銇勯幒鍡椾壕婵犵鈧尙鐭欓柡灞剧洴閸╋繝宕掑鍕灡婵°倗濮烽崑鎰板磻閹惧绠鹃柟鐐綑閻掑綊鏌涚€ｎ偅宕岄柡灞剧洴閺佹劙宕卞Ο琛″亾閹邦喒鍋?
// 闂傚倸鍊风粈渚€骞夐敓鐘冲亱闁哄洨濮风粈濠傗攽閻樺弶鎼愰柛灞诲姂閺屾洟宕煎┑鍥舵￥闂佸磭绮弻銊╁煘閹达附鍋愰柟缁樺笚閻忔捇姊虹粙璺ㄦ噳闁搞儯鍔庨崢鐢电磽閸屾瑧鍔嶉柨姘攽椤旂厧鏆為柟?闂傚倷娴囧畷鍨叏閺夋嚚娲煛閸滀焦鏅悷婊勬煥閻ｇ兘宕崟顓熸畷闂佸憡娲﹂崑鍌滄閸洘鍊垫鐐茬仢閸旀岸鏌熼搹顐㈠闁逞屽墰閹虫捇藝閻㈢钃熸繛鎴烆焸閺冨牆绀嬫い鎺戝€稿☉褔姊绘担瑙勫仩闁告柨绉撮悾婵堢矙鐠恒劍娈?闂傚倸鍊搁崐椋庢閿熺姴绀堟繛鍡樻尰閸婅埖绻濋棃娑卞剰闁稿被鍔戦弻鏇㈠醇濠垫劖笑闂?syscall 闂?HLT 濠电姴鐥夐弶搴撳亾閺嶎厹鈧啴宕卞▎灞戒壕缂佹绋戝ù鍌炲极閸℃稒鐓欑紓浣靛灩閺嬫盯鎮楀顒夋Ш闁逞屽墮缁犲秹宕曢柆宥呯疇閹兼惌鐓夌紞鏍煏閸繍妲哥紒鐙欏洦鐓冮柛婵嗗閳ь剙顭锋俊鎾箳濡や胶鍘撻柣鐘叉搐閻即宕戦姀鐘斀?// -----------------------------------------------------------------------
/// Nonzero = svc_wait rewound rip-2 and yielded (idle wakeup path);
/// trap_handler writes rax back to the original syscall number.
pub(crate) static REPLAY_NR: AtomicU32 = AtomicU32::new(0);

pub(crate) fn take_replay_nr() -> u64 {
    REPLAY_NR.swap(0, Ordering::Relaxed) as u64
}

pub(crate) fn block_and_restart_syscall() -> i32 {
    let fr = current_trapframe();
    let nr = if !fr.is_null() {
        unsafe {
            (*fr).rip = (*fr).rip.wrapping_sub(2);
            
            
            (*fr).rax as i32
        }
    } else {
        0
    };
    sched::yield_current();
    if sys_signal::has_pending_unignored() {
    // 闂傚倸鍊风粈渚€骞楀鍫濈；闁硅揪绠戠壕瑙勭節闂堟侗鍎忛柣銈庡櫍閹鏁愭惔鈩冪亪闁荤喐鐟辩粻鎾荤嵁閺嶎厼绠规い鎾跺仧娴狀垳绱撴担鐟板妞ゃ劌锕濠氬Χ閸涘憞鍥х倞鐟滃秵鎱ㄩ弴鐐╂斀闁绘﹩鍋勬禍鐐箾閹炬潙鐒归柛瀣尵閳ь剚顔栭崰姘跺极婵犳哎鈧線寮崼婵堫槹濡炪倖鍔х徊鍧楀焵椤掑浜濈紒缁樼洴楠炲鎮欓弶鎴︾€烘繝娈垮枛閿曪箓骞婇幘缁樻櫇闁靛繈鍊ら弫鍥煟濡搫鏆卞ù鐘茬箰椤啴濡堕崱妤€顫囬梺鎼炲姀濞咃綁鍩€椤掍浇澹樼紓宥咃躬瀵鏁愭径瀣珳闂佸憡鍔戦崝灞炬叏閵忕姭鏀介柣鎰皺婢ф盯鏌涢妸銉ヮ暢缂侇喗宀搁弻鍡楊吋閸涱垯绱滈梻浣告啞閸旀牞銇愰崘顔肩厺闊洦绋掗埛鎴︽煙缁嬫寧鎹ｉ柍钘夘樀閺岋綁顢樺┑濠傚帯闂佺懓绠嶉崹浠嬬嵁鐎ｎ喗鏅濋柍褜鍓熼幃?EINTR闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鏌涘☉鍗炵仯缂佺姵鏌ㄩ…鍧楁嚋闂堟稑顫嶉梺缁樻尭閸婂鍩€椤掆偓缁犲秹宕曢崡鐐嶆稑鈻庨幘宕囬獓?syscall闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮?    // trap 闂傚倷绀侀幖顐λ囬锕€鐤炬繝濠傜墕閽冪喖鏌曟繛鍨壄婵炲樊浜滈崘鈧銈嗗姧缁茬晫澹曢姘兼富闁靛牆妫涙晶顒佹叏濡濡跨紒顕嗙秮閹瑩鎮滃Ο鐓庡箺?deliver_signals 闂傚倸鍊搁崐鎼佸磹閹间礁绠犻幖杈剧稻瀹曟煡鏌熼柇锕€澧伴柡鍡愬€濋弻娑㈠焺閸忕媭浜炲▎銏ゆ倷閻戞鍘遍梺鍝勬储閸斿矂鐛Δ鍛厱濠电姴瀚禒婊勩亜椤愶綆娈旈柍钘夘槸閳诲骸螣閻撳骸歇濠碉紕鍋戦崐鏍箰閹间讲鈧箑鐣￠幍顔芥濠电娀娼ч鍛劔闂備線娼ч悧鍡椕洪妸鈺佺厺闁哄洢鍨洪埛鎴︽煙缁嬫寧鎹ｉ柍钘夘槹缁绘盯宕楅悡骞洀t/stop闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、姗€濮€閻橀潧濮?
        return EINTR;
    }
    nr
}

// -----------------------------------------------------------------------
// Errno constants
// -----------------------------------------------------------------------
pub const EPERM: i32 = -1;
pub const ENOENT: i32 = -2;
pub const ESRCH: i32 = -3;
pub const EINTR: i32 = -4;
pub const EIO: i32 = -5;
pub const EBADF: i32 = -9;
pub const ECHILD: i32 = -10;
pub const EAGAIN: i32 = -11;
pub const ENOMEM: i32 = -12;
pub const EFAULT: i32 = -14;
pub const EACCES: i32 = -13;
pub const EEXIST: i32 = -17;
pub const EXDEV: i32 = -18;
pub const EINVAL: i32 = -22;
pub const ENOTDIR: i32 = -20;
pub const EISDIR: i32 = -21;
pub const EMFILE: i32 = -24;
pub const ENOTTY: i32 = -25;
pub const EFBIG: i32 = -27;
pub const ENOSPC: i32 = -28;
pub const EROFS: i32 = -30;
pub const EBUSY: i32 = -16;
pub const EPIPE: i32 = -32;
pub const ENAMETOOLONG: i32 = -36;
pub const ENOSYS: i32 = -38;
pub const ENOTEMPTY: i32 = -39;
pub const EMSGSIZE: i32 = -90;

// -----------------------------------------------------------------------
// Per-process capability table 闂?types live in process.rs
// -----------------------------------------------------------------------
use process::{CapEntry, CapObject};

fn proc_slot_for_pid(pid: u32) -> Option<usize> {
    process::table_locked()
        .iter()
        .position(|p| p.pid == pid && p.state != ProcState::Free)
}

pub(crate) fn current_proc_slot() -> usize {
    // 闂傚倸鍊烽懗鍫曘€佹繝鍌楁瀺闁哄洨濮甸弳婊堟煟閹邦剛浠涙い顐ｆ礋閺屻劑寮崼鐔告闂佺顑嗛幐鎼佸煡婢跺ň鏋嶆い鎾楀倿鍋楀Δ鐘靛仦閹瑰洭宕洪敓鐘插窛妞ゆ梹鍎虫慨鐑芥⒒娴ｈ櫣甯涙俊顐＄閻ｇ兘鎮介崨濠備簻闂佸憡渚楅崹顏堝磻閹捐鍨傛い鎰剁悼閸戯繝鏌ｆ惔銏ｅ闁硅姤绮屽嵄闁规壆澧楅崕宥夋煕瀹ュ孩顏?CPU 濠电姷鏁搁崕鎴犲緤閽樺娲晜閻愵剙搴婇梺绋跨灱閸嬬偤宕?(pid, slot)闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈惧瘜閺佸﹤鈹戞径灞惧瘜 闂傚倸鍊风粈渚€骞夐敓鐘偓鍐幢濡炴洖鎼埞鎴犫偓锝庡亜閸擃參姊虹紒妯荤叆闁告艾顑夐幃鐐寸節濮橆厾鍘甸梺缁樺灦閿氶柣鎺楃畺閺屸剝寰勬惔顔兼闂佸疇妫勯ˇ鐢哥嵁濡櫣鏆﹂柛銉ユ閸ㄦ椽濡甸崟顖涙櫆闁伙絽鑻銊╂⒑鐠団€虫灆缂侇喗鐟╅崹楣冩晝閸屾氨顔婇梺鍝勫暙閸嬪棗危?
    let pid = sched::current_pid();
    // 闂傚倸鍊风粈渚€骞夐敍鍕煓闁圭儤顨呴崹鍌涚節闂堟侗鍎愰柛銈呯墦閺岀喐娼忛崜褏鏆犵紒缁㈠幐閸嬫捇姊绘担鍛婂暈闁告梹鐗為妵鎰板礃椤忓懏娈伴梺瑙勫劶婵倝鍩涢幋婵愮唵閻犺櫣鍎ら幉鍛娿亜閿旇偐鐣甸柡灞剧☉铻ｇ紒瀣氨閸嬫挸鈹戠€ｎ亣鎽曢梺绯曞墲椤ㄥ繘宕ョ€ｎ喗鐓曟繛鎴濆船楠炴牗绻涢崗鐓庣伌婵﹥妞介獮鎰償閿濆倹顫嶆繝鐢靛О閸ㄥ綊宕滃纰縜ll 婵犵數濮甸鏍闯椤栨粌绶ら柣锝呮湰瀹曟煡鏌熸潏鎯х槣闁轰礁鍟撮弻銈吤圭€ｎ偅鐝栫紒?ptrace_enter/deliver_signals 闂傚倷娴囧畷鍨叏閹绢噮鏁勯柛娑欐綑閻ゎ喖霉閸忓吋缍戦柡瀣╃窔閺屾洟宕煎┑鍥舵￥闂佸磭绮Λ鍐蓟閺囥垹閱囨繝闈涙祫缁辩偤姊虹粙璺ㄦ噳闁搞儯鍔庨崣鍡椻攽閻愭潙鐏﹂柨鏇楁櫅鍗遍柛顐ｆ礃閻?
    if let Some((cpid, slot)) = crate::percpu::cached_proc_slot() {
        if cpid == pid {
            return slot;
        }
    }
    let slot = proc_slot_for_pid(pid).unwrap_or(0);
    crate::percpu::set_cached_proc_slot(pid, slot);
    slot
}

fn alloc_fd(slot: usize) -> Option<usize> {
    let mut procs = process::table_locked();
    if let Some(i) = procs[slot].caps.iter().position(|e| e.is_free()) {
        return Some(i);
    }
    procs[slot].caps.try_reserve(1).ok()?;
    procs[slot].caps.push(CapEntry::free());
    Some(procs[slot].caps.len() - 1)
}

fn fd_entry(slot: usize, fd: usize) -> CapEntry {
    process::table_locked()[slot]
        .caps
        .get(fd)
        .cloned()
        .unwrap_or_else(CapEntry::free)
}

fn set_fd_entry(slot: usize, fd: usize, entry: CapEntry) {
    let mut procs = process::table_locked();
    let len = procs[slot].caps.len();
    if fd >= len && procs[slot].caps.try_reserve(fd + 1 - len).is_ok() {
        procs[slot].caps.resize_with(fd + 1, CapEntry::free);
    }
    if let Some(dst) = procs[slot].caps.get_mut(fd) {
        *dst = entry;
    }
}

fn pop_escape_byte(slot: usize) -> Option<u8> {
    process::table_locked()[slot].esc.pop()
}

fn set_escape_bytes(slot: usize, bytes: &[u8]) {
    process::table_locked()[slot].esc.fill(bytes);
}

// -----------------------------------------------------------------------
// User-space memory access helpers
// -----------------------------------------------------------------------
pub(super) fn check_user_ptr(ptr: u64, len: u64) -> Result<(), i32> {
    if ptr < vmm::USER_BASE || ptr >= vmm::USER_MAX {
        return Err(EFAULT);
    }
    if len > 0 && ptr.checked_add(len).map_or(true, |end| end > vmm::USER_MAX) {
        return Err(EFAULT);
    }
    Ok(())
}

/// 濠电姷鏁搁崑娑㈩敋椤撶喐鍙忛柡澶嬪殮瑜版帗鍊婚柦妯侯槹閻庮剟姊洪棃娑氬妞わ富鍨崇划濠氭晲婢跺鍘介梺闈涚墕妤犳悂鎮橀敓鐘崇厽婵犻潧娲﹀畷宀勬煛瀹€鈧崰鎰八囬悧鍫熷劅闁斥晛鍟伴埀顒冾嚙閳规垿鎮╅顫闂備礁婀遍搹搴ㄥ窗閺嶎厽鐓ラ柕鍫濐槹閻撳啰鎲稿鍫濈婵炴垯鍨圭粻鐔兼煙缂併垹鏋熼柡鍛叀閺屾盯鍩勯崘顏呭枦闂佺顑嗛幐鑽ょ矉閹烘柡鍋撻敐搴′簻濞存粓浜跺娲礃閸欏鍎撻梺鍝ュ櫏閸ㄨ泛鐣烽幇鐗堝€烽柣鎴灻禒鍝勵渻閵堝棛澧俊顐ｎ殘缁棃宕滄担铏圭劶闂佸憡甯╅弲绫秠 闂傚倷娴囧畷鍨叏瀹曞洦濯伴柨鏇炲€搁崹鍌炴煙濞堝灝鏋熸い鎰矙閺岋綁骞囬鑺ユ瘎缂佺偓鍎抽妶鎼佸蓟閿濆妫橀柛顭戝櫘閺嗐垹顪冮妶鍛濞存粌鐖煎璇测槈濠婂懐鏉搁柣搴秵娴滄粍鎱ㄦ惔銊﹀仭婵犲﹤鎳庨。濂告煟閳哄﹤鐏︾€殿噮鍋勯濂稿幢濡ゅ啰鐛繝鐢靛仦閸ㄨ泛顫濋妸鈺傚仒?
/// 1) 濠电姷鏁搁崑鐐差焽濞嗘挸瑙﹂悗锝庡枟閺咁亪姊绘担鍛婂暈閽冭京绱掔€ｎ偆澧靛┑锛勬暬楠炲洭寮剁捄顭戝晪闂備礁鎲￠崝鏇炍熸繝鍥у嚑闁?CR3 濠电姷顣槐鏇㈠磻閹达箑纾归柟鎹愭硾缁躲倕鈹戦悩瀹犲鏉╂繈姊洪崨濠傚Е闁哥姵顨婂鏌ヮ敆閸曨剛鍘遍悷婊冪箰閳绘捇鈥旂粵銈沴l 濠电姷鏁告慨浼村垂閻撳簶鏋栨繛鎴炲焹閸嬫挸顫濋悡搴㈢彎濡ょ姷鍋涢崯顖滄崲濠靛鐐婄憸搴＄暤瀹ュ鈷戦梻鍫熶腹濞戙垹绀嬫い鎺嶇贰閸氬倿姊?CR3 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟闂寸贰閺佸嫰鏌熺€电校妞ゎ偅娲樼换婵嬪即閻樺磭鏆痮c.page_dir 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牜鍋涢崹鍌炴煟閵忋埄鐒剧紒鈧崒娑楃箚妞ゆ牗绻傞崥褰掓煃?///    闂傚倷娴囬褎顨ョ粙鍖¤€块梺顒€绉寸壕濠氭煏閸繃濯奸柣?CR3 闂傚倸鍊峰ù鍥磻閹板叓澶愬箛椤旂厧鐏婇梺缁樺姦閸忔稓鎹㈤崱妯镐簻闁规儳宕悘顏堟煕閵堝倸浜鹃梺璇查閸樻粓宕戦幘缁樼厱闁哄洢鍔屾晶濠氭煃瑜滈崜姘跺垂閸ф钃熼柨鐔哄Т缁€鍐煕閺囥劌浜為懖鏍磽娴ｆ彃浜鹃梺绯曞墲缁嬫帡鎮?/// 2) 闂傚倸鍊烽懗鍫曞箠閹惧墎涓嶇€广儱顦崹鍌滄喐閻楀牆绗掗柛姘愁潐閵囧嫰骞樼捄鐑樼€繛瀛樼矋缁酣鎯€椤忓牆绾ф繛鍡欏亾妤旂紓鍌欒閸嬫捇鏌涢幋鐘冲窛E_SWAPPED闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、娑㈡倷閹绘帒浜?swap-in 闂傚倸鍊峰ù鍥敋閺嶎厼鍌ㄧ憸鐗堝笒閸ㄥ倻鎲搁悧鍫濆惞闁搞儺鍓欓拑鐔兼煏婢跺牆鍔滈柣搴墴濮婅櫣绱掑鍡樼暥闂佺粯顨呭Λ娑氬垝婵犲洦鏅濋柛灞剧〒閸樻捇姊洪棃娑辨闂傚嫬瀚伴幃鈥斥槈閵忥紕鍘撻悷婊勭矒瀹曟粌顫濋澶嬬稁闂佺厧顫曢崐鏇㈠垂濠靛鈷戦柛顭戝櫘閸庢垿鏌嶇紒妯烩拻闁逞屽墮缁犲秹宕曢柆宥嗗亱闁糕剝绋戦崒銊╂煙缂併垹鏋熼柣?lazy_alloc 闂傚倸鍊风粈渚€骞夐敍鍕殰闁圭儤鍤﹀☉妯锋斀閻庯綆浜滈崑?
///    闂傚倸鍊搁崐鎼佸磹缁嬭娑橆煥閸愶絾鐏冨┑鐐村灟閸ㄥ湱绮婚鑺ュ弿婵☆垰娼￠崫娲煕閻斿憡銇濋柡灞剧洴閸╁嫰宕橀鍛珬缂備焦鍎宠ぐ鐐哄础閹惰棄钃熼柣鏃囧亹瀹撲線鏌涢…鎴濇灓濞寸姴銈稿娲箹閻愭祴鍋撻妶澶婂偍濞寸姴顑呮闂佸憡娲﹂崢濂稿几閸繍鐔嗛悹楦挎閻忚鲸銇勯敂璇叉珝婵﹥妞藉畷銊︾節閸曨偅娈圭紓鍌欒兌婵敻宕归崹顔炬殾鐟滅増甯╅弫宥夋煟閹邦剙绾ч柣搴墴濮婅櫣绱掑鍡樼暥闂佺粯顨呭Λ娑氬垝婵犲洦鏅濋柍褜鍓熼崺銉﹀緞閹邦剛顔掗梺鍛婎殘閸嬬喐绂掓總鍛娾拺闂傚牊绋掓径鍕煕閵娿儱顣崇紒顔界懄瀵板嫰骞囬鍌滄綁闂備焦鎮堕崕鏉戔枖濞戞ǚ鏋旀繛宸簼閳锋垿鏌涘☉姗堝伐缂佹纰嶇换婵嬪閳藉懓鈧法鈧娲╃紞鈧紒鐘崇☉閳藉鈻庣仦鎯х樁闂備浇宕垫慨宕囩矆娴ｉ潻鑰块梺顒€绉跺畵?
fn resolve_user_phys(
// 3) 鏈€鍚庡洖閫€杩涚▼ ?+ 鎯版€у垎閰嶃??
    cr3_pd: &vmm::UserPageDir,
    proc_pd: &vmm::UserPageDir,
    vmas: &[vmm::Vma],
    virt: u64,
) -> Option<crate::pmm::PhysAddr> {
    if let Some(p) = vmm::translate(cr3_pd, virt) {
        return Some(p);
    }
    if let Some(p) = try_swap_in(cr3_pd, vmas, virt) {
        return Some(p);
    }
    if let Some(p) = vmm::translate(proc_pd, virt) {
        return Some(p);
    }
    if let Some(p) = try_swap_in(proc_pd, vmas, virt) {
        return Some(p);
    }
    if vmm::lazy_alloc_user_page(proc_pd, vmas, virt, false) {
        return vmm::translate(proc_pd, virt);
    }
    None
}

fn try_swap_in(pd: &vmm::UserPageDir, vmas: &[vmm::Vma], virt: u64) -> Option<crate::pmm::PhysAddr> {
    if pd.phys == 0 {
        return None;
    }
    let raw = unsafe {
        let p = vmm::leaf_pte_ptr(pd.phys, virt)?;
        *p
    };
    if raw & vmm::PTE_SWAPPED == 0 {
        return None;
    }
    let vma = vmm::vma_find(vmas, virt)?;
    let writable = vma.writable();
    let exec = vma.prot & vmm::VMA_EXEC != 0;
    if vmm::swap_in(pd, virt, raw, writable, exec) {
        vmm::translate(pd, virt)
    } else {
        None
    }
}

fn copy_user_str(virt: u64, out: &mut [u8]) -> Result<usize, i32> {
    if virt < vmm::USER_BASE || virt >= vmm::USER_MAX {
        return Err(EFAULT);
    }
    let pid = sched::current_pid();
    let procs = process::table_locked();
    let proc = procs.iter().find(|p| p.pid == pid).ok_or(EFAULT)?;
    // syscall 濠电姷鏁告慨浼村垂閻撳簶鏋栨繛鎴炲焹閸嬫挸顫濋悡搴㈢彎濡ょ姷鍋涢崯顖滄崲濠靛鐐婄憸搴＄暤瀹ュ鈷戦梻鍫熶腹濞戙垹绀嬫い鎺嶇贰閸氬倿姊?CR3 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟闂寸贰閺佸嫰鏌熺€电校妞ゎ偅娲熼弻锝呂旈埀顒勬偋閸℃侗鏁嬮弶鍫涘妺缁诲棙銇勯弽銊ь暡闁诡垰鐗撻幃浠嬵敍濡搫濮﹂梺鍝勭焿缂嶄線鏁愰悙渚晢闁逞屽墯娣囧﹪鎳栭埡鍐紳閻庡箍鍎遍幏瀣磿閺冨倵鍋?CR3 濠电姷顣槐鏇㈠磻閹达箑纾归柟鎹愭硾缁躲倕鈹戦悩瀹犲鏉╂繈姊洪崨濠傚Е濞存粍鐗犲畷鎴﹀箻閼搁潧鏋傞梺鍛婃处閸橀箖宕ｅ┑鍫㈢＝闁稿本姘ㄥ瓭闂佺娅曢敃銏ょ嵁閸愨晝顩烽悗锝庘偓顓涙櫊閺屻劑寮村Δ鈧禍楣冩⒑缂佹ɑ灏版繛鑼枛瀵鏁愭径妯绘櫆闂佺硶鍓濋〃鍡涙倵婵犳碍鈷?
    let cur_cr3: u64;
    // 濠电姷顣槐鏇㈠磻閹达箑纾归柟鎹愭硾缁躲倕鈹戦悩瀹犲鏉╂繈姊洪崨濠傚Е闁哥姵顨婂鏌ヮ敆閸曨剛鍘遍悷婊勭矊閿曘垻妲愰埀鐞?page_dir 闂傚倸鍊风粈渚€骞夐敓鐘冲仭妞ゆ牜鍋涢崹鍌炴煟閵忋埄鐒剧紒鈧崒娑楃箚妞ゆ牗绻傞崥褰掓煃?CR3 闂傚倸鍊峰ù鍥磻閹板叓澶愬箛椤旂厧鐏婇梺缁樺姦閸忔稓鎹㈤崱妯镐簻闁规儳宕悘顏堟煕閵堝倸浜鹃梺璇查閸樻粓宕戦幘缁樼厱闁哄洢鍔屾晶濠氭煃瑜滈崜姘跺垂閸ф钃熼柨鐔哄Т缁€鍐煕閺囥劌浜為懖鏍磽娴ｆ彃浜鹃梺绯曞墲缁嬫帡鎮￠妷锔剧闁瑰鍋熼幊浣虹磼缂佹鎽€3 濠电姷顣槐鏇㈠磻閹达箑纾归柟鎹愭硾缁躲倕鈹戦悩瀹犲鏉╂繈姊洪崨濠傚Е闁哥姵鐗滈悮鎯ь吋婢跺鍘藉┑鈽嗗灡鐎笛囨偟椤忓棙鍋樺┑鍌氭啞閻?    // 闂傚倸鍊风粈渚€骞栭锕€鐤柟鍓佺摂閺佸﹪鏌熼柇锕€鏋熸い顐ｆ礃缁绘盯宕卞Δ浣侯洶闂佹悶鍊栧ú鐔煎蓟濞戞矮娌柣鎰靛墰濞堛倝姊虹化鏇熸珕妞ゃ劌锕璇测槈閵忕姷鐤€濡炪倖甯婄粈浣糕枍閵堝鈷戠紓浣癸供濞堟瑦绻涢崨顔界缂侇喗鐟﹀鍕偓锝庡墰閻﹀牊绻涙潏鍓хК婵炲拑缍侀獮澶愵敋閳ь剙顫忓ú顏勪紶闁告洦鍋€閸嬫挾绮欏Λ闈涚秺瀹曠喖顢橀悤浣圭稐婵犳鍠楅…鍫濃枖濞戙垺鍊峰┑鐘叉处閻撶喖鏌熼柇锕€鐏涢柍褜鍏橀崑鎾绘⒑缁嬫鍎愰柟鐟版喘瀹曟椽鍩€椤掍降浜滈柟鍝勭Ф閸斿秴霉濠у灝鈧牜鎹㈠☉銏犵闁绘劘灏欓崝浼存⒑閸濆嫯顫﹂柛濠冪箞楠炲啰鎹勭悰鈩冾潔闂佸搫璇為崗閿櫊濮?
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cur_cr3); }
    let cr3_pd = vmm::UserPageDir { phys: (cur_cr3 & !0xFFF) as u64, pcid: 0 };
    for i in 0..out.len() {
        let va = match virt.checked_add(i as u64) {
            Some(v) => v,
            None => return Err(EFAULT),
        };
        if va < vmm::USER_BASE || va >= vmm::USER_MAX {
            return Err(EINVAL);
        }
        let phys = match resolve_user_phys(&cr3_pd, &proc.page_dir, &proc.vmas, va) {
        // demand-paging 闂傚倸鍊烽懗鍫曗€﹂崼銏″床闁瑰濮撮崹婵堚偓鍏夊亾闁逞屽墴閹崇偤鏌嗗鍛唴闂佸吋浜介崕鎻掆枍閺嵮€鏀芥い鏃傜摂閻掔偓绻涢崨顔界鐎规洘娲樼€佃偐鈧稒顭囬崢?VMA 闂傚倸鍊烽悞锕傛儑瑜版帒绀夌€光偓閳ь剟鍩€椤掍礁鍤ù婊呭仱楠炴垿濮€閻欌偓濞尖晠鏌ら幖浣规锭濞寸姷鍘ч埞鎴︽倷閸欏妫￠梺鍦焾閻栧ジ宕洪埀顒併亜閹哄棗浜惧銈忕細閸楁娊寮澶婄妞ゆ梻鍘ч崬銊ヮ渻閵堝骸骞楅柛銊ョ仛缁傛帟銇愰幒鎾跺幗闂佺粯锚瀵泛顔忓┑鍫㈢＜妞ゆ洖鎳庨悘鐘炽亜椤忓嫬鏆ｇ€规洘甯￠幃娆撴嚑椤掑倹姣庨梻鍌欒兌缁垶銆冮崨瀛樺亱闁告劦鍠栫壕濠氭煙閹规劦鍤冩俊鎻掝煼濮婃椽骞栭悙鎻掝瀳闂備礁搴滅紞浣割嚕缂佹绡€闁稿被鍊曢幃鎴︽⒑閸涘﹤濮х紒鑼跺Г缁?
            Some(p) => p,
            None => return Err(EFAULT),
        };
        let ch = unsafe { vmm::under_kern_pd(|| *vmm::phys_win(phys)) };
        // phys_win 闂?identity 闂傚倸鍊风粈浣革耿闁秮鈧箓宕煎婵囨そ椤㈡﹢濮€閻樻鍞甸梻浣芥硶閸犳挻鎱ㄩ幘顔藉剹婵°倓闄嶆禍婊堢叓閸ャ劍灏い蹇ｄ邯濡?CR3 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟闂寸缁犺銇勯幇鍓佺暠闁肩缍婇弻鐔虹磼閵忕姵鐏堥梺鍛婂姀閸嬫捇姊绘担鍝ョШ婵☆偄娼″钘夘吋婢跺﹦鍔﹀銈嗗坊閸嬫挻銇勯敃鍌欐喚妤犵偛鍟€靛ジ寮堕幊鏂ユ櫊閺屻劑寮崒婊勬啒濠碘€虫▕閸ㄨ泛顫忓ú顏勫窛濠电姴瀚崳浠嬫⒑閹肩偛濮€婵炲鐩垾锕傚炊椤掑鏅㈤梺鍛婃处閸撴艾鈻?        // deref 闂傚倸鍊搁…顒勫磻閸曨個娲Χ婢跺﹦鐤囧┑顔姐仜閸嬫挸鈹戦敍鍕垫缂佺姵绋戦埥澶娢熺拠鑼偠?under_kern_pd闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鏌涢埄鍐槈闁肩缍婇弻鐔虹磼閵忕姵鐏堥梺鍛婂姀閸?CR3闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟娆¤娲、娆撳礈瑜忛悾鍫曟⒑閸涘﹦鈯曟繛鍏肩懅缁濡疯閸犳劙鏌熸潏鎹愮闁逞屽厸缁舵岸鐛€ｎ喗鏅濋柍褜鍓濈换?
        out[i] = ch;
        if ch == 0 {
            return Ok(i);
        }
    }
    Err(EINVAL)
}

fn copy_from_user(virt: u64, out: &mut [u8]) -> Result<usize, i32> {
    check_user_ptr(virt, out.len() as u64)?;
    let pid = sched::current_pid();
    let procs = process::table_locked();
    let proc = procs.iter().find(|p| p.pid == pid).ok_or(EFAULT)?;
    let cur_cr3: u64;
    unsafe { core::arch::asm!("mov {}, cr3", out(reg) cur_cr3); }
    let cr3_pd = vmm::UserPageDir { phys: (cur_cr3 & !0xFFF) as u64, pcid: 0 };
    for i in 0..out.len() {
        let va = match virt.checked_add(i as u64) {
            Some(v) => v,
            None => return Err(EFAULT),
        };
        let phys = match resolve_user_phys(&cr3_pd, &proc.page_dir, &proc.vmas, va) {
            Some(p) => p,
            None => return Err(EFAULT),
        };
        out[i] = unsafe { vmm::under_kern_pd(|| *vmm::phys_win(phys)) };
    }
    Ok(out.len())
}

fn copy_to_user(virt: u64, src: &[u8]) -> Result<(), i32> {
    check_user_ptr(virt, src.len() as u64)?;
    let pid = sched::current_pid();
    let procs = process::table_locked();
    let proc = procs.iter().find(|p| p.pid == pid).ok_or(EFAULT)?;
    let pd = proc.page_dir;
    let mut va = virt;
    let end = virt.checked_add(src.len() as u64).ok_or(EFAULT)?;
    while va < end {
        if !vmm::ensure_user_writable(&pd, &proc.vmas, va) {
            return Err(EFAULT);
        }
        va = (va & !0xFFF) + 0x1000;
    }
    vmm::write_user(&pd, virt, src);
    Ok(())
}

fn str_from_buf(buf: &[u8]) -> &str {
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

// -----------------------------------------------------------------------
// Sub-modules 闂?each has its own namespace; pub use re-exports the public
// items that external callers (idt.rs) need via `crate::syscall::`.
// -----------------------------------------------------------------------
mod sys_fs;
mod sys_ipc;
mod sys_io;
pub(crate) mod sys_mm;
mod sys_pgrp;
mod sys_poll;
mod sys_ptrace;
mod sys_proc;
mod sys_signal;
mod sys_time;

pub use sys_io::{free_fds, init_stdio, wake_stdin_readers};
pub use sys_ptrace::{ptrace_stop_for_wait, ptrace_syscall_enter};
pub use sys_signal::deliver_signals;

use sys_fs::{
    sys_access, sys_chmod, sys_fstat_meta, sys_fstatat, sys_ftruncate, sys_link, sys_lseek,
    sys_mkdirat, sys_readlink, sys_renameat, sys_stat_meta, sys_symlink, sys_umask, sys_unlinkat,
};
use sys_fs::{
    sys_chdir, sys_close, sys_creat, sys_fchdir, sys_fstat, sys_getcwd, sys_getdents, sys_mkdir,
    sys_console_write, sys_mknod, sys_open, sys_openat, sys_pty_alloc, sys_pty_open_slave, sys_pty_query, sys_read, sys_rename, sys_rmdir, sys_rtc_read,
    sys_stat, sys_unlink, sys_write,
};
use sys_ipc::{
    sys_cap_close, sys_cap_clone, sys_cap_clone_rights, sys_cap_get_type, sys_ns_create, sys_ns_list, sys_ns_lookup,
    sys_ns_lookup_in, sys_ns_register, sys_ns_register_named, sys_ns_unregister, sys_port_accept, sys_port_create, sys_port_poll,
    sys_port_recv, sys_port_send, sys_port_setopt, sys_port_tryrecv, sys_shm_create,
    sys_shm_create_ex, sys_shm_get_attrs, sys_shm_get_attrs_ex, sys_shm_map, sys_shm_resize, sys_shm_unmap, sys_sig_create, sys_sig_post,
    sys_sig_trywait, sys_sig_wait,
};
use sys_io::{sys_dup, sys_dup2, sys_pipe};
use sys_mm::{
    sys_dsm_shm_create, sys_dsm_shm_attach, sys_dsm_shm_lookup, sys_getenv, sys_mmap, sys_mprotect, sys_munmap, sys_rtld_map_library_page,
    sys_rtld_map_shared_image_page, sys_setenv, sys_svc_query, sys_svc_register, sys_unsetenv,
};
use sys_poll::{sys_ioctl, sys_poll, sys_select};
use sys_pgrp::{
    sys_getpgid, sys_getpgrp, sys_getsid, sys_setpgid, sys_setsid, sys_tcgetpgrp, sys_tcsetpgrp,
};
use sys_ptrace::sys_ptrace;
use sys_proc::{
    sys_arch_prctl, sys_clone, sys_exec, sys_exit, sys_fork, sys_getprocs, sys_rtld_enter,
    sys_rtld_register_fini, sys_rtld_register_tls, sys_rtld_rollback_tls,
    sys_rtld_epoch, sys_rtld_tls_module_offset, sys_rtld_unregister_tls,
    sys_sched_getparam, sys_sched_getscheduler, sys_sched_setparam, sys_sched_setscheduler,
    sys_setgid, sys_setuid, sys_system_write, sys_thread_exit, sys_wait,
    sys_waitpid,
};
use sys_signal::{sys_kill, sys_sigaction, sys_sigprocmask, sys_sigrestorer, sys_sigreturn};
use sys_time::{sys_clock_gettime, sys_nanosleep, sys_clock_nanosleep, sys_timerfd_create, sys_timerfd_settime, sys_timerfd_gettime};

// -----------------------------------------------------------------------
// Main dispatcher
// -----------------------------------------------------------------------
pub fn dispatch(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> u64 {
    // Keep the dispatcher number in the ABI's native register width. The
    // canonical table remains u32, and comparisons below widen those values.

    if nr == abi::SYS_MMAP as u64 {
        return sys_mmap(a, b, c as u32, d as u32, e, f) as u64;
    }
    if nr == abi::SYS_PTRACE as u64 {
        return sys_ptrace(a, b, c, d) as u64;
    }
    if nr == abi::SYS_LSEEK as u64 {
        return sys_lseek(a as u32, b as i64, c as u32) as u64;
    }
    let ret: i32 = match nr {
        n if n == abi::SYS_EXIT as u64 => sys_exit(a as i32),
        n if n == abi::SYS_FORK as u64 => sys_fork(),
        n if n == abi::SYS_READ as u64 => sys_read(a as u32, b, c as u32),
        n if n == abi::SYS_WRITE as u64 => sys_write(a as u32, b, c as u32),
        n if n == abi::SYS_OPEN as u64 => sys_open(a, b as u32),
        n if n == abi::SYS_OPENAT as u64 => sys_openat(a as i32, b, c as u32),
        n if n == abi::SYS_MKDIRAT as u64 => sys_mkdirat(a as i32, b, c as u32),
        n if n == abi::SYS_CLOSE as u64 => sys_close(a as u32),
        n if n == abi::SYS_WAIT as u64 => sys_wait(a),
        n if n == abi::SYS_CREAT as u64 => sys_creat(a),
        n if n == abi::SYS_UNLINK as u64 => sys_unlink(a),
        n if n == abi::SYS_EXECVE as u64 => sys_exec(a, b),
        n if n == abi::SYS_CHDIR as u64 => sys_chdir(a),
        n if n == abi::SYS_MKNOD as u64 => sys_mknod(a, b as u32),
        n if n == abi::SYS_GETPID as u64 => sched::current_pid() as i32,
        n if n == abi::SYS_GETUID as u64 => crate::security::current().uid as i32,
        n if n == abi::SYS_ACCESS as u64 => sys_access(a, b as u32),
        n if n == abi::SYS_GETGID as u64 => crate::security::current().gid as i32,
        n if n == abi::SYS_UMASK as u64 => sys_umask(a as u32),
        n if n == abi::SYS_KILL as u64 => sys_kill(a as i32, b as u32),
        n if n == abi::SYS_RENAME as u64 => sys_rename(a, b),
        n if n == abi::SYS_MKDIR as u64 => sys_mkdir(a, b as u32),
        n if n == abi::SYS_RMDIR as u64 => sys_rmdir(a),
        n if n == abi::SYS_DUP as u64 => sys_dup(a as u32),
        n if n == abi::SYS_PIPE as u64 => sys_pipe(a),
        n if n == abi::SYS_TTY_COL as u64 => crate::vga::WRITER.get().cursor().1 as i32,
        n if n == abi::SYS_GETENV as u64 => sys_getenv(a, b, c as u32),
        n if n == abi::SYS_SETENV as u64 => sys_setenv(a, b),
        n if n == abi::SYS_UNSETENV as u64 => sys_unsetenv(a),
        n if n == abi::SYS_SIGACTION as u64 => sys_sigaction(a as u32, b),
        n if n == abi::SYS_IOCTL as u64 => sys_ioctl(a as u32, b, c),
        n if n == abi::SYS_SETPGID as u64 => sys_setpgid(a as u32, b as u32),
        n if n == abi::SYS_GETPGRP as u64 => sys_getpgrp(),
        n if n == abi::SYS_SETSID as u64 => sys_setsid(),
        n if n == abi::SYS_GETPGID as u64 => sys_getpgid(a as u32),
        n if n == abi::SYS_GETSID as u64 => sys_getsid(a as u32),
        n if n == abi::SYS_TCGETPGRP as u64 => sys_tcgetpgrp(a as u32),
        n if n == abi::SYS_TCSETPGRP as u64 => sys_tcsetpgrp(a as u32, b as u32),
        n if n == abi::SYS_DUP2 as u64 => sys_dup2(a as u32, b as u32),
        n if n == abi::SYS_GETPPID as u64 => {
            let pid = sched::current_pid();
            process::table_locked()
                .iter()
                .find(|p| p.pid == pid)
                .map(|p| p.ppid as i32)
                .unwrap_or(0)
        }
        n if n == abi::SYS_RTC_READ as u64 => sys_rtc_read(a, b as u32),
        n if n == abi::SYS_SYSLOG as u64 => sys_syslog(a as i32, b, c as usize),
        n if n == abi::SYS_REBOOT as u64 => {
            crate::acpi::power_off();
        }
        n if n == abi::SYS_STAT as u64 => sys_stat(a, b),
        n if n == abi::SYS_FSTAT as u64 => sys_fstat(a as u32, b),
        n if n == abi::SYS_CHMOD as u64 => sys_chmod(a, b as u32),
        n if n == abi::SYS_STAT_META as u64 => sys_stat_meta(a, b),
        n if n == abi::SYS_FSTAT_META as u64 => sys_fstat_meta(a as u32, b),
        n if n == abi::SYS_FSTATAT as u64 => sys_fstatat(a as i32, b, c, d as u32),
        n if n == abi::SYS_UNLINKAT as u64 => sys_unlinkat(a as i32, b, c as u32),
        n if n == abi::SYS_RENAMEAT as u64 => sys_renameat(a as i32, b, c as i32, d),
        n if n == abi::SYS_FCHDIR as u64 => sys_fchdir(a as u32),
        n if n == abi::SYS_SYMLINK as u64 => sys_symlink(a, b as i32, c),
        n if n == abi::SYS_LINK as u64 => sys_link(a as i32, b, c as i32, d),
        n if n == abi::SYS_READLINK as u64 => sys_readlink(a as i32, b, c, d as u32),
        n if n == abi::SYS_UTIMENSAT as u64 => sys_fs::sys_utimensat(a as i32, b, c, d as u32),
        n if n == abi::SYS_FUTIMENS as u64 => sys_fs::sys_futimens(a as u32, b),
        n if n == abi::SYS_SETUID as u64 => sys_setuid(a as u32),
        n if n == abi::SYS_SETGID as u64 => sys_setgid(a as u32),
        n if n == abi::SYS_SYSTEM_WRITE as u64 => sys_system_write(a as u32),
        n if n == abi::SYS_MUNMAP as u64 => sys_munmap(a, b),
        n if n == abi::SYS_FTRUNCATE as u64 => sys_ftruncate(a as u32, b),
        n if n == abi::SYS_WAIT4 as u64 => sys_waitpid(a as i32, b, c as u32),
        n if n == abi::SYS_SIGRETURN as u64 => sys_sigreturn(),
        n if n == abi::SYS_CLONE as u64 => sys_clone(a, b, c),
        n if n == abi::SYS_MPROTECT as u64 => sys_mprotect(a, b, c as u32),
        n if n == abi::SYS_SIGPROCMASK as u64 => sys_sigprocmask(a as u32, b as u32),
        n if n == abi::SYS_SIGRESTORER as u64 => sys_sigrestorer(a),
        n if n == abi::SYS_ARCH_PRCTL as u64 => sys_arch_prctl(a, b),
        n if n == abi::SYS_RTLD_REGISTER_FINI as u64 => sys_rtld_register_fini(a),
        n if n == abi::SYS_RTLD_REGISTER_TLS as u64 => sys_rtld_register_tls(a, b, c, d, e, f),
        n if n == abi::SYS_RTLD_UNREGISTER_TLS as u64 => sys_rtld_unregister_tls(a),
        n if n == abi::SYS_RTLD_ROLLBACK_TLS as u64 => sys_rtld_rollback_tls(a),
        n if n == abi::SYS_RTLD_ENTER as u64 => sys_rtld_enter(a, b),
        n if n == abi::SYS_RTLD_MAP_LIBRARY_PAGE as u64 => sys_rtld_map_library_page(a, b, c),
        n if n == abi::SYS_RTLD_MAP_SHARED_IMAGE_PAGE as u64 => sys_rtld_map_shared_image_page(a, b, c, d),
        n if n == abi::SYS_RTLD_TLS_MODULE_OFFSET as u64 => return sys_rtld_tls_module_offset(a),
        n if n == abi::SYS_RTLD_EPOCH as u64 => return sys_rtld_epoch(a, b),
        n if n == abi::SYS_SCHED_GETPARAM as u64 => sys_sched_getparam(a as u32, b),
        n if n == abi::SYS_SCHED_SETSCHEDULER as u64 => sys_sched_setscheduler(a as u32, b as u32, c),
        n if n == abi::SYS_SCHED_GETSCHEDULER as u64 => sys_sched_getscheduler(a as u32),
        n if n == abi::SYS_SCHED_YIELD as u64 => {
            sched::sched_yield_current();
            0
        }
        n if n == abi::SYS_GETCWD as u64 => sys_getcwd(a, b as u32),
        n if n == abi::SYS_SCHED_SETPARAM as u64 => sys_sched_setparam(a as u32, b as u32),
        n if n == abi::SYS_FUTEX as u64 => sys_futex(a, b as i32, c as i32, d, e, f),
        n if n == abi::SYS_GETDENTS64 as u64 => sys_getdents(a as u32, b, c as u32),
        n if n == abi::SYS_GETPROCS as u64 => sys_getprocs(a, b as u32),
        n if n == abi::SYS_CLOCK_GETTIME as u64 => sys_clock_gettime(a as u32, b),
        n if n == abi::SYS_NANOSLEEP as u64 => sys_nanosleep(a, b),
        n if n == abi::SYS_CLOCK_NANOSLEEP as u64 => return sys_clock_nanosleep(a as u32, b as u32, c, d) as i64 as u64,
        n if n == abi::SYS_POLL as u64 => sys_poll(a, b as u32, c as i32),
        n if n == abi::SYS_SELECT as u64 => sys_select(a as u32, b, c, d, e),
        n if n == abi::SYS_EXIT_GROUP as u64 => sys_exit(a as i32),
        n if n == abi::SYS_GETTID as u64 => sched::current_tid() as i32,
        n if n == abi::SYS_THREAD_EXIT as u64 => sys_thread_exit(a as i32),
        n if n == abi::SYS_PORT_CREATE as u64 => sys_port_create(a as u32),
        n if n == abi::SYS_PORT_SEND as u64 => sys_port_send(a as u32, b, c as u32, d, e as u32),
        n if n == abi::SYS_PORT_RECV as u64 => sys_port_recv(a as u32, b, c as u32, d, e as u32),
        n if n == abi::SYS_PORT_TRYRECV as u64 => sys_port_tryrecv(a as u32, b, c as u32),
        n if n == abi::SYS_SIGNAL_CREATE as u64 => sys_sig_create(a as u32),
        n if n == abi::SYS_SIGNAL_POST as u64 => sys_sig_post(a as u32),
        n if n == abi::SYS_SIGNAL_WAIT as u64 => sys_sig_wait(a as u32),
        n if n == abi::SYS_SIGNAL_TRYWAIT as u64 => sys_sig_trywait(a as u32),
        n if n == abi::SYS_SHM_CREATE as u64 => sys_shm_create(a),
        n if n == abi::SYS_SHM_MAP as u64 => return sys_shm_map(a as u32),
        n if n == abi::SYS_SHM_UNMAP as u64 => sys_shm_unmap(a as u32),
        n if n == abi::SYS_SHM_GET_ATTRS as u64 => sys_shm_get_attrs(a as u32, b),
        n if n == abi::SYS_SHM_RESIZE as u64 => sys_shm_resize(a as u32, b),
        n if n == abi::SYS_NS_CREATE as u64 => sys_ns_create(a),
        n if n == abi::SYS_NS_REGISTER as u64 => sys_ns_register(a as u32, b as u32),
        n if n == abi::SYS_NS_LOOKUP as u64 => sys_ns_lookup(a, b),
        n if n == abi::SYS_NS_LIST as u64 => sys_ns_list(a, b as u32),
        n if n == abi::SYS_NS_UNREGISTER as u64 => sys_ns_unregister(a as u32),
        n if n == abi::SYS_CAP_CLOSE as u64 => sys_cap_close(a as u32),
        n if n == abi::SYS_CAP_CLONE as u64 => sys_cap_clone(a as u32),
        n if n == abi::SYS_CAP_GET_TYPE as u64 => sys_cap_get_type(a as u32),
        n if n == abi::SYS_PORT_SETOPT as u64 => sys_port_setopt(a as u32, b as u32),
        n if n == abi::SYS_PORT_ACCEPT as u64 => sys_port_accept(a as u32, b),
        n if n == abi::SYS_PORT_POLL as u64 => sys_port_poll(a as u32),
        n if n == abi::SYS_SHM_CREATE_EX as u64 => sys_shm_create_ex(a, b as u32),
        n if n == abi::SYS_SHM_GET_ATTRS_EX as u64 => sys_shm_get_attrs_ex(a as u32, b),
        n if n == abi::SYS_CAP_CLONE_RIGHTS as u64 => sys_cap_clone_rights(a as u32, b as u32),
        n if n == abi::SYS_NS_REGISTER_NAMED as u64 => sys_ns_register_named(a as u32, b, c as u32),
        n if n == abi::SYS_NS_LOOKUP_IN as u64 => sys_ns_lookup_in(a as u32, b, c),
        n if n == abi::SYS_SCHEDSTAT as u64 => return sys_schedstat(a as i32),
        n if n == abi::SYS_SWAPOUT as u64 => return sys_swapout() as u64,
        n if n == abi::SYS_DSM_DEVLIST as u64 => return sys_dsm_devlist(a, b as u32) as u64,
        n if n == abi::SYS_DSM_DRIVER_REGISTER as u64 => return sys_dsm_driver_register(a, b as u32) as i64 as u64,
        n if n == abi::SYS_DSM_DRIVER_HEARTBEAT as u64 => return sys_dsm_heartbeat(a as usize) as i64 as u64,
        n if n == abi::SYS_DSM_EVENTS as u64 => return sys_dsm_events(a, b as u32) as i64 as u64,
        n if n == abi::SYS_DSM_HB_AGE as u64 => return sys_dsm_hb_age(a as usize) as u64,
        n if n == abi::SYS_DSM_DRIVER_UNREGISTER as u64 => return sys_dsm_driver_unregister(a as usize) as i64 as u64,
        n if n == abi::SYS_DSM_SET_STATE as u64 => return sys_dsm_set_state(a as usize, b as u32) as i64 as u64,
        n if n == abi::SYS_DSM_SHM_CREATE as u64 => return sys_dsm_shm_create(a, b) as i64 as u64,
        n if n == abi::SYS_DSM_ATTACH as u64 => return sys_dsm_shm_attach(a) as i64 as u64,
        n if n == abi::SYS_DSM_LOOKUP as u64 => return sys_dsm_shm_lookup(a) as i64 as u64,
        n if n == abi::SYS_DSM_SVC_REGISTER as u64 => return sys_svc_register(a, b) as i64 as u64,
        n if n == abi::SYS_DSM_SVC_QUERY as u64 => return sys_svc_query(a) as i64 as u64,
        n if n == abi::SYS_PTY_ALLOC as u64 => return sys_pty_alloc(a, b as u32, c as u32) as i64 as u64,
        n if n == abi::SYS_PTY_QUERY as u64 => return sys_pty_query(a, b as u32, c as u32) as i64 as u64,
        n if n == abi::SYS_PTY_OPEN_SLAVE as u64 => return sys_pty_open_slave(a as u32, b as u32) as i64 as u64,
        n if n == abi::SYS_CONSOLE_WRITE as u64 => return sys_console_write(a, b as u32) as i64 as u64,
    n if n == abi::SYS_SCHED_SETAFFINITY as u64 => return sys_sched_setaffinity(a as i32, b, c) as i64 as u64,
    n if n == abi::SYS_SCHED_GETAFFINITY as u64 => return sys_sched_getaffinity(a as i32, b, c) as i64 as u64,
    n if n == abi::SYS_LAST_SCHED as u64 => return sys_last_sched(a as i32) as i64 as u64,
    n if n == abi::SYS_TIMERFD_CREATE as u64 => return sys_timerfd_create(a as u32, b as u32) as i64 as u64,
    n if n == abi::SYS_TIMERFD_SETTIME as u64 => return sys_timerfd_settime(a as u32, b as u32, c, d) as i64 as u64,
    n if n == abi::SYS_TIMERFD_GETTIME as u64 => return sys_timerfd_gettime(a as u32, b) as i64 as u64,
    n if n == abi::SYS_BOOT_LOG_DUMP as u64 => return sys_fs::sys_boot_log_dump(a as u64, b as u32) as i64 as u64,
    n if n == abi::SYS_CHOWN as u64 => return sys_fs::sys_chown(a, b as u32, c as u32) as i64 as u64,
    n if n == abi::SYS_FSYNC as u64 => return sys_fs::sys_fsync(a as u32) as i64 as u64,
    n if n == abi::SYS_REBOOT_HARD as u64 => { crate::acpi::reboot(); }
    n if n == abi::SYS_FLOCK as u64 => return sys_fs::sys_flock(a as u32, b as u32) as i64 as u64,
    n if n == abi::SYS_FCHMOD as u64 => return sys_fs::sys_fchmod(a as u32, b as u32) as i64 as u64,
    n if n == abi::SYS_FCHOWN as u64 => return sys_fs::sys_fchown(a as u32, b as u32, c as u32) as i64 as u64,
    n if n == abi::SYS_RESIZE as u64 => return sys_fs::sys_resize(a) as i64 as u64,
        _ => ENOSYS,
    };
    // Preserve negative errno values across the 64-bit syscall ABI.
    (ret as i64) as u64
}

/// Minimal private futex implementation for threads in one FormaOS process.
/// Waiting syscalls are restarted after wakeup so the userspace atomic word is
/// rechecked by the caller, matching the normal futex spurious-wakeup model.
fn sys_futex(addr: u64, op: i32, expected: i32, timeout_or_requeue: u64, addr2: u64, bitset: u64) -> i32 {
    const FUTEX_WAIT: i32 = 0;
    const FUTEX_WAKE: i32 = 1;
    const FUTEX_REQUEUE: i32 = 3;
    const FUTEX_WAIT_BITSET: i32 = 9;
    const FUTEX_WAKE_BITSET: i32 = 10;
    const FUTEX_PRIVATE_FLAG: i32 = 128;
    const FUTEX_CLOCK_REALTIME: i32 = 256;
    const FUTEX_BITSET_MATCH_ANY: u32 = u32::MAX;
    let operation = op & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
    if addr == 0 || check_user_ptr(addr, 4).is_err() {
        return EFAULT;
    }
    let pid = sched::current_pid();
    match operation {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => {
            // Syscalls execute with the kernel page table active.  User
            // mappings are not mirrored there, so a direct dereference only
            // happened to work while user space used the old low layout.
            let mut raw = [0u8; core::mem::size_of::<i32>()];
            if unsafe { copy_from_user(addr, &mut raw) }.is_err() {
                return EFAULT;
            }
            if i32::from_ne_bytes(raw) != expected {
                return EAGAIN;
            }
            let wait_bitset = if operation == FUTEX_WAIT {
                FUTEX_BITSET_MATCH_ANY
            } else {
                bitset as u32
            };
            if wait_bitset == 0 {
                return EINVAL;
            }
            let tid = sched::current_tid();
            let mut procs = process::table_locked();
            let proc = match procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                Some(proc) => proc,
                None => return ESRCH,
            };
            let thread = match proc.threads.iter_mut().find(|thread| thread.tid == tid) {
                Some(thread) => thread,
                None => return ESRCH,
            };
            thread.futex_addr = addr;
            thread.futex_bitset = wait_bitset;
            drop(procs);
            block_and_restart_syscall()
        }
        FUTEX_WAKE | FUTEX_WAKE_BITSET => {
            if expected < 0 {
                return EINVAL;
            }
            let wake_bitset = if operation == FUTEX_WAKE {
                FUTEX_BITSET_MATCH_ANY
            } else {
                bitset as u32
            };
            if wake_bitset == 0 {
                return EINVAL;
            }
            let mut woken = 0;
            let mut procs = process::table_locked();
            if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                for thread in proc.threads.iter_mut() {
                    if woken >= expected {
                        break;
                    }
                    if thread.state == process::ThreadState::Blocked
                        && thread.futex_addr == addr
                        && thread.futex_bitset & wake_bitset != 0
                    {
                        thread.futex_addr = 0;
                        thread.futex_bitset = FUTEX_BITSET_MATCH_ANY;
                        thread.state = process::ThreadState::Runnable;
                        // P4.5 濠电姷鏁搁崕鎴犲緤閽樺褰掑磼閻愯尙鐛ラ梺鍝勭▉閸樻棃宕堕鈧拑鐔兼煏婢舵盯妾繛鍛墪閳规垿顢欓弬銈勭返闂佸憡鎸诲畝绋款嚕閹惰棄宸濋悗娑櫱氶幏娲煛婢跺﹦澧戦柛鏂跨灱缁參骞掗弮鍌滐紲闂佺粯鍨熼弲娑欑閹€鏀介柨娑樺娴滃ジ鏌涙繝鍐创妞ゃ垺淇洪ˇ鍦偓瑙勬穿缂嶄礁鐣烽崡鐐╂婵炲棗鏈€垫垿姊绘担铏瑰笡婵﹤顭峰畷鏇㈠Χ閸モ晝骞撳┑掳鍊曢幊蹇涙偂濞戞埃鍋撻獮鍨姎闁瑰啿绻戝鍕礋椤栨稓鍘?+ 闂傚倷娴囧畷鍨叏閸偆顩插ù鐘差儏缁€澶屸偓骞垮劚椤︿即宕?IPI闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸嬪鏌涘☉鍗炵仯缂?
                        // wake_thread 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟缁㈠枛绾惧鏌熼崜褏甯涢柣鎾跺█閺岋綁濡舵惔锛勪画閻熸粍濡搁崨顖滐紲闁哄鐗勯崝宀勫传閸濆嫧鏀介柍銉ョ－閹界姷绱掑畝鍐у惈缂侇喗鑹鹃悾锛勭不閸嶇劋unnable() 闂傚倸鍊风粈渚€骞栭銈傚亾濮樺崬鍘寸€规洖缍婇獮搴ㄦ寠婢跺矈妲?runqueue
                        let prio = thread.priority.saturating_add(thread.prio_boost);
                        // dequeue闂傚倸鍊烽悞锔锯偓绗涘懐鐭欓柟杈鹃檮閸ゆ劖銇勯弽銊х細濞存粌婀遍幉姝岀疀閺囩噥娼?Runnable 濠电姷鏁搁崑鐐哄垂閸洖绠伴柛婵勫劤閻捇鏌熺紒銏犳灈闁活厽顨婇弻娑㈠焺閸愵亖濮囬梺鎶芥敱閹瑰洭寮婚敐澶婃闁割煈鍠椾簺闂備浇顕х换鎺楀窗閹版澘绠為柕濞垮剻閻斿吋鍤掗柕鍫濇閸熸挾绱撻崒娆掑厡缂侇噮鍨堕幃鐑芥晜閸撗呯厯婵犮垼娉涢…顒勫触鐎ｎ喗鐓曟い鎰靛亜娴滄繈鏌﹂幋婵愭█闁哄矉缍侀幃鈺侇啅椤旂厧澹堥梻浣告憸閸ｃ儵宕戦崱娑樼劦妞ゆ帒鍠氬鎰攽閻愯韬€?                        // 闂傚倸鍊风粈渚€骞楀鍫濈；闁硅揪绠戠壕瑙勭節闂堟侗鍎忛柣銈庡櫍閹鏁愭惔鈩冪亶闂佹悶鍊愰崑鎾绘⒒娴ｅ憡鍟炲〒姘殜瀹曟粌鈽夐姀鈥充画闂侀潧绻堥崐鏍磻閻樿櫕鍙忔俊顖滃帶鐢泛霉濠婂嫮鐭掗柡灞稿墲閹峰懘宕烽鐘靛帨闂備礁鎼懟顖烆敄婢舵劗宓侀柟鐑橆殔閸楄櫕淇婇妶鍌氫壕婵炲瓨绮撶粻鏍蓟濞戞ǚ妲堥柛妤冨仜缁犺崵绱掗幆褍缍栫紒顔界懇瀵鍨鹃幇浣告倯闂佸憡渚楅崰鏍汲閸績鏀介柨娑樺娴犳粓鏌涙繝鍌涘仴鐎殿噮鍋勯濂稿川椤栨稒鐣烽梻渚€鈧偛鑻晶顕€鎮￠妶鍚ゅ綊宕楅崗鑲╃▏闂佸憡鍔忛崑鎾绘⒒娴ｈ鍋犻柛搴灦瀹曟繃鎯旈姀銏㈠骄?idle hlt 濠电姷鏁搁崑鐐哄垂鐠轰警娼栧┑鐘宠壘缁愭鏌熼柇锕€鍔︽繛鎴欏灩鍥撮梺绯曞墲閻燁垰煤閹间焦鈷戠紓浣姑悘锕傛煥濮樿埖鐓冩い蹇撴閺嗩剟鏌″畝瀣瘈鐎规洘甯℃俊鍫曞川椤撶媭鍞归梻?
                        let target_cpu = thread.last_cpu as u32;
                        crate::sched::rq_enqueue_on(target_cpu, pid, thread.tid, prio, thread.vruntime);
                        if target_cpu != crate::percpu::cpu_id() {
                            crate::apic::send_ipi(target_cpu as u8);
                        }
                        woken += 1;
                    }
                }
            }
            if woken > 0 {
                sched::schedule();
            }
            woken
        }
        FUTEX_REQUEUE => {
            if expected < 0 || addr2 == 0 || check_user_ptr(addr2, 4).is_err() {
                return EINVAL;
            }
            let requeue_count = usize::try_from(timeout_or_requeue).unwrap_or(usize::MAX);
            let mut woken = 0;
            let mut moved = 0;
            let mut procs = process::table_locked();
            if let Some(proc) = procs.iter_mut().find(|p| p.pid == pid && p.is_alive()) {
                for thread in proc.threads.iter_mut() {
                    if thread.state != process::ThreadState::Blocked || thread.futex_addr != addr {
                        continue;
                    }
                    if woken < expected {
                        thread.futex_addr = 0;
                        thread.futex_bitset = FUTEX_BITSET_MATCH_ANY;
                        thread.state = process::ThreadState::Runnable;
                        let prio = thread.priority.saturating_add(thread.prio_boost);
                        // P4.5 濠电姷鏁搁崕鎴犲緤閽樺褰掑磼閻愯尙鐛ラ梺鍝勭▉閸樻棃宕堕鈧拑鐔兼煏婢舵盯妾繛鍛墪閳规垿顢欓弬銈勭返闂佺顑呭Λ婵嬪箖?FUTEX_WAKE 濠电姷鏁搁崑鐐哄垂閸洖绠伴柟缁㈠枛绾惧鏌熼崜褏甯涢柣鎾跺█閺岋綁濡舵惔锛勪画閻熸粍濡搁崨顖滐紲闁哄鐗勯崝搴ｇ不閻愮鍋撶憴鍕妞ゃ劌锕ユ穱濠囨倻閽樺鍘搁梺绋胯嫰閸婄懓煤閻旂厧钃熼柨婵嗩槸閻撴稑鈹戦悩鎻掆偓褰掓倶瀹ュ鈷戠紓浣诡焽婢瑰嫮绱撳鍕槮妞?+ 闂傚倷娴囧畷鍨叏閸偆顩插ù鐘差儏缁€澶屸偓骞垮劚椤︿即宕?IPI闂?
                        let target_cpu = thread.last_cpu as u32;
                        crate::sched::rq_enqueue_on(target_cpu, pid, thread.tid, prio, thread.vruntime);
                        if target_cpu != crate::percpu::cpu_id() {
                            crate::apic::send_ipi(target_cpu as u8);
                        }
                        woken += 1;
                    } else if moved < requeue_count {
                        thread.futex_addr = addr2;
                        moved += 1;
                    } else {
                        break;
                    }
                }
            }
            drop(procs);
            if woken != 0 { sched::schedule(); }
            woken
        }
        _ => EINVAL,
    }
}
