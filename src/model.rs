//! 配置与运行期数据结构。
//! config.json 由人编辑；mitt-state.json 由程序自己写（命中计数 / 最近保存）。

use serde::{Deserialize, Serialize};

/// 重名处理策略：单选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OnExists {
    /// 追加 _1 / _2 / ... 后缀，不覆盖已有文件
    #[default]
    Rename,
    /// 已存在则跳过
    Skip,
    /// 直接覆盖
    Overwrite,
}

impl OnExists {
    pub fn label(self) -> &'static str {
        match self {
            OnExists::Rename => "重命名后缀",
            OnExists::Skip => "跳过",
            OnExists::Overwrite => "覆盖",
        }
    }
    pub fn all() -> [OnExists; 3] {
        [OnExists::Rename, OnExists::Skip, OnExists::Overwrite]
    }
}

/// 一个可勾选的匹配字段。enabled=false 时该字段不参与判断。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MatchField {
    pub enabled: bool,
    pub values: Vec<String>,
}

impl MatchField {
    pub fn new(enabled: bool, values: &[&str]) -> Self {
        Self {
            enabled,
            values: values.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

/// 一条规则内的匹配条件，全部启用项之间是 AND 关系。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleMatch {
    pub host: MatchField,
    /// host 使用子串匹配而不是全等
    pub host_fuzzy: bool,
    pub url_prefix: MatchField,
    pub url_suffix: MatchField,
    pub url_contains: MatchField,
}

/// 一条规则的保存设置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveConfig {
    pub dir: String,
    /// 以上一层路径（URL 路径的父段）作为子文件夹名
    pub subdir_from_url_parent: bool,
    /// 以 host 作为子文件夹名
    pub subdir_from_host: bool,
    /// 文件名模板；占位符见 util::PLACEHOLDERS，例如 `<filename>.<ext>`。
    /// 展开结果仍要走非法字符清洗与重名处理，模板本身只是命名规则。
    pub name_template: String,
    /// 清理文件夹名中的非法字符
    pub sanitize_dir: bool,
    /// 清理文件名中的非法字符
    pub sanitize_file: bool,
    pub on_exists: OnExists,
    /// 小于该字节数的响应不保存
    pub min_bytes: u64,
}

impl Default for SaveConfig {
    fn default() -> Self {
        Self {
            dir: String::from("saved"),
            subdir_from_url_parent: true,
            subdir_from_host: false,
            name_template: String::from("<filename>.<ext>"),
            sanitize_dir: true,
            sanitize_file: true,
            on_exists: OnExists::Rename,
            min_bytes: 0,
        }
    }
}

/// 一条规则。规则之间是 OR 关系：命中第一条后不再检查后续规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub name: String,
    pub enabled: bool,
    pub matched: RuleMatch,
    pub save: SaveConfig,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            name: String::from("新规则"),
            enabled: true,
            matched: RuleMatch {
                host: MatchField::new(true, &[]),
                host_fuzzy: false,
                url_prefix: MatchField::new(false, &[]),
                url_suffix: MatchField::new(true, &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".avif"]),
                url_contains: MatchField::new(false, &[]),
            },
            save: SaveConfig::default(),
        }
    }
}

