//! CPUI 三页签界面：流量 / 规则 / 日志。

use crate::config;
use crate::model::{AppConfig, AppState, BinaryConfig, BodyLimits, FlowRow, OnExists, Rule};
use crate::proxy::{EngineEvent, EngineHandle};
use crate::util;
use cpui::{Align, App, Color, IconName, Scrollbar, Sizing, Sort, TableColumn, Ui};
use std::cmp::Ordering;
use std::collections::VecDeque;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

/// 流量表序号循环上限：0..=i32::MAX（到 int32 最大值才重置）。
const FLOW_SEQ_MAX: i32 = i32::MAX;

/// 详情面板高度范围与收起时的窄带高度。
const DETAIL_MIN_HEIGHT: f32 = 140.0;
const DETAIL_MAX_HEIGHT: f32 = 1600.0;
const DETAIL_COLLAPSED_HEIGHT: f32 = 32.0;
const DETAIL_COLLAPSED_MIN: f32 = 28.0;

/// 查询着色预设色。
const FIND_COLOR_PRESETS: [Color; 5] = [
    Color::hex(0xffd54f), // 黄
    Color::hex(0xef5350), // 红
    Color::hex(0x66bb6a), // 绿
    Color::hex(0x42a5f5), // 蓝
    Color::hex(0xab47bc), // 紫
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Traffic,
    Rules,
    Log,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Traffic => "流量",
            Tab::Rules => "规则",
            Tab::Log => "日志",
        }
    }
}

/// 编辑中的规则副本（避免直接改 config，保存时才提交）。
#[derive(Clone)]
struct RuleDraft {
    rule: Rule,
    host_text: String,
    prefix_text: String,
    suffix_text: String,
    contains_text: String,
    min_bytes_text: String,
}

impl RuleDraft {
    fn from(rule: &Rule) -> Self {
        Self {
            rule: rule.clone(),
            host_text: rule.matched.host.values.join(", "),
            prefix_text: rule.matched.url_prefix.values.join(", "),
            suffix_text: rule.matched.url_suffix.values.join(", "),
            contains_text: rule.matched.url_contains.values.join(", "),
            min_bytes_text: rule.save.min_bytes.to_string(),
        }
    }
    fn commit_text(&mut self) {
        self.rule.matched.host.values = split_values(&self.host_text);
        self.rule.matched.url_prefix.values = split_values(&self.prefix_text);
        self.rule.matched.url_suffix.values = split_values(&self.suffix_text);
        self.rule.matched.url_contains.values = split_values(&self.contains_text);
        self.rule.save.min_bytes = self.min_bytes_text.trim().parse().unwrap_or(0);
    }
}

