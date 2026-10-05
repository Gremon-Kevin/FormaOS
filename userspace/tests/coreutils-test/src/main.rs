#![feature(restricted_std)]

use std::io::Write;
use std::process::Command;

const COMMANDS: &[&str] = &[
    "ls", "cat", "touch", "echo", "cp", "mv", "rm", "head", "tail", "wc",
    "sort", "uniq", "cut", "kill", "sleep", "uname", "date", "df", "du",
];

fn report(message: &str) {
    println!("{}", message);
    let _ = std::io::stdout().flush();
}

fn main() {
    report(&format!("[coreutils] aggregate serial test start ({} commands)", COMMANDS.len()));
    let mut passed = 0usize;
    for name in COMMANDS {
        // Each command is a regular multicall binary in the disk image.
        let path = format!("/Apps/system/coreutils/{}", name);
        let result = Command::new(path).arg("--version").status();
        match result {
            Ok(status) if status.success() => {
                passed += 1;
                report(&format!("[coreutils] PASS {}", name));
            }
            Ok(status) => report(&format!("[coreutils] FAIL {} (status={:?})", name, status.code())),
            Err(error) => report(&format!("[coreutils] FAIL {} ({})", name, error)),
        }
    }
    report(&format!("[coreutils] aggregate: {}/{} passed", passed, COMMANDS.len()));
    if passed == COMMANDS.len() {
        report("[coreutils] PASS ALL");
    } else {
        report("[coreutils] FAIL ALL");
        std::process::exit(1);
    }
}
