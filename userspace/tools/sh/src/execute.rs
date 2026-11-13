// sh 鎵ц灞?澶栭儴鍛戒护鎵ц銆佸绾х閬撱€佸悗鍙颁綔涓氥€侀€€鍑虹爜鍥炰紶銆?use crate::command::exit_code;
use crate::command::Cmd;
use crate::config::PATH_MAX;
use crate::jobs;
use crate::utils;
// now_ms 缁熶竴鏉ヨ嚜 libsystem::util锛堜笌 editor.rs 鍚屼竴鏉ユ簮锛岄伩鍏嶇浜屼唤瀹炵幇锛夈€?use libsystem::util::now_ms;
use crate::io;
use libc;

/// 鏋勯€?execve 鐨?argv銆傝繑鍥?(path, store, ptrs)銆?/// ptrs 鎸囧悜 store 鍐呴儴銆乸ath 鍗曠嫭鎸佹湁:璋冪敤鏂瑰繀椤诲湪 execve 杩斿洖鍓?/// 鍚屾椂鎸佹湁涓夎€呫€傛棫鐗堟妸 store 浣滀负灞€閮ㄥ彉閲忓湪 return 鏃堕噴鏀?argv[1..]
/// 鍏ㄩ儴鎮瀭(鎸囧悜鍒嗛厤鍣ㄧ┖闂查摼琛ㄥ瀮鍦?鈥斺€斿閮ㄥ懡浠ゆ敹鍒颁贡鐮佸弬鏁?
/// 杩欐鏄?杈撳叆涔辩爜"鍋囪薄鐨勭湡鍑躲€俿tore 鍚屾椂鎸夌簿纭閲?reserve:
/// 閫愬弬鏁?push 鐨勬寚閽堝湪 realloc 鏃朵篃浼氭偓鍨傘€?fn build_args(cmd: &Cmd) -> (Vec<u8>, Vec<u8>, Vec<*const libc::c_char>) {
    let path = bin_path(&cmd.argv[0]);
    let total: usize = cmd.argv.iter().skip(1).map(|a| a.len() + 1).sum();
    let mut store: Vec<u8> = Vec::with_capacity(total);
    let mut ptrs: Vec<*const libc::c_char> = Vec::with_capacity(cmd.argv.len() + 1);
    ptrs.push(path.as_ptr() as *const libc::c_char);
    for arg in cmd.argv.iter().skip(1) {
        let base = store.len();
        store.extend_from_slice(arg);
        store.push(0);
        ptrs.push(unsafe { store.as_ptr().add(base) } as *const libc::c_char);
    }
    ptrs.push(core::ptr::null());
    (path, store, ptrs)
}

/// PATH 鏌ユ壘:鍚?/ 鐩存帴鐢?鍚﹀垯閫?PATH 鐩綍鎺㈡祴銆?fn bin_path(tok: &[u8]) -> Vec<u8> {
    if tok.iter().any(|&c| c == b'/') {
        let mut out = tok.to_vec();
        out.push(0);
        return out;
    }
    let mut pathvar = [0u8; 256];
    let plen = unsafe {
        libsystem::api::getenv_raw(b"PATH\0".as_ptr() as *const libc::c_char, pathvar.as_mut_ptr() as *mut libc::c_char, pathvar.len())
    };
    if plen > 0 {
        let path = &pathvar[..plen as usize];
        let mut start = 0usize;
        let mut i = 0usize;
        loop {
            let at_end = i >= path.len();
            if at_end || path[i] == b':' {
                let dir = &path[start..i];
                if !dir.is_empty() {
                    let mut cand = dir.to_vec();
                    if cand.last() != Some(&b'/') {
                        cand.push(b'/');
                    }
                    cand.extend_from_slice(tok);
                    cand.push(0);
                    if probe_exists(&cand) {
                        return cand;
                    }
                }
                if at_end {
                    break;
                }
                start = i + 1;
            }
            i += 1;
        }
    }
    // 鏈壘鍒?杩斿洖绌轰覆,execve 蹇呰触,璋冪敤鏂规姤 command not found銆?    Vec::new()
}

