# Vulkan 3D（纯 Vulkan 路线）

FormaOS 的图形栈只有一套 3D API：**Vulkan**。不用 OpenGL、不用 virgl/vrend，
virtio-gpu 只作为 2D 扫描输出传输；像素由 guest 侧 Vulkan ICD 产出。

## 分层

```
应用 / Workbench
      │  Vulkan 1.x API
      ▼
libvulkan（loader，userspace）
      │  ICD 接口（vk_icdGetInstanceProcAddr）
      ▼
forma_vk_sw（软件 ICD）        未来：forma_vk_hw（真显卡 ICD）
      │  线性图像 / 显存映射
      ▼
wire surface（compd BUFFER_CREATE_SHM + SURFACE_COMMIT）
      │
      ▼
virtio-gpu 2D resource（driver 只做 TRANSFER_TO_HOST_2D + FLUSH）
```

## 设备侧约束（已核实）

- QEMU 是否走 virgl 后端由**设备属性**决定（`virtio-gpu-gl-pci` 的 `conf.virgl`），
  不看 guest 有没有协商 `VIRTIO_GPU_F_VIRGL`。实测：把驱动的 VIRGL/BLOB/CONTEXT_INIT
  全部不协商后，`virtio-gpu-gl-pci` 仍然打印 `virgl_cmd_set_scanout: illegal resource
  specified 1`，也就是命令照样进了 `virgl_cmd_*`。所以「不协商就能退回简单 2D 路径」
  不成立；只有换成 `virtio-gpu-pci`（软件设备）才走 `virtio_gpu_simple_process_cmd`。
- 驱动继续协商 `VIRGL | BLOB | CONTEXT_INIT`：这是 venus（virtio-gpu 的 Vulkan
  capset）的前置条件，不协商就永远拿不到 Vulkan 设备。
- 本机（Windows QEMU + 自带 `libvirglrenderer-1.dll`）venus 不可用。2026-12-06
  复核结论：QEMU 上游确实会为 `venus=on` 传
  `VIRGL_RENDERER_VENUS | VIRGL_RENDERER_RENDER_SERVER`（见 QEMU
  `virtio-gpu-virgl.c: virtio_gpu_virgl_init`），但本机两份安装目录中的
  `libvirglrenderer-1.dll` 完全同源（881380B，SHA256 `DF0D6A26…`），
  二进制里只有报错串 `Render server support was not enabled in virglrenderer`
  与 `failed to initialize venus renderer`，**没有 venus 实现代码**——是
  该 DLL 的编译裁剪，不是 QEMU 没开 flag。Mesa 官方文档亦写明
  “The Venus renderer requires Linux platform”（`docs/drivers/venus.html`），
  即 Windows 宿主上 venus 本就不在支持范围。`venus=on` 时 QEMU 在此初始化失败、
  连 BIOS 都不出（串口 0 字节）。换 Linux 宿主 + 带 venus 的 virglrenderer
  构建才能开这条线；默认测试仍用 virgl。
- virgl 的 GL 路径本身可用（2026-12-06 取证）：`virtio-gpu-gl-pci`（不带
  venus）在 `egl-headless,gl=on` 下 virgl 初始化成功；此前
  `ctrl 0x103, error 0x1203`（`SET_SCANOUT` 的 `ERR_INVALID_RESOURCE_ID`）
  是**驱动设计错误**（让显示面走 blob/3D 资源，宿主导不出可扫描缓冲），
  已改为显示面恒 2D + guest backing，见 §“驱动侧修法”。

### 驱动侧修法（2026-12-06，`drivers/kernel/virtio_gpu`）

1. **显示面与 3D 解耦**：`create_scanout_resource()` 只用 `RESOURCE_CREATE_2D`
   + guest backing；`scanout_rect()` 恒走 `SET_SCANOUT`（不再按 `use_blob` 走
   `SET_SCANOUT_BLOB`）；`transfer_and_flush_rect_rid()` 只做
   `TRANSFER_TO_HOST_2D` + `RESOURCE_FLUSH`。显示路径不再要求宿主把 3D
   资源导出成 dmabuf/EGLImage（Windows 的 ANGLE/WGL 都做不到，必 `0x1203`）。
