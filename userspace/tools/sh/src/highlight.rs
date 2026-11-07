// sh 输入行语法高亮。轻量 tokenizer,按命令行词法分类着色:
//   命令名 / 选项 / 引号串 / $变量 / 管道逻辑操作符 / 重定向 / 数字 / 普通
// 只在重绘路径(redraw_line)使用;逐字符 echo 快路径不经过,零额外开销。
// FORMA_NO_HIGHLIGHT 置位(任意非空)即关闭。
use crate::io;
use libc;

const RESET: &[u8] = b"\x1b[0m";
const CMD: &[u8] = b"\x1b[38;5;117m";
const OPTION: &[u8] = b"\x1b[33m";
const QUOTE: &[u8] = b"\x1b[32m";
const VAR: &[u8] = b"\x1b[35m";
const OPERATOR: &[u8] = b"\x1b[36m";
const REDIRECT: &[u8] = b"\x1b[31m";
const NUMBER: &[u8] = b"\x1b[34m";

/// 高亮是否启用:FORMA_NO_HIGHLIGHT 非空则关闭。
pub(crate) fn enabled() -> bool {
    let mut block = [0u8; 16];
    let rc = unsafe {
        libsystem::api::getenv_raw(
            b"FORMA_NO_HIGHLIGHT\0".as_ptr() as *const libc::c_char,
            block.as_mut_ptr() as *mut libc::c_char,
            block.len(),
        )
    };
    rc <= 0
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
        if expect_command {
            switch(&mut active, CMD);
        } else if word.first() == Some(&b'-') {
            switch(&mut active, OPTION);
        } else if !word.is_empty() && word.iter().all(|b| b.is_ascii_digit()) {
            switch(&mut active, NUMBER);
        } else {
            switch(&mut active, RESET);
        }
        io::puts(word);
        expect_command = false;
    }
    switch(&mut active, RESET);
}

fn is_word_byte(c: u8) -> bool {
    !matches!(c, b' ' | b'\t' | b'\'' | b'"' | b'|' | b'&' | b';' | b'<' | b'>')
}
