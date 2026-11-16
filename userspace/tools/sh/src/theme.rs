// sh 统一色板:prompt / 语法高亮 / 补全菜单共用。
// prompt 用柔和 256 色背景分段(无三角);输入行语法高亮只用前景色,
// 避免整行反白在 16px 点阵终端上吃掉字形边缘。
#![allow(dead_code)]

pub(crate) const RESET: &[u8] = b"\x1b[0m";

// prompt 角色:user@host / cwd 两段背景块(无三角),命令提示符 #/$ 只着色不加背景。
pub(crate) const PROMPT_USER: &[u8] = b"\x1b[48;5;25;38;5;255m";
pub(crate) const PROMPT_PATH: &[u8] = b"\x1b[48;5;236;38;5;252m";
pub(crate) const PROMPT_ROOT: &[u8] = b"\x1b[38;5;75m";
pub(crate) const PROMPT_USER_SIGIL: &[u8] = b"\x1b[38;5;75m";
pub(crate) const PROMPT_STATUS: &[u8] = b"\x1b[38;5;177m";
pub(crate) const ERROR: &[u8] = b"\x1b[1;31m";

// 语法高亮角色(256 色柔和色)
pub(crate) const CMD: &[u8] = b"\x1b[38;5;81m";
pub(crate) const OPTION: &[u8] = b"\x1b[38;5;220m";
pub(crate) const QUOTE: &[u8] = b"\x1b[38;5;114m";
pub(crate) const VAR: &[u8] = b"\x1b[38;5;177m";
pub(crate) const OPERATOR: &[u8] = b"\x1b[38;5;80m";
pub(crate) const REDIRECT: &[u8] = b"\x1b[38;5;203m";
pub(crate) const NUMBER: &[u8] = b"\x1b[38;5;111m";
pub(crate) const COMMENT: &[u8] = b"\x1b[38;5;244m";
// 补全菜单:目录柔和蓝,可执行柔和青(避免红/绿)。
pub(crate) const COMP_DIR: &[u8] = b"\x1b[38;5;111m";
pub(crate) const COMP_EXEC: &[u8] = b"\x1b[38;5;117m";
