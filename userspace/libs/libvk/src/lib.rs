// libvk —— FormaOS 的 Vulkan 语义库（V1：软件后端）。
//
// 目标：图形栈只有 Vulkan 一套 3D API，任何 3D 绘制都走 Vulkan 管线；
// 扫描输出是管线最后一步。V1 先把设备、图像、命令与清屏打通，
// V2 接 wire surface 呈现，V3 加图形管线 + 软件光栅。
//
// 这里刻意保留 Vulkan 的调用形状（create / allocate / bind / cmd / submit），
// 而不是压成一个 "draw_rect" 私有 API：后续换硬件 ICD 时上层不用改写。

extern crate alloc;

mod math;
mod raster;
pub mod spirv;
mod wire;

pub use math::{cosf, sinf, sqrtf, Mat4};
pub use raster::{
    DepthBuffer, Pipeline, ShaderPipeline, TexBuffer, TexPipeline, TexVertex, Topology, Vertex,
    VertexBuffer,
};
pub use spirv::{Interp, ShaderModule, ShaderOut, Stage};
pub use wire::WireSurface;

pub const API_VERSION_1_0: u32 = 1 << 22;
pub const API_VERSION_1_1: u32 = (1 << 22) | (1 << 12);

/// VkFormat::VK_FORMAT_B8G8R8A8_UNORM
pub const FORMAT_B8G8R8A8_UNORM: u32 = 44;
/// VkFormat::VK_FORMAT_R8G8B8A8_UNORM
pub const FORMAT_R8G8B8A8_UNORM: u32 = 37;

pub const IMAGE_USAGE_TRANSFER_DST: u32 = 1 << 1;
pub const IMAGE_USAGE_COLOR_ATTACHMENT: u32 = 1 << 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VkError {
    OutOfHostMemory,
    OutOfDeviceMemory,
    FormatNotSupported,
    DeviceLost,
    /// SPIR-V 模块格式错误（魔数/入口点/指令流不合法）。
    ShaderInvalid,
    /// 模块合法但含这份软件后端没实现的指令。
    ShaderUnsupported,
}

pub type Result<T> = core::result::Result<T, VkError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceType {
    Other,
    Cpu,
}

/// 实例：Vulkan 的 application 级对象。软件后端不需要全局状态，
/// 只记录 apiVersion，供上层判断能力。
pub struct Instance {
    api_version: u32,
}

impl Instance {
    pub fn create(api_version: u32) -> Result<Self> {
        if api_version > API_VERSION_1_1 {
            // 不认识的版本不假装支持。
            return Err(VkError::FormatNotSupported);
        }
        Ok(Instance { api_version })
    }

    pub fn api_version(&self) -> u32 {
        self.api_version
    }