fn split_values(text: &str) -> Vec<String> {
    text.split([',', ';'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把响应字节解码成可显示的位图：PNG 内置，JPEG/WebP 由 cpui feature 提供。
fn decode_image(bytes: &[u8]) -> Option<cpui::Bitmap> {
    if bytes.is_empty() {
        return None;
    }
    if let Ok(bmp) = cpui::Bitmap::from_png(bytes) {
        return Some(bmp);
    }
    if let Ok(bmp) = cpui::Bitmap::from_jpeg(bytes) {
        return Some(bmp);
    }
    cpui::Bitmap::from_webp(bytes).ok()
}

/// Fiddler 风格查询条件。
#[derive(Debug, Clone)]
struct FindFilter {
    keyword: String,
    header: bool,
    req: bool,
    res: bool,
    /// 搜索 content-encoding 解压后的响应体与格式化 JSON
    res_decompressed: bool,
    exclude_binary: bool,
    only_matches: bool,
    /// 是否给命中行着色（可用「清除着色」单独关掉，不影响过滤条件）
    highlight: bool,
    /// 命中行背景色，可由拾色器自定义
    color: Color,
    /// 二进制判定的三个特征（可编辑文本，逗号/分号分隔）
    binary_major: String,
    binary_contains: String,
    binary_ext: String,
}

impl FindFilter {
    /// 把三个文本字段组成可保存 / 可下发的配置。
    fn binary_config(&self) -> BinaryConfig {
        BinaryConfig {
            mime_major: self.binary_major.clone(),
            mime_contains: self.binary_contains.clone(),
            extensions: self.binary_ext.clone(),
        }
    }
    /// 用当前三个特征覆盖文本字段（「默认」按钮）。
    fn set_binary_config(&mut self, b: &BinaryConfig) {
        self.binary_major = b.mime_major.clone();
        self.binary_contains = b.mime_contains.clone();
        self.binary_ext = b.extensions.clone();
    }
}

impl Default for FindFilter {
    fn default() -> Self {
        Self {
            keyword: String::new(),
            header: false,
            req: false,
            res: false,
            res_decompressed: false,
            exclude_binary: false,
            only_matches: false,
            highlight: true,
            color: Color::hex(0xffd54f), // 柔和黄色
            binary_major: BinaryConfig::default().mime_major,
            binary_contains: BinaryConfig::default().mime_contains,
            binary_ext: BinaryConfig::default().extensions,
        }
    }
}

impl FindFilter {
    fn keyword_hit(&self, row: &FlowRow, needle: &str) -> bool {
        let mut scoped = false;
        if self.header {
            scoped = true;
            if row.req_headers.to_lowercase().contains(needle)
                || row.res_headers.to_lowercase().contains(needle)
            {
                return true;
            }
        }
        if self.req {
            scoped = true;
            if row.req_headers.to_lowercase().contains(needle)
                || row.req_body.to_lowercase().contains(needle)
                || row.host.to_lowercase().contains(needle)
                || row.path.to_lowercase().contains(needle)
            {
                return true;
            }
        }
        if self.res {
            scoped = true;
            if row.res_headers.to_lowercase().contains(needle)
                || row.res_body.to_lowercase().contains(needle)
                || row.mime.to_lowercase().contains(needle)
            {
                return true;
            }
        }
        if self.res_decompressed {
            scoped = true;
            // 解压后的响应体与格式化 JSON（gzip/br 场景真实内容在这里，res_body 是压缩乱码）
            if row.res_decompressed_body.to_lowercase().contains(needle)
                || row.res_json.to_lowercase().contains(needle)
            {
                return true;
            }
        }
        if !scoped {
            return row.host.to_lowercase().contains(needle)
                || row.path.to_lowercase().contains(needle)
                || row.method.to_lowercase().contains(needle)
                || row.rule.to_lowercase().contains(needle);
        }
        false
    }

    /// 是否满足「仅显示命中」的过滤条件。
    fn passes(&self, row: &FlowRow) -> bool {
        // 完全按界面里当前的三项特征判定，改完立即生效（不依赖后端打的 row.binary 标记）
        if self.exclude_binary && self.binary_config().is_binary(&row.mime, &row.path) {
            return false;
        }
        if !self.only_matches {
            return true;
        }
        let needle = self.keyword.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.keyword_hit(row, &needle)
    }

    /// 是否给这一行着色（不隐藏行）。
    fn highlighted(&self, row: &FlowRow) -> bool {
        if !self.highlight {
            return false;
        }
        let needle = self.keyword.trim().to_lowercase();
        if needle.is_empty() {
            return false;
        }
        self.keyword_hit(row, &needle)
    }
}

/// 规则表格里的只读快照。
struct RuleView {
    enabled: bool,
    name: String,
    hits: u64,
    summary: String,
    dir: String,
}

pub struct MitmApp {
    cfg: AppConfig,
    drafts: Vec<RuleDraft>,
    state: Arc<Mutex<AppState>>,
    evt_rx: Receiver<EngineEvent>,
    engine: Option<EngineHandle>,
    engine_thread: Option<std::thread::JoinHandle<()>>,

    tab: Tab,
    status: String,
    running: bool,

    /// 流量表（界面缓存，最多 cfg.cleanup.ui_max_rows 条）
    flows: VecDeque<FlowRow>,
    /// 流量页快速过滤框
    search: String,
    /// 引擎事件分配的循环序号（0..i32::MAX）
    seq_counter: i32,
    /// 流量表当前选中的表内行号
    selected_row: Option<usize>,
    /// 选中的流量 id（跨排序/过滤保持稳定）
    selected_id: Option<u64>,
    /// 流量表排序状态
    flow_sort: Option<Sort>,

    /// Fiddler 风格查询
    find: FindFilter,
    find_draft: FindFilter,

    /// 详情面板是否收起（点向下按钮收起，点流量行再展开）
    detail_collapsed: bool,
    /// Req 详情当前 tab: 0=Header 1=Body
    req_tab: usize,
    /// Res 详情当前 tab: 0=Header 1=Body 2=Decompressed 3=JSON
    res_tab: usize,
    /// 详情 body 大小限制草稿（KB）
    body_limits_draft: BodyLimits,
    /// 详情设置弹窗里的「下方详情面板高度」草稿（像素）
    detail_height_draft: f32,
    /// 下方详情面板高度（像素，鼠标拖动分隔条写回同一字段）
    detail_height: f32,
    /// 详情设置弹窗里高度的文本输入（避免数字输入的步进按钮误触）
    detail_height_text: String,
    /// Req / Res 宽度分割比草稿（Req 占比，0.05..0.95）
    req_res_ratio_draft: f32,
    /// 详情设置弹窗里分割比的文本输入
    req_res_ratio_text: String,
    /// 详情设置的输入错误提示
    detail_settings_error: String,
    /// Req / Res 宽度分割比（Req 占比）
    req_res_ratio: f32,
    /// 长文本超出时按窗口换行（true）还是走横向滚动条（false）
    text_wrap: bool,
    text_wrap_draft: bool,
    /// 当前选中行的解码图片缓存（避免每帧解码）
    image_cache_key: Option<u64>,
    image_cache: Option<cpui::Bitmap>,
    /// ImageView 缩放模式：0=适应宽度 1=原始1:1 2=放大200% 3=缩小50%
    image_zoom: u8,
    /// 方案C：当前已「提交渲染完整正文」的选中 id。
    /// 选中新行时先渲染轻量占位，下一帧才渲染完整 body，把大文本的排版卡顿
    /// 从点击瞬间挪到下一帧。这里记录的是"已经渲染过完整正文的 id"。
    detail_body_ready_id: Option<u64>,

    /// 规则页选中的规则下标（指向 drafts）
    selected_rule: usize,
    /// 规则表当前选中的表内行号
    selected_rule_row: Option<usize>,
    /// 规则表排序状态
    rule_sort: Option<Sort>,
    /// 双击后正在编辑的规则下标
    editing_rule: Option<usize>,

    /// 设置弹窗里的代理参数草稿
    proxy_draft: crate::model::ProxyConfig,
    cleanup_draft: crate::model::CleanupConfig,
    /// CPUI 唤醒器：引擎每发一条事件就 wake，让 update() 去 drain。
    ui_waker: Option<cpui::Waker>,
    /// 设置里 CA 验证结果
    ca_verify_result: String,
    /// 启动失败弹窗：完整错误文本
    start_error: String,
    /// 启动失败时诊断出的端口占用进程
    start_error_procs: Vec<crate::sysinfo::PortProcess>,
    /// 强制结束进程的操作结果提示
    start_error_action: String,
    /// 事件循环里请求打开启动失败弹窗（ui() 中消费）
    pending_open_start_error: bool,

    /// 上次保存的窗口状态（position/size/maximized）
    win_state: crate::model::WindowState,
    /// 是否已经恢复过窗口状态（首帧恢复一次）
    win_restored: bool,

    /// 系统托盘图标；托盘菜单事件从这里取。
    tray: Option<crate::tray::TrayIcon>,
    /// 点 X 是否最小化到托盘（来自设置里的「关闭到托盘」）。
    close_to_tray: bool,
    /// 设置弹窗里的「关闭到托盘」草稿。
    close_to_tray_draft: bool,
    /// close_requested 里拦截到 X 后，下一帧在 update 中隐藏窗口。
    pending_hide: bool,
}

impl MitmApp {
    pub fn new(cfg: AppConfig, state: AppState, evt_rx: Receiver<EngineEvent>) -> Self {
        let drafts = cfg.rules.iter().map(RuleDraft::from).collect();
        let proxy_draft = cfg.proxy.clone();
        let cleanup_draft = cfg.cleanup.clone();
        let body_limits_draft = cfg.body_limits.clone();
        let ui_cfg = cfg.ui.clone();
        let win_state = ui_cfg.window.clone();
        Self {
            cfg,
            drafts,
            state: Arc::new(Mutex::new(state)),
            evt_rx,
            engine: None,
            engine_thread: None,
            tab: Tab::Traffic,
            status: String::from("未启动"),
            running: false,
            flows: VecDeque::new(),
            search: String::new(),
            seq_counter: 0,
            selected_row: None,
            selected_id: None,
            flow_sort: None,
            find: FindFilter::default(),
            find_draft: FindFilter::default(),
            detail_collapsed: false,
            req_tab: 1,
            res_tab: 1,
            body_limits_draft,
            detail_height_draft: ui_cfg.detail_height.clamp(DETAIL_MIN_HEIGHT, DETAIL_MAX_HEIGHT),
            detail_height: ui_cfg.detail_height.clamp(DETAIL_MIN_HEIGHT, DETAIL_MAX_HEIGHT),
            detail_height_text: format!(
                "{:.0}",
                ui_cfg.detail_height.clamp(DETAIL_MIN_HEIGHT, DETAIL_MAX_HEIGHT)
            ),
            req_res_ratio_draft: ui_cfg.req_res_ratio.clamp(0.05, 0.95),
            req_res_ratio_text: format!("{:.2}", ui_cfg.req_res_ratio.clamp(0.05, 0.95)),
            detail_settings_error: String::new(),
            req_res_ratio: ui_cfg.req_res_ratio.clamp(0.05, 0.95),
            text_wrap: ui_cfg.text_wrap,
            text_wrap_draft: ui_cfg.text_wrap,
            image_cache_key: None,
            image_cache: None,
            image_zoom: ui_cfg.image_zoom.clamp(0, 5),
            detail_body_ready_id: None,
            selected_rule: 0,
            selected_rule_row: None,
            rule_sort: None,
            editing_rule: None,
            proxy_draft,
            cleanup_draft,
            ui_waker: None,
            ca_verify_result: String::new(),
            start_error: String::new(),
            start_error_procs: Vec::new(),
            start_error_action: String::new(),
            pending_open_start_error: false,
            win_state,
            win_restored: false,
            tray: match crate::tray::TrayIcon::new() {
                Ok(t) => Some(t),
                Err(e) => {
                    eprintln!("托盘图标创建失败: {e}");
                    None
                }
            },
            close_to_tray: ui_cfg.close_to_tray,
            close_to_tray_draft: ui_cfg.close_to_tray,
            pending_hide: false,
        }
    }

    /// 从后台 drain 事件到界面状态。
    fn drain_events(&mut self) {
        while let Ok(evt) = self.evt_rx.try_recv() {
            match evt {
                EngineEvent::Flow(mut row) => {
                    row.seq = self.seq_counter;
                    // 递增到 i32::MAX 后回绕到 0；正常抓包几乎不会触发重置。
                    self.seq_counter = if self.seq_counter >= FLOW_SEQ_MAX {
                        0
                    } else {
                        self.seq_counter + 1
                    };
                    self.flows.push_back(row);
                    let max = self.cfg.cleanup.ui_max_rows.max(1);
                    while self.flows.len() > max {
                        self.flows.pop_front();
                    }
                }
                EngineEvent::State => {}
                EngineEvent::Cleaned(_) => {}
                EngineEvent::Status(s) => {
                    self.status = s;
                }
                EngineEvent::StartFailed(msg) => {
                    self.status = format!("启动失败: {msg}");
                    self.running = false;
                    self.start_error = msg;
                    self.start_error_action.clear();
                    // 诊断占用当前监听端口的进程（端口占用是最常见的启动失败原因）
                    let port = self.cfg.proxy.port;
                    self.start_error_procs = crate::sysinfo::find_listeners(port);
                    self.pending_open_start_error = true;
                }
                EngineEvent::Stopped => {
                    self.running = false;
                    if let Some(t) = self.engine_thread.take() {
                        let _ = t.join();
                    }
                    self.engine = None;
                }
            }
        }
    }

    fn start_proxy(&mut self) {
        if self.running {
            return;
        }
        self.commit_rules();
        let cfg = self.cfg.clone();
        let (evt_tx, evt_rx) = std::sync::mpsc::channel::<EngineEvent>();
        self.evt_rx = evt_rx;
        let waker = self
            .ui_waker
            .clone()
            .unwrap_or_else(|| cpui::Waker::new(|| {}));
        let sink = crate::proxy::EventSink::new(evt_tx, waker);
        match crate::proxy::start_engine(cfg, Arc::clone(&self.state), sink) {
            Ok((thread, handle)) => {
                self.engine_thread = Some(thread);
                self.engine = Some(handle);
                self.running = true;
                self.status = String::from("正在启动…");
            }
            Err(e) => {
                self.status = format!("启动失败: {e}");
            }
        }
    }

    fn stop_proxy(&mut self) {
        if let Some(h) = &self.engine {
            h.stop();
        }
        self.status = String::from("正在停止…");
    }

    fn clean_ui_data(&mut self) {
        self.flows.clear();
        self.selected_id = None;
        self.selected_row = None;
    }

    fn commit_rules(&mut self) {
        for d in &mut self.drafts {
            d.commit_text();
        }
        self.cfg.rules = self.drafts.iter().map(|d| d.rule.clone()).collect();
        if let Ok(mut s) = self.state.lock() {
            while s.hits.len() < self.cfg.rules.len() {
                s.hits.push(0);
            }
            while s.last_hits.len() < self.cfg.rules.len() {
                s.last_hits.push(None);
            }
        }
    }

    fn save_all(&mut self) {
        self.commit_rules();
        self.cfg.ui.window = self.win_state.clone();
        let _ = config::save_config(&self.cfg);
    }

    /// 把运行时采集的窗口状态写回配置并落盘到 config.json。
    fn persist_window_state(&mut self) {
        self.cfg.ui.window = self.win_state.clone();
        let _ = config::save_config(&self.cfg);
    }

    // ---------- 顶部状态条 ----------
    fn top_bar(&mut self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        ui.row()
            .w_fill()
            .gap(12)
            .px(14)
            .py(10)
            .bg(t.surface)
            .bordered()
            .rounded_lg()
            .children(|ui| {
                // 品牌标识
                ui.icon(IconName::Globe).text_color(t.accent);
                ui.title("MITM 抓包工具");
                ui.vertical_separator();
                // 运行状态：徽章直观区分停止 / 运行；详细状态仅在有意义时补充显示
                if self.running {
                    ui.badge("运行中").success().icon(IconName::Play);
                    if self.status != "正在启动…" {
                        ui.text(&self.status).muted().text_sm();
                    }
                } else {
                    ui.badge("未启动").icon(IconName::Pause);
                    if self.status != "未启动" {
                        ui.text(&self.status).muted().text_sm();
                    }
                }

                ui.spacer();

                if self.running {
                    if ui.button("停止").icon(IconName::Stop).danger().clicked() {
                        self.stop_proxy();
                    }
                } else if ui.button("启动").icon(IconName::Play).primary().clicked() {
                    self.start_proxy();
                }
                if ui.button("设置").icon(IconName::Gear).clicked() {
                    self.proxy_draft = self.cfg.proxy.clone();
                    self.cleanup_draft = self.cfg.cleanup.clone();
                    ui.open_dialog("settings");
                }
            });
    }

    // ---------- 页签 ----------
    fn tabs(&mut self, ui: &mut Ui<'_>) {
        // 分段式页签：选中项用强调色填充，其余为幽灵按钮，带图标。
        let t = ui.theme();
        ui.row()
            .w_fill()
            .gap(6)
            .px(4)
            .py(3)
            .bg(t.muted)
            .rounded(t.radius)
            .children(|ui| {
                for tab in [Tab::Traffic, Tab::Rules, Tab::Log] {
                    let active = self.tab == tab;
                    let icon = match tab {
                        Tab::Traffic => IconName::List,
                        Tab::Rules => IconName::Filter,
                        Tab::Log => IconName::Clock,
                    };
                    let btn = ui.button(tab.label()).icon(icon);
                    let btn = if active { btn.primary() } else { btn.ghost() };
                    if btn.clicked() {
                        self.tab = tab;
                    }
                }
            });
    }

    /// 流量表右键菜单：把选中行的 URL / 请求 / 响应以多种形式复制到剪贴板。
    /// 在 `.first()` 闭包结束后调用，传入 table 的 Response 作为菜单锚点。
    fn flow_context_menu(&mut self, ui: &mut Ui<'_>, table: &cpui::Response) {
        let Some(id) = self.selected_id else { return; };
        let Some(r) = self.flows.iter().find(|x| x.id == id).cloned() else {
            return;
        };

        // 完整 URL：新数据用保存的 url（含 query），旧数据回退到 host+path。
        let url = if r.url.is_empty() {
            format!("https://{}{}", r.host, r.path)
        } else {
            r.url.clone()
        };
        // 原文：请求行/状态行 + 头 + 空行 + 体。headers_text 每行已带 \n。
        let req_raw = format!("{} {} HTTP/1.1\n{}\n{}", r.method, url, r.req_headers, r.req_body);
        let res_raw = format!("HTTP/1.1 {}\n{}\n{}", r.status, r.res_headers, r.res_body);
        let everything = format!("{}\n{}\n{}", req_raw, "- - - - - - - - - - - -", res_raw);
        let summary = format!(
            "#{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.seq, r.time, r.method, r.host, r.path, r.status, r.mime,
            util::format_size(r.size), r.rule
        );

        ui.context_menu(table).children(|ui| {
            ui.menu_label("定位");
            if ui.menu_item("复制 URL").icon(IconName::Globe).clicked() {
                ui.copy_text(&url);
            }
            if ui.menu_item("复制 Host").icon(IconName::Globe).clicked() {
                ui.copy_text(&r.host);
            }
            if ui.menu_item("复制 路径").icon(IconName::Link).clicked() {
                ui.copy_text(&r.path);
            }

            ui.menu_separator();
            ui.menu_label("Request");
            if ui.menu_item("复制 请求头").icon(IconName::Clipboard).clicked() {
                ui.copy_text(&r.req_headers);
            }
            if ui.menu_item("复制 请求体").icon(IconName::Clipboard).clicked() {
                ui.copy_text(&r.req_body);
            }
            if ui.menu_item("复制 请求原文 (Raw)").icon(IconName::Code).clicked() {
                ui.copy_text(&req_raw);
            }

            ui.menu_separator();
            ui.menu_label("Response");
            if ui.menu_item("复制 响应头").icon(IconName::Clipboard).clicked() {
                ui.copy_text(&r.res_headers);
            }
            if ui.menu_item("复制 响应体").icon(IconName::Clipboard).clicked() {
                ui.copy_text(&r.res_body);
            }
            if ui.menu_item("复制 解压后响应体")
                .icon(IconName::ClipboardCheck)
                .disabled(r.res_decompressed_body.is_empty())
                .clicked()
            {
                ui.copy_text(&r.res_decompressed_body);
            }
            if ui.menu_item("复制 格式化 JSON")
                .icon(IconName::Braces)
                .disabled(r.res_json.is_empty())
                .clicked()
            {
                ui.copy_text(&r.res_json);
            }
            if ui.menu_item("复制 响应原文 (Raw)").icon(IconName::Code).clicked() {
                ui.copy_text(&res_raw);
            }

            ui.menu_separator();
            if ui.menu_item("复制 整行摘要").icon(IconName::List).clicked() {
                ui.copy_text(&summary);
            }
            if ui.menu_item("复制 全部 (请求+响应)").icon(IconName::Copy).clicked() {
                ui.copy_text(&everything);
            }
        });
    }

    // ---------- 流量页 ----------
    fn traffic_page(&mut self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        // 工具条
        ui.row().w_fill().gap(8).py(2).children(|ui| {
            ui.text_input(&mut self.search)
                .placeholder("快速过滤：host / path / saved:yes")
                .icon(IconName::Search);
            if ui.button("查询").icon(IconName::Filter).clicked() {
                self.find_draft = self.find.clone();
                ui.open_dialog("find");
            }
            if ui.button("清除着色")
                .icon(IconName::EyeOff)
                .small()
                .clicked()
            {
                self.find.highlight = false;
                self.find_draft.highlight = false;
            }
            if ui.button("清屏").icon(IconName::Trash).small().clicked() {
                self.clean_ui_data();
            }
            ui.spacer();
            ui.badge(format!("{} 条", self.flows.len())).tone(cpui::Tone::Neutral);
            ui.text(format_args!("缓存上限 {}", self.cfg.cleanup.ui_max_rows))
                .muted()
                .text_sm();
        });

        // 快速过滤 + 查询过滤
        let quick = self.search.trim().to_lowercase();
        let saved_only = quick == "saved:yes";
        let find = self.find.clone();
        let mut rows: Vec<FlowRow> = self
            .flows
            .iter()
            .filter(|r| {
                if saved_only && !r.saved {
                    return false;
                }
                if !saved_only && !quick.is_empty() {
                    let hit = r.host.to_lowercase().contains(&quick)
                        || r.path.to_lowercase().contains(&quick)
                        || r.method.to_lowercase().contains(&quick);
                    if !hit {
                        return false;
                    }
                }
                find.passes(r)
            })
            .cloned()
            .collect();

        if let Some(sort) = self.flow_sort {
            rows.sort_by(|a, b| {
                let ord = match sort.column {
                    0 => a.seq.cmp(&b.seq),
                    1 => a.time.cmp(&b.time),
                    2 => a.method.cmp(&b.method),
                    3 => a.host.cmp(&b.host),
                    4 => a.path.cmp(&b.path),
                    5 => a.status.cmp(&b.status),
                    6 => a.mime.cmp(&b.mime),
                    7 => a.size.cmp(&b.size),
                    8 => a.rule.cmp(&b.rule),
                    9 => a.saved.cmp(&b.saved),
                    _ => Ordering::Equal,
                };
                sort.order(ord)
            });
        }

        // 把稳定的 id 选择映射回当前表内行号
        self.selected_row = self
            .selected_id
            .and_then(|id| rows.iter().position(|r| r.id == id));

        let columns = [
            TableColumn::new("#").w(46).sortable(),
            TableColumn::new("时间").w(165).sortable(),
            TableColumn::new("方法").w(56).sortable(),
            TableColumn::new("Host").w(180).sortable(),
            TableColumn::new("路径").w_fill().sortable(),
            TableColumn::new("状态").w(52).sortable(),
            TableColumn::new("类型").w(110).sortable(),
            TableColumn::new("大小").w(76).align(Align::End).sortable(),
            TableColumn::new("规则").w(110).sortable(),
            TableColumn::new("存").w(30).sortable(),
        ];

        let mut table_hit: Option<usize> = None;
        let mut activated_row: Option<usize> = None;
        let mut open_detail_settings = false;
        let mut toggle_clicked = false;
        // 右键菜单要在 .first() 闭包结束后、借用释放后才能挂，
        // 用 Copy 的 Response 把 table 的可点击区域传出闭包。
        let mut table_response: Option<cpui::Response> = None;

        // 收起时只给标题栏留一条窄带；展开时才用保存的 detail_height。
        // 这样按钮的效果立即可见，也不会把保存的高度覆盖成收起后的窄带高度。
        let collapsed_before = self.detail_collapsed;
        let mut pane_height = if collapsed_before {
            DETAIL_COLLAPSED_HEIGHT
        } else {
            self.detail_height
        };
        let pane_min = if collapsed_before {
            DETAIL_COLLAPSED_MIN
        } else {
            DETAIL_MIN_HEIGHT
        };

        // 方案C：本帧渲染详情用的 id 快照（表格点击在渲染之后才更新 selected_id）。
        // 选中 id 变化时，本帧先画占位，下一帧才提交完整正文，避免点击瞬间排版大文本卡顿。
        let render_id = self.selected_id;
        let body_ready = render_id.is_some() && self.detail_body_ready_id == render_id;

        // 可拖动分隔条：上=流量表，下=详情面板。size_second 让像素值就是「下方面板高度」，
        // 鼠标拖动写回 pane_height；展开状态下同步回 detail_height。
        ui.resizable(&mut pane_height)
            .vertical()
            .size_second()
            .min(pane_min)
            .min_rest(120.0)
            .first(|ui| {
                let table = ui
                    .table(&columns, rows.len())
                    .row_height(24)
                    .h_fill()
                    .selected(&mut self.selected_row)
                    .sort(&mut self.flow_sort)
                    .show(|row, i| {
                        let r = &rows[i];
                        // 只对查询命中行垫底色；其它行保持透明，让 table 自身的
                        // hover / 选中高亮正常透出，不破坏交互反馈。
                        let tint = if find.highlighted(r) {
                            Some(t.background.mix(find.color, 0.35))
                        } else {
                            None
                        };
                        // 整行着色：table 只暴露逐格渲染，没有自定义整行背景的 API，
                        // 因此每一格都垫一层同样底色的 row，合起来就是整行统一着色。
                        // end=true 的格子额外 justify_end()，保留「大小」列的右对齐。
                        let paint = |row: &mut cpui::TableRow<'_, '_>, end: bool, f: &mut dyn FnMut(&mut Ui<'_>)| {
                            row.cell(|ui| {
                                let mut line = ui.row().w_fill();
                                if let Some(bg) = tint {
                                    line = line.bg(bg);
                                }
                                if end {
                                    line.justify_end().children(|ui| f(ui));
                                } else {
                                    line.children(|ui| f(ui));
                                }
                            });
                        };
                        paint(row, false, &mut |ui| { ui.text(r.seq).tabular_nums(true); });
                        paint(row, false, &mut |ui| { ui.text(&r.time).muted().text_sm(); });
                        paint(row, false, &mut |ui| { ui.text(&r.method).font_semibold(); });
                        paint(row, false, &mut |ui| { ui.text(&r.host); });
                        paint(row, false, &mut |ui| { ui.text(&r.path).truncate(); });
                        let status_color = if (200..300).contains(&r.status) {
                            t.success
                        } else if (300..400).contains(&r.status) {
                            t.accent
                        } else if (400..500).contains(&r.status) {
                            t.warning
                        } else {
                            t.danger
                        };
                        paint(row, false, &mut |ui| { ui.text(r.status).font_semibold().text_color(status_color); });
                        paint(row, false, &mut |ui| { ui.text(&r.mime).muted().text_sm(); });
                        paint(row, true, &mut |ui| { ui.text(util::format_size(r.size)).muted().text_sm(); });
                        paint(row, false, &mut |ui| { ui.text(&r.rule).muted().text_sm(); });
                        paint(row, false, &mut |ui| {
                            if r.saved {
                                ui.text("✓").text_color(t.accent);
                            } else {
                                ui.text("·").muted();
                            }
                        });
                    });
                activated_row = table.activated();
                if let Some(i) = activated_row.or_else(|| {
                    if table.changed() { self.selected_row } else { None }
                }) {
                    table_hit = Some(i);
                }
                table_response = Some(table.response());
            })
            .second(|ui| {
                let collapsed = self.detail_collapsed;
                ui.column()
                    .w_fill()
                    .h_fill()
                    .gap(if collapsed { 0 } else { 4 })
                    .children(|ui| {
                        // 收起时上下各放一个 spacer，把标题栏竖着居中，避免留白。
                        if collapsed {
                            ui.spacer();
                        }
                        // 详情区标题栏：设置 / 收起 都靠右
                        let dt = ui.theme();
                        ui.row().w_fill().gap(8).py(2).children(|ui| {
                            ui.icon(IconName::PanelBottom).text_color(dt.accent);
                            ui.text(if collapsed { "详情（已收起）" } else { "详情" })
                                .font_semibold()
                                .text_sm();
                            ui.spacer();
                            if ui.button("详情设置")
                                .icon(IconName::Gear)
                                .small()
                                .clicked()
                            {
                                open_detail_settings = true;
                            }
                            // 收起/展开必须是可切换的按钮，否则收起后无法再次展开
                            if collapsed {
                                if ui.button("展开")
                                    .icon(IconName::ChevronUp)
                                    .small()
                                    .clicked()
                                {
                                    self.detail_collapsed = false;
                                    toggle_clicked = true;
                                }
                            } else if ui.button("收起")
                                .icon(IconName::ChevronDown)
                                .small()
                                .clicked()
                            {
                                self.detail_collapsed = true;
                                toggle_clicked = true;
                            }
                        });
                        if collapsed {
                            ui.spacer();
                        } else if let Some(id) = self.selected_id {
                            if let Some(r) = self.flows.iter().find(|r| r.id == id).cloned() {
                                Self::flow_detail_panel(
                                    ui, &r, &mut self.req_tab, &mut self.res_tab,
                                    self.image_cache.as_ref(), self.req_res_ratio, self.text_wrap,
                                    body_ready, &mut self.image_zoom, self.detail_height,
                                );
                            } else {
                                ui.empty("暂无选中流量")
                                    .icon(IconName::Inbox)
                                    .description("点击上方流量表中的任意一行查看 Request / Response 详情");
                            }
                        } else {
                            ui.empty("暂无选中流量")
                                .icon(IconName::Inbox)
                                .description("点击上方流量表中的任意一行查看 Request / Response 详情");
                        }
                    });
            });

        // 展开状态下把拖动后的高度写回；收起/展开切换的那一帧不写，避免覆盖保存高度。
        if !collapsed_before {
            self.detail_height = pane_height;
            self.cfg.ui.detail_height = pane_height;
        }

        if let Some(i) = table_hit {
            if !toggle_clicked {
                let new_id = rows.get(i).map(|r| r.id);
                // 只有换了行或双击才自动展开；点「收起」后再点同一行不该立刻弹回来。
                if activated_row.is_some() || new_id != self.selected_id {
                    self.detail_collapsed = false;
                }
                self.selected_id = new_id;
            }
        }
        // 方案C：本帧若用旧 id 画了占位（或空选中变成新选中），把 ready 设为 null，
        // 让下一帧以"占位"负责新 id；再下一帧才提交完整正文。这样点击帧不 measure 大文本。
        if render_id != self.selected_id {
            self.detail_body_ready_id = None;
            ui.request_repaint();
        } else if self.selected_id.is_some() && self.detail_body_ready_id != self.selected_id {
            // 这一帧是新 id 的占位帧，下一帧提交完整正文。
            self.detail_body_ready_id = self.selected_id;
            ui.request_repaint();
        }
        // 选中行变化时解码一次图片，缓存避免每帧重解码
        let current_key = self.selected_id;
        if self.image_cache_key != current_key {
            self.image_cache_key = current_key;
            self.image_cache = current_key
                .and_then(|id| self.flows.iter().find(|r| r.id == id))
                .and_then(|r| decode_image(&r.image_bytes));
        }
        // 右键菜单挂在 table 的可点击区域上；必须在 resizable 闭包结束后调用。
        if let Some(table) = table_response {
            self.flow_context_menu(ui, &table);
        }
        if open_detail_settings {
            self.body_limits_draft = self.cfg.body_limits.clone();
            self.detail_height_draft = self.detail_height;
            self.req_res_ratio_draft = self.req_res_ratio;
            self.text_wrap_draft = self.text_wrap;
            self.detail_height_text = format!("{:.0}", self.detail_height);
            self.req_res_ratio_text = format!("{:.2}", self.req_res_ratio);
            self.detail_settings_error.clear();
            ui.open_dialog("detail_settings");
        }

        self.find_dialog(ui);
    }

    /// 正文为空与二进制用不同文案区分。
    fn body_or_placeholder(text: &str, binary: bool, empty_label: &str) -> String {
        if binary {
            String::from("<二进制流，未抓取文本>")
        } else if text.is_empty() {
            String::from(empty_label)
        } else {
            text.to_owned()
        }
    }

    /// 详情文本：按窗口换行，或固定宽度走横向滚动条。两者都可选中复制。
    fn detail_text(ui: &mut Ui<'_>, text: &str, wrap: bool) {
        if wrap {
            ui.text(text).mono().text_sm().selectable();
        } else {
            // text 控件按容器宽度换行；给一个足够宽的内容列即可产生横向滚动条。
            let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(0);
            let width = (longest as f32 * 8.5 + 24.0).clamp(200.0, 30000.0);
            ui.column().w(width).children(|ui| {
                ui.text(text).mono().text_sm().selectable();
            });
        }
    }

    /// 方案C：正文 tab 的延迟渲染。未就绪时只画一段固定短文本，
    /// 避免点击瞬间同步排版几十 KB 大文本；下一帧再画完整正文。
    /// Header 与 ImageView 不走这里，所以不会闪烁。
    fn detail_body_text(ui: &mut Ui<'_>, text: &str, wrap: bool, ready: bool) {
        if !ready {
            // 固定短串，measure 极快，不触碰真正的 body 文本。
            ui.text("<正文较长，正在载入…>").mono().text_sm().muted();
        } else {
            Self::detail_text(ui, text, wrap);
        }
    }

    fn flow_detail_panel(
        ui: &mut Ui<'_>,
        r: &FlowRow,
        req_tab: &mut usize,
        res_tab: &mut usize,
        image: Option<&cpui::Bitmap>,
        req_res_ratio: f32,
        wrap: bool,
        body_ready: bool,
        image_zoom: &mut u8,
        detail_height: f32,
    ) {
        // 适应高宽（contain）需要估算可用宽高：
        // 宽 = 窗口宽 × Res 占比 − 两侧内边距/边框；高 = 详情面板高 − 标题行/tab/缩放行/padding。
        let (window_w, _) = ui.window_size();
        let req_tabs = [(0usize, "Header"), (1, "Body")];
        let res_tabs = [
            (0usize, "Header"),
            (1, "Body"),
            (2, "Decompress body"),
            (3, "JSON"),
            (4, "ImageView"),
        ];
        let t = ui.theme();
        let panel_bg = t.surface;
        // Req/Res 宽度分割比，避免长文本把另一侧挤没
        let ratio = req_res_ratio.clamp(0.05, 0.95);
        // 用 Grow 按权重分配剩余空间：CPUI 会先扣掉两栏之间的 gap 再按权重分，
        // 两栏相加正好占满整行，不会在右侧留下空白。
        let req_w = Sizing::Grow(ratio);
        let res_w = Sizing::Grow(1.0 - ratio);
        let status_ok = (200..300).contains(&r.status);

        ui.row().w_fill().h(Sizing::Grow(1.0)).gap(10).py(2).children(|ui| {
            // ---- Request 卡片 ----
            ui.column().w(req_w).h_fill().gap(5).px(12).py(8).bg(panel_bg)
                .bordered().rounded_lg().shadow_sm().children(|ui| {
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.icon(IconName::ArrowRight).text_color(t.accent);
                    ui.text(format_args!("#{}  {}", r.seq, r.method))
                        .font_semibold();
                    ui.badge("Request").primary();
                    ui.spacer();
                    ui.text(&r.path).muted().text_sm().truncate();
                });
                ui.tabs(req_tab, &req_tabs).line();
                ui.scroll().both_axes().w_fill().h(Sizing::Grow(1.0)).bg(panel_bg).scrollbar(Scrollbar::Auto).children(|ui| {
                    let text = if *req_tab == 0 {
                        r.req_headers.clone()
                    } else {
                        Self::body_or_placeholder(&r.req_body, r.binary, "<请求体为空>")
                    };
                    if *req_tab == 0 {
                        Self::detail_text(ui, &text, wrap);
                    } else {
                        Self::detail_body_text(ui, &text, wrap, body_ready);
                    }
                });
            });
            // ---- Response 卡片 ----
            ui.column().w(res_w).h_fill().gap(5).px(12).py(8).bg(panel_bg)
                .bordered().rounded_lg().shadow_sm().children(|ui| {
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.icon(IconName::ArrowLeft)
                        .text_color(if status_ok { t.success } else { t.warning });
                    ui.text(r.status).font_semibold()
                        .text_color(if status_ok { t.success } else { t.warning });
                    let badge = ui.badge("Response");
                    if status_ok { badge.success() } else { badge.warning() };
                    ui.spacer();
                    ui.text(&r.mime).muted().text_sm();
                });
                ui.tabs(res_tab, &res_tabs).line();
                // ImageView 缩放模式（仅图片 tab 显示）
                if *res_tab == 4 {
                    ui.row().w_fill().gap(8).py(2).children(|ui| {
                        ui.text("缩放").muted().text_sm();
                        ui.radio(image_zoom, 0u8, "适应高宽");
                        ui.radio(image_zoom, 1u8, "适应高");
                        ui.radio(image_zoom, 2u8, "适应宽");
                        ui.radio(image_zoom, 3u8, "50%");
                        ui.radio(image_zoom, 4u8, "100%");
                        ui.radio(image_zoom, 5u8, "200%");
                    });
                }
                ui.scroll().both_axes().w_fill().h(Sizing::Grow(1.0)).bg(panel_bg).scrollbar(Scrollbar::Auto).children(|ui| {
                    match *res_tab {
                        0 => Self::detail_text(ui, &r.res_headers, wrap),
                        1 => {
                            let text = Self::body_or_placeholder(&r.res_body, r.binary, "<响应体为空>");
                            Self::detail_body_text(ui, &text, wrap, body_ready);
                        }
                        2 => {
                            let text = if r.binary {
                                String::from("<二进制流，未抓取文本>")
                            } else if r.res_decompressed_body.is_empty() {
                                String::from("<无 content-encoding，与 Body 相同>")
                            } else {
                                r.res_decompressed_body.clone()
                            };
                            Self::detail_body_text(ui, &text, wrap, body_ready);
                        }
                        3 => {
                            let text = if r.res_json.is_empty() {
                                String::from("<非 JSON 内容>")
                            } else {
                                r.res_json.clone()
                            };
                            Self::detail_body_text(ui, &text, wrap, body_ready);
                        }
                        _ => {
                            if let Some(bitmap) = image {
                                let (iw, ih) = bitmap.size();
                                // 等比缩放，避免只拉伸水平方向导致变形。
                                let avail_w = (window_w * (1.0 - ratio) - 56.0).max(80.0);
                                // 详情面板总高需扣掉卡片标题行、tab 行、缩放行与内边距。
                                let avail_h = (detail_height - 104.0).max(60.0);
                                let iw = iw.max(1) as f32;
                                let ih = ih.max(1) as f32;
                                let (dw, dh) = match *image_zoom {
                                    // 0 适应高宽（contain）：宽高都不超过可视区，整张图完整可见
                                    0 => {
                                        let s = (avail_w / iw).min(avail_h / ih);
                                        (iw * s, ih * s)
                                    }
                                    // 1 适应高：按可视高等比，宽度超出可横向滚动
                                    1 => {
                                        let s = avail_h / ih;
                                        (iw * s, ih * s)
                                    }
                                    // 2 适应宽：等比缩放到卡片可用宽度，高度按比例（可能需纵向滚动）
                                    2 => {
                                        let s = avail_w / iw;
                                        (iw * s, ih * s)
                                    }
                                    // 3=50% 4=100%(原始1:1) 5=200%
                                    3 => (iw * 0.5, ih * 0.5),
                                    4 => (iw, ih),
                                    _ => (iw * 2.0, ih * 2.0),
                                };
                                ui.image(bitmap).alt("响应图片预览").size(dw, dh);
                            } else if r.mime.starts_with("image/") {
                                ui.text("<图片无法解码或超过预览上限>").muted().text_sm();
                            } else {
                                ui.text("<当前响应不是图片>").muted().text_sm();
                            }
                        }
                    }
                });
            });
        });
    }

    // ---------- 查询弹窗 ----------
    fn find_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("find") {
            return;
        }
        let draft = &mut self.find_draft;
        let mut apply = false;
        let mut clear = false;
        let mut reset_binary = false;
        let mut close = false;

        ui.dialog("find").title("查询").children(|ui| {
            ui.column().w_fill().gap(8).py(8).children(|ui| {
                ui.text("关键字（命中行着色）").muted().text_sm();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text_input(&mut draft.keyword).placeholder("支持 host / path / header / body");
                });
                ui.row().w_fill().gap(12).children(|ui| {
                    ui.checkbox(&mut draft.highlight, "命中行着色");
                    ui.color_picker(&mut draft.color).presets(&FIND_COLOR_PRESETS);
                });
                ui.text("搜索范围（多选，全不选=host/path/方法/规则）").muted().text_sm();
                ui.row().w_fill().gap(12).children(|ui| {
                    ui.checkbox(&mut draft.header, "Header");
                    ui.checkbox(&mut draft.req, "Req");
                    ui.checkbox(&mut draft.res, "Res");
                    ui.checkbox(&mut draft.res_decompressed, "Decompress");
                });
                ui.row().w_fill().gap(10).children(|ui| {
                    ui.checkbox(&mut draft.exclude_binary, "不搜索二进制流");
                    if ui.button("默认").small().clicked() {
                        reset_binary = true;
                    }
                    ui.text("↓ 三项特征可改，逗号/分号分隔").muted().text_sm();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("MIME 前缀").w(100);
                    ui.text_input(&mut draft.binary_major);
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("MIME 包含").w(100);
                    ui.text_input(&mut draft.binary_contains);
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("扩展名").w(100);
                    ui.text_input(&mut draft.binary_ext);
                });
                ui.row().w_fill().gap(16).children(|ui| {
                    ui.checkbox(&mut draft.only_matches, "仅显示命中行");
                });
                ui.row().w_fill().gap(8).py(8).children(|ui| {
                    ui.spacer();
                    if ui.button("清除").clicked() {
                        clear = true;
                    }
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui.button("应用").primary().clicked() {
                        apply = true;
                    }
                });
            });
        });

        if reset_binary {
            draft.set_binary_config(&BinaryConfig::default());
        }
        if clear {
            self.find = FindFilter::default();
            self.find_draft = FindFilter::default();
            close = true;
        }
        if apply {
            self.find = self.find_draft.clone();
            // 把三项特征写回配置并下发引擎（新抓的行也按新特征判定），下次启动仍生效
            self.cfg.binary = self.find.binary_config();
            let _ = config::save_config(&self.cfg);
            if let Some(engine) = &self.engine {
                engine.reload_binary(self.cfg.binary.clone());
            }
            close = true;
        }
        if close {
            ui.close_dialog("find");
        }
    }

    // ---------- 规则页 ----------
    fn rules_page(&mut self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        let (saved_total, last_saved) = {
            let s = self.state.lock().unwrap();
            (s.saved_total, s.last_saved.clone().unwrap_or_default())
        };
        let rule_hits: Vec<u64> = {
            let s = self.state.lock().unwrap();
            s.hits.clone()
        };

        ui.row().w_fill().gap(12).py(4).children(|ui| {
            self.metric(ui, "已保存", &saved_total.to_string());
            self.metric(ui, "规则命中", &rule_hits.iter().sum::<u64>().to_string());
            self.metric(ui, "最后保存", &last_saved);
        });

        let mut add = false;
        let mut delete = false;
        ui.row().w_fill().gap(8).py(2).children(|ui| {
            if ui.button("新建规则").icon(IconName::Plus).primary().clicked() {
                add = true;
            }
            if ui.button("删除").icon(IconName::Trash).danger().clicked() {
                delete = true;
            }
            ui.spacer();
            ui.text("双击行编辑规则").muted().text_sm();
        });

        let rows: Vec<(usize, RuleView)> = self
            .drafts
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let m = &d.rule.matched;
                let mut parts = Vec::new();
                if m.host.enabled {
                    parts.push(format!("host={}", d.host_text));
                }
                if m.url_prefix.enabled {
                    parts.push(format!("pre={}", d.prefix_text));
                }
                if m.url_suffix.enabled {
                    parts.push(format!("suf={}", d.suffix_text));
                }
                if m.url_contains.enabled {
                    parts.push(format!("has={}", d.contains_text));
                }
                (
                    i,
                    RuleView {
                        enabled: d.rule.enabled,
                        name: d.rule.name.clone(),
                        hits: rule_hits.get(i).copied().unwrap_or(0),
                        summary: parts.join(" "),
                        dir: d.rule.save.dir.clone(),
                    },
                )
            })
            .collect();

        let mut sorted: Vec<(usize, RuleView)> = rows;
        if let Some(sort) = self.rule_sort {
            sorted.sort_by(|a, b| {
                let ord = match sort.column {
                    0 => a.0.cmp(&b.0),
                    1 => a.1.enabled.cmp(&b.1.enabled),
                    2 => a.1.name.cmp(&b.1.name),
                    3 => a.1.hits.cmp(&b.1.hits),
                    4 => a.1.summary.cmp(&b.1.summary),
                    5 => a.1.dir.cmp(&b.1.dir),
                    _ => Ordering::Equal,
                };
                sort.order(ord)
            });
        }

        self.selected_rule_row = sorted.iter().position(|(i, _)| *i == self.selected_rule);

        let mut toggle_idx: Option<usize> = None;
        let columns = [
            TableColumn::new("#").w(46).sortable(),
            TableColumn::new("启用").w(56).sortable(),
            TableColumn::new("名称").w(160).sortable(),
            TableColumn::new("命中").w(72).align(Align::End).sortable(),
            TableColumn::new("匹配条件").w_fill().sortable(),
            TableColumn::new("保存目录").w(180).sortable(),
        ];
        let selected_rule_row_now = self.selected_rule_row;
        let table = ui
            .table(&columns, sorted.len())
            .row_height(24)
            .h(260)
            .selected(&mut self.selected_rule_row)
            .sort(&mut self.rule_sort)
            .show(|row, i| {
                let (orig, view) = &sorted[i];
                let bg = if Some(i) == selected_rule_row_now {
                    t.background.mix(t.accent, 0.14)
                } else {
                    t.background
                };
                row.cell(|ui| {
                    ui.row().w_fill().bg(bg).children(|ui| {
                        ui.text(*orig).tabular_nums(true);
                    });
                });
                row.cell(|ui| {
                    let mut on = view.enabled;
                    if ui.checkbox(&mut on, "").clicked() {
                        toggle_idx = Some(*orig);
                    }
                });
                row.text(&view.name);
                row.text(view.hits).muted().tabular_nums(true);
                row.text(&view.summary).muted().text_sm().truncate();
                row.text(&view.dir).muted().text_sm();
            });

        if let Some(i) = table.activated().or_else(|| {
            if table.changed() {
                self.selected_rule_row
            } else {
                None
            }
        }) {
            if let Some((orig, _)) = sorted.get(i) {
                self.selected_rule = *orig;
            }
        }
        if table.activated().is_some() {
            self.editing_rule = Some(self.selected_rule);
            ui.open_dialog("rule");
        }

        if let Some(idx) = toggle_idx {
            if let Some(d) = self.drafts.get_mut(idx) {
                d.rule.enabled = !d.rule.enabled;
            }
            self.save_all();
        }
        if add {
            self.drafts.push(RuleDraft::from(&Rule::default()));
            self.selected_rule = self.drafts.len() - 1;
            self.save_all();
        }
        if delete {
            if let Some((orig, _)) = self.selected_rule_row.and_then(|i| sorted.get(i)) {
                let idx = *orig;
                if idx < self.drafts.len() {
                    self.drafts.remove(idx);
                    self.selected_rule = self.selected_rule.saturating_sub(1).min(self.drafts.len().saturating_sub(1));
                    self.selected_rule_row = None;
                    self.save_all();
                }
            }
        }

        self.rule_dialog(ui);
    }

    fn metric(&self, ui: &mut Ui<'_>, label: &str, value: &str) {
        let t = ui.theme();
        ui.card()
            .w(Sizing::Grow(1.0))
            .px(16)
            .py(12)
            .children(|ui| {
                ui.column().gap(4).children(|ui| {
                    ui.text(label).muted().text_sm();
                    ui.text(value)
                        .font_semibold()
                        .text_color(t.accent)
                        .text_size(t.font_size_heading)
                        .tabular_nums(true);
                });
            });
    }

    // ---------- 规则编辑弹窗 ----------
    fn rule_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("rule") {
            return;
        }
        let Some(idx) = self.editing_rule else {
            ui.close_dialog("rule");
            return;
        };
        if idx >= self.drafts.len() {
            ui.close_dialog("rule");
            return;
        }
        let mut save = false;
        let mut close = false;
        {
            let draft = &mut self.drafts[idx];
            ui.dialog("rule").title("编辑规则").children(|ui| {
                ui.column().w_fill().gap(6).py(8).children(|ui| {
                    rule_fields(ui, draft);
                    ui.row().w_fill().gap(8).py(8).children(|ui| {
                        ui.spacer();
                        if ui.button("取消").clicked() {
                            close = true;
                        }
                        if ui.button("保存").primary().clicked() {
                            save = true;
                            close = true;
                        }
                    });
                });
            });
        }
        if let Some(d) = self.drafts.get_mut(idx) {
            d.commit_text();
        }
        if save {
            self.save_all();
            if let Some(h) = &self.engine {
                h.reload_rules(self.cfg.rules.clone());
            }
        }
        if close {
            ui.close_dialog("rule");
        }
    }

    // ---------- 日志页 ----------
    fn log_page(&mut self, ui: &mut Ui<'_>) {
        let (recent, last_cleanup, cleanup_count) = {
            let s = self.state.lock().unwrap();
            (
                s.recent.clone(),
                s.last_cleanup.clone().unwrap_or_default(),
                s.cleanup_count,
            )
        };
        let t = ui.theme();
        ui.row().w_fill().gap(8).py(4).children(|ui| {
            ui.icon(IconName::Clock).text_color(t.accent);
            ui.text("最近保存").font_semibold();
            ui.badge(recent.len()).primary();
            ui.spacer();
            ui.text(format_args!(
                "上次清理: {}",
                if last_cleanup.is_empty() {
                    "从未"
                } else {
                    &last_cleanup
                }
            ))
            .muted()
            .text_sm();
            ui.vertical_separator();
            ui.text(format_args!("清理 {cleanup_count} 次")).muted().text_sm();
        });

        let stripe = t.background.mix(t.foreground, 0.03);
        let count = recent.len();
        ui.list(count).row_height(28).fill().show(|ui, i| {
            let rec = &recent[count - 1 - i];
            let bg = if i % 2 == 1 { stripe } else { t.background };
            ui.row().w_fill().gap(8).px(12).bg(bg).children(|ui| {
                ui.text(&rec.time).muted().w(160).text_sm();
                ui.text(&rec.host).w(160).font_semibold();
                ui.column().w(100).children(|ui| {
                    ui.badge(&rec.rule);
                });
                ui.text(&rec.path).w_fill().mono().text_sm().truncate();
            });
        });
    }

    // ---------- 设置弹窗 ----------
    // ---------- 详情 body 大小限制弹窗 ----------
    fn detail_settings_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("detail_settings") {
            return;
        }
        // 高度最多不能超过当前窗口能给出的空间，否则拖动条会把它夹回去，
        // 看起来就像「保存后又跳回原来的高度」。这里先夹一次再写配置。
        let (_, window_h) = ui.window_size();
        let usable_max = (window_h - 220.0).max(DETAIL_MIN_HEIGHT).min(DETAIL_MAX_HEIGHT);
        let danger = ui.theme().danger;
        let mut save = false;
        let mut cancel = false;

        ui.dialog("detail_settings").title("详情设置").children(|ui| {
            ui.column().w_fill().gap(8).py(8).children(|ui| {
                ui.text("body 摘要大小上限（KB），防止下方渲染卡住").muted().text_sm();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("Req body").w(110);
                    ui.number_input(&mut self.body_limits_draft.req_body_kb, 1..=1_048_576);
                    ui.text("KB").muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("Res body").w(110);
                    ui.number_input(&mut self.body_limits_draft.res_body_kb, 1..=1_048_576);
                    ui.text("KB").muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("详情面板高度").w(110);
                    ui.text_input(&mut self.detail_height_text).w(100);
                    ui.text(format_args!("px（下方面板，最大 {usable_max:.0}）")).muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("Req/Res 分割比").w(110);
                    ui.text_input(&mut self.req_res_ratio_text).w(80);
                    ui.text("Req 占宽比例").muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("长文本超出时").w(110);
                    ui.radio(&mut self.text_wrap_draft, true, "按窗口换行");
                    ui.radio(&mut self.text_wrap_draft, false, "横向滚动条");
                });
                if !self.detail_settings_error.is_empty() {
                    ui.text(&self.detail_settings_error).text_color(danger).text_sm();
                }
                ui.text("body 上限修改对新抓取的流量生效；已缓存行仍按旧的截断内容显示。").muted().text_sm();
                ui.row().w_fill().gap(8).py(8).children(|ui| {
                    ui.spacer();
                    if ui.button("取消").clicked() {
                        cancel = true;
                    }
                    if ui.button("保存").primary().clicked() {
                        save = true;
                    }
                });
            });
        });

        if save {
            // 用纯文本框的值解析，不再依赖 number_input 的步进/提交时机。
            let parsed_height = self
                .detail_height_text
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite());
            let parsed_ratio = self
                .req_res_ratio_text
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| v.is_finite());
            match (parsed_height, parsed_ratio) {
                (Some(h), Some(r)) => {
                    self.detail_height_draft = h.clamp(DETAIL_MIN_HEIGHT, usable_max);
                    self.req_res_ratio_draft = r.clamp(0.05, 0.95);
                    self.detail_height_text = format!("{:.0}", self.detail_height_draft);
                    self.req_res_ratio_text = format!("{:.2}", self.req_res_ratio_draft);
                    self.detail_settings_error.clear();
                    self.cfg.body_limits = self.body_limits_draft.clone();
                    self.cfg.ui.detail_height = self.detail_height_draft;
                    self.cfg.ui.req_res_ratio = self.req_res_ratio_draft;
                    self.cfg.ui.text_wrap = self.text_wrap_draft;
                    self.detail_height = self.detail_height_draft;
                    self.req_res_ratio = self.req_res_ratio_draft;
                    self.text_wrap = self.text_wrap_draft;
                    let _ = config::save_config(&self.cfg);
                    if let Some(h) = &self.engine {
                        h.reload_body_limits(self.cfg.body_limits.clone());
                    }
                    ui.close_dialog("detail_settings");
                }
                _ => {
                    self.detail_settings_error = String::from("高度和分割比必须填数字");
                }
            }
        } else if cancel {
            // 取消时把草稿恢复成已生效值，避免下次打开还留着没保存的改动。
            self.body_limits_draft = self.cfg.body_limits.clone();
            self.detail_height_draft = self.detail_height;
            self.req_res_ratio_draft = self.req_res_ratio;
            self.text_wrap_draft = self.text_wrap;
            self.detail_height_text = format!("{:.0}", self.detail_height);
            self.req_res_ratio_text = format!("{:.2}", self.req_res_ratio);
            self.detail_settings_error.clear();
            ui.close_dialog("detail_settings");
        }
    }

    // ---------- 文件名模板占位符示例 ----------
    fn name_help_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("name_help") {
            return;
        }
        let t = ui.theme();
        let idx = self.editing_rule;
        let template = idx
            .and_then(|i| self.drafts.get(i))
            .map(|d| d.rule.save.name_template.clone())
            .unwrap_or_default();
        let sample = util::sample_name_vars();
        let preview = util::expand_name(&template, &sample);
        let preview = util::sanitize_file_name(&preview, 180);

        let mut insert: Option<String> = None;
        let mut close = false;

        ui.dialog("name_help").title("文件名模板 · 占位符").children(|ui| {
            ui.column().w_fill().gap(6).py(4).children(|ui| {
                ui.text("模板是命名规则，不是最终文件名。保存时按占位符展开，再经过非法字符清洗与重名处理。")
                    .muted()
                    .text_sm();
                ui.text("原始文件名写作").text_sm();
                ui.text("<filename>.<ext>").mono().text_sm().text_color(t.accent);

                // 当前模板的实时示例（用固定示例值展开，保持每组一致）
                ui.card().w_fill().px(12).py(10).children(|ui| {
                    ui.text("当前模板").muted().text_sm();
                    ui.text(&template).mono().selectable();
                    ui.text("展开示例").muted().text_sm();
                    ui.text(&preview)
                        .mono()
                        .selectable()
                        .text_color(t.accent);
                });

                ui.text("点「插入」把占位符追加到模板末尾；占位符在保存时替换为真实值。")
                    .muted()
                    .text_sm();

                ui.scroll()
                    .h(300.0)
                    .w_fill()
                    .scrollbar(Scrollbar::Auto)
                    .scrollbar_gutter()
                    .children(|ui| {
                        let mut last_group = "";
                        for p in util::PLACEHOLDERS {
                            if p.group != last_group {
                                last_group = p.group;
                                ui.text(p.group).font_semibold().text_sm();
                            }
                            ui.column().w_fill().gap(2).children(|ui| {
                                ui.row().w_fill().gap(8).children(|ui| {
                                    ui.text(format!("<{}>", p.token))
                                        .mono()
                                        .w(110)
                                        .text_color(t.accent);
                                    ui.text(p.meaning).text_sm().w_fill();
                                    if ui.button("插入").small().clicked() {
                                        insert = Some(format!("<{}>", p.token));
                                    }
                                });
                                ui.row().w_fill().gap(6).children(|ui| {
                                    ui.text("").w(110);
                                    ui.text("示例").muted().text_sm();
                                    ui.text(p.example).mono().muted().text_sm().selectable();
                                });
                            });
                        }
                    });

                ui.row().w_fill().gap(8).py(6).children(|ui| {
                    ui.spacer();
                    if ui.button("关闭").clicked() {
                        close = true;
                    }
                });
            });
        });

        if let (Some(token), Some(i)) = (insert, self.editing_rule) {
            if let Some(d) = self.drafts.get_mut(i) {
                if !d.rule.save.name_template.ends_with(token.as_str()) {
                    d.rule.save.name_template.push_str(&token);
                }
            }
        }
        if close {
            ui.close_dialog("name_help");
        }
    }

    fn settings_dialog(&mut self, ui: &mut Ui<'_>) {
        let ca_dir_now = self.proxy_draft.ca_dir.clone();
        let ca_result_now = self.ca_verify_result.clone();
        let mut verify_result: Option<String> = None;
        let proxy = &mut self.proxy_draft;
        let cleanup = &mut self.cleanup_draft;
        let mut save = false;
        let mut close = false;

        let ca_shown = verify_result.clone().unwrap_or_else(|| ca_result_now.clone());

        ui.dialog("settings").title("设置").children(|ui| {
            ui.column().w_fill().gap(4).py(6).children(|ui| {
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.checkbox(&mut self.close_to_tray_draft, "关闭到托盘");
                    ui.text("点 X 最小化到托盘，右键托盘图标退出（保存后生效）").muted().text_sm();
                });

                ui.text("代理").font_semibold();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("模式").w(90);
                    let modes: Vec<(String, String)> = ["forward", "reverse", "socks5"]
                        .iter()
                        .map(|s| ((*s).to_owned(), (*s).to_owned()))
                        .collect();
                    ui.select(&mut proxy.mode, &modes);
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("监听").w(90);
                    ui.text_input(&mut proxy.addr).placeholder("127.0.0.1");
                    ui.number_input(&mut proxy.port, 1..=65535);
                });
                if proxy.mode == "reverse" {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("目标").w(90);
                        ui.text_input(&mut proxy.target).placeholder("http://host:port");
                    });
                }
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("CA 目录").w(90);
                    ui.text_input(&mut proxy.ca_dir);
                    if ui.button("验证").small().clicked() {
                        verify_result = Some(crate::proxy::verify_ca(&ca_dir_now));
                    }
                });
                if !ca_shown.is_empty() {
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.text("").w(90);
                        ui.text(ca_shown.clone()).muted().text_sm();
                    });
                }
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("上游").w(90);
                    ui.text_input(&mut proxy.upstream_proxy).placeholder("代理地址，留空=直连");
                    ui.text_input(&mut proxy.upstream_auth).placeholder("USER:PASS");
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("TLS 信任").w(90);
                    let trusts: Vec<(String, String)> = [
                        ("default", "default"),
                        ("insecure", "insecure"),
                    ]
                    .iter()
                    .map(|(v, l)| ((*v).to_owned(), (*l).to_owned()))
                    .collect();
                    ui.select(&mut proxy.upstream_trust, &trusts);
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("Body 上限").w(90);
                    ui.text_input(&mut proxy.body_capture_limit).placeholder("free 或字节数");
                });

                ui.text("清理").font_semibold();
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.checkbox(&mut cleanup.backend_auto, "后台自动清理");
                    ui.text("间隔").w(40);
                    ui.number_input(&mut cleanup.backend_interval_seconds, 1..=86400).w(70);
                    ui.text("秒").muted();
                });
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.text("界面缓存").w(70);
                    ui.number_input(&mut cleanup.ui_max_rows, 10..=100000).w(120);
                    ui.text("条").muted();
                });

                ui.row().w_fill().gap(8).py(8).children(|ui| {
                    ui.spacer();
                    if ui.button("取消").clicked() {
                        close = true;
                    }
                    if ui.button("保存").primary().clicked() {
                        save = true;
                        close = true;
                    }
                });
            });
        });

        if let Some(result) = verify_result {
            self.ca_verify_result = result;
        }
        if save {
            self.cfg.proxy = self.proxy_draft.clone();
            self.cfg.cleanup = self.cleanup_draft.clone();
            self.cfg.ui.close_to_tray = self.close_to_tray_draft;
            self.close_to_tray = self.close_to_tray_draft;
            self.save_all();
            if let Some(h) = &self.engine {
                h.reload_rules(self.cfg.rules.clone());
            }
        }
        if close {
            ui.close_dialog("settings");
        }
    }

    // ---------- 启动失败诊断弹窗 ----------
    fn start_error_dialog(&mut self, ui: &mut Ui<'_>) {
        if !ui.is_dialog_open("start_error") {
            return;
        }
        let mut close = false;
        let mut kill: Option<u32> = None;
        let mut retry = false;
        let err = self.start_error.clone();
        let procs = self.start_error_procs.clone();
        let action = self.start_error_action.clone();
        let port = self.cfg.proxy.port;

        ui.dialog("start_error")
            .title("代理启动失败")
            .children(|ui| {
                let danger = ui.theme().danger;
                let surface = ui.theme().surface;
                ui.column().w_fill().gap(10).py(8).children(|ui| {
                    ui.text("代理未能启动，通常是监听端口被其他进程占用。").text_sm();
                    // 错误详情：可选中复制
                    ui.scroll().h(90.0).w_fill().children(|ui| {
                        ui.text(&err).text_color(danger).selectable().text_sm();
                    });

                    ui.text(format_args!("监听端口 {port} 的进程：")).font_semibold().text_sm();
                    if procs.is_empty() {
                        ui.text("未发现占用该端口的进程。可能是权限不足、CA 证书错误，或错误来自其他配置。")
                            .muted().text_sm();
                    } else {
                        for p in &procs {
                            ui.column().w_fill().gap(2).px(10).py(6).bg(surface)
                                .bordered().rounded(8.0).children(|ui| {
                                ui.text(format_args!("{}  ·  PID {}", p.name, p.pid))
                                    .font_semibold().text_sm();
                                if !p.path.is_empty() {
                                    ui.text(&p.path).muted().text_sm().selectable();
                                }
                                ui.row().gap(8).children(|ui| {
                                    if ui.button("强制结束该进程").danger().small().clicked() {
                                        kill = Some(p.pid);
                                    }
                                });
                            });
                        }
                    }
                    if !action.is_empty() {
                        ui.text(&action).text_sm();
                    }
                    ui.text("强制结束会立即终止目标进程，未保存的数据可能丢失，请确认后操作。")
                        .muted().text_sm();

                    ui.row().w_fill().gap(8).py(8).children(|ui| {
                        ui.spacer();
                        if ui.button("重试启动").primary().clicked() {
                            retry = true;
                        }
                        if ui.button("关闭").clicked() {
                            close = true;
                        }
                    });
                });
            });

        if let Some(pid) = kill {
            self.start_error_action = match crate::sysinfo::terminate_process(pid) {
                Ok(()) => {
                    // 重新诊断，刷新列表
                    let port = self.cfg.proxy.port;
                    self.start_error_procs = crate::sysinfo::find_listeners(port);
                    format!("已向进程 {pid} 发送结束信号，可点「重试启动」。")
                }
                Err(e) => e,
            };
        }
        if retry {
            ui.close_dialog("start_error");
            self.start_error_action.clear();
            self.start_proxy();
        }
        if close {
            ui.close_dialog("start_error");
        }
    }
}

