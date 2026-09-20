// procfstest: verify ProcFS via both mount points (/proc and /State/proc)
// Uses std only (standard Rust program). Reads meminfo + uptime + cpuinfo.
use std::fs;

fn read_first_line(path: &str) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.lines().next().unwrap_or("").to_string())
}

fn main() {
    let out = std::io::stdout();
    let mut w = out.lock();
    use std::io::Write;
    let _ = w.write_all(b"[procfstest] start\n");

    let mut ok = true;

    for base in ["/proc", "/State/proc"] {
        let mem = format!("{base}/meminfo");
        let up = format!("{base}/uptime");
        let cpu = format!("{base}/cpuinfo");

        let mem_line = read_first_line(&mem);
        let up_line = read_first_line(&up);
        let cpu_line = read_first_line(&cpu);

        let m = mem_line.is_some_and(|l| l.contains("MemTotal"));
        let u = up_line.is_some_and(|l| l.chars().next().is_some_and(|c| c.is_ascii_digit()));
        let c = cpu_line.is_some_and(|l| !l.trim().is_empty());

        let _ = w.write_all(format!("[procfstest] {base}: mem={m} uptime={u} cpu={c}\n").as_bytes());
        if !(m && u && c) {
            ok = false;
            if let Some(x) = mem_line { let _ = w.write_all(format!("  meminfo: {x}\n").as_bytes()); }
            if let Some(x) = up_line { let _ = w.write_all(format!("  uptime: {x}\n").as_bytes()); }
            if let Some(x) = cpu_line { let _ = w.write_all(format!("  cpuinfo: {x}\n").as_bytes()); }
        }
    }

    if ok {
        let _ = w.write_all(b"[procfstest] PASS\n");
    } else {
        let _ = w.write_all(b"[procfstest] FAIL\n");
        std::process::exit(1);
    }
}