/// 进程内代理的启动参数。对应 proxelar 的真实 CLI/ProxyConfig。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    /// forward / reverse / socks5
    pub mode: String,
    pub addr: String,
    pub port: u16,
    /// reverse 模式的目标 URL
    pub target: String,
    /// CA 证书与私钥目录（proxelar-ca.pem / proxelar-ca.key）
    pub ca_dir: String,
    /// 留空表示不使用上游代理
    pub upstream_proxy: String,
    /// USERNAME:PASSWORD
    pub upstream_auth: String,
    /// default / default+ca:PATH / ca-only:PATH / insecure
    pub upstream_trust: String,
    /// free 或字节数（单条 body 捕获上限）
    pub body_capture_limit: String,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            mode: String::from("forward"),
            addr: String::from("127.0.0.1"),
            port: 8080,
            target: String::new(),
            ca_dir: String::from("state"),
            upstream_proxy: String::new(),
            upstream_auth: String::new(),
            upstream_trust: String::from("default"),
            body_capture_limit: String::from("2097152"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupConfig {
    /// 后台会话数据（SessionRecorder）自动清理开关
    pub backend_auto: bool,
    /// 后台会话数据清理间隔（秒）
    pub backend_interval_seconds: u64,
    /// 界面流量表最多缓存条数（超出淘汰最旧）
    pub ui_max_rows: usize,
}

impl Default for CleanupConfig {
    fn default() -> Self {
        Self {
            backend_auto: true,
            backend_interval_seconds: 60,
            ui_max_rows: 500,
        }
    }
}

/// 「不搜索二进制流」的判定特征，三项都可编辑（逗号或分号分隔）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinaryConfig {
    /// Content-Type 主类型前缀，如 image/、audio/
    pub mime_major: String,
    /// Content-Type 包含的关键字，如 octet-stream、zip
    pub mime_contains: String,
    /// URL 路径扩展名，如 exe、zip、gif
    pub extensions: String,
}

impl Default for BinaryConfig {
    fn default() -> Self {
        Self {
            mime_major: String::from("image/, audio/, video/, font/"),
            mime_contains: String::from("octet-stream, zip, pdf, exe, msdownload"),
            extensions: String::from(
                "exe, dll, zip, rar, 7z, gz, tar, bin, pdf, gif, jpg, jpeg, png, webp, avif, ico, bmp, mp3, mp4, woff, woff2, ttf, eot",
            ),
        }
    }
}

impl BinaryConfig {
    fn items(text: &str) -> Vec<String> {
        text.split([',', ';'])
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// mime 为响应 Content-Type（可带参数），path 为 URL 路径或绝对 URI。
    pub fn is_binary(&self, mime: &str, path: &str) -> bool {
        let m = mime.split(';').next().unwrap_or(mime).trim().to_ascii_lowercase();
        if Self::items(&self.mime_major)
            .iter()
            .any(|prefix| !prefix.is_empty() && m.starts_with(prefix))
        {
            return true;
        }
        if Self::items(&self.mime_contains)
            .iter()
            .any(|needle| !needle.is_empty() && m.contains(needle))
        {
            return true;
        }
        let ext = path
            .split(['?', '#'])
            .next()
            .unwrap_or(path)
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        !ext.is_empty() && Self::items(&self.extensions).iter().any(|e| *e == ext)
    }
}

/// 界面布局偏好。放进 config.json，避免改了高度 / 比例后重启又回到默认值。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    /// 下方详情面板高度（像素）
    #[serde(default = "default_detail_height")]
    pub detail_height: f32,
    /// Req / Res 宽度比例（Req 占比）
    #[serde(default = "default_req_res_ratio")]
    pub req_res_ratio: f32,
    /// 长文本按窗口换行（true）或横向滚动（false）
    #[serde(default = "default_text_wrap")]
    pub text_wrap: bool,
    /// 点 X 关闭时最小化到系统托盘（false 则直接退出程序）
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
    /// ImageView 缩放模式：0=适应高宽 1=适应高 2=适应宽 3=50% 4=100% 5=200%
    #[serde(default = "default_image_zoom")]
    pub image_zoom: u8,
    /// 窗口状态：位置、大小、最大化（与其余界面偏好一起存于 config.json）
    #[serde(default)]
    pub window: WindowState,
}

fn default_image_zoom() -> u8 {
    0
}

/// 窗口状态：位置、大小、最大化。作为 `ui.window` 存于 config.json。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowState {
    /// 窗口左上角 x（逻辑像素）。None 表示未记录，用居中。
    #[serde(default)]
    pub x: Option<f32>,
    #[serde(default)]
    pub y: Option<f32>,
    /// 内容区大小（逻辑像素）
    #[serde(default = "default_win_w")]
    pub width: f32,
    #[serde(default = "default_win_h")]
    pub height: f32,
    /// 是否最大化
    #[serde(default)]
    pub maximized: bool,
}

fn default_win_w() -> f32 {
    1280.0
}