/// 规则编辑表单，供规则弹窗复用。
fn rule_fields(ui: &mut Ui<'_>, d: &mut RuleDraft) {
    ui.row().w_fill().gap(8).children(|ui| {
        ui.checkbox(&mut d.rule.enabled, "启用");
        ui.text_input(&mut d.rule.name).placeholder("规则名");
    });
    ui.text("匹配条件（启用项之间为 AND；规则之间为 OR）")
        .muted()
        .text_sm();
    ui.row().w_fill().gap(8).children(|ui| {
        ui.checkbox(&mut d.rule.matched.host.enabled, "Host");
        ui.text_input(&mut d.host_text).placeholder("example.com, cdn.");
        ui.checkbox(&mut d.rule.matched.host_fuzzy, "模糊");
    });
    ui.row().w_fill().gap(8).children(|ui| {
        ui.checkbox(&mut d.rule.matched.url_prefix.enabled, "URL 前缀");
        ui.text_input(&mut d.prefix_text).placeholder("https://x.com/img/");
    });
    ui.row().w_fill().gap(8).children(|ui| {
        ui.checkbox(&mut d.rule.matched.url_suffix.enabled, "URL 后缀");
        ui.text_input(&mut d.suffix_text).placeholder(".png, .jpg, .webp");
    });
    ui.row().w_fill().gap(8).children(|ui| {
        ui.checkbox(&mut d.rule.matched.url_contains.enabled, "URL 包含");
        ui.text_input(&mut d.contains_text).placeholder("avatar, thumb");
    });

    ui.text("保存设置").muted().text_sm();
    ui.row().w_fill().gap(8).children(|ui| {
        ui.text("目录").w(40);
        ui.text_input(&mut d.rule.save.dir);
    });
    ui.row().w_fill().gap(12).children(|ui| {
        ui.checkbox(&mut d.rule.save.subdir_from_url_parent, "上层路径作文件夹");
        ui.checkbox(&mut d.rule.save.subdir_from_host, "Host 作文件夹");
    });
    // 文件名模板：占位符由「示例」弹窗集中展示，展开后仍走清洗与重名流程。
    let mut show_name_help = false;
    ui.row().w_fill().gap(8).children(|ui| {
        ui.text("文件名").w(56);
        ui.text_input(&mut d.rule.save.name_template)
            .placeholder("<filename>.<ext>");
        if ui.button("示例").small().clicked() {
            show_name_help = true;
        }
    });
    if show_name_help {
        ui.open_dialog("name_help");
    }
    ui.row().w_fill().gap(12).children(|ui| {
        ui.checkbox(&mut d.rule.save.sanitize_dir, "清洗文件夹名");
        ui.checkbox(&mut d.rule.save.sanitize_file, "清洗文件名");
    });
    ui.row().w_fill().gap(12).children(|ui| {
        ui.text("最小字节").w(80);
        ui.text_input(&mut d.min_bytes_text);
    });

    let on_exists = d.rule.save.on_exists;
    let mut next_exists = on_exists;
    ui.row().w_fill().gap(12).children(|ui| {
        ui.text("重名").w(40);
        for v in OnExists::all() {
            ui.radio(&mut next_exists, v, v.label());
        }
    });
    if next_exists != on_exists {
        d.rule.save.on_exists = next_exists;
    }
}

