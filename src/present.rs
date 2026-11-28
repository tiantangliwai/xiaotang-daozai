//! 全屏数据看板视窗：把桌宠掌握的数据以刘海视觉语言铺满目标屏幕（手机 spacedesk 副屏）。
//!
//! 内容：时间 / 日期农历 / 天气 / 电量 / 宠物、积分、性能(CPU/内存/磁盘IO)、帧率·GPU·延迟、
//! 磁盘分区、网速上下行、App 快捷方式卡片。
//! 视觉：透明背景 + 彩色渐变玻璃卡片 + 霓虹环 + 彩色大数字 + 矢量图标 + 波形。
//! 独立于主岛窗口的 egui viewport，不触碰主窗口精密的轮廓裁剪 / 分层 / 鼠标穿透管线。

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, NaiveDate};
use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use crate::{
    app::{App, Cmd, Env},
    display_layout::Display,
    paint::{self, Card, H, alpha, mix},
    theme::{self, W},
};

/// 展示视窗 id（固定，重复打开复用同一窗口）。
pub const VIEWPORT_ID: &str = "daozai-present";

/// 逻辑画布：宽高比贴近手机副屏（约 2.22:1），铺满且字号够大。
const BOARD_W: f32 = 1320.0;
const BOARD_H: f32 = 594.0;

// 模块主题色（对应刘海各页的 accent）。
const C_CREDIT: Color32 = Color32::from_rgb(142, 67, 255);   // 品牌紫
const C_CAL: Color32 = Color32::from_rgb(171, 156, 245);     // 日历紫罗兰
const C_CPU: Color32 = Color32::from_rgb(99, 218, 207);      // 青
const C_RAM: Color32 = Color32::from_rgb(233, 189, 117);     // 琥珀
const C_DISK: Color32 = Color32::from_rgb(255, 139, 110);    // 珊瑚
const C_NET: Color32 = Color32::from_rgb(110, 178, 250);     // 下行蓝
const C_UP: Color32 = Color32::from_rgb(118, 196, 151);      // 上行绿
const C_GPU: Color32 = Color32::from_rgb(236, 130, 190);     // GPU 粉
const C_PING: Color32 = Color32::from_rgb(160, 220, 120);    // 延迟绿

// ---- FPS：看板绘制回调每帧触发，轻量计数每秒算一次（不触碰主循环诊断计数器）----
static FPS_FRAMES: AtomicU32 = AtomicU32::new(0);
static FPS_LAST_MS: AtomicU64 = AtomicU64::new(0);
static FPS_VALUE: AtomicU32 = AtomicU32::new(0);

fn sample_fps() -> u32 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64).unwrap_or(0);
    FPS_FRAMES.fetch_add(1, Ordering::Relaxed);
    let last = FPS_LAST_MS.load(Ordering::Relaxed);
    if last == 0 {
        FPS_LAST_MS.store(now, Ordering::Relaxed);
    } else if now.saturating_sub(last) >= 1000 {
        let frames = FPS_FRAMES.swap(0, Ordering::Relaxed);
        let elapsed = now.saturating_sub(last) as f32 / 1000.0;
        if elapsed > 0.0 {
            FPS_VALUE.store(((frames as f32 / elapsed).round() as u32).min(999), Ordering::Relaxed);
        }
        FPS_LAST_MS.store(now, Ordering::Relaxed);
    }
    FPS_VALUE.load(Ordering::Relaxed)
}

// ---- 网络延迟：纯只读 TCP 连接计时，不发送任何数据、不调用任何写接口 ----
static PING_STARTED: AtomicBool = AtomicBool::new(false);
static PING_MS: AtomicI32 = AtomicI32::new(-1); // -1 = 未知/未连通

