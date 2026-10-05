#![feature(restricted_std)]

use std::env;
use std::process;
use libsystem::forma_api::redoxfs_resize;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: redoxfs-resize <size_bytes|max|min>");
        process::exit(1);
    }

    let size_arg = &args[1];
    let new_size: u64 = if size_arg == "max" || size_arg == "maximum" {
        u64::MAX
    } else if size_arg == "min" || size_arg == "minimum" {
        0
    } else {
        match size_arg.parse::<u64>() {
            Ok(n) => n,
            Err(_) => {
                eprintln!("invalid size: {}", size_arg);
                process::exit(1);
            }
        }
    };

    let ret = unsafe { redoxfs_resize(new_size) };
    if ret == 0 {
        println!("resize OK to {} bytes", new_size);
    } else {
        eprintln!("resize failed: {}", ret);
        process::exit(1);
    }
}