2. **3D 只作离屏目标**：virgl/venus 上下文保留给 3D 渲染，像素回读走
   `TRANSFER_FROM_HOST_3D`（后续接），再按 2D 上屏。
3. **协商 VENUS**：`want_3d` 增加 `VIRTIO_GPU_F_VENUS (1<<5)`；host 不提供
   该位时自动不协商，virgl 路径行为不变。

## ICD 契约

- 清单：`/System/vulkan/icd.d/*.json`，字段 `api_version`、`library_path`、
  `library_arch`、`devices`。
- loader 通过 `dlopen`（FormaOS 的 dynlinker）加载 ICD，取
  `vk_icdGetInstanceProcAddr` / `vk_icdNegotiateLoaderICDInterfaceVersion`。
- ICD 只导出 `vk_icdGetInstanceProcAddr`；其余入口由 loader 按
  `vkGetInstanceProcAddr` 分发，避免每个 ICD 重复实现 trampoline。
- WSI：不实现 `VK_KHR_swapchain` 的抽象层，改为 FormaOS 扩展
  `VK_FORMA_surface`：`vkCreateFormaSurfaceKHR(wire surface handle)`、
  `vkQueuePresentFormaKHR(queue, image_index, damage rect)`。present 直接写进
  该 surface 的 shm 缓冲并发 `SURFACE_COMMIT`，compd 负责合成与 `fb_blit`。
  这样 WSI 与 Workbench 的窗口模型（wire surface + damage）是同一套，
  不需要第二套窗口系统。

## 已落地（V1–V5，实机验证）

代码：`userspace/libs/libvk`（`Instance`/`PhysicalDevice`/`Device`/`Image`/`Mat4`/`Pipeline`/
`ShaderPipeline`/`ShaderModule`/`Interp`/`DepthBuffer`/`VertexBuffer`/`TexPipeline`/`TexBuffer`/
`WireSurface`），验收程序在 `userspace/tests/vktri|vkwindow|vktri3d|shaderprobe`。

| 阶段 | 内容 | 判据 | 状态 |
| --- | --- | --- | --- |
| V1 | Instance/PhysicalDevice/Device/Image/Clear/Present 读回 | `run vktri` → `VULKAN READY api=1.0.0 device=forma-sw` | PASS |
| V2 | WSI：`WireSurface::create` + `Device::present_to_surface`（shm → `SURFACE_COMMIT` → `EV_FRAME_DONE`） | `run vkwindow` → `VULKAN SURFACE READY frames=3` | PASS |
| V3 | `Mat4`（透视/旋转/平移）+ `Pipeline` + `VertexBuffer` + `cmd_draw`（重心坐标光栅、背面剔除、z-buffer） | `run vktri3d` → `VULKAN 3D READY frames=4 depth_ok=1` | PASS |
| V4a | compd 合成走 Vulkan：整屏离屏 `Image` + 每个 surface 一个带纹理四边形（`cmd_draw_textured`，最近邻采样 + 可选 alpha 混合）+ 指针精灵走 alpha 管线；裁出 damage 矩形后 `fb_blit` | 串口 `[compd] compositor backend=vulkan target=WxH`；`workbench/wirezorder/wiredamage/wiremove/wireinput/wirepaint` 像素断言全过 | PASS |
| V4b | 真 SPIR-V 前端：`ShaderModule::from_spirv` 解析模块头/入口点/装饰/类型/常量，`ShaderPipeline::new` + `cmd_draw_shaders` 用两份模块画三角形；`vktri3d` 改用 SPIR-V 管线，`shaderprobe` 用常量片元着色器校验像素 | `run vktri3d` → `VULKAN 3D READY ... spirv=1`；`run shaderprobe` → `SPIRV SHADER READY px=0xff3366cc` | PASS |
| V5 | compd 合成语义：窗口阴影贴图（矩形 + 固定圆角 → 模糊 → 染色，全阴影先于所有内容绘制，按 `(w,h)` 缓存）+ 客户端 alpha 裁形（`TexPipeline{alpha_cut}`，仅 `format=2` 的 ARGB buffer）+ 平移只重合成旧∪新矩形 | `run wineshape` → `WINESHAPE PASS`，串口有 `shadow texture`；`wirezorder/wiredamage/wiremove/wirepaint/workbench` 像素断言不回归 | PASS |

