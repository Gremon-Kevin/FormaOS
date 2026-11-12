#![feature(restricted_std)]

// Tokio A/B probe on FormaOS: runtime, timer, sync, spawn_blocking, fs.
// Deliberately no `net`/`process`/`signal` features yet.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static DONE: AtomicBool = AtomicBool::new(false);

fn watchdog() {
    std::thread::spawn(|| {
        for _ in 0..80 {
            std::thread::sleep(Duration::from_millis(100));
            if DONE.load(Ordering::Acquire) {
                return;
            }
        }
        println!("asynctest: TIMEOUT");
        std::process::exit(2);
    });
}

thread_local! {
    static TLS_PROBE: std::cell::Cell<u32> = const { std::cell::Cell::new(41) };
}

fn tls_probe() {
    TLS_PROBE.with(|c| c.set(42));
    let v = TLS_PROBE.with(|c| c.get());
    println!("asynctest: tls={}", v);
}

fn condvar_timeout_probe() {
    use std::sync::{Condvar, Mutex};
    println!("asynctest: cv-timeout start");
    let pair = (Mutex::new(()), Condvar::new());
    let (m, c) = &pair;
    let g = m.lock().unwrap();
    let before = std::time::Instant::now();
    let (_g, woke) = c.wait_timeout(g, Duration::from_millis(30)).unwrap();
    println!(
        "asynctest: cv-timeout timed_out={} after {:?}",
        woke.timed_out(),
        before.elapsed()
    );
}

fn condvar_probe() {
    use std::sync::{Arc, Condvar, Mutex};
    println!("asynctest: cv start");
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let p2 = pair.clone();
    let _t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        let (m, c) = &*p2;
        *m.lock().unwrap() = true;
        c.notify_one();
    });
    let (m, c) = &*pair;
    let g = m.lock().unwrap();
    let before = std::time::Instant::now();
    let (_g, _res) = c.wait_timeout(g, Duration::from_millis(100)).unwrap();
    println!("asynctest: cv done after {:?}", before.elapsed());
}

fn main() {
    println!("asynctest: main");
    watchdog();
    tls_probe();
    let mono = std::time::Instant::now();
    let wall = std::time::SystemTime::now();
    std::thread::sleep(Duration::from_millis(10));
    println!(
        "asynctest: clock mono={:?} wall={:?}",
        mono.elapsed(),
        wall.elapsed().map(|d| d.as_millis()).unwrap_or(999)
    );
    condvar_probe();
    condvar_timeout_probe();
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            println!("asynctest: runtime build failed: {}", e);
            std::process::exit(1);
        }
    };
    println!("asynctest: runtime ok");
    let ok = rt.block_on(async {
        println!("asynctest: async begin");
        // Timer is covered by the separate tokio-time probe; keep the runtime
        // smoke test independent of the timer wheel.
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        println!("asynctest: yield ok");
        tokio::time::sleep(Duration::from_millis(20)).await;
        println!("asynctest: timer ok");

        let (tx, mut rx) = tokio::sync::mpsc::channel::<u32>(4);
        let producer = tokio::spawn(async move {
            for v in 1..=4 {
                if tx.send(v).await.is_err() {
                    return 0u32;
                }
                tokio::task::yield_now().await;
            }
            4
        });
        let mut sum = 0u32;
        while let Some(v) = rx.recv().await {
            sum += v;
        }
        let sent = producer.await.unwrap_or(0);
        println!("asynctest: channel sent={} sum={}", sent, sum);
        let mut ok = sent == 4 && sum == 10;

        let blocking = tokio::task::spawn_blocking(|| {
            std::thread::sleep(Duration::from_millis(10));
            7u32
        })
        .await
        .unwrap_or(0);
        println!("asynctest: blocking={}", blocking);
        ok &= blocking == 7;

        let path = "/State/temp/asynctest.txt";
        if tokio::fs::write(path, b"async-file").await.is_ok() {
            match tokio::fs::read_to_string(path).await {
                Ok(s) => {
                    println!("asynctest: fs read len={}", s.len());
                    ok &= s == "async-file";
                }
                Err(_) => ok = false,
            }
            // 定位用（0005 §12.64）：基线报告里偶发停在 `fs read len=10`
            // 之后，需要区分是 unlink 本身、还是 runtime 收尾。
            println!("asynctest: unlink start");
            let _ = std::fs::remove_file(path);
            println!("asynctest: unlink done");
        } else {
            println!("asynctest: fs write failed");
            ok = false;
        }
        ok
    });
    println!("asynctest: current_thread={}", ok);

    let mt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    let mt_ok = if let Ok(mt) = mt {
        println!("asynctest: multi runtime ok");
        mt.block_on(async {
            let h1 = tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                2u32
            });
            let h2 = tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                3u32
            });
            h1.await.unwrap_or(0) + h2.await.unwrap_or(0)
        }) == 5
    } else {
        println!("asynctest: multi runtime failed");
        false
    };

    DONE.store(true, Ordering::Release);
    if ok && mt_ok {
        println!("asynctest: ALL GREEN");
    } else {
        println!("asynctest: FAIL");
        std::process::exit(1);
    }
}
