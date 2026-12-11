//! 无业务状态的小工具：路径清洗、URL 解析、扩展名推断、时间显示、文件名模板展开。

use chrono::{Datelike, Local, Timelike};
use std::sync::atomic::{AtomicU64, Ordering};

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

// ---------- 文件名模板 ----------

/// 保存顺序号：进程内每次落盘自增，从 1 开始。`<seq>`。
static SAVE_SEQ: AtomicU64 = AtomicU64::new(0);
pub fn next_save_seq() -> u64 {
    SAVE_SEQ.fetch_add(1, Ordering::Relaxed) + 1
}

/// 雪花唯一值：时间戳(ms) << 12 | 12 位序列号，进程内单调不重复。`<snowflake>`。
static SNOWFLAKE_LAST: AtomicU64 = AtomicU64::new(0);
const SNOWFLAKE_EPOCH_MS: u64 = 1_700_000_000_000;
pub fn snowflake() -> u64 {
    const SEQ_MASK: u64 = (1 << 12) - 1;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let ts = now_ms.saturating_sub(SNOWFLAKE_EPOCH_MS);
    let mut cur = SNOWFLAKE_LAST.load(Ordering::Relaxed);
    loop {
        let cur_ts = cur >> 12;
        let seq = (cur & SEQ_MASK) + 1;
        let next = if ts > cur_ts || seq > SEQ_MASK {
            (ts.max(cur_ts + 1)) << 12
        } else {
            (cur & !SEQ_MASK) | seq
        };
        match SNOWFLAKE_LAST.compare_exchange_weak(
            cur,
            next,
            Ordering::SeqCst,
            Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(actual) => cur = actual,
        }
    }
}

/// 一个占位符的说明，供 UI 的示例弹窗直接展示。
pub struct PlaceholderInfo {
    /// 不含尖括号的 token，例如 "filename" → `<filename>`
    pub token: &'static str,
    /// 分组名：时间 / 流量 / 资源 / 唯一值
    pub group: &'static str,
    /// 一句话含义
    pub meaning: &'static str,
    /// 示例值
    pub example: &'static str,
}

/// 全部占位符。模板里写 `<token>`，展开时替换为真实值。
pub const PLACEHOLDERS: &[PlaceholderInfo] = &[
    // 资源
    PlaceholderInfo { token: "filename", group: "资源", meaning: "URL 原始文件名（不含扩展名）", example: "banner_01" },
    PlaceholderInfo { token: "ext", group: "资源", meaning: "自动识别的扩展名（不含点）", example: "webp" },
    PlaceholderInfo { token: "host", group: "资源", meaning: "请求主机名", example: "img.example.com" },
    PlaceholderInfo { token: "method", group: "资源", meaning: "请求方法", example: "GET" },
    PlaceholderInfo { token: "status", group: "资源", meaning: "响应状态码", example: "200" },
    PlaceholderInfo { token: "size", group: "资源", meaning: "响应体字节数", example: "15420" },
    // 时间
    PlaceholderInfo { token: "year", group: "时间", meaning: "四位年份", example: "2026" },
    PlaceholderInfo { token: "month", group: "时间", meaning: "两位月份", example: "12" },
    PlaceholderInfo { token: "day", group: "时间", meaning: "两位日期", example: "11" },
    PlaceholderInfo { token: "hour", group: "时间", meaning: "两位小时（24 小时制）", example: "16" },
    PlaceholderInfo { token: "minute", group: "时间", meaning: "两位分钟", example: "39" },
    PlaceholderInfo { token: "second", group: "时间", meaning: "两位秒", example: "55" },
    PlaceholderInfo { token: "millis", group: "时间", meaning: "三位毫秒", example: "042" },
    PlaceholderInfo { token: "date", group: "时间", meaning: "紧凑日期 YYYYMMDD", example: "20261211" },
    PlaceholderInfo { token: "time", group: "时间", meaning: "紧凑时间 HHMMSS", example: "163955" },
    PlaceholderInfo { token: "datetime", group: "时间", meaning: "紧凑日期时间 YYYYMMDD_HHMMSS", example: "20261211_163955" },
    // 流量
    PlaceholderInfo { token: "seq", group: "流量", meaning: "保存顺序号（默认 6 位补零），每次落盘自增", example: "000037" },
    PlaceholderInfo { token: "seq6", group: "流量", meaning: "6 位补零顺序号（显式写法，等价 <seq>）", example: "000037" },
    PlaceholderInfo { token: "seq8", group: "流量", meaning: "8 位补零顺序号，<seqN> 支持 1..=99 位", example: "00000037" },
    PlaceholderInfo { token: "seq99", group: "流量", meaning: "上限示例：99 位补零顺序号（N 最大 99）", example: "000…0037" },
    PlaceholderInfo { token: "id", group: "流量", meaning: "流量表中的 id 号（引擎唯一值）", example: "9182736450" },
    // 唯一值
    PlaceholderInfo { token: "snowflake", group: "唯一值", meaning: "雪花唯一值，进程内单调不重复", example: "268120145637248" },
    PlaceholderInfo { token: "hash", group: "唯一值", meaning: "URI 的 16 位十六进制哈希", example: "9f3c2a1b7e4d6085" },
    PlaceholderInfo { token: "uuid", group: "唯一值", meaning: "32 位十六进制唯一值", example: "c81e728d9d4c2f63" },
];

