// vktri —— 纯 Vulkan 路线的第一道验收（V1：设备 + 图像 + 清屏 + 读回）。
//
// 断言链：
//   Instance::create → enumerate_physical_devices → create_device
//   → create_image(B8G8R8A8) → cmd_clear_color_image → present 到目标缓冲
//   → 读回像素值与期望一致 → 打印 `VULKAN READY`。
// 这一步不碰 GL、不碰 virgl：渲染全在 Vulkan 语义里完成，
// 呈现只是把图像拷进目标缓冲（V2 会换成 wire surface）。

use libvk::{Instance, API_VERSION_1_0, FORMAT_B8G8R8A8_UNORM};

const W: u32 = 256;
const H: u32 = 160;
const CLEAR: [f32; 4] = [0.20, 0.40, 0.80, 1.0];
// r=51(0x33) g=102(0x66) b=204(0xcc)，BGRA 打包成 0xAARRGGBB。
const EXPECT: u32 = 0xFF33_66CC;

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

    let devices = inst.enumerate_physical_devices();
    if devices.is_empty() {
        println!("VULKAN FAIL: no physical device");
        exit(1);
    }
    let pd = devices[0];
    let dev = match pd.create_device() {
        Ok(d) => d,
        Err(e) => {
            println!("VULKAN FAIL: device {e:?}");
            exit(1);
        }
    };

    let mut img = match dev.create_image(W, H, FORMAT_B8G8R8A8_UNORM) {
        Ok(i) => i,
        Err(e) => {
            println!("VULKAN FAIL: image {e:?}");
            exit(1);
        }
    };

    dev.cmd_clear_color_image(&mut img, CLEAR);

    let mut dst = vec![0u32; (W * H) as usize];
    if let Err(e) = dev.present(&img, &mut dst, W as usize) {
        println!("VULKAN FAIL: present {e:?}");
        exit(1);
    }

    let px = img.pixel(W / 2, H / 2);
    if px != EXPECT || dst[0] != EXPECT || dst[dst.len() - 1] != EXPECT {
        println!(
            "VULKAN FAIL: clear px=0x{px:08x} expect=0x{EXPECT:08x} dst0=0x{:08x}",
            dst[0]
        );
        exit(1);
    }

    println!(
        "VULKAN READY api={}.{}.{} device={} px=0x{px:08x} size={W}x{H}",
        inst.api_version() >> 22,
        (inst.api_version() >> 12) & 0x3ff,
        inst.api_version() & 0xfff,
        dev.name()
    );
    println!("VULKAN EXIT 0");
    exit(0);
}
