// shared/bundle/src/fs.rs — 包管理引擎的最小文件系统接口。
//
// 引擎（integrity/transaction/trust）只依赖本 trait；内核用 FsBackend 适配，
// 用户态 fpmd 用 std::fs 适配。这样同一份校验/事务逻辑只存在一处。

pub struct Stat {
    pub size: u64,
    pub is_dir: bool,
    pub mtime: u64,
}

pub trait Fs {
    fn stat(&self, path: &str) -> Option<Stat>;
    /// 从 offset 读入 buf，返回读取字节数；0 表示 EOF。
    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Option<usize>;
    /// 读取目录项：返回 (写入字节数, 条目数)。布局由实现决定，
    /// integrity 只消费 "kind u8 + name" 行（见 readdir_typed 约定）。
    fn readdir_typed(&self, path: &str, start: usize, buf: &mut [u8]) -> (usize, usize);
    fn readlink(&self, path: &str, buf: &mut [u8]) -> Option<usize>;
}
