// vkwindow —— V2 验收：Vulkan 图像 present 到 wire surface（Workbench 里出窗口）。
//
// 链路：Instance → Device → WireSurface（svc:ui，shm + BUFFER/SURFACE + ATTACH）
//       → Swapchain(Image) → clear → present_to_surface（COMMIT + EV_FRAME_DONE）
//
// 断言串口：`VULKAN SURFACE READY w=384 h=240 frames=3 px=...`
// 与 wirepaint 一样，屏幕断言由图例用例抓屏确认。

use libvk::{Instance, WireSurface, API_VERSION_1_0, FORMAT_B8G8R8A8_UNORM};

const W: u32 = 384;
const H: u32 = 240;
const X: u32 = 320;
const Y: u32 = 200;
const FRAMES: u32 = 3;

fn exit(code: i32) -> ! {
    unsafe { libc::exit(code) }
}

fn main() {
    let inst = match Instance::create(API_VERSION_1_0) {
        Ok(i) => i,
        Err(e) => {
            println!("VULKAN FAIL: instance {e:?}");
            exit(1);
        }
    };
    let pd = inst.enumerate_physical_devices()[0];
    let dev = match pd.create_device() {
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
    println!(
        "ok: wire surface {}x{} at ({X},{Y}) buf={} surf={}",
        W,
        H,
        surf.buffer_id(),
        surf.surface_id()
    );

    let sc = match dev.create_forma_surface_swapchain(&surf, FORMAT_B8G8R8A8_UNORM) {
        Ok(s) => s,
        Err(e) => {
            println!("VULKAN FAIL: swapchain {e:?}");
            exit(1);
        }
    };
    let mut img = sc.image;

    // 三帧不同颜色，证明 present 是逐帧生效而不是只画了一次。
    let colors = [
        [0.10, 0.70, 0.30, 1.0],
        [0.90, 0.60, 0.10, 1.0],
        [0.20, 0.40, 0.80, 1.0],
    ];
    for i in 0..FRAMES {
        dev.cmd_clear_color_image(&mut img, colors[i as usize]);
        if let Err(e) = dev.present_to_surface(&img, &mut surf) {
            println!("VULKAN FAIL: present frame {i} {e:?}");
            exit(1);
        }
    }

    println!(
        "VULKAN SURFACE READY w={W} h={H} frames={FRAMES} px=0x{:08x}",
        img.pixel(W / 2, H / 2)
    );
    println!("VULKAN EXIT 0");
    exit(0);
}