fn probe_exists(path: &[u8]) -> bool {
    let fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, libc::O_RDONLY) };
    if fd >= 0 {
        unsafe { libc::close(fd) };
        true
    } else {
        false
    }
}

/// 瀛愯繘绋嬪叕鍏辫矾寰?璁捐繘绋嬬粍銆佹帴绠″凡鎵撳紑鐨勯噸瀹氬悜 fd銆乪xecve銆?/// 绂佹浠讳綍鏂囦欢绯荤粺鎿嶄綔:fork 鍑虹殑瀛愯繘绋嬫寔鏈?COW 鐨勬枃浠剁郴缁熺姸鎬?/// 鍓湰,瀛愯繘绋嬮噷 open/create 浼氫互闄堟棫鍒嗛厤鍣ㄨ鍥惧啓鐩?鍧楀埆鍚?,
/// 韪╁潖鐖惰繘绋嬪悗缁殑瑙ｆ瀽鈥斺€旈噸瀹氬悜鏂囦欢蹇呴』鐢辩埗杩涚▼鍏堟墦寮€銆?fn exec_child(path: &[u8], cmd: &Cmd, r_in: Option<i32>, r_out: Option<i32>, r_err: Option<i32>) -> ! {
    let _ = unsafe { libc::setpgid(0, 0) };
    for (fd, src) in [(0, r_in), (1, r_out), (2, r_err)] {
        if let Some(s) = src {
            unsafe { libc::dup2(s, fd) };
        }
    }
    let (pathz, _store, argptrs) = build_args(cmd);
    // _store 蹇呴』娲诲埌 execve:argptrs 鎸囧悜鍏跺唴閮?    if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
        let e = unsafe { *libc::__errno_location() };
        io::puts(b"sh: exec failed (");
        io::print_i32(e);
        io::puts(b"): ");
        io::puts(&cmd.argv[0]);
        io::puts(b"\n");
    }
    unsafe { libc::exit(127) };
}

/// 鐖惰繘绋嬩晶鎵撳紑閲嶅畾鍚戞枃浠?杩斿洖 (in_fd, out_fd, err_fd)銆?/// 閲嶅畾鍚戠殑 open 蹇呴』鍙戠敓鍦?fork 涔嬪墠:瀛愯繘绋嬫寔鏈?COW 鐨勬枃浠剁郴缁?/// 鐘舵€佸壇鏈?瀛愯繘绋嬮噷 create 浼氫互闄堟棫鍒嗛厤鍣ㄨ鍥惧啓鐩?鍧楀埆鍚?銆?/// 鎵撳紑涓€涓噸瀹氬悜鏂囦欢锛屽苟淇濊瘉 fd 鈮?3銆?///
/// **涓轰粈涔堝繀椤绘尓鍒伴珮浣?*锛歚open()` 杩斿洖 0/1/2 鏄彲鑳界殑锛坒d 琛ㄦ湁绌烘礊鏃讹級銆?/// 閭ｆ牱閲嶅畾鍚戞枃浠朵細鍗犱綇 shell 鑷繁鐨?stdio锛岄殢鍚?`close_redirects` 涓€鍏筹紝
/// shell 鐨?fd1 灏辨病浜?鈥斺€?涔嬪悗**鎵€鏈夎緭鍑猴紙鍚彁绀虹锛夐兘鍐欎笉鍑哄幓**銆?/// 鐜板満锛氭瘡娆″崱姝婚兘绱ц窡鍦ㄤ竴涓甫 `> file` 鐨勭閬撳懡浠や箣鍚庯紙bootprobe 鍗″湪
/// `echo ~`銆乻hfeat 鍗″湪 `echo "a b  c" | wc -w` 涔嬪悗鐨勫懡浠わ級锛屽睆骞曞仠鍦ㄤ笂
/// 涓€鏉″懡浠ょ殑鍥炴樉涓婏紝涓插彛鍐嶆棤浠讳綍瀛楄妭銆備笌 `login` 鐨?dup2(x,x) 鏄悓涓€绫?bug銆?fn open_high(path: &[u8], flags: i32) -> i32 {
    let mut fd = unsafe { libc::open(path.as_ptr() as *const libc::c_char, flags) };
    if fd < 0 {
        return fd;
    }
    if fd < 3 {
        let hi = unsafe { libc::fcntl(fd, libc::F_DUPFD, 3) };
        if hi >= 3 {
            unsafe { libc::close(fd) };
            fd = hi;
        }
    }
    fd
}

