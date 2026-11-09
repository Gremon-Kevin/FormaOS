// sh 输入行语法高亮。轻量 tokenizer,按命令行词法分类着色:
//   命令名 / 选项 / 引号串 / $变量 / 管道逻辑操作符 / 重定向 / 数字 / 普通
// 只在重绘路径(redraw_line)使用;逐字符 echo 快路径不经过,零额外开销。
// FORMA_NO_HIGHLIGHT 置位(任意非空)即关闭。
use libc;

const RESET: &[u8] = b"\x1b[0m";
// 命令名:256 色索引 25(正蓝 (0,95,175)),与 prompt 背景段同色,
// 不再用偏蓝紫的亮蓝 94(CGA index9)。GOP/concore 映射已修正,256 色可靠。
const CMD: &[u8] = b"\x1b[38;5;25m";
const OPTION: &[u8] = b"\x1b[33m";
const QUOTE: &[u8] = b"\x1b[32m";
const VAR: &[u8] = b"\x1b[35m";
const OPERATOR: &[u8] = b"\x1b[36m";
// 重定向不再用红色(用户反馈难看),归入操作符青色。
const REDIRECT: &[u8] = b"\x1b[36m";

/// 高亮是否启用:FORMA_NO_HIGHLIGHT 非空则关闭。
/// 环境变量在会话内不变，缓存结果，避免每次重绘都 getenv 系统调用。
static ENABLED: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

pub(crate) fn enabled() -> bool {
    use core::sync::atomic::Ordering;
    match ENABLED.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let mut block = [0u8; 16];
            let rc = unsafe {
                libsystem::api::getenv_raw(
                    b"FORMA_NO_HIGHLIGHT\0".as_ptr() as *const libc::c_char,
                    block.as_mut_ptr() as *mut libc::c_char,
                    block.len(),
                )
            };
            let on = rc <= 0;
            ENABLED.store(if on { 1 } else { 2 }, Ordering::Relaxed);
            on
        }
    }
}

/// 切换当前 SGR 段(仅在变化时输出)。
fn switch(out: &mut Vec<u8>, active: &mut &'static [u8], to: &'static [u8]) {
    if *active != to {
        out.extend_from_slice(to);
        *active = to;
    }
}

/// 按高亮把整行追加到 out（调用方负责一次 write）。
pub(crate) fn push_highlighted(out: &mut Vec<u8>, line: &[u8]) {
    if !enabled() {
        out.extend_from_slice(line);
        return;
    }
    let mut i = 0usize;
    // 下一个普通词是否为命令名(行首或操作符之后)。
    let mut expect_command = true;
    let mut active: &'static [u8] = RESET;
    while i < line.len() {
        let c = line[i];
        if c == b' ' || c == b'\t' {
            switch(out, &mut active, RESET);
            out.push(c);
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
            switch(out, &mut active, QUOTE);
            out.extend_from_slice(&line[start..i]);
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
            switch(out, &mut active, VAR);
            out.extend_from_slice(&line[start..i]);
            continue;
        }
        // 管道/逻辑操作符
        if c == b'|' || c == b'&' || c == b';' {
            let start = i;
            while i < line.len() && (line[i] == b'|' || line[i] == b'&' || line[i] == b';') {
                i += 1;
            }
            switch(out, &mut active, OPERATOR);
            out.extend_from_slice(&line[start..i]);
            expect_command = true;
            continue;
        }
        // 重定向
        if c == b'<' || c == b'>' {
            let start = i;
            while i < line.len() && line[i] == c {
                i += 1;
            }
            switch(out, &mut active, REDIRECT);
            out.extend_from_slice(&line[start..i]);
            continue;
        }
        // 普通词
        let start = i;
        while i < line.len() && is_word_byte(line[i]) {
            i += 1;
        }
        let word = &line[start..i];
        if expect_command {
            switch(out, &mut active, CMD);
        } else if word.first() == Some(&b'-') {
            switch(out, &mut active, OPTION);
        } else {
            // 普通参数(含纯数字)一律默认色,避免无谓着色。
            switch(out, &mut active, RESET);
        }
        out.extend_from_slice(word);
        expect_command = false;
    }
    switch(out, &mut active, RESET);
}

fn is_word_byte(c: u8) -> bool {
    !matches!(c, b' ' | b'\t' | b'\'' | b'"' | b'|' | b'&' | b';' | b'<' | b'>')
}

/// 增量输入:返回在 `line` 末尾追加字符 `c` 后,该字符应使用的 SGR 颜色。
/// 用于末尾逐字符回显时保持实时高亮,无需整行重绘。
pub(crate) fn tail_color(line: &[u8], c: u8) -> &'static [u8] {
    // 1) 是否处于未闭合引号内:扫描最后一个未配对引号。
    let mut quote: Option<u8> = None;
    for &b in line {
        if b == b'\'' || b == b'"' {
            match quote {
                Some(q) if q == b => quote = None,
                Some(_) => {}
                None => quote = Some(b),
            }
        }
    }
    if let Some(_q) = quote {
        return QUOTE;
    }
    // 2) 空格:分隔符,回默认色。
    if c == b' ' || c == b'\t' {
        return RESET;
    }
    // 3) 重定向/操作符。
    if c == b'<' || c == b'>' {
        return REDIRECT;
    }
    if c == b'|' || c == b'&' || c == b';' {
        return OPERATOR;
    }
    // 4) 定位当前最后一个 token 的起点与行首/操作符上下文。
    let mut k = line.len();
    while k > 0 && is_word_byte(line[k - 1]) {
        k -= 1;
    }
    let token_starts_here = k == 0
        || line[k - 1] == b' '
        || line[k - 1] == b'\t'
        || matches!(line[k - 1], b'|' | b'&' | b';');
    // 含新字符的当前 token。
    let prev = &line[k..];
    // 命令名:行首或操作符之后的第一个词。
    let after_operator = k > 0 && matches!(line[k - 1], b'|' | b'&' | b';');
    if (k == 0 || after_operator) && token_starts_here {
        return CMD;
    }
    // 变量。
    if prev.first() == Some(&b'$') || c == b'$' {
        return VAR;
    }
    // 选项:token 以 '-' 开头。
    if prev.first() == Some(&b'-') || c == b'-' && (k == 0 || line[k - 1] == b' ') {
        return OPTION;
    }
    RESET
}
