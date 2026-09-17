// sys_pgrp.rs — POSIX 作业控制 syscalls: setpgid / getpgrp / setsid /
//               getpgid / getsid + 最小控制终端前台进程组（tcgetpgrp /
//               tcsetpgrp，FormaOS 单 console 语义）。
//
// 模型：
//   - 每个进程有 pgid（进程组）/ sid（会话）/ tty（控制终端 id）。
//   - 组 id 0 表示"未显式入组"：按自身 pid 成组（POSIX 默认语义）。
//   - 会话：setsid 使调用者成为新会话首进程（sid = pgid = pid，脱离
//     控制终端）。会话首进程不得再 setpgid 改组（EPERM）。
//   - 控制终端：FormaOS 内核仅有单一 console（stdin/stdout/stderr），
//     视为 tty 0；前台进程组为全局状态，供 shell 作业控制使用。
use super::*;
static CONSOLE_FG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
/// 闁硅矇鍐ㄧ厬缂備礁鐗忛顒勫礈瀹ュ懎閰遍弶鈺傜〒閳昏偐绱掗崟鍓佺闁稿繈鍔岄惇顒勬晬鐏炶棄绀?console 婵☆垪鈧磭鈧兘鏁嶆径鍫氬亾?
fn fg_pgrp() -> u32 {
    CONSOLE_FG.load(core::sync::atomic::Ordering::Relaxed)
}
fn set_fg_pgrp(v: u32) {
    CONSOLE_FG.store(v, core::sync::atomic::Ordering::Relaxed);
}
fn proc_group(p: &process::Process) -> u32 {
/// 閺夆晜绋撻埢濂告儍?闁哄牆顦伴弲銉︽交濞戞埃鏌ょ紓?闁挎稒顒猤id == 0 闁?闁煎浜ｉ棅?pid闁?
    if p.pgid == 0 { p.pid } else { p.pgid }
}
fn in_group(p: &process::Process, gid: u32) -> bool {
    proc_group(p) == gid
}
// -----------------------------------------------------------------------
// sys_setpgid(pid, pgid)
//   pid == 0  闁?閻犲鍟伴弫銈夋嚀閸涙澘娈伴棅?//   pgid == 0 闁?闁哄倹婢樼紓鎾寸?pid 濞戞捁娅ｇ划宥夋⒐鐠恒劍鐣遍弶鈺傜〒閳昏偐绱?// 闂傚嫭鍔曢崺妤呮晬濮樿鲸绐楅柡宥呮搐缁烩偓濡炪倛顕ч悺銊╁捶閵娿倗鐟悗娑櫳戝鍧楁晬濞戞绐楅悹鍥ㄧ箞椤╃粯娼诲☉姘ｆ煠濞戞挸绉磋ぐ鏌ュ绩閸︻厾鐭嬮柨娑欑◥缁楀鎳楅懞銉ノ╅弶鈺傜〒閳昏偐绮旂拠鎻掓瘔濞村吋淇洪惁?
// 闁挎稑鐗婇弻濠勭磼閸曨偆绠戝銈堫唺缁楀矂鎯勯鐣屽灱闁告艾濂旂槐鎵嫚濠垫挾绀夐柟瀛樼墱濞蹭即寮介崶顏勬闂婎剦鍋呴崹姘跺棘閹殿喚鐭嬮柨娑橆槶閳?// -----------------------------------------------------------------------
pub(super) fn sys_setpgid(pid: u32, pgid: u32) -> i32 {
    let me = sched::current_pid();
    let target_pid = if pid == 0 { me } else { pid };
    let (target_exists, target_sid, is_session_leader, my_sid) = {
    // 闁告瑯浜ｉ浼存⒓閼告鍞介柨娑欑閺佸綊姊块崱妯煎ⅰ濡ょ姴鏈晶宥夋閳ь剛浠﹂悙绮瑰亾瑜濈槐娆撴焼閸喖甯抽悶娑栧妺缁楀倿宕ｉ姘秮/濞戞挸绉磋ぐ鏌ュ矗濡　鍋撻悢鐑樻殢闁稿繐宕悺銊╂晬婢跺牃鍋?
        let procs = process::table_locked();
        let target = match procs.iter().find(|p| p.pid == target_pid && p.is_alive()) {
            Some(p) => p,
            None => return ESRCH,
        };
        let sid = if target.sid == 0 { target.pid } else { target.sid };
        let my_sid = if target_pid != me {
            procs
                .iter()
                .find(|p| p.pid == me)
                .map(|p| if p.sid == 0 { p.pid } else { p.sid })
                .unwrap_or(0)
        } else {
            sid
        };
        (true, sid, target.pid == sid, my_sid)
    };
    if is_session_leader {
    // 濞村吋淇洪惁鑺ワ純閺嶎剛绠荤紒瀣儎缁绘岸骞愭担铏圭煁闂傗偓閼愁垶鐓╁ù鐘虫灮缁辨┊OSIX闁挎稒鐭槐鎵嫚濠靛娴曢弶鈺傜〒閳诲吋绋夊鍛闁瑰瓨鍔掔拹鐔煎棘閹殿喚鐭嬮柡鍜佸櫍閳ь剚纰嶉崹姘跺川濮楀牏绀嗛柕?
        return EPERM;
    }
    if target_pid != me && my_sid != target_sid {
    // 閻犳亽鍔忕换妯肩矙鐎ｎ厾娈堕柣顫妺缁绘岸骞愭担鍛婂€卞ù鍏间亢閻︾晫鐥敂鑺ュ皢闁挎稑鐗婂﹢鐗堟姜椤旇崵鐟濋悗鍦仧楠炲洭鎮ョ捄渚殸閻?setpgid 闁汇劌瀚紙鎵偓娑欏姈閻楀孩顨ュ畝瀣闁?
        return EPERM;
    }
    let new_group = if pgid == 0 { target_pid } else { pgid };
    if new_group != target_pid {
    // 闁哄倹澹嗙划宥堢疀閸涙番鈧繐顔忛幓鎺旀憼闁革负鍔嬬花顒勫嫉椤戣法绐楅悹鍥ㄧ箰缁辨繈骞嬮弽褎鐨戦柡鍕靛灣濞蹭即寮介崶顏勬闂婎剦鍋呴崹姘辩磼閸曗斁鍋?
        let exists_in_session = {
            let procs = process::table_locked();
            procs
                .iter()
                .any(|p| p.is_alive() && in_group(p, new_group) && {
                    let ps = if p.sid == 0 { p.pid } else { p.sid };
                    ps == target_sid
                })
        };
        if !exists_in_session {
            return EPERM;
        }
    }
    let mut procs = process::table_locked();
    if let Some(target) = procs.iter_mut().find(|p| p.pid == target_pid && p.is_alive()) {
        target.pgid = new_group;
    } else if !target_exists {
        return ESRCH;
    }
    0
}
pub(super) fn sys_getpgrp() -> i32 {
/// sys_getpgrp() 闁?閻犲鍟伴弫銈夋嚀閸涱喖顣查柛锔哄姀缁绘绮欑€ｎ剛鐭嬮柕?
    let me = sched::current_pid();
    process::table_locked()
        .iter()
        .find(|p| p.pid == me)
        .map(|p| proc_group(p) as i32)
        .unwrap_or(me as i32)
}
pub(super) fn sys_getpgid(pid: u32) -> i32 {
/// sys_getpgid(pid) 闁?pid 闁圭鍋撻柛锔哄姀缁绘绮欑€ｎ剛鐭嬮柨娑樻椒id == 0 闁?闁煎浜ｉ棅鈺呮晬婢跺牃鍋?
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::table_locked()
        .iter()
        .find(|p| p.pid == target && p.is_alive())
    {
        Some(p) => proc_group(p) as i32,
        None => ESRCH,
    }
}
pub(super) fn sys_setsid() -> i32 {
/// sys_setsid() 闁?闁瑰瓨鍔掔拹鐔煎棘妫颁胶绐楅悹鍥ㄧ箞椤╃粯娼诲☉姘ｆ煠闁挎稑婢僫d = pgid = pid闁挎稑鐭侀崝姘辩矉缂佹ê浠橀柛鎺戝缁挾绮╅銈囩闁?
    let me = sched::current_pid();
    let mut procs = process::table_locked();
    let p = match procs.iter_mut().find(|p| p.pid == me) {
        Some(p) => p,
        None => return ESRCH,
    };
    if proc_group(p) == me {
    // 閺夆晜绋撻埢鑲╃磼閸曨厾鐭嬮梻鈧径鍝ョ憹闁?setsid闁挎稑婀SIX 缂佹拝闄勫顐︽晬婢跺牃鍋?
        return EPERM;
    }
    p.sid = me;
    p.pgid = me;
    p.tty = 0;
    me as i32
}
pub(super) fn sys_getsid(pid: u32) -> i32 {
/// sys_getsid(pid) 闁?pid 闁圭鍋撻柛锔哄妺缁辨壆鎷犲┑鎾剁pid == 0 闁?闁煎浜ｉ棅鈺呮晬婢跺牃鍋?
    let me = sched::current_pid();
    let target = if pid == 0 { me } else { pid };
    match process::table_locked()
        .iter()
        .find(|p| p.pid == target && p.is_alive())
    {
        Some(p) => (if p.sid == 0 { p.pid } else { p.sid }) as i32,
        None => ESRCH,
    }
}
pub(super) fn sys_tcgetpgrp(fd: u32) -> i32 {
/// sys_tcgetpgrp(fd) 闁?fd 閻庣數鎳撶花鏌ュ箳瑜嶉崺妤冪磼閸埄浼傞柣銊ュ婢х娀宕ｉ幏宀€绠荤紒瀣儑缁秹濡?/// FormaOS 闁告瑯浜濆﹢?console闁挎稑娼歞 0/1/2闁挎稑顦抽～瀣▔?tty 0闁挎稒绋戦崣鐐媴?fd 閺夆晜鏌ㄥú?ENOTTY闁?
    if fd > 2 {
        return ENOTTY;
    }
    fg_pgrp() as i32
}
pub(super) fn sys_tcsetpgrp(fd: u32, pgrp: u32) -> i32 {
/// sys_tcsetpgrp(fd, pgrp) 闁?闁?fd 閻庣數鎳撶花鑼磼閸埄浼傞柣銊ュ婢х娀宕ｉ幏宀€绠荤紒瀣儑缁秶鎷嬮崣銉ㄧ pgrp闁?/// 闁哄稄绻濋悰娆撴晬濮濈湂rp 閺夆晜绋撻埢鑲╃磼閸曨偆绠戝銈堫嚙閻°劑宕烽妸銈囩懍濞戞挸姘﹂惃鐔兼偨閵娿劉鍋撻崨顓熷€卞ù鍏间亢閻︿粙濡?
    if fd > 2 {
        return ENOTTY;
    }
    if pgrp == 0 {
        return EINVAL;
    }
    let me = sched::current_pid();
    let ok = {
        let procs = process::table_locked();
        let my_sid = procs
            .iter()
            .find(|p| p.pid == me)
            .map(|p| if p.sid == 0 { p.pid } else { p.sid })
            .unwrap_or(0);
        procs
            .iter()
            .any(|p| p.is_alive() && in_group(p, pgrp) && {
                let ps = if p.sid == 0 { p.pid } else { p.sid };
                ps == my_sid
            })
    };
    if !ok {
        return EPERM;
    }
    set_fg_pgrp(pgrp);
    // 缂備胶鍠嶇粩鎾晬濮濇籍nsole pty闁挎稑鐗婅潕 0闁挎稑顦晶鐘诲矗妫颁胶鐟?CONSOLE_FG 闁告艾鏈?
    crate::pty::pty_set_fg_pid(0, pgrp);
    // 闁挎稑婢卼y 闁?TIOCGPGRP 濞?pty fg_pid 閻犲洣绱槐婵囨媴濠娾偓缁楃喖骞掕閸╂宕滃鍛叡閻犲浂鍘虹粻鐔哥▔閳ь剟鎳涙潏鍓х闁?
    0
}
