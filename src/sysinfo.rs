//! Windows 系统信息：端口占用进程查询与强制结束。
//! 非 Windows 平台返回空结果，保证代码可编译。

#[derive(Debug, Clone)]
pub struct PortProcess {
    pub pid: u32,
    pub name: String,
    /// 进程可执行文件完整路径；查询失败时为空。
    pub path: String,
}

/// 查询监听指定 TCP 端口的进程（IPv4 + IPv6）。
#[cfg(windows)]
pub fn find_listeners(port: u16) -> Vec<PortProcess> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // ---- IPv4 ----
    if let Some(rows) = tcp4_table() {
        for row in rows {
            // dwLocalPort 是大端字节序
            let local_port = ((row.dwLocalPort & 0xFF) << 8) | ((row.dwLocalPort >> 8) & 0xFF);
            // MIB_TCP_STATE_LISTEN = 2
            if local_port == port as u32 && row.dwState == 2 && row.dwOwningPid != 0 {
                if seen.insert(row.dwOwningPid) {
                    out.push(build_process(row.dwOwningPid));
                }
            }
        }
    }
    // ---- IPv6 ----
    if let Some(rows) = tcp6_table() {
        for row in rows {
            let local_port = ((row.dwLocalPort & 0xFF) << 8) | ((row.dwLocalPort >> 8) & 0xFF);
            if local_port == port as u32 && row.dwState == 2 && row.dwOwningPid != 0 {
                if seen.insert(row.dwOwningPid) {
                    out.push(build_process(row.dwOwningPid));
                }
            }
        }
    }

    out
}

#[cfg(not(windows))]
pub fn find_listeners(_port: u16) -> Vec<PortProcess> {
    Vec::new()
}

#[cfg(windows)]
fn tcp4_table() -> Option<Vec<windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCPROW_OWNER_PID>> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_ALL, MIB_TCPTABLE_OWNER_PID,
    };
    unsafe {
        let mut size: u32 = 0;
        let r = GetExtendedTcpTable(
            std::ptr::null_mut(), &mut size, 0, 2, TCP_TABLE_OWNER_PID_ALL, 0,
        );
        if r != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let r = GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut core::ffi::c_void, &mut size, 0, 2,
            TCP_TABLE_OWNER_PID_ALL, 0,
        );
        if r != ERROR_SUCCESS {
            return None;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        let n = table.dwNumEntries as usize;
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), n).to_vec();
        Some(rows)
    }
}

#[cfg(windows)]
fn tcp6_table() -> Option<Vec<windows_sys::Win32::NetworkManagement::IpHelper::MIB_TCP6ROW_OWNER_PID>> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, TCP_TABLE_OWNER_PID_ALL, MIB_TCP6TABLE_OWNER_PID,
    };
    unsafe {
        let mut size: u32 = 0;
        let r = GetExtendedTcpTable(
            std::ptr::null_mut(), &mut size, 0, 23, TCP_TABLE_OWNER_PID_ALL, 0,
        );
        if r != ERROR_INSUFFICIENT_BUFFER || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let r = GetExtendedTcpTable(
            buf.as_mut_ptr() as *mut core::ffi::c_void, &mut size, 0, 23,
            TCP_TABLE_OWNER_PID_ALL, 0,
        );
        if r != ERROR_SUCCESS {
            return None;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
        let n = table.dwNumEntries as usize;
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), n).to_vec();
        Some(rows)
    }
}

#[cfg(windows)]
fn build_process(pid: u32) -> PortProcess {
    let path = process_path(pid).unwrap_or_default();
    let name = std::path::Path::new(&path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("PID {pid}"));
    PortProcess { pid, name, path }
}

/// 读取进程的可执行文件完整路径。
#[cfg(windows)]
fn process_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        windows_sys::Win32::Foundation::CloseHandle(h);
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// 强制结束进程。返回 Ok 表示成功，Err 携带错误说明。
#[cfg(windows)]
pub fn terminate_process(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return Err(format!("无法打开进程 {pid}（可能已退出或权限不足）"));
        }
        let ok = TerminateProcess(h, 1);
        windows_sys::Win32::Foundation::CloseHandle(h);
        if ok == 0 {
            Err(format!("结束进程 {pid} 失败（可能权限不足）"))
        } else {
            Ok(())
        }
    }
}

#[cfg(not(windows))]
pub fn terminate_process(pid: u32) -> Result<(), String> {
    Err(format!("非 Windows 平台不支持结束进程 {pid}"))
}
