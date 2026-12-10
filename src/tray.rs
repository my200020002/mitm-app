//! Windows 系统托盘图标。
//!
//! 独立线程跑 Win32 消息循环：用 `Shell_NotifyIconW` 注册图标，
//! 右键菜单提供「还原 / 退出」，左键双击还原。事件通过 mpsc 送回
//! UI 线程，由 CPUI 的 Waker 唤醒后在 `App::update` 里消费。

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};

/// 托盘图标发给界面的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// 还原 / 显示主窗口。
    Restore,
    /// 从托盘退出整个程序。
    Quit,
}

#[cfg(windows)]
use windows_sys::Win32::Foundation::HWND;

/// 托盘线程持有：发事件 + 唤醒 UI 更新循环。
#[derive(Clone)]
struct Notifier {
    tx: Sender<TrayEvent>,
    waker: Arc<Mutex<Option<cpui::Waker>>>,
}

impl Notifier {
    fn emit(&self, event: TrayEvent) {
        let _ = self.tx.send(event);
        if let Ok(guard) = self.waker.lock() {
            if let Some(w) = guard.as_ref() {
                w.wake();
            }
        }
    }
}

pub struct TrayIcon {
    /// 与托盘线程共享的事件通知器。
    notifier: Notifier,
    /// UI 消费托盘事件的接收端。
    rx: Receiver<TrayEvent>,
    #[cfg(windows)]
    hwnd: HWND,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TrayIcon {
    /// 创建托盘图标。图标取自 exe 资源 ID 1（与窗口 / exe 图标一致）。
    pub fn new() -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let notifier = Notifier {
            tx,
            waker: Arc::new(Mutex::new(None)),
        };
        #[cfg(windows)]
        {
            let (thread, hwnd) = unsafe { imp::spawn(notifier.clone())? };
            Ok(Self {
                notifier,
                rx,
                hwnd,
                thread: Some(thread),
            })
        }
        #[cfg(not(windows))]
        {
            Ok(Self {
                notifier,
                rx,
                thread: None,
            })
        }
    }

    /// 界面启动后把唤醒器交给托盘线程，保证窗口隐藏时也能及时处理菜单点击。
    pub fn set_waker(&self, waker: cpui::Waker) {
        if let Ok(mut guard) = self.notifier.waker.lock() {
            *guard = Some(waker);
        }
    }

    /// 非阻塞取一个托盘事件。
    pub fn try_recv(&self) -> Result<TrayEvent, TryRecvError> {
        self.rx.try_recv()
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            // 让托盘线程的消息循环退出；线程自己会删除托盘图标。
            unsafe {
                imp::post_exit(self.hwnd);
            }
        }
        // 不 join：退出流程中托盘线程可能还在派发菜单消息，互相等待会卡死进程。
        // 进程退出时 Windows 会回收线程并自动移除托盘图标。
        drop(self.thread.take());
    }
}

