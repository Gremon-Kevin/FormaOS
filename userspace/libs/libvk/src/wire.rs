// libvk::wire - Vulkan WSI backend (VkFormaSurfaceKHR).
//
// Vulkan is the only 3D API; scanout is just the last pipeline step, so this
// module reuses Wire's BUFFER_CREATE_SHM / SURFACE_CREATE / ATTACH / COMMIT /
// EV_FRAME_DONE instead of inventing a second window protocol.

use alloc::vec::Vec;

use libsystem::api;
use libwire::proto::{buffer, flags, surface};
use libwire::Channel;

use crate::{Image, VkError};

pub type Result<T> = core::result::Result<T, VkError>;

pub struct WireSurface {
    ch: Channel,
    width: u32,
    height: u32,
    buf_id: u32,
    surf_id: u32,
    cap: i64,
    map: *mut u32,
    map_len: usize,
}

impl WireSurface {
    pub fn create(width: u32, height: u32, x: u32, y: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(VkError::FormatNotSupported);
        }
        let mut ch = Channel::connect(b"svc:ui\0").map_err(|_| VkError::DeviceLost)?;

        let bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(VkError::OutOfDeviceMemory)?;
        let cap = unsafe { api::ipc_shm_create(bytes) };
        if cap < 0 {
            return Err(VkError::OutOfDeviceMemory);
        }
        let mapped = unsafe { api::ipc_shm_map(cap) };
        if mapped <= 0 {
            return Err(VkError::OutOfDeviceMemory);
        }

        let buf_id = ch.alloc_object();
        let surf_id = ch.alloc_object();

        let mut body = Vec::new();
        push32(&mut body, width);
        push32(&mut body, height);
        push32(&mut body, width);
        push32(&mut body, 1);
        ch.send(buffer::CREATE_SHM, buf_id, flags::HAS_CAP, &body, &[cap as u32])
            .map_err(|_| VkError::DeviceLost)?;

        let mut body = Vec::new();
        push32(&mut body, x);
        push32(&mut body, y);
        push32(&mut body, width);
        push32(&mut body, height);
        ch.send(surface::CREATE, surf_id, 0, &body, &[])
            .map_err(|_| VkError::DeviceLost)?;
        let mut body = Vec::new();
        push32(&mut body, buf_id);
        ch.send(surface::ATTACH, surf_id, 0, &body, &[])
            .map_err(|_| VkError::DeviceLost)?;

        Ok(WireSurface {
            ch,
            width,
            height,
            buf_id,
            surf_id,
            cap,
            map: mapped as *mut u32,
            map_len: width as usize * height as usize,
        })
    }

    pub fn extent(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn buffer_id(&self) -> u32 {
        self.buf_id
    }

    pub fn surface_id(&self) -> u32 {
        self.surf_id
    }

    fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.map, self.map_len) }
    }

    pub(crate) fn submit(&mut self, src: &[u32]) -> Result<()> {
        let dst = self.pixels_mut();
        if src.len() != dst.len() {
            return Err(VkError::FormatNotSupported);
        }
        dst.copy_from_slice(src);
        self.commit()
    }

    /// 只发 COMMIT + 等 FRAME_DONE，不搬像素（图像本身就借用这块 shm 时用）。
    pub(crate) fn commit(&mut self) -> Result<()> {
        self.ch
            .send(surface::COMMIT, self.surf_id, flags::FRAME_BOUNDARY, &[], &[])
            .map_err(|_| VkError::DeviceLost)?;
        loop {
            let msg = self.ch.recv().map_err(|_| VkError::DeviceLost)?;
            if msg.hdr.op == surface::EV_FRAME_DONE {
                return Ok(());
            }
        }
    }

    /// 共享内存映射指针（零拷贝 swapchain：图像直接借用这块内存）。
    pub(crate) fn map_ptr(&self) -> *mut u32 {
        self.map
    }

    pub(crate) fn map_u32_len(&self) -> usize {
        self.map_len
    }
}

impl Drop for WireSurface {
    fn drop(&mut self) {
        let _ = self.ch.send(surface::DESTROY, self.surf_id, 0, &[], &[]);
        let _ = self.ch.send(buffer::DESTROY, self.buf_id, 0, &[], &[]);
        unsafe { api::ipc_shm_unmap(self.cap) };
    }
}

fn push32(body: &mut Vec<u8>, v: u32) {
    body.extend_from_slice(&v.to_le_bytes());
}

impl crate::Device {
    /// 零拷贝 swapchain：图像**借用客户端共享内存本身**（那是 compd 采样、
    /// 也是上屏的那块），绘制直接落进去，present 只剩一条 COMMIT。
    /// 以前这里 `create_image` 再 `present_to_surface` 整帧
    /// `copy_from_slice`——一块 960×600 就是 2.3MB 的纯拷贝，每帧一遍。
    pub fn create_forma_surface_swapchain(
        &self,
        surface: &WireSurface,
        format: u32,
    ) -> Result<crate::FormaSwapchain> {
        let (w, h) = surface.extent();
        let need = (w as usize).saturating_mul(h as usize);
        if surface.map_u32_len() < need {
            return Err(VkError::FormatNotSupported);
        }
        let image = unsafe { Image::from_ptr(surface.map_ptr(), w, h, format) };
        Ok(crate::FormaSwapchain { image, borrowed: true })
    }
}