// kernel/src/bundle/fs.rs — bundle-core 的只读 `Fs` 适配（C3）
//
// 内核不再写注册表，但 exec 门/verify 仍需要读文件树。这里只实现
// bundle_core::fs::Fs 的只读方法，写路径全部在 fpmd。
use crate::fs_driver::FsBackend;
use bundle_core::fs::{Fs, Stat};

pub struct KernelFs;

impl Fs for KernelFs {
    fn stat(&self, path: &str) -> Option<Stat> {
        let backend = FsBackend::for_path(path);
        backend.stat(path).ok().map(|stat| Stat {
            size: stat.size,
            is_dir: stat.is_dir,
            mtime: stat.mtime,
        })
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Option<usize> {
        FsBackend::for_path(path).read_at(path, offset, buf).ok()
    }

    fn readdir_typed(&self, path: &str, start: usize, buf: &mut [u8]) -> (usize, usize) {
        FsBackend::for_path(path).readdir_typed(path, start, buf)
    }

    fn readlink(&self, path: &str, buf: &mut [u8]) -> Option<usize> {
        FsBackend::for_path(path).readlink(path, buf).ok()
    }
}