fn default_win_h() -> f32 {
    820.0
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: default_win_w(),
            height: default_win_h(),
            maximized: false,
        }
    }
}

fn default_detail_height() -> f32 {
    300.0
}

fn default_req_res_ratio() -> f32 {
    0.5
}

fn default_text_wrap() -> bool {
    true
}

fn default_close_to_tray() -> bool {
    false
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            detail_height: default_detail_height(),
            req_res_ratio: default_req_res_ratio(),
            text_wrap: default_text_wrap(),
            close_to_tray: default_close_to_tray(),
            image_zoom: default_image_zoom(),
            window: WindowState::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub proxy: ProxyConfig,
    pub cleanup: CleanupConfig,
    pub rules: Vec<Rule>,
    /// 旧 config.json 没有该字段时用默认值补齐
    #[serde(default)]
    pub binary: BinaryConfig,
    /// 详情面板 body 摘要上限（KB）
    #[serde(default)]
    pub body_limits: BodyLimits,
    /// 详情面板布局偏好
    #[serde(default)]
    pub ui: UiConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            proxy: ProxyConfig::default(),
            cleanup: CleanupConfig::default(),
            rules: vec![Rule::default()],
            binary: BinaryConfig::default(),
            body_limits: BodyLimits::default(),
            ui: UiConfig::default(),
        }
    }
}

/// 流量表中的一行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowRow {
    /// 引擎内部的唯一 id
    pub id: u64,
    /// 界面显示的顺序号，0..=i32::MAX 循环
    #[serde(default)]
    pub seq: i32,
    pub time: String,
    pub method: String,
    /// 完整请求 URL（含 scheme/authority/query），供右键复制使用
    #[serde(default)]
    pub url: String,
    pub host: String,
    pub path: String,
    pub status: u16,
    pub mime: String,
    pub size: u64,
    /// 命中的规则名；未命中存图规则时为 "-"
    pub rule: String,
    /// 是否成功落盘
    pub saved: bool,
    /// 请求头文本摘要（用于详情与查询）
    #[serde(default)]
    pub req_headers: String,
    /// 请求体文本摘要（二进制为空）
    #[serde(default)]
    pub req_body: String,
    /// 响应头文本摘要
    #[serde(default)]
    pub res_headers: String,
    /// 响应体文本摘要（二进制为空，按 res_body_kb 截断）
    #[serde(default)]
    pub res_body: String,
    /// content-encoding 解压后的响应体文本摘要；无压缩时与 res_body 相同
    #[serde(default)]
    pub res_decompressed_body: String,
    /// 响应体是否为 JSON，以及格式化后的文本（非 JSON 为空）
    #[serde(default)]
    pub res_json: String,
    /// 图片原始字节（仅 image/*，有上限），供 ImageView 预览；不写入 state
    #[serde(skip)]
    pub image_bytes: Vec<u8>,
    /// content-encoding 原值（gzip / br / deflate …）
    #[serde(default)]
    pub content_encoding: String,
    /// exe / zip / 图片等二进制流，查询时可选排除
    #[serde(default)]
    pub binary: bool,
}

/// 详情面板的 body 摘要上限（KB），防止大 body 把界面渲染卡住。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodyLimits {
    pub req_body_kb: u64,
    pub res_body_kb: u64,
}

impl Default for BodyLimits {
    fn default() -> Self {
        Self {
            req_body_kb: 2048,
            res_body_kb: 2048,
        }
    }
}

/// 最近保存列表中的一条。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveRecord {
    pub time: String,
    pub id: u64,
    pub host: String,
    pub path: String,
    pub rule: String,
}

/// 持久化状态：mitt-state.json。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppState {
    pub saved_total: u64,
    pub last_saved: Option<String>,
    pub last_cleanup: Option<String>,
    pub cleanup_count: u64,
    /// 最近保存记录，只保留最近 100 条，最早的在最前面
    pub recent: Vec<SaveRecord>,
    /// 与 config.rules 下标对应的命中计数
    pub hits: Vec<u64>,
    /// 每条规则的末次命中时间
    pub last_hits: Vec<Option<String>>,
}
