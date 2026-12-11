// vktri3d —— V3 验收：真正的 3D 管线（变换 + 三角形光栅化 + 深度测试）。
//
// 内容：一个自转的立方体（12 个三角形、逐面颜色），经透视投影后
// 软件光栅化进 Vulkan 图像，再 present 到 wire surface（Workbench 窗口）。
// 断言串口：`VULKAN 3D READY frames=4 px=... depth_ok=1`

extern crate alloc;

use libvk::spirv::asm;
use libvk::{
    DepthBuffer, Device, Instance, Mat4, ShaderModule, ShaderPipeline, Vertex, VertexBuffer,
    WireSurface, API_VERSION_1_0, FORMAT_B8G8R8A8_UNORM,
};

const W: u32 = 480;
const H: u32 = 320;
const X: u32 = 280;
const Y: u32 = 160;
const FRAMES: u32 = 4;

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

/// 六个面，每面两个三角形，逐面颜色。
fn cube() -> VertexBuffer {
    // (法向面) 4 个角的索引；颜色按面区分。
    const FACES: [[[f32; 3]; 4]; 6] = [
        // +X
        [[1.0, -1.0, -1.0], [1.0, 1.0, -1.0], [1.0, 1.0, 1.0], [1.0, -1.0, 1.0]],
        // -X
        [[-1.0, -1.0, 1.0], [-1.0, 1.0, 1.0], [-1.0, 1.0, -1.0], [-1.0, -1.0, -1.0]],
        // +Y
        [[-1.0, 1.0, -1.0], [-1.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, -1.0]],
        // -Y
        [[-1.0, -1.0, 1.0], [-1.0, -1.0, -1.0], [1.0, -1.0, -1.0], [1.0, -1.0, 1.0]],
        // +Z
        [[-1.0, -1.0, 1.0], [1.0, -1.0, 1.0], [1.0, 1.0, 1.0], [-1.0, 1.0, 1.0]],
        // -Z
        [[1.0, -1.0, -1.0], [-1.0, -1.0, -1.0], [-1.0, 1.0, -1.0], [1.0, 1.0, -1.0]],
    ];
    const COLORS: [[f32; 4]; 6] = [
        [0.90, 0.25, 0.25, 1.0],
        [0.25, 0.70, 0.30, 1.0],
        [0.25, 0.45, 0.90, 1.0],
        [0.90, 0.80, 0.20, 1.0],
        [0.75, 0.30, 0.85, 1.0],
        [0.20, 0.80, 0.85, 1.0],
    ];

    let mut v = alloc::vec::Vec::new();
    for (f, quad) in FACES.iter().enumerate() {
        let c = COLORS[f];
        // 顺序保证从外面看是 CCW（front face）
        for idx in [0usize, 1, 2, 0, 2, 3] {
            v.push(Vertex {
                pos: quad[idx],
                color: c,
            });
        }
    }
    VertexBuffer::from_vertices(&v)
}

fn main() {
    let inst = match Instance::create(API_VERSION_1_0) {
        Ok(i) => i,
        Err(e) => {
            println!("VULKAN FAIL: instance {e:?}");
            exit(1);
        }
    };
    let dev: Device = match inst.enumerate_physical_devices()[0].create_device() {
        Ok(d) => d,
        Err(e) => {
            println!("VULKAN FAIL: device {e:?}");
            exit(1);
        }
    };

    let mut surf = match WireSurface::create(W, H, X, Y) {
        Ok(s) => s,
        Err(e) => {
            println!("VULKAN FAIL: surface {e:?}");
            exit(1);
        }
    };
    let sc = match dev.create_forma_surface_swapchain(&surf, FORMAT_B8G8R8A8_UNORM) {
        Ok(s) => s,
        Err(e) => {
            println!("VULKAN FAIL: swapchain {e:?}");
            exit(1);
        }
    };
    let mut img = sc.image;
    let mut depth = DepthBuffer::new(W, H);
    // V4b：管线由两份 SPIR-V 模块建出来（不是内置等价程序）
    let vs = match ShaderModule::from_spirv(&asm::vs_mvp_color()) {
        Ok(m) => m,
        Err(e) => {
            println!("VULKAN FAIL: vs module {e:?}");
            exit(1);
        }
    };
    let fs = match ShaderModule::from_spirv(&asm::fs_passthrough()) {
        Ok(m) => m,
        Err(e) => {
            println!("VULKAN FAIL: fs module {e:?}");
            exit(1);
        }
    };
    let pipe = match ShaderPipeline::new(vs, fs) {
        Ok(p) => p,
        Err(e) => {
            println!("VULKAN FAIL: pipeline {e:?}");
            exit(1);
        }
    };
    let vb = cube();

    let proj = Mat4::perspective(0.9, W as f32 / H as f32, 0.1, 20.0);
    let view = Mat4::translate(0.0, 0.0, -4.0);

    let mut drawn = 0u32;
    for i in 0..FRAMES {
        // 清屏（深灰）
        dev.cmd_clear_color_image(&mut img, [0.10, 0.10, 0.12, 1.0]);
        // 深度附件在 Vulkan 里也要 clear
        for d in depth.values.iter_mut() {
            *d = 1.0;
        }
        let rot = Mat4::rotate_y(0.45 * i as f32).mul(&Mat4::rotate_x(0.30));
        let mvp = proj.mul(&view).mul(&rot);
        match dev.cmd_draw_shaders(&mut img, &mut depth, &pipe, &mvp, &vb) {
            Ok(()) => drawn += 1,
            Err(e) => {
                println!("VULKAN FAIL: draw {e:?}");
                exit(1);
            }
        }
        if let Err(e) = dev.present_to_surface(&img, &mut surf) {
            println!("VULKAN FAIL: present {i} {e:?}");
            exit(1);
        }
    }

    // 深度测试生效的简易判据：中心像素不是清屏色，且至少有一个像素比 1.0 更近。
    let center = img.pixel(W / 2, H / 2);
    let clear = 0xFF1A1A1F;
    let mut nearest = 1.0f32;
    for d in depth.values.iter() {
        if *d < nearest {
            nearest = *d;
        }
    }
    let depth_ok = nearest < 0.999;
    println!(
        "VULKAN 3D READY frames={drawn} px=0x{center:08x} depth_ok={} nearest={nearest:.3} spirv=1",
        if depth_ok { 1 } else { 0 }
    );
    if center == clear || !depth_ok {
        println!("VULKAN FAIL: nothing rasterized");
        exit(1);
    }
    println!("VULKAN EXIT 0");
    exit(0);
}