V4a 之后 compd 不再手写逐像素合成：`present()` 只用一次 `fb_blit` 把离屏 image 的
damage 矩形搬到扫描输出，2D 传输仍然只有这一条。旧的逐像素循环保留为
`present_sw`，只在完全没有 Vulkan 设备的宿主上作为退路（合理退化，不是第二套渲染栈）。

V4b 是真正的着色器路径，不是“内置程序冒充着色器”：

- `ShaderModule::from_spirv(&[u32])`（= `vkCreateShaderModule`）校验魔数/版本/bound，
  收集 `OpEntryPoint`、`OpDecorate`（Location / BuiltIn Position）、`OpType*`、
  `OpConstant*`、模块级 `OpVariable`，并按 `OpFunction`…`OpFunctionEnd` 截出入口函数的指令流。
- `Interp` 在该指令流上执行，支持：`OpVariable`、`OpLoad`/`OpStore`、`OpAccessChain`、
  `OpCompositeConstruct`/`OpCompositeExtract`、`OpFAdd/FSub/FMul/FDiv/FNegate`、
  `OpDot`、`OpVectorTimesScalar`、`OpMatrixTimesVector`、`OpConstant*`、`OpReturn`；
  遇到未实现指令返回 `ShaderUnsupported`（不静默画错）。
- `cmd_draw_shaders` 走完整管线：VS 逐顶点 → clip → 视口 → 背面剔除 → 重心坐标光栅
  （varying 按 1/w 加权，透视正确）→ 深度测试 → FS 逐像素 → 打包。
- `spirv::asm` 是测试用的最小汇编器（`vs_mvp_color` / `fs_passthrough` / `fs_solid`），
  产出的就是标准 SPIR-V 字（魔数 0x07230203、`(wc<<16)|opcode` 编码），前端解析的是
  真二进制，不是私有格式。
- 统一变量绑定约定（软件后端）：模块里唯一的 `Uniform` 矩阵变量绑定 `cmd_draw_shaders`
  传入的 MVP；Location 0 位置 / Location 1 颜色是约定的顶点属性布局。
  硬件 ICD 只需要把这些换成真正的 `VkPipelineLayout`/descriptor，指令语义不变。

V5 是 compd 侧的合成语义，仍然只用 Vulkan 一条 2D 传输：

- 阴影：`shadow_texture(bw,bh)` 生成 `bw+2PAD` 尺寸的 alpha 贴图（圆角矩形 SDF 掩码 →
  两次可分离盒式模糊 → 乘 `SHADOW_ALPHA` 染成黑色），按 `(w,h)` 缓存在 `Vk::shadows`；
  平移只改 quad 位置，尺寸变化才重建。绘制**按 z 序与窗口内容交替**：轮到某窗口时先
  铺它的阴影再画它自己——上层阴影只落在已画好的下层内容上，底层全屏背景也不会把
  上层阴影抹掉（"全部阴影先画"就会踩这个坑）。
- 形状：`TexPipeline { blend, alpha_cut }`。`alpha_cut` 对源 alpha < 0x80 的像素直接丢弃。
  只有客户端显式声明 `format=2`（ARGB8888）才走这条管线；`format=1`（XRGB）历史客户端
  保持逐像素覆盖，避免把「alpha 位为 0」的合法颜色当成透明裁掉。
- 脏区：`MOVE_REQUEST` 不再按 64 行扫全屏，只重合成「旧窗口矩形 ∪ 新窗口矩形」外扩
  阴影边距；commit 仍只合成 `DAMAGE` 并集。
- 未做（需内核时基）：vblank 节流、`present(target_time,fence)`、`BUFFER_RELEASE`
  生命周期、direct scanout。见 `gui-design.md` §16.11。