#[cfg(windows)]
mod imp {
    use super::{Notifier, TrayEvent};
    use std::sync::mpsc::sync_channel;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, IMAGE_ICON, LoadIconW,
        LoadImageW, LR_SHARED, MF_STRING, PostMessageW, PostQuitMessage, RegisterClassExW,
        SetForegroundWindow, TrackPopupMenuEx, TranslateMessage, UnregisterClassW, WNDCLASSEXW,
        WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP,
        TPM_RIGHTBUTTON, HICON,
    };

    const WM_TRAY: u32 = WM_APP + 1;
    const WM_EXIT: u32 = WM_APP + 2;
    const ID_RESTORE: usize = 1;
    const ID_QUIT: usize = 2;
    const TRAY_UID: u32 = 1;

    /// 窗口过程需要访问通知器；整个进程只有一个托盘图标。
    static TRAY_NOTIFIER: OnceLock<Notifier> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY => {
                // lParam 的低位是触发的鼠标消息。
                match (lparam as u32) & 0xffff {
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                    WM_LBUTTONDBLCLK => {
                        if let Some(n) = TRAY_NOTIFIER.get() {
                            n.emit(TrayEvent::Restore);
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_COMMAND => {
                let id = (wparam as u32) & 0xffff;
                if let Some(n) = TRAY_NOTIFIER.get() {
                    match id as usize {
                        ID_RESTORE => n.emit(TrayEvent::Restore),
                        ID_QUIT => n.emit(TrayEvent::Quit),
                        _ => {}
                    }
                }
                0
            }
            WM_EXIT | WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    unsafe fn show_menu(hwnd: HWND) {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let restore = wide("还原(&R)");
        let quit = wide("退出(&X)");
        AppendMenuW(menu, MF_STRING, ID_RESTORE, restore.as_ptr());
        AppendMenuW(menu, MF_STRING, ID_QUIT, quit.as_ptr());

        // 菜单要有 foreground 才能正常响应外部点击关闭。
        SetForegroundWindow(hwnd);
        let mut pt = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            TrackPopupMenuEx(menu, TPM_RIGHTBUTTON, pt.x, pt.y, hwnd, std::ptr::null());
        }
        // 惯例：菜单关闭后投递一条空消息，避免下次右键菜单一闪而过。
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }

    unsafe fn make_nid(hwnd: HWND, hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON)
        -> NOTIFYICONDATAW
    {
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_UID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = hicon;
        let tip = wide("MITM 抓包工具");
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        nid
    }

    /// 启动托盘线程；返回线程句柄和隐藏窗口句柄（供退出时 PostMessage）。
    pub(super) unsafe fn spawn(
        notifier: Notifier,
    ) -> std::io::Result<(std::thread::JoinHandle<()>, HWND)> {
        let instance: HINSTANCE = GetModuleHandleW(std::ptr::null());
        let class = wide("MitmAppTrayWindow");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(std::io::Error::last_os_error());
        }

        // 隐藏窗口：只接收托盘回调和菜单命令，不显示、不进任务栏。
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            UnregisterClassW(class.as_ptr(), instance);
            return Err(std::io::Error::last_os_error());
        }

        // 用 exe 资源里的图标（build.rs 嵌入的 ID 1），失败则退回系统默认图标。
        let mut hicon = LoadImageW(
            instance,
            1usize as *const u16,
            IMAGE_ICON,
            16,
            16,
            LR_SHARED,
        ) as windows_sys::Win32::UI::WindowsAndMessaging::HICON;
        if hicon.is_null() {
            hicon = LoadIconW(instance, IDI_APPLICATION);
        }

        let nid = make_nid(hwnd, hicon);
        if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
            return Err(std::io::Error::last_os_error());
        }

        let _ = TRAY_NOTIFIER.set(notifier);
        let (ready_tx, ready_rx) = sync_channel::<()>(1);

        // 裸 Win32 句柄不是 Send，跨线程用 usize 传递，进线程后再还原。
        let hwnd_bits = hwnd as usize;
        let hicon_bits = hicon as usize;
        let instance_bits = instance as usize;
        let thread = std::thread::spawn(move || {
            let hwnd = hwnd_bits as HWND;
            let hicon = hicon_bits as HICON;
            let instance = instance_bits as HINSTANCE;
            let _ = ready_tx.send(());
            let mut msg: windows_sys::Win32::UI::WindowsAndMessaging::MSG = std::mem::zeroed();
            loop {
                let ret = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if ret <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // 清理托盘图标和隐藏窗口。
            let nid = make_nid(hwnd, hicon);
            Shell_NotifyIconW(NIM_DELETE, &nid);
            DestroyWindow(hwnd);
            UnregisterClassW(class.as_ptr(), instance);
        });

        // 等线程真正进循环后再返回，避免竞态。
        let _ = ready_rx.recv();
        Ok((thread, hwnd))
    }

    /// 通知托盘线程退出消息循环。
    pub(super) unsafe fn post_exit(hwnd: HWND) {
        PostMessageW(hwnd, WM_EXIT, 0, 0);
    }
}

// 句柄只是 Win32 窗口标识，跨线程不共享其生命周期；线程退出时不 join。
#[cfg(windows)]
unsafe impl Send for TrayIcon {}
