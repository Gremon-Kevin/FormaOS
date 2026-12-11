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
        let (written, emitted) = FsBackend::for_path(path).readdir_typed(path, start, buf);
        // VFS 记录布局是 [dtype:1][ino:u64 LE][name]\n，而 bundle-core 只
        // 接受 [kind:1][name]\n（见 shared/bundle/src/fs.rs）。原地压缩：
        // 去掉 8 字节 inode，否则 name 会带上 ino 的原始字节（非 UTF-8）。
        let mut src = 0usize;
        let mut dst = 0usize;
        while src < written {
            let Some(rel) = buf[src..written].iter().position(|&b| b == b'\n') else {
                break; // 尾部残缺记录丢弃
            };
            let end = src + rel;
            let name_start = src + 9; // dtype + u64 ino
            if end < name_start {
                break;
            }
            let tag = buf[src];
            let len = end - name_start;
            buf[dst] = tag;
            dst += 1;
            buf.copy_within(name_start..end, dst);
            dst += len;
            buf[dst] = b'\n';
            dst += 1;
            src = end + 1;
        }
        (dst, emitted)
    }

    fn readlink(&self, path: &str, buf: &mut [u8]) -> Option<usize> {
        FsBackend::for_path(path).readlink(path, buf).ok()
    }
}
