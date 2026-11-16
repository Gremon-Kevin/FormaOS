// shell alias 表(会话内)。值是普通字节串,允许含空格(直接当
// 命令+参数;引号已在 parse 阶段剥掉)。
#![allow(dead_code)]

use crate::io;

const MAX_ALIAS: usize = 24;
const NAME_MAX: usize = 32;
const VAL_MAX: usize = 160;

#[derive(Clone, Copy)]
struct Entry {
    used: bool,
    name: [u8; NAME_MAX],
    name_len: usize,
    value: [u8; VAL_MAX],
    value_len: usize,
}

const EMPTY: Entry = Entry {
    used: false,
    name: [0; NAME_MAX],
    name_len: 0,
    value: [0; VAL_MAX],
    value_len: 0,
};

static mut ALIASES: [Entry; MAX_ALIAS] = [EMPTY; MAX_ALIAS];

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a == b
}

/// 设置/覆盖别名;name 为空或超长返回 false。
pub(crate) fn set(name: &[u8], value: &[u8]) -> bool {
    if name.is_empty() || name.len() >= NAME_MAX || value.len() >= VAL_MAX {
        return false;
    }
    unsafe {
        let mut free = MAX_ALIAS;
        for i in 0..MAX_ALIAS {
            if ALIASES[i].used && eq(&ALIASES[i].name[..ALIASES[i].name_len], name) {
                free = i;
                break;
            }
            if !ALIASES[i].used && free == MAX_ALIAS {
                free = i;
            }
        }
        if free == MAX_ALIAS {
            return false;
        }
        let e = &mut ALIASES[free];
        e.used = true;
        e.name[..name.len()].copy_from_slice(name);
        e.name_len = name.len();
        e.value[..value.len()].copy_from_slice(value);
        e.value_len = value.len();
    }
    true
}

pub(crate) fn unset(name: &[u8]) -> bool {
    unsafe {
        for i in 0..MAX_ALIAS {
            if ALIASES[i].used && eq(&ALIASES[i].name[..ALIASES[i].name_len], name) {
                ALIASES[i] = EMPTY;
                return true;
            }
        }
    }
    false
}

pub(crate) fn clear() {
    unsafe {
        for i in 0..MAX_ALIAS {
            ALIASES[i] = EMPTY;
        }
    }
}

/// 查别名值(返回静态切片;仅在 shell 单线程上下文使用)。
pub(crate) fn get(name: &[u8]) -> Option<&'static [u8]> {
    unsafe {
        for i in 0..MAX_ALIAS {
            let e = &ALIASES[i];
            if e.used && eq(&e.name[..e.name_len], name) {
                return Some(&e.value[..e.value_len]);
            }
        }
    }
    None
}

pub(crate) fn print_one(name: &[u8]) -> bool {
    match get(name) {
        Some(v) => {
            io::puts(name);
            io::puts(b"=");
            io::puts(v);
            io::puts(b"\n");
            true
        }
        None => false,
    }
}

pub(crate) fn list() {
    unsafe {
        for i in 0..MAX_ALIAS {
            let e = &ALIASES[i];
            if !e.used {
                continue;
            }
            io::puts(&e.name[..e.name_len]);
            io::puts(b"=");
            io::puts(&e.value[..e.value_len]);
            io::puts(b"\n");
        }
    }
}
