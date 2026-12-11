//! 启动菜单：使用 widget 系统构建 macOS 风格菜单 + 键盘操作。
//!
//! 声明式 widget 树替代手写边界计算 + 逐帧 draw/match。
extern crate alloc;
use alloc::vec;

use core::cell::Cell;

use uefi::boot::{OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::console::pointer::Pointer;
use uefi::proto::console::text::Key;
use uefi::proto::console::text::ScanCode;
use uefi::proto::ProtocolPointer;
use uefi::runtime::{reset, ResetType};
use uefi::Char16;
use uefi::Status;

/// Applications must share input protocols with firmware console drivers.
/// Exclusive opens can fail with ACCESS_DENIED on OVMF and used to leave the
/// menu silently without any pointer device.
fn open_input_protocol<P: ProtocolPointer + ?Sized>() -> Option<ScopedProtocol<P>> {
    uefi::boot::find_handles::<P>()
        .ok()?
        .into_iter()
        .find_map(|handle| {
            unsafe {
                uefi::boot::open_protocol::<P>(
                    OpenProtocolParams {
                        handle,
                        agent: uefi::boot::image_handle(),
                        controller: None,
                    },
                    OpenProtocolAttributes::GetProtocol,
                )
            }
            .ok()
        })
}

pub fn connect_input_controllers_pub() {
    connect_input_controllers();
}

fn connect_input_controllers() {
    if let Ok(handles) = uefi::boot::locate_handle_buffer(uefi::boot::SearchType::AllHandles) {
        for handle in handles.iter().copied() {
            let _ = uefi::boot::connect_controller(handle, None, None, true);
        }
    }
}

use crate::bootinfo::BootTarget;
use crate::display::Display;
use crate::font_cn::CN_FONT;
use crate::generated_icons::{CURSOR_ICON, GUI_ICON, POWER_ICON, RESTART_ICON, TTY_ICON, VGA_ICON};
use crate::lang;
use crate::lang::{Lang, LangConfig};
use crate::ui::{Action, Card, Event, HStack, ListItem, Padding, Rect, Theme, Widget};
use embedded_graphics::mono_font::ascii::FONT_10X20;

/// Poll boot function keys without touching the graphics output.
/// F12 = menu, F8 = bootloader recovery console.
pub fn check_boot_keys(timeout_ms: u32) -> (bool, bool) {
    crate::recovery::serial_init();
    // Ensure the firmware console drivers are connected and start from a
    // clean key queue. Without this some OVMF/virtio-gpu boots never see F12
    // even though the key reaches the virtual keyboard.
    connect_input_controllers();
    uefi::system::with_stdin(|stdin| {
        let _ = stdin.reset(false);
    });
    for _frame in 0..(timeout_ms / 10) {
        let detected = Cell::new(0u8);
        // 串口 'R'：无键盘/无 HID 的机器也能进入 loader recovery。
        while let Some(b) = crate::recovery::serial_try_read() {
            if b == b'R' || b == b'r' {
                return (false, true);
            }
        }
        uefi::system::with_stdin(|stdin| loop {
            if let Ok(Some(key)) = stdin.read_key() {
                if key == Key::Special(ScanCode::FUNCTION_12) {
                    detected.set(1);
                } else if key == Key::Special(ScanCode::FUNCTION_8) {
                    detected.set(2);
                }
            } else {
                break;
            }
        });
        if detected.get() != 0 {
            return (detected.get() == 1, detected.get() == 2);
        }
        uefi::boot::stall(10_000);
    }
    (false, false)
}

/// Render the startup manager and keep focus inside the selectable mode list.
#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Systems,
    Power,
}

