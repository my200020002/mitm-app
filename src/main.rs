//! MITM 抓包工具 —— 基于 proxelar (proxyapi) 二开的单 exe。
//! 进程内启动 MITM 代理，实时存图，CPUI 界面。无子进程 / 无 ws / 无 token。
// Windows GUI 子系统：双击运行不再弹命令行黑窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod model;
mod proxy;
mod selftest;
mod sysinfo;
mod theme;
mod tray;
mod ui;
mod util;

use cpui::Options;
use std::sync::mpsc;
use ui::MitmApp;

fn main() -> Result<(), cpui::Error> {
    // rustls ring provider（MITM TLS 必需，重复安装错误忽略）
    let _ = rustls::crypto::ring::default_provider().install_default();

    // 纯后端自检：不进 GUI，验证「进程内代理 → 事件流 → 存图」链路。
    if std::env::args().nth(1).as_deref() == Some("--selftest") {
        // GUI 子系统启动的进程没有控制台，这里挂回父进程控制台以便看到 println!。
        #[cfg(windows)]
        attach_parent_console();
        selftest::run();
        return Ok(());
    }

    let cfg = config::load_config();
    let state = config::load_state();
    let win_state = config::load_window_state();

    // 引擎 → 界面 的事件通道。引擎由界面在"启动"时创建，
    // 这里先建一个占位接收端；MitmApp::start_proxy 会替换它。
    let (_tx, rx) = mpsc::channel::<proxy::EngineEvent>();

    // 窗口：有上次保存的位置就还原，否则居中；尺寸用上次的。
    let mut options = Options::new("MITM 抓包工具")
        .size(win_state.width, win_state.height)
        .min_size(900.0, 600.0)
        .icon(app_icon())
        .app_id("com.mitm.capture")
        .themes(theme::light(), theme::dark());
    options = match (win_state.x, win_state.y) {
        (Some(x), Some(y)) => options.position(x, y),
        _ => options.centered(),
    };
    cpui::run(options, MitmApp::new(cfg, state, rx))
}

/// 生成一个简洁的品牌图标：靛蓝圆角底 + 白色双向箭头（寓意中间人转发）。
fn app_icon() -> cpui::Bitmap {
    use cpui::Bitmap;
    const N: usize = 64;
    let mut rgba = vec![0u8; N * N * 4];
    for y in 0..N {
        for x in 0..N {
            let i = (y * N + x) * 4;
            // 圆角矩形遮罩
            let r = 12.0;
            let cx = (x as f32 + 0.5).clamp(r, N as f32 - r);
            let cy = (y as f32 + 0.5).clamp(r, N as f32 - r);
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let inside = dx * dx + dy * dy <= r * r;
            let (cr, cg, cb, ca) = if inside {
                // 靛蓝底 (79,70,229)，带轻微上亮下暗渐变
                let shade = 1.0 - (y as f32 / N as f32) * 0.18;
                (
                    (79.0 * shade) as u8,
                    (70.0 * shade) as u8,
                    (229.0 * shade) as u8,
                    255,
                )
            } else {
                (0, 0, 0, 0)
            };
            rgba[i] = cr;
            rgba[i + 1] = cg;
            rgba[i + 2] = cb;
            rgba[i + 3] = ca;
        }
    }
    // 白色双向箭头（左右），画在圆角底中央
    fn px(rgba: &mut [u8], x: usize, y: usize) {
        if x < N && y < N {
            let i = (y * N + x) * 4;
            rgba[i] = 255;
            rgba[i + 1] = 255;
            rgba[i + 2] = 255;
            rgba[i + 3] = 255;
        }
    }
    // 中间竖线
    for y in 18..=46 {
        for w in 30..=33 {
            px(&mut rgba, w, y);
        }
    }
    // 左箭头（指左）
    for k in 0..12 {
        let y = 32;
        let x = 18 + k;
        px(&mut rgba, x, y);
        px(&mut rgba, x, y + 1);
    }
    for k in 0..7 {
        px(&mut rgba, 18 + k, 26 + k);
        px(&mut rgba, 18 + k, 38 - k);
    }
    // 右箭头（指右）
    for k in 0..12 {
        let x = 45 - k;
        px(&mut rgba, x, 32);
        px(&mut rgba, x, 33);
    }
    for k in 0..7 {
        px(&mut rgba, 45 - k, 26 + k);
        px(&mut rgba, 45 - k, 38 - k);
    }
    Bitmap::from_rgba(N as u32, N as u32, rgba).unwrap_or_else(|| {
        // 兜底：纯靛蓝方块
        Bitmap::from_rgba(1, 1, [79u8, 70, 229, 255]).expect("1x1 bitmap")
    })
}

/// 仅给 --selftest 用：GUI 子系统 exe 从终端启动时挂回父控制台并重开 stdout/stderr。
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };

    unsafe {
        // 从终端/IDE 启动时 stdout 已经是可用的管道或控制台，直接沿用；
        // 否则（双击启动）才挂父控制台，避免把已有输出重定向到看不见的窗口。
        let current = GetStdHandle(STD_OUTPUT_HANDLE);
        if !current.is_null() && current != INVALID_HANDLE_VALUE {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        let handle = CreateFileW(
            name.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}