fn open_redirects(cmd: &Cmd) -> (Option<i32>, Option<i32>, Option<i32>) {
    use libc::{O_APPEND, O_CREAT, O_RDONLY, O_TRUNC, O_WRONLY};
    let mut r_in = None;
    let mut r_out = None;
    let mut r_err = None;
    if let Some(f) = &cmd.stdin {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let fd = open_high(&buf, O_RDONLY);
        if fd >= 0 {
            r_in = Some(fd);
        } else {
            io::puts(b"sh: cannot open input file\n");
        }
    }
    if let Some(f) = &cmd.stdout {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let flags = if cmd.append { O_WRONLY | O_CREAT | O_APPEND } else { O_WRONLY | O_CREAT | O_TRUNC };
        let fd = open_high(&buf, flags);
        if fd >= 0 {
            r_out = Some(fd);
        } else {
            io::puts(b"sh: cannot open output file\n");
        }
    }
    if let Some(f) = &cmd.stderr {
        let mut buf = [0u8; PATH_MAX];
        utils::copy_cstr(f, &mut buf);
        let fd = open_high(&buf, O_WRONLY | O_CREAT | O_TRUNC);
        if fd >= 0 {
            r_err = Some(fd);
        } else {
            io::puts(b"sh: cannot open error file\n");
        }
    }
    (r_in, r_out, r_err)
}

fn close_redirects(r: &(Option<i32>, Option<i32>, Option<i32>)) {
    for fd in [r.0, r.1, r.2].into_iter().flatten() {
        unsafe { libc::close(fd) };
    }
}

