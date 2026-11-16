// 控制流:块级解析与执行。
// 支持 if/elif/else/fi、for/do/done、while/until、case/in/esac、
// 函数 name(){...}、source/.、return、set -e/-u。
// 模型:持有整份逻辑行数组与游标,递归执行嵌套块。
use crate::{command, io, vars};

static mut FUNCS: Vec<(Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
static mut ERR_EXIT: bool = false;
static mut NO_UNSET: bool = false;
static mut RETURN_CODE: Option<i32> = None;

pub(crate) fn set_flag(name: &[u8], on: bool) {
    unsafe {
        match name {
            b"e" => ERR_EXIT = on,
            b"u" => NO_UNSET = on,
            _ => {}
        }
    }
}

pub(crate) fn err_exit() -> bool {
    unsafe { ERR_EXIT }
}
pub(crate) fn no_unset() -> bool {
    unsafe { NO_UNSET }
}

/// 脚本内 `exit [N]`:结束当前脚本(由 run_until 的 RETURN_CODE 通道冒泡),
/// 不退出整个 shell。
pub(crate) fn request_return(code: i32) {
    unsafe { RETURN_CODE = Some(code) };
}

fn is_func(name: &[u8]) -> Option<usize> {
    unsafe { FUNCS.iter().position(|(n, _)| n == name) }
}

/// 交互侧:该名字是否已登记为函数(决定这一行走控制流执行器)。
pub(crate) fn has_func(name: &[u8]) -> bool {
    is_func(name).is_some()
}

/// 执行一整份逻辑行,返回最终退出码。
pub(crate) fn execute_stream(lines: &[Vec<u8>]) -> i32 {
    let mut idx = 0usize;
    unsafe { RETURN_CODE = None; }
    let (st, _) = run_until(lines, &mut idx, &[]);
    st
}

/// 交互侧:行首是否为块起始关键字。
pub(crate) fn is_block_start(line: &[u8]) -> bool {
    matches!(
        first_word(line).as_slice(),
        b"if" | b"for" | b"while" | b"until" | b"case"
    )
}

/// 交互侧:已收集的行(含分号子句)是否已配平为完整块。
pub(crate) fn block_complete(lines: &[Vec<u8>]) -> bool {
    let mut depth = 0i32;
    for line in lines {
        for cl in split_semicolon(line) {
            let w = first_word(&cl);
            match w.as_slice() {
                b"if" | b"for" | b"while" | b"until" | b"case" => depth += 1,
                b"fi" | b"done" | b"esac" => depth -= 1,
                _ => {}
            }
        }
    }
    depth <= 0
}

/// 从 *idx 执行直到遇到 stop 中的关键字(消费该关键字),返回 (状态, 新游标)。
fn run_until(lines: &[Vec<u8>], idx: &mut usize, stop: &[&[u8]]) -> (i32, usize) {
    let mut status = 0i32;
    while *idx < lines.len() {
        let raw = lines[*idx].clone();
        *idx += 1;
        let lead = first_word(&raw);
        // 块起始关键字整行交给块函数(内部处理分号 do/done),不在这里拆。
        let is_block = matches!(lead.as_slice(), b"if" | b"for" | b"while" | b"until" | b"case");
        if is_block {
            if stop.iter().any(|s| lead == *s) {
                return (status, *idx);
            }
            status = dispatch(&raw, lead, lines, idx);
            crate::traps::dispatch_pending();
            unsafe {
                if let Some(rc) = RETURN_CODE {
                    RETURN_CODE = None;
                    return (rc, *idx);
                }
                if ERR_EXIT && status != 0 {
                    io::eputs(b"sh: command failed, exiting\n");
                    crate::traps::run_exit();
                    crate::heredoc::cleanup_all();
                    libc::exit(status);
                }
            }
            continue;
        }
        let clauses = split_semicolon(&raw);
        for clause in clauses {
            let c = crate::utils::skip_ws(&clause);
            if c.is_empty() {
                continue;
            }
            let word = first_word(c);
            if stop.iter().any(|s| word == *s) {
                return (status, *idx);
            }
            status = dispatch(c, word, lines, idx);
            crate::traps::dispatch_pending();
            unsafe {
                if let Some(rc) = RETURN_CODE {
                    RETURN_CODE = None;
                    return (rc, *idx);
                }
                if ERR_EXIT && status != 0 {
                    io::eputs(b"sh: command failed, exiting\n");
                    crate::traps::run_exit();
                    crate::heredoc::cleanup_all();
                    libc::exit(status);
                }
            }
        }
    }
    (status, *idx)
}

fn dispatch(c: &[u8], word: Vec<u8>, lines: &[Vec<u8>], idx: &mut usize) -> i32 {
    match word.as_slice() {
        b"if" => do_if(c, lines, idx),
        b"for" => do_for(c, lines, idx),
        b"while" | b"until" => do_loop(c, word.as_slice(), lines, idx),
        b"case" => do_case(c, lines, idx),
        b"source" | b"." => do_source(c),
        b"return" => {
            let code = if c.len() > 6 {
                crate::utils::dec_to_u32(crate::utils::skip_ws(&c[6..])).unwrap_or(0) as i32
            } else {
                vars::last_status()
            };
            unsafe { RETURN_CODE = Some(code) };
            code
        }
        b"set" => {
            do_set(c);
            0
        }
        _ => {
            // 函数调用?
            if let Some(fi) = is_func(&word) {
                call_func(fi, c);
                vars::last_status()
            } else {
                let st = command::run_line(c);
                vars::set_last_status(st);
                st
            }
        }
    }
}

/// 交互块:把一行内的 `;` 子句展开成独立逻辑行(引号内不切)。
/// `if true; then echo; fi` 这类单行块因此能按行式语法执行。
pub(crate) fn expand_clauses(line: &[u8]) -> Vec<Vec<u8>> {
    split_semicolon(line)
}

fn do_if(c: &[u8], lines: &[Vec<u8>], idx: &mut usize) -> i32 {
    let mut cond = after_word(c).to_vec();
    loop {
        // 1) 收齐条件(可能跨行),把 `... then BODY` 的 BODY 暂存,
        //    绝不把正文当条件执行(否则条件为假时正文也会跑)。
        let mut inline: Vec<Vec<u8>> = Vec::new();
        loop {
            if has_then(&cond) {
                let before = strip_at_then(&cond);
                let b = strip_then(&cond);
                let bs = crate::utils::skip_ws(&b);
                if !bs.is_empty() {
                    inline.push(bs.to_vec());
                }
                cond = before.to_vec();
                break;
            }
            if *idx >= lines.len() {
                break;
            }
            let next = lines[*idx].clone();
            *idx += 1;
            if has_then(&next) {
                let before = strip_at_then(&next);
                if !crate::utils::skip_ws(&before).is_empty() {
                    if !crate::utils::skip_ws(&cond).is_empty() {
                        cond.push(b' ');
                    }
                    cond.extend_from_slice(before);
                }
                let b = strip_then(&next);
                let bs = crate::utils::skip_ws(&b);
                if !bs.is_empty() {
                    inline.push(bs.to_vec());
                }
                break;
            }
            if !crate::utils::skip_ws(&cond).is_empty() {
                cond.push(b' ');
            }
            cond.extend_from_slice(&next);
        }
        let st = if crate::utils::skip_ws(&cond).is_empty() {
            1
        } else {
            command::run_line(&cond)
        };
        if st == 0 {
            // 条件成立:执行同行 then 后的正文,再跑后续正文直到分支关键字
            for l in &inline {
                command::run_line(l);
            }
            let (r, ni) = run_until(lines, idx, &[b"elif", b"else", b"fi"]);
            *idx = ni;
            skip_branches(lines, idx);
            return r;
        }
        // 条件不成立:不执行正文,跳到 elif/else/fi
        let kw = skip_to_branch(lines, idx);
        match kw.as_slice() {
            b"fi" => return 0,
            b"else" => {
                let (r, ni) = run_until(lines, idx, &[b"fi"]);
                *idx = ni;
                return r;
            }
            b"elif" => {
                cond = if *idx > 0 { after_elif(&lines[*idx - 1]) } else { Vec::new() };
                continue;
            }
            _ => return 0,
        }
    }
}

/// 跳过未选中的正文(不执行),返回命中的分支关键字;消费该关键字行。
fn skip_to_branch(lines: &[Vec<u8>], idx: &mut usize) -> Vec<u8> {
    let mut depth = 0i32;
    while *idx < lines.len() {
        let w = first_word(&lines[*idx]);
        match w.as_slice() {
            b"if" | b"for" | b"while" | b"until" | b"case" => depth += 1,
            b"fi" | b"done" | b"esac" => {
                if depth == 0 {
                    *idx += 1;
                    return w;
                }
                depth -= 1;
            }
            b"elif" | b"else" if depth == 0 => {
                *idx += 1;
                return w;
            }
            _ => {}
        }
        *idx += 1;
    }
    b"fi".to_vec()
}

fn strip_at_then(line: &[u8]) -> &[u8] {
    let p = line.windows(4).position(|w| w == b"then").unwrap_or(line.len());
    &line[..p]
}

fn skip_branches(lines: &[Vec<u8>], idx: &mut usize) {
    let mut depth = 0i32;
    while *idx < lines.len() {
        let w = first_word(&lines[*idx]);
        match w.as_slice() {
            b"if" | b"for" | b"while" | b"until" | b"case" => depth += 1,
            b"fi" | b"done" | b"esac" => {
                if depth == 0 {
                    *idx += 1;
                    return;
                }
                depth -= 1;
            }
            b"elif" | b"else" if depth == 0 => {
                *idx += 1;
                let (_, ni) = run_until(lines, idx, &[b"fi"]);
                *idx = ni;
                return;
            }
            _ => {}
        }
        *idx += 1;
    }
}

fn do_for(c: &[u8], lines: &[Vec<u8>], idx: &mut usize) -> i32 {
    // 统一子句流:当前行分号子句 + 后续行(每行分号子句)。
    let mut pending: Vec<Vec<u8>> = split_semicolon(c);
    let mut next_clause = |idx: &mut usize, pending: &mut Vec<Vec<u8>>| -> Option<Vec<u8>> {
        if !pending.is_empty() {
            return Some(pending.remove(0));
        }
        if *idx < lines.len() {
            let line = lines[*idx].clone();
            *idx += 1;
            let mut cs = split_semicolon(&line);
            if cs.is_empty() { return None; }
            let first = cs.remove(0);
            pending.extend(cs);
            return Some(first);
        }
        None
    };

    // 头子句:for VAR in items...
    let head = next_clause(idx, &mut pending).unwrap_or_default();
    let rest = after_word(&head);
    let mut toks = rest.split(|&b| b == b' ' || b == b'\t').filter(|t| !t.is_empty());
    let var = toks.next().unwrap_or(b"i").to_vec();
    let _ = toks.next(); // in
    let mut items: Vec<Vec<u8>> = toks.map(|t| t.to_vec()).collect();
    let mut body: Vec<Vec<u8>> = Vec::new();
    let mut in_body = false;
    let mut depth = 0i32;

    loop {
        let Some(cl) = next_clause(idx, &mut pending) else { break; };
        let cc = crate::utils::skip_ws(&cl).to_vec();
        if cc.is_empty() { continue; }
        let w = first_word(&cc);
        if !in_body {
            if w == b"do" {
                in_body = true;
                let inline = crate::utils::skip_ws(&cc[w.len()..]).to_vec();
                if !inline.is_empty() { body.push(inline); }
            } else {
                for t in cc.split(|&b| b == b' ' || b == b'\t').filter(|t| !t.is_empty()) {
                    items.push(t.to_vec());
                }
            }
            continue;
        }
        match w.as_slice() {
            b"if" | b"for" | b"while" | b"until" | b"case" => { depth += 1; body.push(cc); }
            b"done" if depth == 0 => break,
            b"fi" | b"done" | b"esac" => { depth -= 1; body.push(cc); }
            _ => body.push(cc),
        }
    }

    let mut status = 0;
    let saved = vars::capture_args();
    for it in &items {
        let mut key = var.clone();
        key.push(0);
        let mut v = it.clone();
        v.push(0);
        unsafe { libc::setenv(key.as_ptr() as *const libc::c_char, v.as_ptr() as *const libc::c_char, 1) };
        status = execute_stream(&body);
    }
    vars::restore_args(saved);
    status
}

/// 找行内(词边界)关键字 word 的字节起始,未找到返回 s.len()。
fn find_word(s: &[u8], word: &[u8]) -> usize {
    let mut i = 0;
    while i < s.len() {
        if s[i..].windows(word.len()).any(|_| true) && s[i..].starts_with(word) {
            let before = i == 0 || s[i - 1] == b' ' || s[i - 1] == b'\t';
            let after = i + word.len() == s.len()
                || s[i + word.len()] == b' ' || s[i + word.len()] == b'\t';
            if before && after { return i; }
        }
        i += 1;
    }
    s.len()
}

fn do_loop(c: &[u8], kind: &[u8], lines: &[Vec<u8>], idx: &mut usize) -> i32 {
    let mut cond = after_word(c).to_vec();
    if !c.windows(2).any(|w| w == b"do") {
        while *idx < lines.len() {
            let line = lines[*idx].clone();
            *idx += 1;
            if first_word(&line) == b"do" {
                break;
            }
            cond.push(b' ');
            cond.extend_from_slice(&line);
        }
    }
    let mut status = 0;
    loop {
        let cs = command::run_line(&cond);
        let go = if kind == b"while" { cs == 0 } else { cs != 0 };
        if !go {
            skip_to_done(lines, idx);
            return status;
        }
        let (r, ni) = run_until(lines, idx, &[b"done"]);
        *idx = ni;
        status = r;
    }
}

fn skip_to_done(lines: &[Vec<u8>], idx: &mut usize) {
    let mut depth = 0i32;
    while *idx < lines.len() {
        let w = first_word(&lines[*idx]);
        match w.as_slice() {
            b"if" | b"for" | b"while" | b"until" | b"case" => depth += 1,
            b"fi" | b"done" | b"esac" => {
                if depth == 0 {
                    *idx += 1;
                    return;
                }
                depth -= 1;
            }
            _ => {}
        }
        *idx += 1;
    }
}

fn do_case(c: &[u8], lines: &[Vec<u8>], idx: &mut usize) -> i32 {
    // case WORD in
    let target = after_word(c);
    let target = crate::utils::skip_ws(
        target.split(|&b| b == b' ' || b == b'\t').find(|t| !t.is_empty()).unwrap_or(b"")
            .iter().copied().collect::<Vec<u8>>().as_slice(),
    ).to_vec();
    let mut status = 0;
    while *idx < lines.len() {
        let line = lines[*idx].clone();
        *idx += 1;
        let w = first_word(&line);
        if w == b"esac" {
            return status;
        }
        // 模式行:pat)
        if line.last() == Some(&b')') || line.contains(&b')') {
            let pat_end = line.iter().position(|&b| b == b')').unwrap_or(line.len());
            let patterns = &line[..pat_end];
            let matched = patterns.split(|&b| b == b'|').any(|p| {
                let p = crate::utils::skip_ws(p);
                p == target.as_slice() || p == b"*"
            });
            if matched {
                let (r, ni) = run_until(lines, idx, &[b"esac"]);
                // 模式内 ;; 处理:简化为整块执行到 esac
                let mut ni2 = ni;
                consume_double_semi(lines, &mut ni2);
                *idx = ni2;
                return r;
            }
        }
    }
    status
}

fn consume_double_semi(lines: &[Vec<u8>], idx: &mut usize) {
    let _ = lines;
    let _ = idx;
}

fn do_source(c: &[u8]) -> i32 {
    let rest = after_word(c);
    let file = first_word(rest);
    let data = crate::script::read_script_file(&file);
    if let Some(d) = data {
        let logical = crate::script::build_logical_lines(&d);
        let st = execute_stream(&logical);
        crate::heredoc::cleanup_all();
        return st;
    }
    io::eputs(b"source: cannot open ");
    io::eputs(&file);
    io::eputs(b"\n");
    1
}

fn call_func(fi: usize, call: &[u8]) {
    let body = unsafe { FUNCS[fi].1.clone() };
    // 参数:调用行除首词外
    let args: Vec<Vec<u8>> = call
        .split(|&b| b == b' ' || b == b'\t')
        .skip(1)
        .filter(|t| !t.is_empty())
        .map(|t| t.to_vec())
        .collect();
    let saved = vars::capture_args();
    let name = unsafe { FUNCS[fi].0.clone() };
    vars::set_script_args(&name, &args);
    // 函数作用域:local 在这里压栈,返回时恢复。
    vars::enter_scope();
    let st = execute_stream(&body);
    vars::leave_scope();
    vars::set_last_status(st);
    vars::restore_args(saved);
}

fn do_set(c: &[u8]) {
    for tok in c.split(|&b| b == b' ' || b == b'\t').skip(1) {
        if let Some(flag) = tok.strip_prefix(b"-") {
            for &f in flag {
                set_flag(&[f], true);
            }
        } else if let Some(flag) = tok.strip_prefix(b"+") {
            for &f in flag {
                set_flag(&[f], false);
            }
        }
    }
}

/// 登记函数(在预处理阶段识别 name() { 时调用)。
pub(crate) fn define_func(name: &[u8], body: Vec<Vec<u8>>) {
    unsafe {
        if let Some(i) = FUNCS.iter().position(|(n, _)| n == name) {
            FUNCS[i].1 = body;
        } else {
            FUNCS.push((name.to_vec(), body));
        }
    }
}

// ---- 小工具 ----
fn first_word(line: &[u8]) -> Vec<u8> {
    let l = crate::utils::skip_ws(line);
    l.iter().take_while(|&&b| b != b' ' && b != b'\t').copied().collect()
}

fn after_word(line: &[u8]) -> &[u8] {
    let l = crate::utils::skip_ws(line);
    let mut i = 0;
    while i < l.len() && l[i] != b' ' && l[i] != b'\t' {
        i += 1;
    }
    crate::utils::skip_ws(&l[i..])
}

fn split_semicolon(line: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut quote = 0u8;
    let mut start = 0;
    for (i, &c) in line.iter().enumerate() {
        if quote != 0 {
            if c == quote { quote = 0; }
        } else if c == b'\'' || c == b'"' {
            quote = c;
        } else if c == b';' {
            out.push(line[start..i].to_vec());
            start = i + 1;
        }
    }
    out.push(line[start..].to_vec());
    out
}

fn has_then(line: &[u8]) -> bool {
    line.windows(4).any(|w| w == b"then")
}
fn strip_then(line: &[u8]) -> Vec<u8> {
    let p = line.windows(4).position(|w| w == b"then").unwrap_or(0);
    line[p + 4..].to_vec()
}
fn after_elif(line: &[u8]) -> Vec<u8> {
    let p = line.windows(4).position(|w| w == b"elif").unwrap_or(0);
    line[p + 4..].to_vec()
}