fn ensure_ping_probe() {
    if PING_STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("daozai-ping".into()).spawn(|| {
        use std::net::{TcpStream, ToSocketAddrs};
        use std::time::{Duration, Instant};
        // 国内公共 DNS 的 53 端口仅用于测 RTT；只建立连接，不发送/接收任何业务数据。
        let targets = [("223.5.5.5", 53u16), ("119.29.29.29", 53u16)];
        loop {
            let mut got: Option<i32> = None;
            for (host, port) in targets {
                let t = Instant::now();
                let addr = (host, port).to_socket_addrs().ok().and_then(|mut a| a.next());
                if let Some(addr) = addr {
                    if TcpStream::connect_timeout(&addr, Duration::from_millis(1200)).is_ok() {
                        got = Some(t.elapsed().as_millis().min(i32::MAX as u128) as i32);
                        break;
                    }
                }
            }
            PING_MS.store(got.unwrap_or(-1), Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

fn ping_ms() -> Option<u32> {
    let v = PING_MS.load(Ordering::Relaxed);
    if v >= 0 { Some(v as u32) } else { None }
}

/// 画一次全屏展示看板。
pub fn present_ui(
    app: &mut App,
    root_ctx: &egui::Context,
    env: &Env,
    target: Option<&Display>,
    scale: f32,
) -> Vec<Cmd> {
    let id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
    let bounds = target.map(|d| d.bounds);
    let mut close_requested = false;
    let mut cmds = Vec::new();

    root_ctx.show_viewport_immediate(
        id,
        egui::ViewportBuilder::default()
            .with_title("岛仔 · 全屏看板")
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_visible(true),
        |ctx, _class| {
            if ctx.input(|i| i.viewport().close_requested()) || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                close_requested = true;
            }
            if let Some(b) = bounds {
                let ppp = ctx.pixels_per_point().max(0.01);
                // Display.bounds 来自 EnumDisplayMonitors：在本进程里已被系统按 175% DPI
                // 虚拟化成逻辑值（如 spacedesk 真实 2400×1080 → 报 1371×617）。
                // egui 的 InnerSize 收的也是逻辑点、渲染时再乘 ppp，两者用同一个缩放因子，
                // 所以尺寸直接用 bounds 差值即可；若再除一次 ppp 会二次缩小，窗口只占屏幕 57%。
                let pos = Pos2::new(b.left as f32 / ppp, b.top as f32 / ppp);
                let size = Vec2::new(
                    ((b.right - b.left) as f32).max(1.0),
                    ((b.bottom - b.top) as f32).max(1.0),
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
                .show(ctx, |ui| {
                    let rect = ui.max_rect();
                    cmds = draw_board(ui, rect, app, env, close_requested, scale.max(0.5));
                });
        },
    );
    if close_requested { cmds.push(Cmd::TogglePresent); }
    cmds
}

fn draw_board(
    ui: &mut egui::Ui,
    rect: Rect,
    app: &mut App,
    env: &Env,
    close_requested: bool,
    scale: f32,
) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    let fps = sample_fps();
    ensure_ping_probe(); // 只在看板绘制时懒启动一次延迟探测线程

    // viewport 回调里 max_rect() 报的是物理像素尺寸，Painter 坐标是逻辑点（渲染时再乘 ppp）。
    let ppp = ui.pixels_per_point().max(0.01);
    let logical = Rect::from_min_size(rect.min / ppp, rect.size() / ppp);
    let fit = (logical.width() / BOARD_W).min(logical.height() / BOARD_H) * scale;
    let origin = Pos2::new(
        logical.center().x - BOARD_W * fit / 2.0,
        logical.center().y - BOARD_H * fit / 2.0,
    );
    let mut base = Card { s: fit, origin, ..Card::new(ui, origin, logical) };
    base.font_boost = 1.3; // 手机副屏逻辑高度小，增强字号抵消缩放。

    let pad = 24.0f32;
    let right = BOARD_W - pad;
    let gap = 10.0f32;

    // ---------- 标题 + 悬浮退出（退出按钮默认透明，仅 hover 显现） ----------
    base.text(pad, 20.0, "岛仔 · 全屏看板", 16.0, W::Semibold, alpha(theme::WHITE, 0.5), H::Left);
    let ex = right - 116.0;
    let exit = base.hit(ex, 4.0, 116.0, 30.0, "present-exit").on_hover_cursor(egui::CursorIcon::PointingHand);
    let exit_clicked = exit.clicked();
    let (eh, _) = base.hover_t(&exit);
    if eh > 0.003 {
        base.fill(ex, 4.0, 116.0, 30.0, 11.0, Color32::from_white_alpha((20.0 + eh * 44.0) as u8));
        base.stroke(ex, 4.0, 116.0, 30.0, 11.0, 1.2, Color32::from_white_alpha((eh * 100.0) as u8));
    }
    base.centered_text(ex + 58.0, 19.0, "退出展示", 14.0, W::Semibold,
        Color32::from_white_alpha((60.0 + eh * 195.0) as u8), H::Center);
    if exit_clicked || close_requested { cmds.push(Cmd::TogglePresent); }

    // ---------- 顶部玻璃条：时间 / 日期农历 / 天气 / 电量 / 宠物 ----------
    // 加高到 112（原 100），给放大后的日期行留出空间。
    glass_panel(&base, pad, 38.0, BOARD_W - pad * 2.0, 112.0, theme::BLUE, 0.5);

    let clock = app.settings.clock_text(&env.clock);
    let clock = if clock.is_empty() { env.clock.get(..5).unwrap_or(&env.clock).to_string() } else { clock };
    base.text(pad + 24.0, 110.0, &clock, 64.0, W::Bold, theme::WHITE, H::Left);

    let today = NaiveDate::parse_from_str(&env.today, "%Y-%m-%d")
        .unwrap_or_else(|_| Local::now().date_naive());
    let lunar = crate::lunar_calendar::for_date(today);
    let mut date_line = env.date.clone();
    if let Some(l) = &lunar {
        date_line.push_str("  ·  农历");
        date_line.push_str(&l.label);
        if let Some(term) = l.solar_term {
            date_line.push_str("  ·  ");
            date_line.push_str(term);
        }
    }
    // 日期从 16 放大到 22 号并提亮，副屏上清晰可读。
    base.text(pad + 26.0, 138.0, &date_line, 22.0, W::Semibold, alpha(theme::WHITE, 0.88), H::Left);

    // 宠物：彩色圆脸 + 状态字。
    let pet_c = match app.pet_state() {
        crate::pet::PetState::Happy | crate::pet::PetState::Satisfied => theme::GREEN,
        crate::pet::PetState::Music => C_CREDIT,
        crate::pet::PetState::Focused => Color32::from_rgb(255, 104, 92),
        crate::pet::PetState::Worried => theme::YELLOW,
        crate::pet::PetState::Dozing | crate::pet::PetState::Sleeping => C_CAL,
        _ => theme::CYAN,
    };
    let px = pad + 470.0;
    base.glow(px, 100.0, 34.0, alpha(pet_c, 0.35));
    base.circle(px, 100.0, 22.0, alpha(pet_c, 0.16));
    base.ring(px, 100.0, 22.0, 1.5, alpha(pet_c, 0.8));
    base.circle(px - 7.0, 97.0, 2.4, pet_c);
    base.circle(px + 7.0, 97.0, 2.4, pet_c);
    base.text(px + 36.0, 106.0, pet_label(app.pet_state()), 18.0, W::Semibold, pet_c, H::Left);

    // 天气（右侧）：矢量天气图标 + 彩字 + 城市。
    let wx = right - 22.0;
    if let Some(snap) = app.weather_pill() {
        // 复用刘海天气页的矢量图标（晴/多云/雨/雪/雷等，按 WMO code + 昼夜）。
        crate::weather_ui::icon(&base, wx - 82.0, 84.0, 44.0, crate::weather::kind(snap.code, snap.day));
        let temp_c = if snap.temp >= 26.0 { theme::ORANGE } else { theme::CYAN };
        base.text(wx, 106.0, &format!("{}°", snap.temp.round() as i32), 44.0, W::Bold, temp_c, H::Right);
        base.text(wx, 126.0, snap.description(), 17.0, W::Semibold, alpha(theme::WHITE, 0.75), H::Right);
        if !snap.place.is_empty() {
            base.text(wx, 144.0, &snap.place, 14.0, W::Regular, alpha(theme::WHITE, 0.45), H::Right);
        }

        // 宠物状态与天气之间的空白：补一排天气详情胶囊（体感/湿度/风速/今日高低温）。
        let mut chip_x = px + 100.0;
        let chip_y = 78.0;
        let mut chips: Vec<(String, Color32)> = Vec::new();
        if let Some(f) = snap.feels {
            chips.push((format!("体感 {}°", f.round() as i32), theme::ORANGE));
        }
        if let Some(h) = snap.humidity {
            chips.push((format!("湿度 {h}%"), theme::CYAN));
        }
        if let Some(w) = snap.wind {
            chips.push((format!("风速 {:.0} km/h", w), C_NET));
        }
        if let (Some(hi), Some(lo)) = (snap.high, snap.low) {
            chips.push((format!("今日 {:.0}°~{:.0}°", hi, lo), C_CAL));
        }
        for (label, tint) in &chips {
            let w = base.text_w(label, 16.0, W::Semibold) + 30.0;
            info_chip(&base, chip_x, chip_y, w, 34.0, label, *tint);
            chip_x += w + 10.0;
        }
    }
    if let Some(battery) = env.battery {
        paint::battery(&base, right - 104.0, 62.0, Some(battery), env.charging, 1.1);
    }

    // ========== 数据卡片 3×2（铺满整个宽度；快捷方式作为最后一张卡）==========
    let col = (right - pad - gap * 2.0) / 3.0;
    let y1 = 160.0f32;                          // 顶栏加高后整体下移
    let ch = (BOARD_H - pad - y1 - gap) / 2.0; // 撑满到屏幕底边
    let y2 = y1 + ch + gap;
    let xs = [pad, pad + col + gap, pad + (col + gap) * 2.0];

    // 行1：积分 / 性能 / 帧率·GPU·延迟；行2：磁盘分区 / 网速 / 快捷方式
    let tints = [C_CREDIT, C_CPU, C_GPU, C_DISK, C_NET, C_CREDIT];
    for (i, &x) in xs.iter().enumerate() { glass_panel(&base, x, y1, col, ch, tints[i], 0.85); }
    for (i, &x) in xs.iter().enumerate() { glass_panel(&base, x, y2, col, ch, tints[i + 3], 0.85); }
    let r = &app.performance.latest;

    // 1. 剩余积分（品牌徽章 + 数字分离，避免数字压在圆环上）
    let credits = credit_summary(app);
    titled_icon(&base, xs[0] + 20.0, y1 + 24.0, "剩余积分", C_CREDIT);
    let bx = xs[0] + 66.0;
    let by = y1 + 122.0;
    base.glow(bx, by, 40.0, alpha(C_CREDIT, 0.28));
    base.track(bx, by, 40.0, 9.0, alpha(C_CREDIT, 0.16));
    base.ring(bx, by, 40.0, 9.0, alpha(mix(C_CREDIT, theme::WHITE, 0.22), 0.78));
    // 环心放一枚「闪耀」星，直观表达积分/奖励，替代原先看不懂的同心圆点
    sparkle(&base, bx, by, 19.0, mix(C_CREDIT, theme::WHITE, 0.55));
    base.text(xs[0] + 128.0, y1 + 88.0, &credits.1, 17.0, W::Regular, alpha(theme::WHITE, 0.6), H::Left);
    base.text(xs[0] + 128.0, y1 + 134.0, &credits.0, 42.0, W::Bold, theme::WHITE, H::Left);
    if let Some(today) = today_used_text(app) {
        // 原用品牌紫 C_CREDIT 叠在紫色玻璃上，同色对比度太低看不清；
        // 提亮为淡紫白，既保留积分主题色又保证可读性。
        base.text(xs[0] + 128.0, y1 + 166.0, &today, 16.0, W::Semibold, mix(C_CREDIT, theme::WHITE, 0.72), H::Left);
    }
    if let Some(check) = checkin_info(app) {
        base.text(xs[0] + 128.0, y1 + 186.0, &check, 14.0, W::Semibold, theme::YELLOW, H::Left);
    }

    // 2. 性能总览（CPU / 内存 / 磁盘IO 三段均匀分层，互不重叠）
    titled_icon(&base, xs[1] + 20.0, y1 + 24.0, "性能", C_CPU);
    // 每段约 55px：圆环缩到 r=20，标签/数值移到环外，段间加细分隔线。
    let cpu = r.cpu.unwrap_or(0.0);
    gauge(&base, xs[1] + 52.0, y1 + 62.0, 20.0, 7.0, Some(cpu), C_CPU, true);
    base.text(xs[1] + 82.0, y1 + 66.0, "CPU", 16.0, W::Semibold, alpha(C_CPU, 0.9), H::Left);
    base.text(xs[1] + col - 20.0, y1 + 68.0, &format!("{cpu:.0}%"), 24.0, W::Bold, C_CPU, H::Right);
    let mhz = r.cpu_mhz.map(|v| format!("{v:.0} MHz")).unwrap_or_else(|| "—".into());
    base.text(xs[1] + 82.0, y1 + 85.0, &format!("{mhz} · {} 线程", r.cores.len()), 13.0, W::Regular, alpha(theme::WHITE, 0.55), H::Left);
    base.hgrad(xs[1] + 20.0, y1 + 93.0, col - 40.0, 1.0, 0.5, alpha(C_CPU, 0.22), Color32::TRANSPARENT);

    let ram = r.ram().unwrap_or(0.0);
    gauge(&base, xs[1] + 52.0, y1 + 118.0, 20.0, 7.0, Some(ram), C_RAM, true);
    base.text(xs[1] + 82.0, y1 + 122.0, "内存", 16.0, W::Semibold, alpha(C_RAM, 0.9), H::Left);
    base.text(xs[1] + col - 20.0, y1 + 124.0, &format!("{ram:.0}%"), 24.0, W::Bold, C_RAM, H::Right);
    if let Some((used, total)) = r.memory {
        base.text(xs[1] + 82.0, y1 + 141.0, &format!("已用 {} / {}", fmt_bytes(used), fmt_bytes(total)), 13.0, W::Regular, alpha(theme::WHITE, 0.55), H::Left);
    }
    base.hgrad(xs[1] + 20.0, y1 + 149.0, col - 40.0, 1.0, 0.5, alpha(C_RAM, 0.22), Color32::TRANSPARENT);

    base.text(xs[1] + 20.0, y1 + 166.0, "磁盘 IO", 16.0, W::Semibold, alpha(C_DISK, 0.9), H::Left);
    let io_read = r.disk[0].unwrap_or(0.0);
    let io_write = r.disk[1].unwrap_or(0.0);
    base.text(xs[1] + 20.0, y1 + 190.0, &format!("↓ {}   ↑ {}", fmt_rate(io_read), fmt_rate(io_write)), 16.0, W::Bold, C_DISK, H::Left);
    if let Some(act) = r.disk_active {
        base.text(xs[1] + col - 20.0, y1 + 190.0, &format!("活动 {act:.0}%"), 13.0, W::Regular, alpha(theme::WHITE, 0.5), H::Right);
    }

    // 3. 帧率 / GPU / 网络延迟
    titled_icon(&base, xs[2] + 20.0, y1 + 24.0, "帧率 · GPU · 延迟", C_GPU);
    base.text(xs[2] + 20.0, y1 + 76.0, &format!("{fps}"), 44.0, W::Bold, C_GPU, H::Left);
    base.text(xs[2] + 98.0, y1 + 62.0, "FPS", 16.0, W::Semibold, alpha(C_GPU, 0.85), H::Left);
    let fps_tag = if fps >= 50 { "流畅" } else if fps >= 30 { "一般" } else { "偏低" };
    base.text(xs[2] + 98.0, y1 + 84.0, fps_tag, 14.0, W::Regular, alpha(theme::WHITE, 0.55), H::Left);
    let gpu = r.gpu.unwrap_or(0.0);
    gauge(&base, xs[2] + 52.0, y1 + 128.0, 28.0, 8.0, Some(gpu), C_GPU, true);
    base.text(xs[2] + 96.0, y1 + 110.0, "GPU", 15.0, W::Semibold, alpha(C_GPU, 0.85), H::Left);
    base.text(xs[2] + col - 20.0, y1 + 116.0, &format!("{gpu:.0}%"), 24.0, W::Bold, C_GPU, H::Right);
    let vram = r.video_memory.map(|(used, total)| format!("显存 {:.1}/{:.1} GB",
        used as f64 / 1_073_741_824.0, total as f64 / 1_073_741_824.0))
        .unwrap_or_default();
    base.text(xs[2] + 88.0, y1 + 136.0, &vram, 13.0, W::Regular, alpha(theme::WHITE, 0.6), H::Left);
    if let Some(temp) = r.gpu_temp {
        base.text(xs[2] + 88.0, y1 + 154.0, &format!("{temp:.0}°C"), 13.0, W::Regular, alpha(theme::WHITE, 0.5), H::Left);
    }
    base.text(xs[2] + 20.0, y1 + 194.0, "网络延迟", 15.0, W::Semibold, alpha(C_PING, 0.9), H::Left);
    if let Some(ms) = ping_ms() {
        base.text(xs[2] + col - 20.0, y1 + 196.0, &format!("{ms} ms"), 30.0, W::Bold, C_PING, H::Right);
    } else {
        base.text(xs[2] + col - 20.0, y1 + 196.0, "—", 30.0, W::Bold, alpha(theme::WHITE, 0.35), H::Right);
    }

    // 4. 磁盘分区（2×2 容量磁贴：盘符 + 百分比 + 堆叠容量条 + 剩余容量标注）
    titled_icon(&base, xs[0] + 20.0, y2 + 24.0, "磁盘分区", C_DISK);
    let vols: Vec<_> = r.volumes.iter().take(4).collect();
    if vols.is_empty() {
        base.text(xs[0] + 20.0, y2 + 96.0, "分区信息在性能页展开后可见", 15.0, W::Regular,
            alpha(theme::WHITE, 0.4), H::Left);
    } else {
        let tw = (col - 40.0 - gap) / 2.0;
        let th = (ch - 52.0 - gap) / 2.0;
        for (i, v) in vols.iter().enumerate() {
            let tx = xs[0] + 20.0 + (i % 2) as f32 * (tw + gap);
            let ty = y2 + 48.0 + (i / 2) as f32 * (th + gap);
            let pct = if v.total > 0 { v.used as f32 / v.total as f32 * 100.0 } else { 0.0 };
            disk_tile(&base, tx, ty, tw, th, v.letter, pct, v.total.saturating_sub(v.used));
        }
    }

    // 5. 网速上下行（双数值 + 双波形）
    titled_icon(&base, xs[1] + 20.0, y2 + 24.0, "网速", C_NET);
    let down = r.network[0].unwrap_or(0.0);
    let up = r.network[1].unwrap_or(0.0);
    base.text(xs[1] + 20.0, y2 + 86.0, "↓ 下载", 16.0, W::Regular, alpha(C_NET, 0.85), H::Left);
    base.text(xs[1] + col - 20.0, y2 + 88.0, &fmt_rate(down), 36.0, W::Bold, C_NET, H::Right);
    let down_hist: Vec<f32> = app.performance.history.iter().rev().take(48)
        .filter_map(|(_, rd)| rd.network[0]).collect();
    sparkline(&base, xs[1] + 20.0, y2 + 108.0, col - 40.0, 24.0, &down_hist, C_NET);
    base.text(xs[1] + 20.0, y2 + 152.0, "↑ 上传", 16.0, W::Regular, alpha(C_UP, 0.85), H::Left);
    base.text(xs[1] + col - 20.0, y2 + 154.0, &fmt_rate(up), 36.0, W::Bold, C_UP, H::Right);
    let up_hist: Vec<f32> = app.performance.history.iter().rev().take(48)
        .filter_map(|(_, rd)| rd.network[1]).collect();
    sparkline(&base, xs[1] + 20.0, y2 + 174.0, col - 40.0, 24.0, &up_hist, C_UP);

    // 6. 快捷方式卡片（网格最后一张：横排放大图标，点击启动）
    titled_icon(&base, xs[2] + 20.0, y2 + 24.0, "快捷方式", C_CREDIT);
    let shortcuts: Vec<_> = app.settings.shortcuts.iter()
        .take(crate::model::MAX_SHORTCUTS).cloned().collect();
    if shortcuts.is_empty() {
        base.centered_text(xs[2] + col / 2.0, y2 + 100.0, "设置 →「快捷与下载」拖入应用", 15.0,
            W::Regular, alpha(theme::WHITE, 0.45), H::Center);
    } else {
        let n = shortcuts.len().min(crate::model::MAX_SHORTCUTS);
        let cols = n.min(4);
        let rows = (n + cols - 1) / cols;
        let area_y = y2 + 48.0;
        let area_h = ch - 58.0;
        let cw = (col - 40.0 - gap * (cols as f32 - 1.0)) / cols as f32;
        let cell_h = (area_h - gap * (rows as f32 - 1.0)) / rows as f32;
        let icon = cw.min(cell_h) * 0.60;
        let sc_tints = [C_CREDIT, theme::CYAN, C_CAL, theme::ORANGE, C_NET, C_UP, C_DISK, C_RAM];
        for (i, sc) in shortcuts.iter().take(n).enumerate() {
            let tx = xs[2] + 20.0 + (i % cols) as f32 * (cw + gap);
            let ty = area_y + (i / cols) as f32 * (cell_h + gap);
            let tint = sc_tints[i % sc_tints.len()];
            let id = ("present-shortcut", i, sc.path.clone());
            let hit = base.hit(tx, ty, cw, cell_h, id)
                .on_hover_text(format!("启动：{}\n{}", sc.label(), sc.path.display()))
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            let (hover, press) = base.hover_t(&hit);
            base.vgrad(tx, ty, cw, cell_h, 14.0, alpha(tint, 0.14 + hover * 0.12), alpha(tint, 0.04));
            base.stroke(tx + 0.5, ty + 0.5, cw - 1.0, cell_h - 1.0, 13.5,
                1.0, alpha(tint, 0.3 + hover * 0.4));
            let cc = base.scaled(tx + cw / 2.0, ty + cell_h / 2.0, 1.0 - 0.06 * press);
            let ix = tx + cw / 2.0;
            let icy = ty + cell_h / 2.0;
            let tex = app.icons.get(cc.ui.ctx(), &sc.path).and_then(|p| p.image);
            if let Some(tex) = tex {
                let ts = tex.size_vec2();
                let k = icon / ts.x.max(ts.y);
                let rr = Rect::from_center_size(cc.pos(ix, icy), ts * k * cc.s);
                cc.painter.image(tex.id(), rr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            } else {
                paint::file_glyph(&cc, paint::file_kind(&sc.path), ix, icy, icon);
            }
            if hit.clicked() && sc.path.exists() { cmds.push(Cmd::Open(sc.path.clone())); }
        }
    }

    cmds
}

// ---------- 刘海风格辅助 ----------

/// 彩色渐变玻璃面板：主题色竖向渐变 + 霓虹细边 + 顶部高光 + 柔光。
fn glass_panel(c: &Card, x: f32, y: f32, w: f32, h: f32, tint: Color32, intensity: f32) {
    c.glow(x + w / 2.0, y + h / 2.0, h * 0.9, alpha(tint, 0.06 * intensity));
    c.vgrad(x, y, w, h, 18.0, alpha(tint, 0.16 * intensity), alpha(tint, 0.03 * intensity));
    c.fill(x, y, w, h, 18.0, Color32::from_black_alpha(120));
    c.vgrad(x, y, w, h, 18.0, alpha(tint, 0.14 * intensity), Color32::TRANSPARENT);
    c.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 17.5, 1.0, alpha(tint, 0.34));
    c.hgrad(x + 16.0, y + 1.0, w - 32.0, 1.0, 0.5,
        alpha(mix(tint, Color32::WHITE, 0.6), 0.5), Color32::TRANSPARENT);
}

/// 彩色发光进度环（刘海 gauge 配方）。value=None 画成完整装饰环。
fn gauge(c: &Card, cx: f32, cy: f32, r: f32, width: f32, value: Option<f32>, color: Color32, glow: bool) {
    c.track(cx, cy, r, width, alpha(color, 0.14));
    let Some(v) = value else {
        c.ring(cx, cy, r, width, alpha(color, 0.55));
        return;
    };
    let v = v.clamp(0.0, 100.0) / 100.0;
    if v <= 0.004 { return; }
    let (a0, a1) = (FRAC_PI_2, FRAC_PI_2 + TAU * v);
    let steps = 20;
    let top = mix(color, Color32::WHITE, 0.35);
    for i in 0..steps {
        let t0 = i as f32 / steps as f32;
        let t1 = (i + 1) as f32 / steps as f32;
        let a = a0 + (a1 - a0) * t0;
        let b = a0 + (a1 - a0) * t1;
        c.seg((cx + r * a.cos(), cy + r * a.sin()), (cx + r * b.cos(), cy + r * b.sin()),
            width, mix(top, color, (t0 + t1) * 0.5));
    }
    for a in [a0, a1] {
        c.circle(cx + r * a.cos(), cy + r * a.sin(), width / 2.0, color);
    }
    if glow {
        let (ex, ey) = (cx + r * a1.cos(), cy + r * a1.sin());
        c.glow(ex, ey, width * 0.9, alpha(mix(color, Color32::WHITE, 0.4), 0.5));
        c.circle(ex, ey, width * 0.28, mix(color, Color32::WHITE, 0.8));
    }
}

/// 四芒「闪耀」星：积分/奖励语义，替代原先环心无意义的圆点。
fn sparkle(c: &Card, cx: f32, cy: f32, r: f32, color: Color32) {
    let inner = r * 0.22;
    c.path(&[
        (cx, cy - r), (cx + inner, cy - inner), (cx + r, cy), (cx + inner, cy + inner),
        (cx, cy + r), (cx - inner, cy + inner), (cx - r, cy), (cx - inner, cy - inner),
    ], 2.4, color);
    c.circle(cx, cy, r * 0.13, mix(color, Color32::WHITE, 0.7));
}

/// 顶栏天气详情胶囊：小玻璃底 + 彩色文字（体感/湿度/风速/高低温）。
fn info_chip(c: &Card, x: f32, y: f32, w: f32, h: f32, label: &str, tint: Color32) {
    c.glow(x + w / 2.0, y + h / 2.0, h * 0.9, alpha(tint, 0.16));
    c.vgrad(x, y, w, h, h / 2.0, alpha(tint, 0.18), alpha(tint, 0.05));
    c.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, h / 2.0, 1.0, alpha(tint, 0.34));
    c.centered_text(x + w / 2.0, y + h / 2.0, label, 16.0, W::Semibold, mix(tint, Color32::WHITE, 0.5), H::Center);
}

/// 磁盘容量磁贴：盘符 + 百分比 + 堆叠容量条（已用彩色 / 剩余暗色）+ 剩余容量标注。
fn disk_tile(c: &Card, x: f32, y: f32, w: f32, h: f32, letter: char, pct: f32, free: u64) {
    c.vgrad(x, y, w, h, 14.0, alpha(C_DISK, 0.14), alpha(C_DISK, 0.03));
    c.stroke(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 13.5, 1.0, alpha(C_DISK, 0.3));
    c.text(x + 14.0, y + 20.0, &format!("{}:", letter), 18.0, W::Bold, C_DISK, H::Left);
    c.text(x + w - 14.0, y + 20.0, &format!("{pct:.0}%"), 20.0, W::Bold, mix(C_DISK, Color32::WHITE, 0.4), H::Right);
    // 堆叠容量条：底层为总量（暗），上层为已用（亮渐变）。上移给文字让出空间。
    let bx = x + 14.0;
    let bw = w - 28.0;
    c.vgrad(bx, y + 26.0, bw, 8.0, 4.0, alpha(C_DISK, 0.22), alpha(C_DISK, 0.08));
    c.vgrad(bx, y + 26.0, bw * (pct / 100.0).clamp(0.0, 1.0), 8.0, 4.0,
        mix(C_DISK, Color32::WHITE, 0.28), alpha(C_DISK, 0.92));
    // 只保留「剩余」一行，避免两行文字在窄磁贴里显得挤。
    // 深色衬底压住花哨壁纸，字号放大、字重加粗、颜色提亮。
    c.vgrad(x + 8.0, y + 38.0, w - 16.0, h - 40.0, 7.0,
        alpha(Color32::BLACK, 0.30), alpha(Color32::BLACK, 0.18));
    c.text(x + 14.0, y + h - 8.0, &format!("剩余 {}", fmt_bytes(free)), 17.0, W::Semibold,
        mix(theme::CYAN, Color32::WHITE, 0.45), H::Left);
}

/// 波形：把历史采样连成彩色折线（自动按峰值归一）。
fn sparkline(c: &Card, x: f32, y: f32, w: f32, h: f32, vals: &[f32], color: Color32) {
    if vals.len() < 2 || w <= 0.0 || h <= 0.0 { return; }
    let peak = vals.iter().copied().fold(0.0_f32, f32::max).max(0.0001);
    let n = vals.len() - 1;
    for i in 0..n {
        let x0 = x + w * i as f32 / n as f32;
        let x1 = x + w * (i + 1) as f32 / n as f32;
        let y0 = y + h - (vals[i] / peak).clamp(0.0, 1.0) * h;
        let y1 = y + h - (vals[i + 1] / peak).clamp(0.0, 1.0) * h;
        c.seg((x0, y0), (x1, y1), 1.6, alpha(color, 0.75));
    }
}

/// 彩色标题：左侧发光点 + 彩字。
fn titled_icon(c: &Card, x: f32, y: f32, title: &str, tint: Color32) {
    c.glow(x + 3.0, y - 5.0, 10.0, alpha(tint, 0.5));
    c.circle(x + 3.0, y - 5.0, 4.0, tint);
    c.text(x + 22.0, y, title, 19.0, W::Semibold, mix(tint, Color32::WHITE, 0.35), H::Left);
}

fn fmt_bytes(v: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let f = v as f64;
    if f >= GB { format!("{:.1} GB", f / GB) }
    else if f >= MB { format!("{:.0} MB", f / MB) }
    else { format!("{} KB", v / 1024) }
}

fn fmt_rate(bytes_per_sec: f32) -> String {
    let b = bytes_per_sec.max(0.0);
    if b >= 1024.0 * 1024.0 { format!("{:.1} MB/s", b / (1024.0 * 1024.0)) }
    else if b >= 1024.0 { format!("{:.0} KB/s", b / 1024.0) }
    else if b >= 1.0 { format!("{:.0} B/s", b) }
    else { "0".into() }
}

fn pet_label(s: crate::pet::PetState) -> &'static str {
    use crate::pet::PetState::*;
    match s {
        Awake => "清醒", Curious => "好奇", Waking => "刚醒", Happy => "开心",
        Satisfied => "满足", Music => "听歌", Worried => "担心", Focused => "专注",
        Dozing => "打盹", Sleeping => "睡觉",
    }
}

fn checkin_info(app: &App) -> Option<String> {
    let check = app.quota.config.accounts.iter()
        .filter(|a| a.enabled)
        .filter_map(|a| app.quota.rows.get(&a.id).and_then(|r| r.as_ref().ok()))
        .filter_map(|s| s.checkin.as_ref())
        .find(|chk| chk.active && !chk.today_checked_in)?;
    Some(format!("签到 · 连续 {} 天", check.streak_days))
}

/// 今日消耗积分文本（来自 WorkBuddy 本地每日基线差分）。
fn today_used_text(app: &App) -> Option<String> {
    let cfg = &app.quota.config;
    let account = cfg.accounts.iter().find(|a| a.id == cfg.selected)
        .or_else(|| cfg.accounts.iter().find(|a| a.enabled))?;
    let snap = app.quota.rows.get(&account.id)?.as_ref().ok()?;
    let credits = snap.credits.as_ref()?;
    let used = credits.today_used?;
    Some(format!("今日消耗 {:.0}", used))
}

fn credit_summary(app: &App) -> (String, String) {
    let cfg = &app.quota.config;
    let mut chosen: Option<(String, String)> = None;
    if let Some(account) = cfg.accounts.iter().find(|a| a.id == cfg.selected) {
        if let Some(Ok(snap)) = app.quota.rows.get(&account.id) {
            if let Some(credits) = &snap.credits {
                chosen = Some((credits.compact(), format!("{} 积分", account.provider.name())));
            } else if let Some(w) = snap.windows.first() {
                chosen = Some((w.value_text(), format!("{} · {}", account.provider.name(), w.label)));
            }
        }
    }
    if chosen.is_none() {
        for account in cfg.accounts.iter().filter(|a| a.enabled) {
            if let Some(Ok(snap)) = app.quota.rows.get(&account.id) {
                if let Some(credits) = &snap.credits {
                    chosen = Some((credits.compact(), format!("{} 积分", account.provider.name())));
                    break;
                }
            }
        }
    }
    chosen.unwrap_or_else(|| ("—".into(), "未连接账号".into()))
}
