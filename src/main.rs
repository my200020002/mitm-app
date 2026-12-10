//! Mitt 图片落地器 —— 基于 proxelar (proxyapi) 二开的单 exe。
//! 进程内启动 MITM 代理，实时存图，CPUI 界面。无子进程 / 无 ws / 无 token。
// Windows GUI 子系统：双击运行不再弹命令行黑窗口。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod config;
mod model;
mod proxy;
mod selftest;
mod ui;
mod util;

use cpui::Options;
use std::sync::mpsc;
use ui::MittApp;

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

    // 引擎 → 界面 的事件通道。引擎由界面在"启动"时创建，
    // 这里先建一个占位接收端；MittApp::start_proxy 会替换它。
    let (_tx, rx) = mpsc::channel::<proxy::EngineEvent>();

    let options = Options::new("Mitt 图片落地器").size(1180, 760);
    cpui::run(options, MittApp::new(cfg, state, rx))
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
