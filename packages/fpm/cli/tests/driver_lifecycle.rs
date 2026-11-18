use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fpm() -> &'static str {
    env!("CARGO_BIN_EXE_fpm")
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(fpm())
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .expect("run fpm")
}

fn ok(root: &Path, args: &[&str]) {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "fpm {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn fail(root: &Path, args: &[&str]) {
    let output = run(root, args);
    assert!(!output.status.success(), "fpm {:?} unexpectedly succeeded", args);
}

/// 64-byte ELF64 / x86-64 / ET_EXEC header is enough for the install guard.
fn fake_kmod(path: &Path) {
    let mut bytes = vec![0u8; 64];
    bytes[0..4].copy_from_slice(&[0x7f, b'E', b'L', b'F']);
    bytes[4] = 2;
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
    fs::write(path, bytes).expect("write fake kmod");
}

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "forma-fpm-driver-{tag}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp root");
    root
}

#[test]
fn driver_versions_activate_rollback_and_remove() {
    let root = temp_root("lifecycle");
    let source = root.join("ahci.kmod");
    fake_kmod(&source);
    let source_text = source.to_string_lossy().into_owned();

    ok(&root, &["driver", "install", &source_text, "0.1.0"]);
    ok(&root, &["driver", "install", &source_text, "0.2.0"]);

    let driver = root.join("State/drivers/kernel/ahci");
    assert_eq!(fs::read_to_string(driver.join("current")).unwrap().trim(), "0.2.0");
    assert_eq!(fs::read_to_string(driver.join("previous")).unwrap().trim(), "0.1.0");
    assert!(driver.join("0.1.0/ahci.kmod").is_file());
    assert!(driver.join("0.2.0/meta").is_file());

    ok(&root, &["driver", "verify", "ahci"]);
    ok(&root, &["driver", "rollback", "ahci"]);
    assert_eq!(fs::read_to_string(driver.join("current")).unwrap().trim(), "0.1.0");

    // current 版本不能直接删；切换后可以删旧版本。
    fail(&root, &["driver", "remove", "ahci", "0.1.0"]);
    ok(&root, &["driver", "activate", "ahci", "0.2.0"]);
    ok(&root, &["driver", "remove", "ahci", "0.1.0"]);
    assert!(!driver.join("0.1.0").exists());

    ok(&root, &["driver", "deactivate", "ahci"]);
    assert!(!driver.join("current").exists());

    let _ = fs::remove_dir_all(&root);
}
