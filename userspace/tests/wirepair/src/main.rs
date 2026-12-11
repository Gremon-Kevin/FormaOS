// tests/wirepair/src/main.rs — SYS_PORT_PEER 验收:两个进程同时用 svc:ui，
// 回复必须各自投回自己的 event port(以前只投给"最近 HELLO 的客户端"会串话)。
//
// 手法:fork 出两个进程，各自 Channel::connect 建独立 event port，然后
// 交替连发 SYNC(服务端原样回 EV_SYNC_DONE payload)。每条回复的 payload
// 必须等于本进程的 tag，出现别人的 tag 即串话。

use libc::{fork, getpid, waitpid};
use libwire::proto::{display, flags};
use libwire::Channel;

const ROUNDS: u32 = 16;

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

/// 跑 `who` 前缀的 ROUNDS 轮 SYNC；返回错配次数。
fn run_rounds(tag_prefix: &str, who: &str) -> u32 {
    let mut ch = match Channel::connect(b"svc:ui\0") {
        Ok(c) => c,
        Err(e) => {
            println!("FAIL[{who}]: connect svc:ui = {e:?}");
            exit(1);
        }
    };
    let mut mismatches = 0u32;
    for i in 0..ROUNDS {
        let tag = format!("{tag_prefix}{i:02}");
        let payload = tag.clone().into_bytes();
        if let Err(e) = ch.send(display::SYNC, 0, flags::NEED_ACK, &payload, &[]) {
            println!("FAIL[{who}]: SYNC send = {e:?}");
            exit(1);
        }
        match ch.recv() {
            Ok(m) if m.hdr.op == display::EV_SYNC_DONE => {
                let got = String::from_utf8_lossy(&m.payload).to_string();
                if got != tag {
                    mismatches += 1;
                    if mismatches <= 2 {
                        println!("[{who}] 串话: sent {tag} got {got}");
                    }
                }
            }
            Ok(m) => {
                println!("FAIL[{who}]: 非预期事件 op=0x{:04x}", m.hdr.op);
                exit(1);
            }
            Err(e) => {
                println!("FAIL[{who}]: recv = {e:?}");
                exit(1);
            }
        }
    }
    ch.disconnect();
    mismatches
}

fn main() {
    let pid = unsafe { fork() };
    if pid == 0 {
        // 子进程:自己的 Channel(pre-fork 的 cap 表会继承，但这里 fork 之后才建)
        let bad = run_rounds("C", "child");
        println!("WIRE PAIR CHILD: {} (mismatch={bad})", if bad == 0 { "PASS" } else { "FAIL" });
        exit(if bad == 0 { 0 } else { 1 });
    }

    let bad = run_rounds("P", "parent");
    let mut status = 0i32;
    unsafe { waitpid(pid, &mut status, 0) };

    println!("WIRE PAIR PARENT: {} (mismatch={bad})", if bad == 0 { "PASS" } else { "FAIL" });
    if bad != 0 {
        exit(1);
    }
    println!("[wirepair] pid={} 双客户端互不串话", unsafe { getpid() });
    println!("WIRE PAIR: PASS");
}