pub fn show_menu(
    display: &mut Display,
    lang: &Lang,
    mouse_divisor: i32,
    config: &mut LangConfig,
) -> BootTarget {
    connect_input_controllers();
    let theme = Theme::for_display(display.fb_width);
    let mut items = vec![
        Widget::ListItem(ListItem::new(
            lang::get("target_gui", *lang),
            "",
            &GUI_ICON,
            BootTarget::Gui,
        )),
        Widget::ListItem(ListItem::new(
            lang::get("target_tty", *lang),
            "",
            &TTY_ICON,
            BootTarget::Tty,
        )),
        Widget::ListItem(ListItem::new(
            lang::get("target_vga", *lang),
            "",
            &VGA_ICON,
            BootTarget::Vga,
        )),
    ];
    if let Widget::ListItem(item) = &mut items[0] {
        item.selected = true;
        item.focus_alpha = 255;
    }

    let screen = Rect::new(0, 0, display.fb_width, display.fb_height);
    let choices_row = Widget::HStack(HStack::new(items).with_spacing(16));
    let mut choices = Card::new(vec![choices_row])
        .with_bg(theme.card_bg)
        .with_padding(Padding::hv(24 * theme.scale, 20 * theme.scale));
    let panel_size = choices.measure(&theme, screen.size);
    let panel_x = ((screen.size.w.saturating_sub(panel_size.w)) / 2) as i32;
    let panel_y = (screen.size.h.saturating_sub(panel_size.h) / 2 + 28) as i32;
    choices.layout(
        &theme,
        Rect::new(panel_x, panel_y, panel_size.w, panel_size.h),
    );

    let mut focus = Focus::Systems;
    let mut power_selected = 0usize; // 0 restart, 1 shutdown
    let mut mouse_x = screen.size.w as i32 / 2;
    let mut mouse_y = screen.size.h as i32 / 2;
    let mut mouse_remainder_x = 0i32;
    let mut mouse_remainder_y = 0i32;
    let mut cursor_visible = true;
    let mut pointer = open_input_protocol::<Pointer>();
    if let Some(pointer) = pointer.as_mut() {
        let _ = pointer.reset(false);
    }
    display.draw_gradient_bg();
    draw_startup_manager(
        display,
        &theme,
        &choices,
        panel_y,
        screen,
        lang,
        focus,
        power_selected,
    );
    // Render an initial cursor so a stationary mouse is still visible.
    let mut cursor_background = display.capture_region(mouse_x, mouse_y, CURSOR_SIZE, CURSOR_SIZE);
    draw_cursor(display, mouse_x, mouse_y);
    display.flush();

    loop {
        if let Some(ev) = poll_key() {
            match ev {
                Event::KeyEnter => match focus {
                    Focus::Systems => {
                        if let Some(Action::Select(t)) = choices.handle_event(&ev) {
                            return t;
                        }
                    }
                    Focus::Power => {
                        if power_selected == 0 {
                            reset(ResetType::COLD, Status::SUCCESS, None)
                        } else if power_selected == 1 {
                            reset(ResetType::SHUTDOWN, Status::SUCCESS, None)
                        } else {
                            maintenance_terminal(display, config);
                        }
                    }
                },
                Event::Char(c) if c == Char16::try_from(0x0009u16).unwrap() => {
                    focus = if focus == Focus::Systems {
                        Focus::Power
                    } else {
                        Focus::Systems
                    };
                    choices.set_focus_alpha(if focus == Focus::Systems { 255 } else { 0 });
                    draw_startup_manager(
                        display,
                        &theme,
                        &choices,
                        panel_y,
                        screen,
                        lang,
                        focus,
                        power_selected,
                    );
                    if cursor_visible {
                        draw_cursor(display, mouse_x, mouse_y);
                    }
                    display.flush();
                }
                Event::KeyUp | Event::KeyDown | Event::KeyLeft | Event::KeyRight => {
                    if focus == Focus::Power {
                        power_selected = if matches!(ev, Event::KeyLeft | Event::KeyUp) {
                            0
                        } else {
                            1
                        };
                        redraw_scene(
                            display,
                            &theme,
                            &choices,
                            panel_y,
                            screen,
                            lang,
                            focus,
                            power_selected,
                            mouse_x,
                            mouse_y,
                            cursor_visible,
                        );
                        continue;
                    }
                    choices.set_focus_alpha(0);
                    choices.handle_event(&ev);
                    choices.set_focus_alpha(255);
                    redraw_scene(
                        display,
                        &theme,
                        &choices,
                        panel_y,
                        screen,
                        lang,
                        focus,
                        power_selected,
                        mouse_x,
                        mouse_y,
                        cursor_visible,
                    );
                }
                Event::Char(c)
                    if c == Char16::try_from(b'w' as u16).unwrap()
                        || c == Char16::try_from(b'W' as u16).unwrap() =>
                {
                    reset(ResetType::WARM, Status::SUCCESS, None)
                }
                Event::Char(c)
                    if c == Char16::try_from(b'd' as u16).unwrap()
                        || c == Char16::try_from(b'D' as u16).unwrap() =>
                {
                    diagnostic_screen(display)
                }
                Event::Char(c)
                    if c == Char16::try_from(b'c' as u16).unwrap()
                        || c == Char16::try_from(b'C' as u16).unwrap() =>
                {
                    config_editor(display, config)
                }
                Event::Key(ScanCode::FUNCTION_4) => {
                    display.draw_text_cn(
                        60,
                        60,
                        lang::get("shutdown", *lang),
                        &[0xFF, 0xFF, 0xFF, 0xFF],
                        &CN_FONT,
                    );
                    display.flush();
                    reset(ResetType::SHUTDOWN, Status::SUCCESS, None);
                }
                _ => {}
            }
        }
        if let Some(pointer) = pointer.as_mut() {
            if let Ok(Some(state)) = pointer.read_state() {
                let old_x = mouse_x;
                let old_y = mouse_y;
                // Firmware pointer counts are much larger than pixels on
                // high-resolution touchpads. Accumulate fractions so slow
                // movement stays smooth instead of being discarded.
                mouse_remainder_x = (mouse_remainder_x + state.relative_movement[0].clamp(-64, 64))
                    .clamp(-256, 256);
                mouse_remainder_y = (mouse_remainder_y + state.relative_movement[1].clamp(-64, 64))
                    .clamp(-256, 256);
                let dx = mouse_remainder_x / mouse_divisor;
                let dy = mouse_remainder_y / mouse_divisor;
                mouse_remainder_x %= mouse_divisor;
                mouse_remainder_y %= mouse_divisor;
                mouse_x = (mouse_x + dx).clamp(0, screen.size.w as i32 - CURSOR_SIZE as i32);
                mouse_y = (mouse_y + dy).clamp(0, screen.size.h as i32 - CURSOR_SIZE as i32);
                if mouse_x != old_x || mouse_y != old_y {
                    cursor_visible = true;
                    move_cursor(
                        display,
                        old_x,
                        old_y,
                        mouse_x,
                        mouse_y,
                        &mut cursor_background,
                    );
                }
                if state.button[0] {
                    if let Some(selected) =
                        power_hit_test(panel_y, &choices, screen, mouse_x, mouse_y)
                    {
                        power_selected = selected;
                        focus = Focus::Power;
                        draw_power_controls(
                            display,
                            &theme,
                            panel_y,
                            &choices,
                            screen,
                            lang,
                            focus,
                            power_selected,
                        );
                        if cursor_visible {
                            draw_cursor(display, mouse_x, mouse_y);
                            display.flush();
                        }
                    } else if let Some(target) = choices.hit_test(mouse_x, mouse_y) {
                        return target;
                    }
                }
            }
        }
        uefi::boot::stall(2_000);
    }
}