    /// VkEnumeratePhysicalDevices。软件后端永远只有一张 CPU 设备；
    /// 真机接硬件 ICD 后这里会返回真实设备。
    pub fn enumerate_physical_devices(&self) -> alloc::vec::Vec<PhysicalDevice> {
        alloc::vec![PhysicalDevice {
            name: "forma-sw",
            api_version: self.api_version,
            device_type: DeviceType::Cpu,
            max_image_dimension_2d: 8192,
        }]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PhysicalDevice {
    pub name: &'static str,
    pub api_version: u32,
    pub device_type: DeviceType,
    pub max_image_dimension_2d: u32,
}

impl PhysicalDevice {
    /// VkCreateDevice。软件后端没有队列族的概念，但保留一次显式创建，
    /// 让上层的生命周期与真机一致。
    pub fn create_device(&self) -> Result<Device> {
        Ok(Device {
            name: self.name,
            api_version: self.api_version,
            max_image_dimension_2d: self.max_image_dimension_2d,
        })
    }
}

pub struct Device {
    name: &'static str,
    api_version: u32,
    max_image_dimension_2d: u32,
}

impl Device {
    pub fn name(&self) -> &'static str {
        self.name
    }

    pub fn api_version(&self) -> u32 {
        self.api_version
    }

    /// VkCreateImage。线性布局，主机可见（软件后端就是普通内存）。
    pub fn create_image(&self, width: u32, height: u32, format: u32) -> Result<Image> {
        if width == 0 || height == 0 {
            return Err(VkError::FormatNotSupported);
        }
        if width > self.max_image_dimension_2d || height > self.max_image_dimension_2d {
            return Err(VkError::FormatNotSupported);
        }
        if format != FORMAT_B8G8R8A8_UNORM && format != FORMAT_R8G8B8A8_UNORM {
            return Err(VkError::FormatNotSupported);
        }
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(VkError::OutOfDeviceMemory)?;
        Ok(Image {
            width,
            height,
            format,
            mem: ImageMemory::Owned(alloc::vec![0u32; len]),
            layout: ImageLayout::Undefined,
        })
    }

    /// VkCmdClearColorImage。Vulkan 里这是命令，必须进 command buffer；
    /// V1 先提供等价的直接调用，V2 引入真正的 command buffer 记录。
    pub fn cmd_clear_color_image(&self, image: &mut Image, color: [f32; 4]) {
        let argb = pack_color(color, image.format);
        for px in image.pixels_mut().iter_mut() {
            *px = argb;
        }
        image.layout = ImageLayout::TransferDstOptimal;
    }

    /// 把图像内容写到目标缓冲（wire surface / 扫描输出缓冲）。
    /// `dst` 的像素格式与图像一致，行距为 `stride` 像素。
    pub fn present(&self, image: &Image, dst: &mut [u32], stride: usize) -> Result<()> {
        if stride < image.width as usize {
            return Err(VkError::FormatNotSupported);
        }
        let need = stride
            .checked_mul(image.height as usize)
            .ok_or(VkError::OutOfDeviceMemory)?;
        if dst.len() < need {
            return Err(VkError::OutOfDeviceMemory);
        }
        for y in 0..image.height as usize {
            let src = &image.pixels()[y * image.width as usize..(y + 1) * image.width as usize];
            let off = y * stride;
            dst[off..off + image.width as usize].copy_from_slice(src);
        }
        Ok(())
    }
}

/// VkSwapchainKHR（单图像）。后端软实现时像素在堆上，
/// present 时拷进 wire surface 的共享内存 —— 上屏走的是同一条 Wire 通路。
/// `borrowed=true`（`create_forma_surface_swapchain` 的默认实现）表示
/// 图像本身**就是** surface 的共享内存，present 只发 COMMIT，不复制像素。
pub struct FormaSwapchain {
    pub image: Image,
    borrowed: bool,
}

impl Device {
    /// vkQueuePresentFormaKHR。图像尺寸必须与 surface 一致。
    pub fn present_to_surface(&self, image: &Image, surface: &mut WireSurface) -> Result<()> {
        let (w, h) = surface.extent();
        if image.width != w || image.height != h {
            return Err(VkError::FormatNotSupported);
        }
        if image.is_borrowed() {
            // 图像借用的就是 surface 的共享内存：源和目标是同一块，
            // 拷贝是白付一遍完整帧的内存带宽（还构成自拷贝别名）。
            return surface.commit().map_err(|_| VkError::DeviceLost);
        }
        surface
            .submit(image.pixels())
            .map_err(|_| VkError::DeviceLost)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageLayout {
    Undefined,
    TransferDstOptimal,
    ColorAttachmentOptimal,
    PresentSrc,
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub format: u32,
    mem: ImageMemory,
    pub layout: ImageLayout,
}

/// 图像内存：Owned 用于普通 vkCreateImage，Borrowed 用于外部已有缓冲
/// （compositor 的 surface shm、扫描输出），不复制像素。
enum ImageMemory {
    Owned(alloc::vec::Vec<u32>),
    Borrowed { ptr: *mut u32, len: usize },
}

impl Image {
    /// 包装一块外部像素缓冲（不拷贝）。`ptr` 必须至少 `w*h` 个 u32，
    /// 且生命周期由调用方保证 —— 对应 Vulkan 里挂到 VkDeviceMemory 上。
    pub unsafe fn from_ptr(ptr: *mut u32, width: u32, height: u32, format: u32) -> Image {
        Image {
            width,
            height,
            format,
            mem: ImageMemory::Borrowed {
                ptr,
                len: width as usize * height as usize,
            },
            layout: ImageLayout::Undefined,
        }
    }

    pub fn pixels(&self) -> &[u32] {
        match &self.mem {
            ImageMemory::Owned(v) => v,
            ImageMemory::Borrowed { ptr, len } => unsafe {
                core::slice::from_raw_parts(*ptr, *len)
            },
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        match &mut self.mem {
            ImageMemory::Owned(v) => v,
            ImageMemory::Borrowed { ptr, len } => unsafe {
                core::slice::from_raw_parts_mut(*ptr, *len)
            },
        }
    }

    /// 改变尺寸并保证内存足够。Borrowed 图像不能 resize（返回 false）。
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let need = width as usize * height as usize;
        match &mut self.mem {
            ImageMemory::Owned(v) => {
                if v.len() < need {
                    v.resize(need, 0);
                }
                self.width = width;
                self.height = height;
                true
            }
            ImageMemory::Borrowed { len, .. } => *len >= need,
        }
    }

    /// 改尺寸但**不清零**扩出来的部分（调用方保证每个像素都会被写一遍）。
    ///
    /// `resize()` 在 3MB 上要先写一遍零，TCG 下就是十几毫秒白工——落影这种
    /// "整块重填"的纹理用不着这一步。容量够时连分配都不做。
    pub fn resize_uninit(&mut self, width: u32, height: u32) -> bool {
        let need = width as usize * height as usize;
        match &mut self.mem {
            ImageMemory::Owned(v) => {
                if v.len() < need {
                    v.reserve(need - v.len());
                    // SAFETY: u32 没有非法位模式；调用方在读取之前会把
                    // `width*height` 个像素全部写一遍（落影 `fill_shadow` 逐行全覆盖）。
                    unsafe { v.set_len(need) };
                }
                self.width = width;
                self.height = height;
                true
            }
            ImageMemory::Borrowed { len, .. } => *len >= need,
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        self.pixels()[(y as usize) * (self.width as usize) + (x as usize)]
    }

    /// 是否借用外部缓冲（`from_ptr`）。借用图像的像素不在堆上，
    /// present 到同一块内存时不能再整帧拷贝。
    pub fn is_borrowed(&self) -> bool {
        matches!(self.mem, ImageMemory::Borrowed { .. })
    }
}

/// [f32;4] (RGBA, 0..1) → 0xAARRGGBB 或 0xAABBGGRR，取决于图像格式。
fn pack_color(c: [f32; 4], format: u32) -> u32 {
    let ch = |v: f32| -> u32 {
        let v = if v < 0.0 {
            0.0
        } else if v > 1.0 {
            1.0
        } else {
            v
        };
        (v * 255.0 + 0.5) as u32
    };
    let r = ch(c[0]);
    let g = ch(c[1]);
    let b = ch(c[2]);
    let a = ch(c[3]);
    if format == FORMAT_B8G8R8A8_UNORM {
        (a << 24) | (r << 16) | (g << 8) | b
    } else {
        (a << 24) | (b << 16) | (g << 8) | r
    }
}