/// 鍓嶅彴鍗曞懡浠?闃诲绛夊緟,杩斿洖閫€鍑虹爜銆?pub(crate) fn exec_foreground(cmd: &Cmd) -> i32 {
    let (path, _, _) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        io::puts(b"sh: command not found: ");
        io::puts(&cmd.argv[0]);
        io::puts(b"\n");
        return 127;
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, cmd, redir.0, redir.1, redir.2);
    } else if pid > 0 {
        close_redirects(&redir);
        let _ = unsafe { libc::setpgid(pid, pid) };
        let sh_pg = unsafe { libc::getpgrp() } as u32;
        let _ = unsafe { libc::tcsetpgrp(0, pid) };
        let saved_tio = utils::termios_cook_for_child();
        let mut status = 0i32;
        // **鏈夌晫绛夊緟**锛堜笌 run_pipeline 鍚屼竴绾緥锛?005 搂12.71锛夛細闃诲寮?        // `waitpid` 浼氭妸鏁翠釜浼氳瘽姘镐箙鎸傛鈥斺€斿瓙杩涚▼琚?#PF 鏉€鎺夊悗鐖惰繘绋嬬瓑涓嶅埌
        // 鍞ら啋鏃讹紙isotest 鐜板満锛夛紝琛ㄧ幇灏辨槸"鍛戒护鍥炴樉浜嗐€佹彁绀虹鍐嶄篃涓嶅嚭"銆?        // 杩欓噷鐢?WNOHANG|WUNTRACED 杞锛氭甯稿懡浠ゅ嚑涔庨浂棰濆寮€閿€锛堝瓙杩涚▼涓€
        // 閫€鍑轰笅涓€杞氨璧帮級锛屽紓甯告椂鏈€澶?poll 闂撮殧鍚庝竴瀹氬洖鍒版彁绀虹銆?        // 涓婇檺 600s 鍙敤浜庡厹"閲庤繘绋?锛屽埌鐐?SIGKILL 骞舵姤鐐广€?        const FG_POLL_MS: u64 = 5;
        const FG_LIMIT_MS: u64 = 600_000;
        let fg_start = now_ms();
        loop {
            let mut st = 0i32;
            let r = unsafe { libc::waitpid(pid, &mut st, 3 /* WNOHANG|WUNTRACED */) };
            if r == pid as i32 {
                if (st & 0xff) == 0x7f {
                    // ^Z锛氫綔涓氬仠姝?鈫?鐧昏 + 鎶ュ憡
                    let n = jobs::job_add(pid as u32, pid as u32, &cmd.argv[0], false);
                    if let Some(idx) = jobs::job_by_num(n) {
                        jobs::job_set_state(idx, jobs::JS_STOPPED);
                    }
                    io::puts(b"\n[");
                    let mut t = [0u8; 4];
                    let tn = utils::u32_to_dec(n as u32, &mut t);
                    io::puts(&t[..tn]);
                    io::puts(b"]+ Stopped ");
                    io::puts(&cmd.argv[0]);
                    io::puts(b"\n");
                }
                status = exit_code(st);
                break;
            }
            if r < 0 {
                break; // ECHILD 绛夛細娌℃湁杩欎釜瀛愯繘绋嬩簡
            }
            if now_ms().saturating_sub(fg_start) > FG_LIMIT_MS {
                unsafe { libc::kill(pid, libc::SIGKILL) };
                io::puts(b"\nsh: foreground child did not exit; killed\n");
                status = 124;
                break;
            }
            let ts = libc::timespec { tv_sec: 0, tv_nsec: (FG_POLL_MS * 1_000_000) as i64 };
            let _ = unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
        }
        utils::termios_restore(&saved_tio);
        let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
        status
    } else {
        io::puts(b"fork: failed\n");
        1
    }
}

/// 鍚庡彴鍗曞懡浠?鐧昏浣滀笟,绔嬪嵆杩斿洖銆?pub(crate) fn exec_background(cmd: &Cmd) {
    let (path, _, _) = build_args(cmd);
    if path.is_empty() || !probe_exists(&path) {
        io::puts(b"sh: command not found: ");
        io::puts(&cmd.argv[0]);
        io::puts(b"\n");
        return;
    }
    let redir = open_redirects(cmd);
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        exec_child(&path, cmd, redir.0, redir.1, redir.2);
    } else if pid > 0 {
        close_redirects(&redir);
        let _ = unsafe { libc::setpgid(pid, pid) };
        let n = jobs::job_add(pid as u32, pid as u32, &cmd.argv[0], true);
        io::puts(b"[");
        let mut t = [0u8; 4];
        let tn = utils::u32_to_dec(n as u32, &mut t);
        io::puts(&t[..tn]);
        io::puts(b"] ");
        let mut tmp = [0u8; 12];
        let m = utils::u32_to_dec(pid as u32, &mut tmp);
        io::puts(&tmp[..m]);
        io::puts(b"\n");
    } else {
        io::puts(b"fork: failed\n");
    }
}