fn config_editor(display: &mut Display, config: &mut LangConfig) {
    let resolutions = [(1280usize, 720usize), (1920, 1080), (2560, 1440)];
    let mut index = resolutions
        .iter()
        .position(|r| *r == config.resolution)
        .unwrap_or(0);
    loop {
        display.fill_rect(
            0,
            0,
            display.fb_width as usize,
            display.fb_height as usize,
            &[0, 0, 0, 0xFF],
        );
        display.draw_text(24, 40, b"CONFIGURATION EDITOR", &[0xFF, 0xFF, 0xFF, 0xFF]);
        let line = alloc::format!(
            "Resolution: {}x{}",
            resolutions[index].0,
            resolutions[index].1
        );
        display.draw_text(24, 80, line.as_bytes(), &[0xFF, 0xFF, 0xFF, 0xFF]);
        display.draw_text(
            24,
            120,
            b"Left/Right: resolution  S: save  Esc: cancel",
            &[0xFF, 0xFF, 0xFF, 0xFF],
        );
        display.flush();
        if let Some(ev) = poll_key() {
            match ev {
                Event::KeyLeft => {
                    index = (index + resolutions.len() - 1) % resolutions.len();
                }
                Event::KeyRight => {
                    index = (index + 1) % resolutions.len();
                }
                Event::Char(c)
                    if c == Char16::try_from(b's' as u16).unwrap()
                        || c == Char16::try_from(b'S' as u16).unwrap() =>
                {
                    config.resolution = resolutions[index];
                    let _ = crate::lang::write_config(config);
                    break;
                }
                Event::Key(ScanCode::ESCAPE) => break,
                _ => {}
            }
        }
        uefi::boot::stall(20_000);
    }
}