/// 模板展开所需的全部上下文。由 save_image 组装，UI 示例弹窗用 sample() 造同样结构。
pub struct NameVars<'a> {
    pub filename: &'a str,
    pub ext: &'a str,
    pub host: &'a str,
    pub method: &'a str,
    pub status: u16,
    pub size: u64,
    pub seq: u64,
    pub id: u64,
    pub hash: u64,
    pub unique: u64,
    pub snowflake: u64,
    pub now: chrono::DateTime<Local>,
}

impl<'a> NameVars<'a> {
    /// 构造真实落盘上下文；seq / snowflake / now 在调用处生成后传入。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        filename: &'a str,
        ext: &'a str,
        host: &'a str,
        method: &'a str,
        status: u16,
        size: u64,
        seq: u64,
        id: u64,
        hash: u64,
        unique: u64,
        snowflake: u64,
        now: chrono::DateTime<Local>,
    ) -> Self {
        Self { filename, ext, host, method, status, size, seq, id, hash, unique, snowflake, now }
    }

    /// 单个 token 的替换值。未知 token 返回 None（保留原文，随后走非法字符清洗）。
    fn value(&self, token: &str) -> Option<String> {
        // <seqN>：N 为补零位数，范围 1..=99；<seq>（无数字）等价 <seq6>。
        if let Some(width_text) = token.strip_prefix("seq") {
            let width = if width_text.is_empty() {
                Some(6usize)
            } else if width_text.len() <= 2 && width_text.bytes().all(|b| b.is_ascii_digit()) {
                width_text.parse::<usize>().ok().filter(|&n| (1..=99).contains(&n))
            } else {
                None
            };
            return width.map(|w| format!("{:0width$}", self.seq, width = w));
        }
        let t = self.now;
        let v = match token {
            "filename" => self.filename.to_owned(),
            "ext" => self.ext.to_owned(),
            "host" => self.host.to_owned(),
            "method" => self.method.to_owned(),
            "status" => self.status.to_string(),
            "size" => self.size.to_string(),
            "year" => format!("{:04}", t.year()),
            "month" => format!("{:02}", t.month()),
            "day" => format!("{:02}", t.day()),
            "hour" => format!("{:02}", t.hour()),
            "minute" => format!("{:02}", t.minute()),
            "second" => format!("{:02}", t.second()),
            "millis" => format!("{:03}", t.timestamp_subsec_millis()),
            "date" => t.format("%Y%m%d").to_string(),
            "time" => t.format("%H%M%S").to_string(),
            "datetime" => t.format("%Y%m%d_%H%M%S").to_string(),
            "id" => self.id.to_string(),
            "snowflake" => self.snowflake.to_string(),
            "hash" => format!("{:016x}", self.hash),
            "uuid" => format!("{:016x}{:016x}", self.unique, self.snowflake),
            _ => return None,
        };
        Some(v)
    }
}

