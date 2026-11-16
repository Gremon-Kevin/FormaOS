// sh 输入行语法高亮。轻量 tokenizer,按命令行词法分类着色:
//   命令名 / 变量赋值 / 选项 / 引号串 / $变量 / 管道逻辑操作符 / 重定向 /
//   数字 / 注释 / 普通。
// **默认关闭**:普通输入走裸回显快路径,完全不着色;显式设置
// FORMA_LIVE_HIGHLIGHT=1 才启用"逐字符整行重绘 + 实时着色"。
// FORMA_NO_HIGHLIGHT 仍可强制关闭(兼容旧配置)。
use crate::io;
use libc;

use crate::theme::{CMD, COMMENT, NUMBER, OPERATOR, OPTION, QUOTE, REDIRECT, RESET, VAR};

/// 0=未探测,1=开,2=关。环境变量在会话内视为不变,避免每键一次 getenv。
static HIGHLIGHT_STATE: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// 读取布尔环境变量:存在且不是空/0/false/no 时为 true。
fn env_on(name: &[u8]) -> bool {
    let mut block = [0u8; 16];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            name.as_ptr() as *const libc::c_char,
            block.as_mut_ptr() as *mut libc::c_char,
            block.len(),
        )
    };
    if rc <= 0 {
        return false;
    }
    let v = &block[..(rc as usize).min(block.len() - 1)];
    !v.is_empty() && v != b"0" && v != b"false" && v != b"no"
}

/// 实时语法高亮是否启用。默认关闭;显式 FORMA_LIVE_HIGHLIGHT=1 才开。
pub(crate) fn enabled() -> bool {
    use core::sync::atomic::Ordering;
    match HIGHLIGHT_STATE.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let on = env_on(b"FORMA_LIVE_HIGHLIGHT\0") && !env_on(b"FORMA_NO_HIGHLIGHT\0");
            HIGHLIGHT_STATE.store(if on { 1 } else { 2 }, Ordering::Relaxed);
            on
        }
    }
}

/// 切换当前 SGR 段(仅在变化时输出)。
fn switch(active: &mut &'static [u8], to: &'static [u8]) {
    if *active != to {
        io::puts(to);
        *active = to;
    }
}

/// 按高亮输出整行;末尾重置属性。
pub(crate) fn write_highlighted(line: &[u8]) {
    if !enabled() {
        io::puts(line);
        return;
    }
    let mut i = 0usize;
    // 下一个普通词是否为命令名(行首或操作符之后)。
    let mut expect_command = true;
    let mut active: &'static [u8] = RESET;
    while i < line.len() {
        let c = line[i];
        if c == b' ' || c == b'\t' {
            switch(&mut active, RESET);
            io::puts(&[c]);
            i += 1;
            continue;
        }
        // 注释:行首或空白后的 #,整段灰色到行尾。
        if c == b'#' && (i == 0 || line[i - 1] == b' ' || line[i - 1] == b'\t') {
            switch(&mut active, COMMENT);
            io::puts(&line[i..]);
            break;
        }
        // 引号串(含引号,整段同色)
        if c == b'\'' || c == b'"' {
            let q = c;
            let start = i;
            i += 1;
            while i < line.len() && line[i] != q {
                i += 1;
            }
            if i < line.len() {
                i += 1;
            }
            switch(&mut active, QUOTE);
            io::puts(&line[start..i]);
            expect_command = false;
            continue;
        }
        // $变量
        if c == b'$' {
            let start = i;
            i += 1;
            while i < line.len() && is_word_byte(line[i]) {
                i += 1;
            }
            switch(&mut active, VAR);
            io::puts(&line[start..i]);
            continue;
        }
        // 管道/逻辑操作符
        if c == b'|' || c == b'&' || c == b';' {
            let start = i;
            while i < line.len() && (line[i] == b'|' || line[i] == b'&' || line[i] == b';') {
                i += 1;
            }
            switch(&mut active, OPERATOR);
            io::puts(&line[start..i]);
            expect_command = true;
            continue;
        }
        // 重定向
        if c == b'<' || c == b'>' {
            let start = i;
            while i < line.len() && line[i] == c {
                i += 1;
            }
            switch(&mut active, REDIRECT);
            io::puts(&line[start..i]);
            continue;
        }
        // 普通词
        let start = i;
        while i < line.len() && is_word_byte(line[i]) {
            i += 1;
        }
        let word = &line[start..i];
        let assignment = expect_command && is_assignment(word);
        if assignment {
            switch(&mut active, VAR);
        } else if expect_command {
            switch(&mut active, CMD);
        } else if word.first() == Some(&b'-') {
            switch(&mut active, OPTION);
        } else if !word.is_empty() && word.iter().all(|b| b.is_ascii_digit()) {
            switch(&mut active, NUMBER);
        } else {
            switch(&mut active, RESET);
        }
        io::puts(word);
        // `FOO=bar cmd`:赋值之后的下一个词仍是命令位。
        expect_command = assignment;
    }
    switch(&mut active, RESET);
}

/// NAME=value / NAME+=value 形式的环境变量赋值。
fn is_assignment(word: &[u8]) -> bool {
    let Some(eq) = word.iter().position(|&c| c == b'=') else {
        return false;
    };
    let name = &word[..eq];
    let name = name.strip_suffix(b"+").unwrap_or(name);
    if name.is_empty() || !(name[0].is_ascii_alphabetic() || name[0] == b'_') {
        return false;
    }
    name.iter().all(|&c| c.is_ascii_alphanumeric() || c == b'_')
}

fn is_word_byte(c: u8) -> bool {
    !matches!(c, b' ' | b'\t' | b'\'' | b'"' | b'|' | b'&' | b';' | b'<' | b'>')
}
