// diskutils — 磁盘/宗卷管理工具(multicall:mount / unmount / mkfs / vol)
//
// 以镜像内多个名字暴露同一二进制,按 argv[0] 基名分派:
//   mount <diskN|N>            挂载 AHCI 数据盘 → /Volumes/diskN(SYS_VOL_MOUNT)
//   unmount <name>             卸载并冲块缓存(SYS_VOL_UMOUNT)
//   mkfs <fs> <disk>           P2:经 fatfs format_volume(redoxfs mkfs 另行)
//   vol rename <old> <new>     挂载点改名(SYS_VOL_RENAME)
//   vol list                   列出已挂载卷(读 /Volumes)

use libsystem::forma_api::{forma_vol_mount, forma_vol_umount};

fn die(msg: &str) -> ! {
    eprintln!("diskutils: {}", msg);
    std::process::exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let invoked = args
        .first()
        .map(|p| p.rsplit('/').next().unwrap_or(p.as_str()).to_string())
        .unwrap_or_default();

    match invoked.as_str() {
        "mount" => {
            let disk = args
                .get(1)
                .unwrap_or_else(|| die("usage: mount <diskN|N>"))
                .clone();
            let n: u32 = disk
                .trim_start_matches("disk")
                .parse()
                .unwrap_or_else(|_| die("bad disk number"));
            let rc = unsafe { forma_vol_mount(n) };
            if rc != 0 {
                die(&format!("mount disk{} failed err={}", n, rc));
            }
            println!("mounted disk{} -> /Volumes/disk{}", n, n);
        }
        "unmount" => {
            let name = args
                .get(1)
                .unwrap_or_else(|| die("usage: unmount <name>"))
                .clone();
            let name = name.trim_start_matches("/Volumes/");
            let cs = std::ffi::CString::new(name).unwrap_or_else(|_| die("bad name"));
            let rc = unsafe { forma_vol_umount(cs.as_ptr()) };
            if rc != 0 {
                die(&format!("unmount {} failed err={}", name, rc));
            }
            println!("unmounted {}", name);
        }
        "vol" => match args.get(1).map(|s| s.as_str()) {
            Some("list") => match std::fs::read_dir("/Volumes") {
                Ok(entries) => {
                    for e in entries.flatten() {
                        println!("{}", e.file_name().to_string_lossy());
                    }
                }
                Err(e) => die(&format!("read /Volumes failed: {}", e)),
            },
            // 改名走普通 mv(/Volumes/<old> 是真实文件夹,内核钩子
            // 会同步卷表并持久化新卷名)
            _ => die("usage: vol list  (改名用 mv /Volumes/<old> /Volumes/<new>)"),
        },
        "mkfs" => {
            die("mkfs: filesystem formatter lands with fatfs volume support (P2)");
        }
        _ => die("invoked as mount/unmount/mkfs/vol"),
    }
}
