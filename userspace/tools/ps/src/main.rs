#![feature(restricted_std)]

// ps：读取 FormaOS procfs（/State/proc/process + /State/proc/<pid>/status）。
// 支持：ps、ps -e/-A、ps -f、ps -o FIELD,...、ps -p PID。
use std::collections::BTreeMap;
use std::io::Write;

#[derive(Clone, Copy)]
enum Field {
    Pid,
    Ppid,
    Pgid,
    Sid,
    Pri,
    Stat,
    Comm,
    Thr,
}

impl Field {
    fn header(self) -> &'static str {
        match self {
            Field::Pid => "PID",
            Field::Ppid => "PPID",
            Field::Pgid => "PGID",
            Field::Sid => "SID",
            Field::Pri => "PRI",
            Field::Stat => "STATE",
            Field::Comm => "NAME",
            Field::Thr => "THR",
        }
    }
    fn width(self) -> usize {
        match self {
            Field::Comm => 0,
            _ => 7,
        }
    }
}

struct Process {
    pid: u32,
    ppid: u32,
    stat: String,
    name: String,
    status: BTreeMap<String, String>,
}

fn read_status(pid: u32) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let path = format!("/State/proc/{pid}/status");
    let Ok(text) = std::fs::read_to_string(path) else {
        return values;
    };
    for line in text.lines() {
        if let Some((key, value)) = line.split_once(':') {
            values.insert(key.trim().to_string(), value.trim().to_string());
        }
    }
    values
}

fn read_process_table() -> std::io::Result<String> {
    // /State/proc 数据面由 sysmgr（svc:sys）提供；启动/高负载瞬间可能短暂
    // 不可用，重试 ~2s 再报错。
    let mut last = None;
    for _ in 0..20 {
        match std::fs::read_to_string("/State/proc/process") {
            Ok(text) => return Ok(text),
            Err(error) => last = Some(error),
        }
        if let Ok(text) = std::fs::read_to_string("/proc/process") {
            return Ok(text);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(last.expect("retry loop ran at least once"))
}

fn read_processes() -> Result<Vec<Process>, std::io::Error> {
    let text = read_process_table()?;
    // procfs 的 process 表按线程逐行导出；ps 按 PID 去重（保留首行主线程状态）。
    let mut table: BTreeMap<u32, (u32, String, String)> = BTreeMap::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let Ok(pid) = fields[0].parse::<u32>() else { continue };
        let Ok(ppid) = fields[1].parse::<u32>() else { continue };
        let stat = fields[2].to_string();
        let name = fields[3..].join(" ");
        table.entry(pid).or_insert((ppid, stat, name));
    }
    let out = table
        .into_iter()
        .map(|(pid, (ppid, stat, name))| Process {
            pid,
            ppid,
            stat,
            name,
            status: read_status(pid),
        })
        .collect();
    Ok(out)
}

fn value(process: &Process, field: Field) -> String {
    match field {
        Field::Pid => process.pid.to_string(),
        Field::Ppid => process.ppid.to_string(),
        Field::Pgid => process.status.get("Pgid").cloned().unwrap_or_else(|| "-".into()),
        Field::Sid => process.status.get("Sid").cloned().unwrap_or_else(|| "-".into()),
        Field::Pri => process.status.get("Priority").cloned().unwrap_or_else(|| "-".into()),
        Field::Stat => process.stat.clone(),
        Field::Comm => process.name.clone(),
        Field::Thr => process.status.get("Threads").cloned().unwrap_or_else(|| "-".into()),
    }
}

fn parse_field(value: &str) -> Option<Field> {
    match value {
        "pid" => Some(Field::Pid),
        "ppid" => Some(Field::Ppid),
        "pgid" => Some(Field::Pgid),
        "sid" => Some(Field::Sid),
        "pri" | "priority" => Some(Field::Pri),
        "stat" => Some(Field::Stat),
        "comm" | "command" => Some(Field::Comm),
        "thr" | "threads" => Some(Field::Thr),
        _ => None,
    }
}

fn usage() -> ! {
    let _ = std::io::stdout().write_all(
        b"usage: ps [-e|-A] [-f] [-p PID] [-o pid,ppid,pgid,sid,pri,stat,comm,thr]\n",
    );
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut full = false;
    let mut filter_pid = None;
    let mut fields: Option<Vec<Field>> = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "-e" | "-A" | "-a" => {}
            "-f" | "f" => full = true,
            "-p" => {
                let Some(value) = args.next() else { usage() };
                filter_pid = value.parse::<u32>().ok();
            }
            "-o" => {
                let Some(value) = args.next() else { usage() };
                let mut parsed = Vec::new();
                for name in value.split(',') {
                    let Some(field) = parse_field(name.trim()) else { usage() };
                    parsed.push(field);
                }
                fields = Some(parsed);
            }
            "-h" | "--help" => usage(),
            other => {
                if let Some(pid) = other.strip_prefix("-p") {
                    filter_pid = pid.parse::<u32>().ok();
                } else {
                    usage();
                }
            }
        }
    }
    let processes = match read_processes() {
        Ok(processes) => processes,
        Err(error) => {
            let message = format!("ps: cannot read /State/proc/process: {error}\n");
            let _ = std::io::stdout().write_all(message.as_bytes());
            return;
        }
    };
    let fields = fields.unwrap_or_else(|| {
        if full {
            vec![
                Field::Pid,
                Field::Ppid,
                Field::Pgid,
                Field::Sid,
                Field::Pri,
                Field::Stat,
                Field::Comm,
            ]
        } else {
            vec![Field::Pid, Field::Ppid, Field::Stat, Field::Comm]
        }
    });
    let mut output = String::new();
    for (index, field) in fields.iter().enumerate() {
        if index > 0 {
            output.push(' ');
        }
        if field.width() > 0 {
            output.push_str(&format!("{:>width$}", field.header(), width = field.width()));
        } else {
            output.push_str(field.header());
        }
    }
    output.push('\n');
    for process in &processes {
        if let Some(pid) = filter_pid {
            if process.pid != pid {
                continue;
            }
        }
        for (index, field) in fields.iter().enumerate() {
            if index > 0 {
                output.push(' ');
            }
            let value = value(process, *field);
            if field.width() > 0 {
                output.push_str(&format!("{:>width$}", value, width = field.width()));
            } else {
                output.push_str(&value);
            }
        }
        output.push('\n');
    }
    let mut stdout = std::io::stdout();
    let _ = stdout.write_all(output.as_bytes());
    let _ = stdout.flush();
}
