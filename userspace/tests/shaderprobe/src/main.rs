// shaderprobe —— V4b 验收：SPIR-V 管线（模块解析 + 解释执行）。
//
// 用两个真实 SPIR-V 二进制建管线：顶点着色器仍是 uMVP*pos，片元着色器改用
// `OpConstantComposite` 常量颜色（不读顶点插值），因此这个用例只验证
// “模块解析 + 常量路径 + 片元阶段执行”是否正确，像素必须严格等于常量色。

extern crate alloc;

use libvk::spirv::asm;
use libvk::{
    DepthBuffer, Device, Instance, Mat4, ShaderModule, ShaderPipeline, Vertex, VertexBuffer,
    WireSurface, API_VERSION_1_0, FORMAT_B8G8R8A8_UNORM,
};

const W: u32 = 256;
const H: u32 = 192;
const X: u32 = 620;
const Y: u32 = 320;

/// (0.20, 0.40, 0.80, 1.0) 打包成 B8G8R8A8_UNORM。
const EXPECT: u32 = 0xFF33_66CC;

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

fn fail(msg: &str, detail: u32) -> ! {
    println!("SPIRV FAIL: {msg} {detail}");
    exit(1)
}

fn module(words: &[u32], what: &str) -> ShaderModule {
    match ShaderModule::from_spirv(words) {
        Ok(m) => m,
        Err(_) => fail(what, 0),
    }
}

fn main() {
    let inst = match Instance::create(API_VERSION_1_0) {
        Ok(i) => i,
        Err(_) => fail("instance", 0),
    };
    let dev: Device = match inst.enumerate_physical_devices()[0].create_device() {
        Ok(d) => d,
        Err(_) => fail("device", 0),
    };
    let mut surf = match WireSurface::create(W, H, X, Y) {
        Ok(s) => s,
        Err(_) => fail("surface", 0),
    };
    let sc = match dev.create_forma_surface_swapchain(&surf, FORMAT_B8G8R8A8_UNORM) {
        Ok(s) => s,
        Err(_) => fail("swapchain", 0),
    };
    let mut img = sc.image;
    let mut depth = DepthBuffer::new(W, H);

    let vs_words = asm::vs_mvp_color();
    let fs_words = asm::fs_solid(0.20, 0.40, 0.80, 1.0);
    let vs = module(&vs_words, "vs");
    let fs = module(&fs_words, "fs");
    let mut pipe = match ShaderPipeline::new(vs, fs) {
        Ok(p) => p,
        Err(_) => fail("pipeline", 0),
    };
    // 全屏四边形不看朝向
    pipe.cull_back = false;

    // 覆盖整个 NDC 的两个三角形（z = 0，MVP = 单位矩阵）
    const QUAD: [[f32; 3]; 6] = [
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ];
    let mut verts = alloc::vec::Vec::new();
    for p in QUAD.iter() {
        verts.push(Vertex {
            pos: *p,
            color: [1.0, 1.0, 1.0, 1.0],
        });
    }
    let vb = VertexBuffer::from_vertices(&verts);

    dev.cmd_clear_color_image(&mut img, [0.0, 0.0, 0.0, 1.0]);
    if dev
        .cmd_draw_shaders(&mut img, &mut depth, &pipe, &Mat4::IDENTITY, &vb)
        .is_err()
    {
        fail("draw", 0);
    }
    if dev.present_to_surface(&img, &mut surf).is_err() {
        fail("present", 0);
    }

    let center = img.pixel(W / 2, H / 2);
    let corner = img.pixel(4, 4);
    println!(
        "SPIRV SHADER READY vs_words={} fs_words={} px=0x{center:08x} corner=0x{corner:08x} expect=0x{EXPECT:08x}",
        vs_words.len(),
        fs_words.len()
    );
    if center != EXPECT || corner != EXPECT {
        println!("SPIRV FAIL: shader output mismatch");
        exit(1);
    }
    println!("SPIRV EXIT 0");
    exit(0);
}