/// 把模板里的 `<token>` 依次替换为真实值。
///
/// - 未知占位符原样保留（随后会被 sanitize_file_name 把尖括号换成 `_`，用户能看出来写错了）。
/// - 模板为空时回退到 `<filename>.<ext>`，即旧版「原始文件名」的行为。
pub fn expand_name(template: &str, vars: &NameVars<'_>) -> String {
    let t = if template.trim().is_empty() {
        "<filename>.<ext>"
    } else {
        template
    };
    let mut out = String::with_capacity(t.len() + 32);
    let mut rest = t;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('>') else {
            // 没有闭合的 <，剩余部分原样保留
            out.push('<');
            out.push_str(after);
            return out;
        };
        let token = &after[..close];
        match vars.value(token) {
            Some(v) => out.push_str(&v),
            None => {
                out.push('<');
                out.push_str(token);
                out.push('>');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

/// 示例弹窗用的固定上下文，保证示例值与 PLACEHOLDERS 中的 example 一致。
pub fn sample_name_vars<'a>() -> NameVars<'a> {
    // 固定时间 2026-12-11 16:39:55.123，与上面 PLACEHOLDERS 的 example 对齐。
    let now = chrono::TimeZone::with_ymd_and_hms(&Local, 2026, 12, 11, 16, 39, 55)
        .single()
        .and_then(|dt| {
            chrono::Timelike::with_nanosecond(&dt, 123_000_000)
        })
        .unwrap_or_else(Local::now);
    NameVars {
        filename: "banner_01",
        ext: "webp",
        host: "img.example.com",
        method: "GET",
        status: 200,
        size: 15420,
        seq: 37,
        id: 9_182_736_450,
        hash: 0x9f3c2a1b7e4d6085,
        unique: 0xc81e728d9d4c2f63,
        snowflake: 268_120_145_637_248,
        now,
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn vars<'a>() -> NameVars<'a> {
        sample_name_vars()
    }

    #[test]
    fn expand_basic_tokens() {
        let v = vars();
        assert_eq!(expand_name("<filename>.<ext>", &v), "banner_01.webp");
        assert_eq!(expand_name("<year>-<month>-<day>", &v), "2026-12-11");
        assert_eq!(
            expand_name("<hour><minute><second>.<millis>", &v),
            "163955.123"
        );
        // 示例里的日期/时间是固定的占位符展示文本，真实值来自 now
        assert_eq!(
            expand_name("<date>_<time>", &v),
            format!("{}_{}", v.now.format("%Y%m%d"), v.now.format("%H%M%S"))
        );
    }

    #[test]
    fn expand_flow_and_unique_tokens() {
        let v = vars();
        assert_eq!(expand_name("<seq>_<id>", &v), "000037_9182736450");
        assert_eq!(expand_name("<snowflake>", &v), "268120145637248");
        assert_eq!(expand_name("<hash>", &v), "9f3c2a1b7e4d6085");
        assert_eq!(
            expand_name("<uuid>", &v),
            format!("{:016x}{:016x}", 0xc81e728d9d4c2f63u64, 268_120_145_637_248u64)
        );
    }

    #[test]
    fn expand_seq_width_variants() {
        let v = vars();
        // 无数字默认 6 位，与 <seq6> 等价
        assert_eq!(expand_name("<seq>", &v), "000037");
        assert_eq!(expand_name("<seq6>", &v), "000037");
        assert_eq!(expand_name("<seq8>", &v), "00000037");
        assert_eq!(expand_name("<seq1>", &v), "37");
        // 上限 99 位：长度正确，尾部是原序号
        let s99 = expand_name("<seq99>", &v);
        assert_eq!(s99.len(), 99);
        assert!(s99.ends_with("37"));
        assert_eq!(&s99[..97], "0".repeat(97));
        // 超出范围 / 非法写法按未知占位符原样保留
        assert_eq!(expand_name("<seq0>", &v), "<seq0>");
        assert_eq!(expand_name("<seq100>", &v), "<seq100>");
        assert_eq!(expand_name("<seqabc>", &v), "<seqabc>");
    }

    #[test]
    fn expand_unknown_and_empty() {
        let v = vars();
        // 未知占位符原样保留，随后交给 sanitize_file_name 清洗
        assert_eq!(expand_name("<unknown>-<filename>", &v), "<unknown>-banner_01");
        // 空模板回退到 `<filename>.<ext>`
        assert_eq!(expand_name("   ", &v), "banner_01.webp");
        // 未闭合的尖括号原样保留
        assert_eq!(expand_name("abc <filename", &v), "abc <filename");
    }

    #[test]
    fn expand_then_sanitize() {
        let v = vars();
        let expanded = expand_name("<filename>:<ext>", &v);
        let cleaned = sanitize_file_name(&expanded, 180);
        assert_eq!(cleaned, "banner_01_webp");
    }
}