fn diagnostic_screen(display: &mut Display) {
    display.draw_gradient_bg();
    display.draw_text(
        32,
        48,
        b"FORMAOS HARDWARE DIAGNOSTICS",
        &[0x20, 0x20, 0x24, 0xFF],
    );
    let mut line = [0u8; 96];
    let text = alloc::format!(
        "GOP: {}x{} stride={} bytes={}",
        display.fb_width,
        display.fb_height,
        display.fb_stride,
        display.fb_size
    );
    let len = text.len().min(line.len());
    line[..len].copy_from_slice(&text.as_bytes()[..len]);
    display.draw_text(32, 84, &line[..len], &[0x40, 0x42, 0x4A, 0xFF]);
    display.draw_text(32, 120, b"Esc: back", &[0x40, 0x42, 0x4A, 0xFF]);
    display.flush();
    loop {
        if let Some(ev) = poll_key() {
            match ev {
                Event::Key(ScanCode::ESCAPE) => break,
                _ => {}
            }
        }
        uefi::boot::stall(20_000);
    }
}

fn maintenance_terminal(display: &mut Display, config: &mut LangConfig) {
    display.fill_rect(
        0,
        0,
        display.fb_width as usize,
        display.fb_height as usize,
        &[0, 0, 0, 0xFF],
    );
    display.draw_text_cn(24, 40, "维护终端", &[0xFF, 0xFF, 0xFF, 0xFF], &CN_FONT);
    display.draw_text(
        24,
        72,
        b"help info diag edit reboot shutdown exit",
        &[0xFF, 0xFF, 0xFF, 0xFF],
    );
    display.flush();
    let mut line = [0u8; 64];
    let mut len = 0usize;
    let mut row = 112usize;
    loop {
        if let Some(ev) = poll_key() {
            match ev {
                Event::Char(c) if c == Char16::try_from(0x0008u16).unwrap() => {
                    len = len.saturating_sub(1);
                }
                Event::KeyEnter => {
                    let cmd = core::str::from_utf8(&line[..len]).unwrap_or("");
                    if cmd == "edit" {
                        config_editor(display, config);
                        row = 112;
                        len = 0;
                        continue;
                    }
                    let out = match cmd {
                        "help" => "help info diag edit reboot shutdown exit",
                        "info" | "diag" => "GOP ready; framebuffer and memory map available",
                        "reboot" => {
                            reset(ResetType::WARM, Status::SUCCESS, None);
                            ""
                        }
                        "shutdown" => {
                            reset(ResetType::SHUTDOWN, Status::SUCCESS, None);
                            ""
                        }
                        "exit" => break,
                        _ => "unknown command",
                    };
                    display.draw_text(24, row, out.as_bytes(), &[0xFF, 0xFF, 0xFF, 0xFF]);
                    row += 24;
                    len = 0;
                    display.draw_text(24, row, b"> ", &[0xFF, 0xFF, 0xFF, 0xFF]);
                    display.flush();
                }
                Event::Key(ScanCode::ESCAPE) => break,
                Event::Char(c) if c <= Char16::try_from(0x007Fu16).unwrap() && len < line.len() => {
                    line[len] = u16::from(c) as u8;
                    len += 1;
                    display.draw_text(40, row, &line[..len], &[0xFF, 0xFF, 0xFF, 0xFF]);
                    display.flush();
                }
                _ => {}
            }
        }
        uefi::boot::stall(8_000);
    }
}

fn poll_key() -> Option<crate::ui::Event> {
    use uefi::Char16;
    let key = Cell::new(None::<Key>);
    uefi::system::with_stdin(|stdin| {
        if let Ok(Some(k)) = stdin.read_key() {
            key.set(Some(k));
        }
    });
    match key.get() {
        Some(Key::Special(ScanCode::UP)) => Some(crate::ui::Event::KeyUp),
        Some(Key::Special(ScanCode::DOWN)) => Some(crate::ui::Event::KeyDown),
        Some(Key::Special(ScanCode::LEFT)) => Some(crate::ui::Event::KeyLeft),
        Some(Key::Special(ScanCode::RIGHT)) => Some(crate::ui::Event::KeyRight),
        Some(Key::Printable(c)) if c == Char16::try_from(0x000Du16).unwrap() => {
            Some(crate::ui::Event::KeyEnter)
        }
        Some(Key::Special(sc)) => Some(crate::ui::Event::Key(sc)),
        Some(Key::Printable(c)) => Some(crate::ui::Event::Char(c)),
        None => None,
    }
}

