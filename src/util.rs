//! 无业务状态的小工具：路径清洗、URL 解析、扩展名推断、时间显示。

use chrono::Local;

/// 当前本地时间，用于界面上的时间戳。
pub fn now_str() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 带毫秒的时间戳，用于流量表。
pub fn now_str_ms() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

/// 字节数格式化为 B / KB / MB / GB。
pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// 秒数格式化为 mm:ss（超过一小时用 hh:mm:ss）。
pub fn format_duration(secs: u64) -> String {
    if secs >= 3600 {
        format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
    } else {
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

/// 去掉 scheme://authority、query 与 fragment 后的纯路径。
/// 后缀判断与文件名提取都只看这一段。兼容绝对 URI 与相对路径。
pub fn path_only(uri: &str) -> &str {
    // 先去掉 query / fragment
    let s = uri.split_once('?').map_or(uri, |(a, _)| a);
    let s = s.split_once('#').map_or(s, |(a, _)| a);
    // 绝对 URI：去掉 scheme://authority，取第一个 '/' 之后的部分
    if let Some(pos) = s.find("://") {
        let after = &s[pos + 3..];
        if let Some(slash) = after.find('/') {
            let path = &after[slash..];
            return if path.is_empty() { "/" } else { path };
        }
        return "/";
    }
    s
}

/// 从 URI 中取 host（不含端口、不含 userinfo）。
/// 兼容绝对 URI（http://host:port/path）与 authority 形式（host:port/path）。
pub fn host_from_uri(uri: &str) -> String {
    let rest = uri
        .split_once("://")
        .map_or(uri, |(_, r)| r)
        .split('/')
        .next()
        .unwrap_or("");
    let without_user = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    // 去掉端口：最后一个冒号之后若全是数字，视为端口
    if let Some((h, port)) = without_user.rsplit_once(':') {
        if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            return h.to_owned();
        }
    }
    without_user.to_owned()
}

/// URL 路径最后一段（百分号解码后）。
pub fn last_segment(path: &str) -> String {
    let seg = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    percent_decode(seg)
}

/// URL 路径倒数第二段，用作“上一层路径”文件夹名。
pub fn parent_segment(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < 2 {
        return None;
    }
    let seg = percent_decode(parts[parts.len() - 2]);
    if seg.is_empty() {
        None
    } else {
        Some(seg)
    }
}

/// 最小百分号解码，避免为了一个函数引入 url crate。
pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h = hex_val(bytes[i + 1]);
            let l = hex_val(bytes[i + 2]);
            if let (Some(h), Some(l)) = (h, l) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    // 图片文件名中的字节通常是 UTF-8；失败时用损失替换，仍可安全落盘。
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Windows 文件名/路径共用的 32 个控制字符 U+0000..U+001F。
/// 逐字符抄自 dotnet/runtime `System/IO/Path.Windows.cs`，一个不省。
pub const INVALID_CONTROL_CHARS: &[char] = &[
    '\0', '\u{0001}', '\u{0002}', '\u{0003}', '\u{0004}', '\u{0005}', '\u{0006}', '\u{0007}',
    '\u{0008}', '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{000E}', '\u{000F}',
    '\u{0010}', '\u{0011}', '\u{0012}', '\u{0013}', '\u{0014}', '\u{0015}', '\u{0016}', '\u{0017}',
    '\u{0018}', '\u{0019}', '\u{001A}', '\u{001B}', '\u{001C}', '\u{001D}', '\u{001E}', '\u{001F}',
];

/// C# `Path.GetInvalidFileNameChars()`（Windows）的可打印部分，9 个。
/// 完整集合 = 本数组 + 上面 32 个控制字符 = 41 个。
pub const INVALID_FILE_NAME_PRINTABLE: &[char] = &['"', '<', '>', '|', ':', '*', '?', '\\', '/'];

/// C# `Path.GetInvalidPathChars()`（Windows, .NET Core 3.0+）的可打印部分。
/// 完整集合 = 本数组 + 32 个控制字符 = 33 个。
pub const INVALID_PATH_PRINTABLE_CORE: &[char] = &['|'];

/// C# `Path.GetInvalidPathChars()`（Windows, .NET Framework 4.x）的可打印部分。
/// 比 .NET Core 多 `"` `<` `>` 三个。
pub const INVALID_PATH_PRINTABLE_LEGACY: &[char] = &['"', '<', '>', '|'];

fn is_invalid(c: char, printable: &[char]) -> bool {
    printable.contains(&c) || INVALID_CONTROL_CHARS.contains(&c)
}

/// 文件夹名清洗：C# 两套 GetInvalid*Chars 的全部字符并集。
///
/// 之所以取并集：`GetInvalidPathChars` 是为整条路径字符串设计的，而这里清洗的是
/// 单个目录项，`"` `<` `>` `:` `*` `?` `\` `/` 在 Windows 目录名里同样非法，
/// 漏掉任何一个都会让 `create_dir_all` 失败。
pub fn sanitize_dir_name(input: &str, max_chars: usize) -> String {
    sanitize_with(input, max_chars, |c| {
        is_invalid(c, INVALID_PATH_PRINTABLE_CORE)
            || is_invalid(c, INVALID_PATH_PRINTABLE_LEGACY)
            || is_invalid(c, INVALID_FILE_NAME_PRINTABLE)
    })
}

/// 文件名清洗：C# `Path.GetInvalidFileNameChars()` 的完整 41 个字符。
pub fn sanitize_file_name(input: &str, max_chars: usize) -> String {
    sanitize_with(input, max_chars, |c| is_invalid(c, INVALID_FILE_NAME_PRINTABLE))
}

/// 共用的清洗流程：替换非法字符 → 合并下划线 → 去首尾空白/点 →
/// 处理 Windows 保留名 → 按字符数截断。
fn sanitize_with(
    input: &str,
    max_chars: usize,
    is_invalid: impl Fn(char) -> bool,
) -> String {
    let mut s: String = input
        .chars()
        .map(|c| if is_invalid(c) { '_' } else { c })
        .collect();

    // 连续下划线收成一个，避免 URL 编码后满屏下划线
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    s = s.trim().trim_end_matches(|c| c == '.' || c == ' ').to_owned();
    if s.is_empty() {
        return String::from("unnamed");
    }

    let upper = s.to_ascii_uppercase();
    let stem = upper.split('.').next().unwrap_or("");
    let reserved = matches!(stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }

    let chars: Vec<char> = s.chars().collect();
    let mut out: String = if chars.len() > max_chars {
        chars[..max_chars].iter().collect()
    } else {
        s
    };
    // 截断可能重新制造出尾部点或空格，再收一次尾。
    out = out.trim_end_matches(|c| c == '.' || c == ' ').to_owned();
    if out.is_empty() {
        return String::from("unnamed");
    }
    out
}

/// Content-Type → 扩展名（别名，语义同 ext_from_content_type）。
pub fn ext_from_ctype(ct: &str) -> Option<String> {
    ext_from_content_type(ct)
}

/// Content-Type → 扩展名。
pub fn ext_from_content_type(ct: &str) -> Option<String> {
    let mime = ct.split(';').next()?.trim().to_ascii_lowercase();
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/svg+xml" => "svg",
        "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
        "image/bmp" | "image/x-ms-bmp" => "bmp",
        "image/avif" => "avif",
        "image/tiff" => "tiff",
        _ => return None,
    };
    Some(ext.to_owned())
}

/// 路径扩展名（仅在看起来像合理扩展名时采信）。
pub fn ext_from_path(path: &str) -> Option<String> {
    let seg = path.trim_end_matches('/').rsplit('/').next()?;
    let (_, ext) = seg.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 8 || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// 兜底：按文件头魔数判断图片类型。
pub fn ext_from_magic(body: &[u8]) -> Option<String> {
    if body.len() >= 8 && body[..8] == [137, 80, 78, 71, 13, 10, 26, 10] {
        return Some(String::from("png"));
    }
    if body.len() >= 3 && body[..3] == [0xFF, 0xD8, 0xFF] {
        return Some(String::from("jpg"));
    }
    if body.len() >= 3 && &body[..3] == b"GIF" {
        return Some(String::from("gif"));
    }
    if body.len() >= 12 && &body[..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        return Some(String::from("webp"));
    }
    if body.len() >= 2 && body[..2] == [0x42, 0x4D] {
        return Some(String::from("bmp"));
    }
    None
}

/// 64 位 FNV-1a，用于自动生成短文件名，避免引入 sha2 依赖。
pub fn fnv1a64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