## B4（窗口策略层，仍走同一条 Vulkan 2D 传输）

B4 没有引入第二条渲染栈，只是把「画什么、按什么顺序」落实：

- **统一 z 序 draw list**：`present_vk` 把所有绘制项排成一张表——每个 surface 一项、
  每个 SSD 标题栏一项（三项：底色条 / 底部 1px 分隔线 / 右上 10×10 关闭按钮），
  排序键是 `(z, phase)`，同 z 下窗口内容先画、标题栏后画（标题栏永远压在内容之上，
  客户端只交内容区，所以不会双画）。阴影仍按 z 与内容交替铺。
- **1×1 纯色纹理 `solid_for(color)`**：标题栏三块色块复用带纹理四边形管线，
  按颜色缓存在 `Vk::solids` 里，不额外开一个「矩形填充」路径。
- **指针是矢量资源**：`CURSOR_PATH`（热点在 (0,0) 的 7 点箭头多边形）在 `ensure_vk`
  时用 4×4 超采样光栅化成 18×18 纹理——内部纯黑、边界 1.4px 白、剪影右下偏移 2px
  作黑色落影；边缘 alpha 是覆盖率（`plain_pipe = {blend:true, alpha_cut:false}`，
  不能硬裁，否则白边变锯齿）。改指针形状改这条路径即可，不需要点阵图。
- 判据：`run winroles` → `WINROLES PASS`，且像素断言标题栏 `(56,56,66)`、
  关闭按钮 `(255,95,87)`、内容区 `(32,64,128)` 三处同时成立。



## 里程碑

- **V1 设备与队列**（PASS）：`vkEnumerateInstanceVersion`、`vkCreateInstance`、
  `vkEnumeratePhysicalDevices`、`vkCreateDevice`、`vkGetDeviceQueue`、
  `vkCreateCommandPool/Buffer`、`vkQueueSubmit` + fence 回调。判据：
  `vktri` 打印 `VULKAN READY api=1.x device=forma-sw`。
- **V2 清屏与呈现**（PASS）：`vkCreateImage`（linear, B8G8R8A8）、
  `vkCmdClearColorImage`、`vkQueuePresentFormaKHR`。判据：Workbench 里
  一个窗口整屏变指定颜色，`present=1`。
- **V3 三角形**（PASS）：`vkCreateGraphicsPipelines`、`vkCmdDraw`、软件光栅化
  （重心坐标 + z-buffer + 背面剔除）。判据：窗口里出现旋转立方体，
  中心像素非清屏色、深度附件有值小于 1。
- **V4a 合成器上 Vulkan**（PASS）：compd 的合成走 Vulkan（整屏离屏 image +
  带纹理四边形 + 裁 damage 矩形 + 一次 `fb_blit` 到 scanout），仍然只有一条
  2D 传输；`workbench` 用例断言串口出现 `compositor backend=vulkan`。
- **V4b SPIR-V 前端**（PASS）：`ShaderModule::from_spirv` + `ShaderPipeline` +
  `cmd_draw_shaders`，`vktri3d` 与新增的 `shaderprobe` 都跑真实 SPIR-V 二进制；
  未实现指令显式返回 `ShaderUnsupported`，不静默出错。


## 明确不做

- 不实现 OpenGL / GLES，不引入 virgl/vrend，不依赖宿主 GL。
- 不把 venus 当主线：venus 需要宿主带 render server 的 virglrenderer，
  在 Windows QEMU 上直接不可用（`Render server support was not enabled`）。
  真机有显卡时，硬件 ICD 直接对接显卡驱动，而不是绕 virtio。
- 不用 Vulkan 重建第二套窗口系统：surface 语义沿用 wire。
- 软件后端的 SPIR-V 解释器覆盖“直线代码”的子集（无分支/循环）：模块里出现
  `OpBranch`/`OpLoopMerge` 等控制流指令时返回 `ShaderUnsupported`，由上层决定
  换编译期常量或换硬件 ICD，而不是静默画错。