impl Drop for MitmApp {
    fn drop(&mut self) {
        // 点窗口 X 时 cpui::run 返回并 drop 这里；必须主动停引擎并 join 线程，
        // 否则 tokio runtime 线程还活着，任务管理器里进程不会退出。
        if let Some(h) = self.engine.take() {
            h.stop();
        }
        if let Some(t) = self.engine_thread.take() {
            let _ = t.join();
        }
    }
}

impl App for MitmApp {
    fn close_requested(&mut self, _window: cpui::Window) -> bool {
        // 窗口关闭前把最新位置/尺寸/最大化状态写回 config.json。
        self.persist_window_state();
        if self.close_to_tray {
            // 阻止关闭；close_requested 没有 AppControl，只能置标记并主动唤醒
            // 下一帧 update 去 hide_window。窗口拒绝关闭后不再产生重绘事件。
            self.pending_hide = true;
            if let Some(waker) = &self.ui_waker {
                waker.wake();
            }
            false
        } else {
            true
        }
    }

    fn update(&mut self, app: &mut cpui::AppControl<'_>) {
        // 保存唤醒器：引擎和托盘线程发事件时调用它，触发本 update 去 drain。
        if self.ui_waker.is_none() {
            let waker = app.waker().clone();
            self.ui_waker = Some(waker.clone());
            if let Some(tray) = &self.tray {
                tray.set_waker(waker);
            }
        }
        self.drain_events();

        // 点 X 且勾选了「关闭到托盘」：隐藏窗口而不是关闭。
        if self.pending_hide {
            self.pending_hide = false;
            app.hide_window(cpui::Window::MAIN);
        }

        // 托盘菜单：还原显示主窗口 / 真正退出程序。
        // 先收齐事件断开对 self.tray 的借用，再处理（Quit 需要 &mut self）。
        let tray_events: Vec<_> = self.tray.as_ref()
            .map(|t| std::iter::from_fn(|| t.try_recv().ok()).collect())
            .unwrap_or_default();
        for event in tray_events {
            match event {
                crate::tray::TrayEvent::Restore => {
                    app.focus_window(cpui::Window::MAIN);
                }
                crate::tray::TrayEvent::Quit => {
                    self.persist_window_state();
                    app.close_window(cpui::Window::MAIN);
                    app.quit();
                }
            }
        }

        // 我们覆盖了 App::update，就必须接回默认行为：窗口全关时退出事件循环。
        // 否则 X 关掉窗口后，CPUI 事件循环和后台引擎线程还活着，进程不会退出。
        if app.windows().is_empty() {
            app.quit();
        }
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        // 引擎报告启动失败时，在下一帧打开诊断弹窗。
        if self.pending_open_start_error {
            self.pending_open_start_error = false;
            ui.open_dialog("start_error");
        }

        // 首帧恢复最大化状态（size/position 已在 main.rs 的 Options 里设置）。
        if !self.win_restored {
            self.win_restored = true;
            if self.win_state.maximized {
                ui.set_window_maximized(true);
            }
        }

        // 持续采集当前窗口状态到内存，关闭时由 close_requested 落盘。
        // 最大化时窗口尺寸等于屏幕工作区，不覆盖记住的"恢复正常"尺寸。
        if !ui.window_maximized() {
            let (w, h) = ui.window_size();
            if w > 0.0 && h > 0.0 {
                self.win_state.width = w;
                self.win_state.height = h;
            }
        }
        self.win_state.maximized = ui.window_maximized();
        if let Some((x, y)) = ui.window_position() {
            self.win_state.x = Some(x);
            self.win_state.y = Some(y);
        }

        ui.column().w_fill().h_fill().gap(8).children(|ui| {
            self.top_bar(ui);
            self.tabs(ui);
            match self.tab {
                // 流量页需要占满剩余高度，分隔条下半区才有确定高度，滚动条才会出现。
                Tab::Traffic => ui
                    .column()
                    .w_fill()
                    .h(Sizing::Grow(1.0))
                    .children(|ui| self.traffic_page(ui)),
                Tab::Rules => self.rules_page(ui),
                Tab::Log => self.log_page(ui),
            }
        });

        // 定时重绘，保证状态刷新
        ui.request_repaint_after(std::time::Duration::from_millis(500));
        self.settings_dialog(ui);
        self.detail_settings_dialog(ui);
        self.name_help_dialog(ui);
        self.start_error_dialog(ui);
    }
}
