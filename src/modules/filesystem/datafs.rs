// src/modules/filesystem/datafs.rs — 数据卷文件系统分派门面
//
// redoxfs_fs(根适配层)的 FAT 族操作统一经本模块按卷类型分派:
//   disk_is_exfat → exfat_fs(自研)  否则 → fat32_fs(fatfs crate)
// 调用方只持 (disk, 卷内相对路径),不感知具体 FS。

#![cfg(feature = "redoxfs")]

/// 该盘是否为 exFAT 卷(volumes 表登记的 kind)。
fn is_exfat(disk: usize) -> bool {
    crate::volumes::disk_is_exfat(disk)
}

pub fn volume_read_name(disk: usize) -> Option<alloc::string::String> {
    if is_exfat(disk) {
        crate::exfat_fs::volume_read_name(disk)
    } else {
        crate::fat32_fs::volume_read_name(disk)
    }
}

pub fn volume_write_name(disk: usize, name: &str) {
    if is_exfat(disk) {
        crate::exfat_fs::volume_write_name(disk, name)
    } else {
        crate::fat32_fs::volume_write_name(disk, name)
    }
}

pub fn lookup(disk: usize, rel: &str) -> Result<crate::inode::Inode, crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::lookup(disk, rel)
    } else {
        crate::fat32_fs::lookup(disk, rel)
    }
}

pub fn read_at(disk: usize, rel: &str, offset: u64, buf: &mut [u8]) -> Result<usize, crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::read_at(disk, rel, offset, buf)
    } else {
        crate::fat32_fs::read_at(disk, rel, offset, buf)
    }
}

pub fn write_at(disk: usize, rel: &str, offset: u64, data: &[u8]) -> Result<usize, crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::write_at(disk, rel, offset, data)
    } else {
        crate::fat32_fs::write_at(disk, rel, offset, data)
    }
}

pub fn append(disk: usize, rel: &str, data: &[u8]) -> Result<usize, crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::append(disk, rel, data)
    } else {
        crate::fat32_fs::append(disk, rel, data)
    }
}

pub fn truncate(disk: usize, rel: &str, len: u64) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::truncate(disk, rel, len)
    } else {
        crate::fat32_fs::truncate(disk, rel, len)
    }
}

pub fn create(disk: usize, rel: &str, mode: u32) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::create(disk, rel, mode)
    } else {
        crate::fat32_fs::create(disk, rel, mode)
    }
}

pub fn unlink(disk: usize, rel: &str) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::unlink(disk, rel)
    } else {
        crate::fat32_fs::unlink(disk, rel)
    }
}

pub fn mkdir(disk: usize, rel: &str) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::mkdir(disk, rel)
    } else {
        crate::fat32_fs::mkdir(disk, rel)
    }
}

pub fn rmdir(disk: usize, rel: &str) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::rmdir(disk, rel)
    } else {
        crate::fat32_fs::rmdir(disk, rel)
    }
}

pub fn rename(disk: usize, old_rel: &str, new_rel: &str) -> Result<(), crate::filesystem::FsError> {
    if is_exfat(disk) {
        crate::exfat_fs::rename(disk, old_rel, new_rel)
    } else {
        crate::fat32_fs::rename(disk, old_rel, new_rel)
    }
}

pub fn exists(disk: usize, rel: &str) -> bool {
    if is_exfat(disk) {
        crate::exfat_fs::exists(disk, rel)
    } else {
        crate::fat32_fs::exists(disk, rel)
    }
}

pub fn readdir(disk: usize, rel: &str, start: usize, out: &mut [u8], typed: bool) -> (usize, usize) {
    if is_exfat(disk) {
        crate::exfat_fs::readdir(disk, rel, start, out, typed)
    } else {
        crate::fat32_fs::readdir(disk, rel, start, out, typed)
    }
}

pub fn volume_label(disk: usize) -> Option<alloc::string::String> {
    if is_exfat(disk) {
        crate::exfat_fs::volume_label(disk)
    } else {
        crate::fat32_fs::volume_label(disk)
    }
}