/// 澶氱骇绠￠亾:N 娈靛懡浠?N-1 鏉?pipe;杩斿洖鏈€鍚庝竴娈电殑閫€鍑虹爜銆?/// background=true 鏃舵暣浣撳寘涓€灞?fork(浣滀笟 = 鍖呰９杩涚▼),鐖剁珛鍗宠繑鍥?0銆?pub(crate) fn run_pipeline(stages: &[Cmd], background: bool) -> i32 {
    if stages.is_empty() {
        return 0;
    }
    if background {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 鍖呰９瀛愯繘绋嬪唴璺戝畬鏁翠釜绠￠亾(鍓嶅彴璇箟),閫€鍑虹爜鍗崇閬撳熬銆?            let st = pipeline_inner(stages);
            unsafe { libc::exit(st) };
        } else if pid > 0 {
            let _ = unsafe { libc::setpgid(pid, pid) };
            let n = jobs::job_add(pid as u32, pid as u32, &stages[0].argv[0], true);
            io::puts(b"[");
            let mut t = [0u8; 4];
            let tn = utils::u32_to_dec(n as u32, &mut t);
            io::puts(&t[..tn]);
            io::puts(b"] ");
            let mut tmp = [0u8; 12];
            let m = utils::u32_to_dec(pid as u32, &mut tmp);
            io::puts(&tmp[..m]);
            io::puts(b"\n");
            return 0;
        } else {
            io::puts(b"fork: failed\n");
            return 1;
        }
    }
    pipeline_inner(stages)
}