fn draw_startup_manager(
    display: &mut Display,
    theme: &Theme,
    choices: &Card,
    panel_y: i32,
    screen: Rect,
    lang: &Lang,
    focus: Focus,
    power_selected: usize,
) {
    let char_w = FONT_10X20.character_size.width;
    let logo_width = b"FormaOS".len() as u32 * char_w;
    display.draw_text(
        (screen.size.w.saturating_sub(logo_width) / 2) as usize,
        panel_y.saturating_sub(54 * theme.scale as i32) as usize,
        b"FormaOS",
        &[0xFF, 0xFF, 0xFF, 0xFF],
    );
    // Subtitle: use draw_text for ASCII
    let subtitle = b"STARTUP MANAGER";
    let subtitle_width = subtitle.len() as u32 * char_w;
    display.draw_text(
        (screen.size.w.saturating_sub(subtitle_width) / 2) as usize,
        panel_y.saturating_sub((24 * theme.scale) as i32) as usize,
        subtitle,
        &theme.dim_text.0,
    );
    choices.draw(theme, display);
    draw_power_controls(
        display,
        theme,
        panel_y,
        choices,
        screen,
        lang,
        focus,
        power_selected,
    );
}

fn draw_power_controls(
    display: &mut Display,
    theme: &Theme,
    panel_y: i32,
    choices: &Card,
    screen: Rect,
    lang: &Lang,
    focus: Focus,
    power_selected: usize,
) {
    let controls_y = (panel_y + choices.bounds.size.h as i32 + 48).max(0) as usize;
    let center = screen.size.w as usize / 2;
    let start = center.saturating_sub(120);
    // These are bare toolbar controls, not buttons: restore the page surface
    // before repainting instead of leaving a white rectangular background.
    display.draw_gradient_region(
        center.saturating_sub(104),
        controls_y.saturating_sub(8),
        208,
        88,
    );
    let restart_color = if focus == Focus::Power && power_selected == 0 {
        theme.highlight.0
    } else {
        theme.text_color.0
    };
    let shutdown_color = if focus == Focus::Power && power_selected == 1 {
        theme.highlight.0
    } else {
        theme.text_color.0
    };
    display.draw_icon_svg(start, controls_y, &RESTART_ICON, &restart_color);
    display.draw_icon_svg(start + 72, controls_y, &POWER_ICON, &shutdown_color);
    display.draw_text_cn(
        start,
        controls_y + 56,
        lang::get("restart_btn", *lang),
        &theme.dim_text.0,
        &CN_FONT,
    );
    display.draw_text_cn(
        start + 72,
        controls_y + 56,
        lang::get("shutdown_btn", *lang),
        &theme.dim_text.0,
        &CN_FONT,
    );
}

fn redraw_scene(
    display: &mut Display,
    theme: &Theme,
    choices: &Card,
    panel_y: i32,
    screen: Rect,
    lang: &Lang,
    focus: Focus,
    power_selected: usize,
    mouse_x: i32,
    mouse_y: i32,
    cursor_visible: bool,
) {
    draw_startup_manager(
        display,
        theme,
        choices,
        panel_y,
        screen,
        lang,
        focus,
        power_selected,
    );
    if cursor_visible {
        draw_cursor(display, mouse_x, mouse_y);
    }
    display.flush();
}

fn power_hit_test(panel_y: i32, choices: &Card, screen: Rect, x: i32, y: i32) -> Option<usize> {
    let controls_y = panel_y + choices.bounds.size.h as i32 + 48;
    let center = screen.size.w as i32 / 2;
    if y < controls_y - 8 || y >= controls_y + 80 {
        return None;
    }
    if x >= center - 120 && x < center - 48 {
        Some(0)
    } else if x >= center - 48 && x < center + 24 {
        Some(1)
    } else {
        None
    }
}

const CURSOR_SIZE: usize = 24;

fn move_cursor(
    display: &mut Display,
    old_x: i32,
    old_y: i32,
    new_x: i32,
    new_y: i32,
    background: &mut alloc::vec::Vec<u8>,
) {
    display.restore_region(old_x, old_y, CURSOR_SIZE, CURSOR_SIZE, background);
    *background = display.capture_region(new_x, new_y, CURSOR_SIZE, CURSOR_SIZE);
    draw_cursor(display, new_x, new_y);

    let left = old_x.min(new_x);
    let top = old_y.min(new_y);
    let right = (old_x + CURSOR_SIZE as i32).max(new_x + CURSOR_SIZE as i32);
    let bottom = (old_y + CURSOR_SIZE as i32).max(new_y + CURSOR_SIZE as i32);
    display.flush_region(left, top, (right - left) as usize, (bottom - top) as usize);
}

fn draw_cursor(display: &mut Display, x: i32, y: i32) {
    let x = x.max(0) as usize;
    let y = y.max(0) as usize;
    display.draw_icon_svg(x, y, &CURSOR_ICON, &[0x18, 0x18, 0x1C, 0xFF]);
}
