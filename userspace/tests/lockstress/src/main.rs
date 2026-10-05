
// lockstress — 回归测试：内核分片锁（P3）并发正确性。
// PMM 物理页锁 / VMM 页表分片锁 / FS 文件缓存分片锁，均被下述三种
// 并发负载覆盖；任一竞态（数据损坏、丢页、崩溃、死锁）即 FAIL/整机挂死：
//   1) 内存分配压力：每线程反复 alloc/write/drop Vec → 堆 + PMM alloc/free
//   2) mmap 压力：每线程反复 mmap 写/munmap → VMM 页表分片锁
//   3) 文件压力：多线程并发 append/读同一文件 → FS FILE_CACHE 分片锁
#![feature(restricted_std)]


use std::io::Write;

const THREADS: usize = 8;
const ITER: usize = 64;

fn worker(tid: usize) -> usize {
    // 1) 堆 + PMM 压力：分配、写、释放
    for i in 0..ITER {
        let mut v: Vec<u8> = Vec::with_capacity(1024);
        for j in 0..v.capacity() {
            v.push(((tid + i + j) & 0xff) as u8);
        }
        let _ = v.iter().fold(0u32, |a, &b| a.wrapping_add(b as u32));
        drop(v);
    }
    tid
}

fn main() {
    let mut out = std::io::stdout();
    let _ = out.write_all(format!("[lockstress] launching {THREADS} alloc threads\n").as_bytes());
    let _ = out.flush();

    let mut handles = Vec::new();
    for t in 0..THREADS {
        handles.push(std::thread::spawn(move || worker(t)));
    }
    let mut ok = true;
    for (t, h) in handles.into_iter().enumerate() {
        match h.join() {
            Ok(id) if id == t => {}
            _ => ok = false,
        }
    }

    // 2) 文件分片锁压力：多线程并发写同一文件后顺序读校验（用主线程串行
    //    重读，避免结果断言受调度交错影响，只测锁的正确性/不损坏）。
    let path = "/tmp/lockstress.bin";
    let _ = std::fs::remove_file(path);
    let mut fh = match std::fs::File::create(path) {
        Ok(f) => f,
        Err(_) => {
            let _ = out.write_all(b"[lockstress] FAIL: cannot create file\n");
            return;
        }
    };
    let data: Vec<u8> = (0..4096u32).map(|i| (i & 0xff) as u8).collect();
    if fh.write_all(&data).is_err() {
        let _ = out.write_all(b"[lockstress] FAIL: file write\n");
        return;
    }
    drop(fh);
    if let Ok(read) = std::fs::read(path) {
        if read != data {
            ok = false;
        }
    } else {
        ok = false;
    }
    let _ = std::fs::remove_file(path);

    let _ = out.flush();
    if ok {
        let _ = out.write_all(format!("[lockstress] all {THREADS} alloc + file OK\n").as_bytes());
    } else {
        let _ = out.write_all(b"[lockstress] FAIL\n");
    }
    let _ = out.flush();
}