fn pipeline_inner(stages: &[Cmd]) -> i32 {
    let n = stages.len();
    // 棰勫缓鎵€鏈夎绔?    let mut pipes: Vec<[i32; 2]> = Vec::new();
    for _ in 0..n - 1 {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } < 0 {
            io::puts(b"pipe: failed\n");
            return 1;
        }
        pipes.push(fds);
    }
    // 鍚勬閲嶅畾鍚戞枃浠跺厛鍦ㄧ埗杩涚▼鎵撳紑(瀛愯繘绋嬩笉寰楀啓鏂囦欢绯荤粺)
    let redirs: Vec<(Option<i32>, Option<i32>, Option<i32>)> =
        stages.iter().map(open_redirects).collect();
    let mut pids: Vec<i32> = Vec::new();
    for (i, cmd) in stages.iter().enumerate() {
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // 鏈 stdin/stdout 鎺ョ绠￠亾
            if i > 0 {
                unsafe { libc::dup2(pipes[i - 1][0], 0) };
            }
            if i + 1 < n {
                unsafe { libc::dup2(pipes[i][1], 1) };
            }
            // 鍏抽棴鍏ㄩ儴 pipe fd(宸?dup 鐨勫壇鏈櫎澶?
            for (j, p) in pipes.iter().enumerate() {
                if j + 1 != i {
                    unsafe { libc::close(p[0]) };
                }
                if j != i {
                    unsafe { libc::close(p[1]) };
                }
            }
            if let Some(s) = redirs[i].0 { unsafe { libc::dup2(s, 0) }; }
            if let Some(s) = redirs[i].1 { unsafe { libc::dup2(s, 1) }; }
            if let Some(s) = redirs[i].2 { unsafe { libc::dup2(s, 2) }; }
            let (pathz, _store, argptrs) = build_args(cmd);
            if unsafe { libc::execve(pathz.as_ptr() as *const libc::c_char, argptrs.as_ptr() as *const *const libc::c_char, core::ptr::null()) } < 0 {
                let e = unsafe { *libc::__errno_location() };
                io::puts(b"sh: exec failed (");
                io::print_i32(e);
                io::puts(b"): ");
                io::puts(&cmd.argv[0]);
                io::puts(b"\n");
            }
            unsafe { libc::exit(127) };
        } else if pid > 0 {
            let _ = unsafe { libc::setpgid(pid, pid) };
            pids.push(pid);
        } else {
            // fork 澶辫触锛?*蹇呴』鎶婂凡寤虹殑绠￠亾绔叧鎺?*锛屽惁鍒欐畫鐣欑殑鍐欑浼氳
            // 宸茶窇璧锋潵鐨勯樁娈垫案杩滅瓑涓嶅埌 EOF锛堝疄娴嬫帶鍒跺彴灏卞崱鍦ㄨ繖閲岋細
            // `echo x | wc -w` 鍥炴樉鍚庢棦鏃犺緭鍑轰篃鏃犳彁绀虹锛夈€?            for p in &pipes {
                unsafe { libc::close(p[0]) };
                unsafe { libc::close(p[1]) };
            }
            for r in &redirs {
                close_redirects(r);
            }
            io::puts(b"fork: failed\n");
            return 1;
        }
    }
    // 鐖?鍏冲叏閮?pipe 绔笌閲嶅畾鍚?fd,閫愪釜 wait,鍙栨渶鍚庝竴娈甸€€鍑虹爜
    for p in &pipes {
        unsafe { libc::close(p[0]) };
        unsafe { libc::close(p[1]) };
    }
    for r in &redirs {
        close_redirects(r);
    }
    let sh_pg = unsafe { libc::getpgrp() } as u32;
    let _ = unsafe { libc::tcsetpgrp(0, *pids.last().unwrap_or(&0)) };
    let saved_tio = utils::termios_cook_for_child();
    let mut last_status = 0i32;
    for (i, pid) in pids.iter().enumerate() {
        let mut st = 0i32;
        // **鏈夌晫绛夊緟**锛堣嚜鎰堬級锛氱閬撻樁娈靛彲鑳芥案杩滅瓑涓嶅埌 EOF / 涓嶅嚭缁撴灉锛?        // 闃诲寮?waitpid 浼氭妸鏁翠釜浼氳瘽姘镐箙鎸傛鈥斺€旂幇璞℃槸"鍛戒护鍥炴樉浜嗐€佹棦娌℃湁
        // 杈撳嚭涔熸病鏈夋彁绀虹"锛堜覆鍙ｄ笌灞忓箷鍐呭瀹屽叏涓€鑷达紝tty 鏈韩娌￠棶棰橈級銆?        // 杩欓噷鐢?WNOHANG 杞锛涚害 2s锛?00 脳 20ms锛変粛涓嶉€€鍑哄氨鎶ョ偣骞?SIGKILL
        // 璇ラ樁娈碉紝淇濊瘉 shell 涓€瀹氬洖鍒版彁绀虹銆?        // 娉細涓嶈兘鐢?std::time::Instant 鈥斺€?鏈幆澧冨崟璋冩椂閽熶笉璧帮紝鍩轰簬鏃堕棿鐨?        // 瓒呮椂姘歌繙涓嶈Е鍙戯紙宸插疄娴嬶級锛涗篃涓嶈兘鐢ㄦ瀬灏忕潯鐪硷紝璋冨害绮掑害浼氭妸 2000 杞?        // 鎷栨垚鍑犲垎閽燂紝鎵€浠ュ彇 100 杞?脳 20ms銆?        let mut iters = 0u32;
        loop {
            let r = unsafe { libc::waitpid(*pid, &mut st, 1 /* WNOHANG */) };
            if r == *pid || r < 0 {
                if r == *pid {
                    if (st & 0xff) == 0x7f && i + 1 == n {
                        // 灏炬琚?^Z 鍋滄:鐧昏浣滀笟
                        let jn = jobs::job_add(*pid as u32, *pid as u32, &stages[i].argv[0], false);
                        if let Some(idx) = jobs::job_by_num(jn) {
                            jobs::job_set_state(idx, jobs::JS_STOPPED);
                        }
                    }
                    last_status = exit_code(st);
                }
                break;
            }
            iters += 1;
            if iters >= 100 {
                eprintln!(
                    "[sh] pipeline stage timeout: {}",
                    core::str::from_utf8(&stages[i].argv[0]).unwrap_or("?")
                );
                unsafe { libc::kill(*pid, libc::SIGKILL) };
                let _ = unsafe { libc::waitpid(*pid, &mut st, 0) };
                last_status = 124;
                break;
            }
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 20_000_000 };
            let _ = unsafe { libc::nanosleep(&ts, core::ptr::null_mut()) };
        }
    }
    utils::termios_restore(&saved_tio);
    let _ = unsafe { libc::tcsetpgrp(0, sh_pg as i32) };
    last_status
}
