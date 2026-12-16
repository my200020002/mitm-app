//! 进程内代理引擎：直接把 proxyapi::Proxy 当库跑，消费事件流存图。
//! 没有子进程、没有 WebSocket、没有 JSON 序列化、没有 token——body 是零拷贝 Bytes。

use crate::config;
use crate::model::{AppConfig, AppState, BinaryConfig, BodyLimits, FlowRow, Rule, SaveRecord};
use crate::util;
use cpui::Waker;
use proxyapi::event::ProxyEvent;
use proxyapi::proxy::UpstreamProxyConfig;
use proxyapi::session::SessionRecorder;
use proxyapi::{InterceptConfig, Proxy, ProxyConfig, ProxyMode, UpstreamTlsConfig};
use proxyapi_models::{HeaderBlock, ProxiedRequest, ProxiedResponse, TrafficSession};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

/// 引擎 → 界面。
pub enum EngineEvent {
    /// 一条新流量行（无论是否存图）
    Flow(FlowRow),
    /// 状态有更新（保存数 / 命中 / 最近保存变了）
    State,
    /// 一次后端清理完成（参数是时间字符串）
    Cleaned(String),
    /// 引擎状态文字（启动成功 / 错误 / 停止）
    Status(String),
    /// 启动失败（含完整错误，界面弹窗显示并诊断端口占用）
    StartFailed(String),
    /// 引擎已彻底停止
    Stopped,
}

/// 界面 → 引擎。
pub enum EngineCommand {
    Stop,
    CleanNow,
    /// 规则热更新，不重启代理
    ReloadRules(Vec<Rule>),
    /// 二进制判定特征热更新，不重启代理
    ReloadBinary(BinaryConfig),
    /// body 摘要大小上限热更新，不重启代理
    ReloadBodyLimits(BodyLimits),
}

/// 引擎 → 界面的事件出口。每发一条事件就唤醒 CPUI 的 update，
/// 否则事件堆积在 channel 里没人 drain，界面会永远停在"正在启动…"。
#[derive(Clone)]
pub struct EventSink {
    tx: Sender<EngineEvent>,
    waker: Waker,
}

impl EventSink {
    pub fn new(tx: Sender<EngineEvent>, waker: Waker) -> Self {
        Self { tx, waker }
    }

    fn send(&self, event: EngineEvent) {
        let _ = self.tx.send(event);
        self.waker.wake();
    }
}

/// 主线程持有的引擎句柄。
pub struct EngineHandle {
    pub cmd_tx: Sender<EngineCommand>,
}

impl EngineHandle {
    pub fn stop(&self) {
        let _ = self.cmd_tx.send(EngineCommand::Stop);
    }
    pub fn clean_now(&self) {
        let _ = self.cmd_tx.send(EngineCommand::CleanNow);
    }
    pub fn reload_rules(&self, rules: Vec<Rule>) {
        let _ = self.cmd_tx.send(EngineCommand::ReloadRules(rules));
    }
    pub fn reload_binary(&self, binary: BinaryConfig) {
        let _ = self.cmd_tx.send(EngineCommand::ReloadBinary(binary));
    }
    pub fn reload_body_limits(&self, limits: BodyLimits) {
        let _ = self.cmd_tx.send(EngineCommand::ReloadBodyLimits(limits));
    }
}

/// 启动引擎。返回 (后台线程句柄, 命令句柄)。事件通过 evt_tx 推送给界面。
pub fn start_engine(
    cfg: AppConfig,
    state: Arc<Mutex<AppState>>,
    sink: EventSink,
) -> Result<(std::thread::JoinHandle<()>, EngineHandle), String> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<EngineCommand>();
    let evt = sink.clone();

    let thread = std::thread::spawn(move || {
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
        {
            Ok(rt) => rt,
            Err(e) => {
                let _ = evt.send(EngineEvent::StartFailed(format!("运行时创建失败: {e}")));
                let _ = evt.send(EngineEvent::Stopped);
                return;
            }
        };
        rt.block_on(run_proxy(cfg, state, cmd_rx, evt));
    });

    Ok((thread, EngineHandle { cmd_tx }))
}

/// 在 tokio runtime 内运行代理主循环。
async fn run_proxy(
    cfg: AppConfig,
    state: Arc<Mutex<AppState>>,
    cmd_rx: Receiver<EngineCommand>,
    evt: EventSink,
) {
    let rules: Arc<Mutex<Vec<Rule>>> = Arc::new(Mutex::new(cfg.rules.clone()));
    let binary_cfg: Arc<Mutex<BinaryConfig>> = Arc::new(Mutex::new(cfg.binary.clone()));
    let body_limits: Arc<Mutex<BodyLimits>> = Arc::new(Mutex::new(cfg.body_limits.clone()));

    // CA 目录
    let ca_dir = resolve_ca_dir(&cfg.proxy.ca_dir);
    if let Err(e) = std::fs::create_dir_all(&ca_dir) {
        fail(&evt, format!("CA 目录创建失败: {e}"));
        return;
    }

    // 代理模式
    let mode = match cfg.proxy.mode.as_str() {
        "reverse" => {
            let target = match http::Uri::from_str(&cfg.proxy.target) {
                Ok(t) if t.scheme().is_some() && t.authority().is_some() => t,
                _ => {
                    fail(&evt, "reverse 模式需要合法的 target（含 scheme 与主机）".to_owned());
                    return;
                }
            };
            ProxyMode::Reverse { target }
        }
        "socks5" => ProxyMode::Socks5,
        _ => ProxyMode::Forward,
    };

    let addr: SocketAddr = match format!("{}:{}", cfg.proxy.addr, cfg.proxy.port).parse() {
        Ok(a) => a,
        Err(e) => {
            fail(&evt, format!("监听地址非法: {e}"));
            return;
        }
    };

    let upstream_tls = parse_tls(&cfg.proxy.upstream_trust);
    let body_limit = parse_body_limit(&cfg.proxy.body_capture_limit);

    // 代理 → 事件通道
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel::<ProxyEvent>(10_000);
    let cancel = CancellationToken::new();

    let mut proxy = Proxy::new(ProxyConfig {
        addr,
        mode,
        event_tx,
        ca_dir,
        upstream_tls,
        intercept: Some(InterceptConfig::new()),
        body_capture_limit: body_limit,
        replay_rx: None,
    });

    // 上游代理
    if !cfg.proxy.upstream_proxy.trim().is_empty() {
        match UpstreamProxyConfig::from_str(cfg.proxy.upstream_proxy.trim()) {
            Ok(up) => {
                let up = if let Some((u, p)) = cfg.proxy.upstream_auth.split_once(':') {
                    up.with_auth(u, p)
                } else {
                    up
                };
                proxy = proxy.with_upstream_proxy(up);
            }
            Err(e) => {
                fail(&evt, format!("上游代理地址非法: {e}"));
                return;
            }
        }
    }

    // SessionRecorder：内存会话，定时清理的就是它
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let recorder = match SessionRecorder::from_session(TrafficSession::new(now_ms)) {
        Ok(r) => Arc::new(tokio::sync::RwLock::new(r)),
        Err(e) => {
            fail(&evt, format!("会话记录器初始化失败: {e}"));
            return;
        }
    };

    // 启动代理
    let shutdown = cancel.clone().cancelled_owned();
    let proxy_task = tokio::spawn(async move { proxy.start(shutdown).await });

    // 短暂等待，捕获立即失败（端口占用 / CA 错误）
    tokio::time::sleep(Duration::from_millis(300)).await;
    if proxy_task.is_finished() {
        let msg = match proxy_task.await {
            Ok(Err(e)) => format!("代理启动失败: {e}"),
            Ok(Ok(())) => "代理意外退出".to_owned(),
            Err(e) => format!("代理任务异常: {e}"),
        };
        fail(&evt, msg);
        return;
    }

    let _ = evt.send(EngineEvent::Status(format!(
        "已启动 · {} {}:{}",
        cfg.proxy.mode, cfg.proxy.addr, cfg.proxy.port
    )));

    // 定时清理
    let mut cleanup_tick = tokio::time::interval(Duration::from_millis(500));
    let mut last_cleanup = Instant::now();
    let backend_interval = Duration::from_secs(cfg.cleanup.backend_interval_seconds.max(1));
    let backend_auto = cfg.cleanup.backend_auto;

    // 命令轮询（std::sync::mpsc 是阻塞的，这里用 try_recv 非阻塞）
    let mut cmd_tick = tokio::time::interval(Duration::from_millis(100));

    loop {
        tokio::select! {
            // 事件流：存图 + 记会话 + 推流量行
            maybe_event = event_rx.recv() => {
                let Some(event) = maybe_event else { break };
                recorder.write().await.record(&event);
                if let ProxyEvent::RequestComplete { id, request, response, .. } = &event {
                    let row = handle_complete(
                        *id, request, response, &rules, &cfg, &state, &binary_cfg, &body_limits,
                    );
                    let _ = evt.send(EngineEvent::Flow(row));
                }
            }
            // 后端会话清理
            _ = cleanup_tick.tick() => {
                if backend_auto && last_cleanup.elapsed() >= backend_interval {
                    recorder.write().await.clear();
                    last_cleanup = Instant::now();
                    let t = util::now_str();
                    if let Ok(mut s) = state.lock() {
                        s.last_cleanup = Some(t.clone());
                        s.cleanup_count += 1;
                    }
                    let _ = evt.send(EngineEvent::Cleaned(t));
                    let _ = evt.send(EngineEvent::State);
                }
            }
            // 界面命令
            _ = cmd_tick.tick() => {
                loop {
                    match cmd_rx.try_recv() {
                        Ok(cmd) => match cmd {
                            EngineCommand::Stop => {
                                cancel.cancel();
                                let _ = evt.send(EngineEvent::Status("正在停止…".to_owned()));
                                break;
                            }
                            EngineCommand::CleanNow => {
                                recorder.write().await.clear();
                                last_cleanup = Instant::now();
                                let t = util::now_str();
                                if let Ok(mut s) = state.lock() {
                                    s.last_cleanup = Some(t.clone());
                                    s.cleanup_count += 1;
                                }
                                let _ = evt.send(EngineEvent::Cleaned(t));
                                let _ = evt.send(EngineEvent::State);
                            }
                            EngineCommand::ReloadBinary(new_binary) => {
                                if let Ok(mut b) = binary_cfg.lock() {
                                    *b = new_binary;
                                }
                            }
                            EngineCommand::ReloadBodyLimits(new_limits) => {
                                if let Ok(mut l) = body_limits.lock() {
                                    *l = new_limits;
                                }
                            }
                            EngineCommand::ReloadRules(new_rules) => {
                                if let Ok(mut r) = rules.lock() {
                                    *r = new_rules;
                                }
                                let _ = evt.send(EngineEvent::Status("规则已更新".to_owned()));
                            }
                        },
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            // 界面已销毁但没来得及发 Stop，也要自己退出，防止进程残留。
                            cancel.cancel();
                            break;
                        }
                    }
                }
                if cancel.is_cancelled() {
                    break;
                }
            }
        }
    }

    cancel.cancel();
    let _ = proxy_task.await;
    let _ = evt.send(EngineEvent::Status("已停止".to_owned()));
    let _ = evt.send(EngineEvent::Stopped);
}

/// 处理一条 RequestComplete：匹配规则 → 存图 → 返回流量行。
fn handle_complete(
    id: u64,
    req: &ProxiedRequest,
    res: &ProxiedResponse,
    rules: &Mutex<Vec<Rule>>,
    cfg: &AppConfig,
    state: &Mutex<AppState>,
    binary_cfg: &Mutex<BinaryConfig>,
    body_limits: &Mutex<BodyLimits>,
) -> FlowRow {
    let uri = req.uri().to_string();
    let host = util::host_from_uri(&uri);
    let path = util::path_only(&uri).to_owned();
    let method = req.method().to_string();
    let status = res.status().as_u16();

    let ctype = res
        .headers()
        .get("content-type")
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("")
        .to_owned();
    let mime = ctype.split(';').next().unwrap_or("").trim().to_ascii_lowercase();

    let body = res.body();
    let size = body.len() as u64;
    let truncated = res.body_metadata().truncated;

    let binary = binary_cfg
        .lock()
        .map(|b| b.is_binary(&mime, &uri))
        .unwrap_or(false);
    let (req_cap, res_cap) = body_limits
        .lock()
        .map(|l| {
            (
                (l.req_body_kb * 1024).max(1024) as usize,
                (l.res_body_kb * 1024).max(1024) as usize,
            )
        })
        .unwrap_or((2 * 1024 * 1024, 2 * 1024 * 1024));

    let content_encoding = res
        .headers()
        .get("content-encoding")
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("")
        .trim()
        .to_owned();

    // 原始 body 文本摘要（按上限截断；二进制不取文本）
    let res_body_text = if binary {
        String::new()
    } else {
        body_text(res.body(), res_cap)
    };

    // 解压视图：有 content-encoding 时解压原始字节；否则与原始一致
    let res_decompressed = if binary {
        String::new()
    } else if content_encoding.is_empty() {
        res_body_text.clone()
    } else {
        decompress_text(&content_encoding, res.body(), res_cap)
            .unwrap_or_else(|| res_body_text.clone())
    };

    // JSON 视图：对解压后的文本做漂亮格式化（非 JSON 留空）
    let res_json = if binary {
        String::new()
    } else {
        pretty_json(&res_decompressed, res_cap).unwrap_or_default()
    };

    // 图片原始字节（限 8MB，供 ImageView 预览；压缩图片需先解压）
    let image_bytes: Vec<u8> = if mime.starts_with("image/") && !truncated {
        const IMG_CAP: usize = 8 * 1024 * 1024;
        let decoded = if content_encoding.is_empty() {
            None
        } else {
            decompress_bytes(&content_encoding, body, IMG_CAP)
        };
        let src = decoded.as_deref().unwrap_or(body.as_ref());
        src[..src.len().min(IMG_CAP)].to_vec()
    } else {
        Vec::new()
    };

    let mut row = FlowRow {
        id,
        seq: 0, // 界面在 drain 事件时分配循环序号
        time: util::now_str_ms(),
        method: method.clone(),
        url: uri.clone(),
        host: host.clone(),
        path,
        status,
        mime: mime.clone(),
        size,
        rule: "-".to_owned(),
        saved: false,
        req_headers: headers_text(req.headers(), 4096),
        req_body: if binary {
            String::new()
        } else {
            body_text(req.body(), req_cap)
        },
        res_headers: headers_text(res.headers(), 4096),
        res_body: res_body_text,
        res_decompressed_body: res_decompressed,
        res_json,
        image_bytes,
        content_encoding,
        binary,
    };

    // 只处理完整捕获、2xx、看起来是图片的响应
    if truncated || !(200..300).contains(&status) || !mime.starts_with("image/") {
        return row;
    }

    let rules_guard = match rules.lock() {
        Ok(g) => g,
        Err(_) => return row,
    };

    // 规则之间 OR：命中第一条即停止
    for (idx, rule) in rules_guard.iter().enumerate() {
        if !rule.enabled {
            continue;
        }
        if !rule_matches(rule, &host, &uri) {
            continue;
        }
        if size < rule.save.min_bytes {
            continue;
        }

        // 命中：存图
        match save_image(id, &host, &uri, &method, status, res, &ctype, rule, cfg) {
            Ok(saved_path) => {
                row.rule = rule.name.clone();
                row.saved = true;
                if let Ok(mut s) = state.lock() {
                    s.saved_total += 1;
                    s.last_saved = Some(row.time.clone());
                    while s.hits.len() <= idx {
                        s.hits.push(0);
                    }
                    s.hits[idx] = s.hits[idx].saturating_add(1);
                    while s.last_hits.len() <= idx {
                        s.last_hits.push(None);
                    }
                    s.last_hits[idx] = Some(row.time.clone());
                    s.recent.push(SaveRecord {
                        time: row.time.clone(),
                        id,
                        host: host.clone(),
                        path: saved_path,
                        rule: rule.name.clone(),
                    });
                    if s.recent.len() > 100 {
                        s.recent.remove(0);
                    }
                    // 落盘，但别在持锁时被调用方再锁
                    let _ = config::save_state_ref(&s);
                }
            }
            Err(_) => {
                // 存图失败仍算命中，但不计保存
                row.rule = rule.name.clone();
            }
        }
        break;
    }

    row
}

/// 规则匹配：所有启用的条件 AND。
fn rule_matches(rule: &Rule, host: &str, uri: &str) -> bool {
    let m = &rule.matched;
    let path = util::path_only(uri);

    if m.host.enabled && !m.host.values.is_empty() {
        let ok = m.host.values.iter().any(|v| {
            if m.host_fuzzy {
                host.contains(v.as_str())
            } else {
                host.eq_ignore_ascii_case(v)
            }
        });
        if !ok {
            return false;
        }
    }
    if m.url_prefix.enabled && !m.url_prefix.values.is_empty() {
        if !m.url_prefix.values.iter().any(|v| uri.starts_with(v.as_str())) {
            return false;
        }
    }
    if m.url_suffix.enabled && !m.url_suffix.values.is_empty() {
        if !m.url_suffix.values.iter().any(|v| path.ends_with(v.as_str())) {
            return false;
        }
    }
    if m.url_contains.enabled && !m.url_contains.values.is_empty() {
        if !m.url_contains.values.iter().any(|v| uri.contains(v.as_str())) {
            return false;
        }
    }
    true
}

/// 把一条图片响应写到磁盘，返回相对/绝对路径字符串。
#[allow(clippy::too_many_arguments)]
fn save_image(
    id: u64,
    host: &str,
    uri: &str,
    method: &str,
    status: u16,
    res: &ProxiedResponse,
    ctype: &str,
    rule: &Rule,
    _cfg: &AppConfig,
) -> Result<String, String> {
    let s = &rule.save;
    let root_raw = if s.dir.trim().is_empty() {
        "saved".to_owned()
    } else {
        s.dir.clone()
    };
    let root = expand_root(&root_raw);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;

    let mut dir = root;
    if s.subdir_from_host {
        let name = if s.sanitize_dir {
            util::sanitize_dir_name(host, 80)
        } else {
            host.to_owned()
        };
        dir.push(name);
    }
    if s.subdir_from_url_parent {
        if let Some(parent) = util::parent_segment(util::path_only(uri)) {
            let name = if s.sanitize_dir {
                util::sanitize_dir_name(&parent, 80)
            } else {
                parent
            };
            dir.push(name);
        }
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // 扩展名：Content-Type → 路径 → 魔数
    let ext = util::ext_from_ctype(ctype)
        .or_else(|| util::ext_from_path(util::path_only(uri)))
        .or_else(|| util::ext_from_magic(res.body()))
        .unwrap_or_else(|| "img".to_owned());

    // `<filename>`：URL 原始文件名（不含扩展名）；路径末段为空时退回哈希。
    let last = util::last_segment(util::path_only(uri));
    let raw_stem = last.rsplit_once('.').map_or(last.as_str(), |(a, _)| a);
    let stem = if raw_stem.is_empty() {
        format!("img_{:016x}", util::fnv1a64(uri))
    } else {
        raw_stem.to_owned()
    };

    // 模板展开 → 非法字符清洗 → 重名处理。清洗与重名流程对模板同样生效。
    let vars = util::NameVars::new(
        &stem,
        &ext,
        host,
        method,
        status,
        res.body().len() as u64,
        util::next_save_seq(),
        id,
        util::fnv1a64(uri),
        util::fnv1a64(&format!("{id}:{uri}")),
        util::snowflake(),
        chrono::Local::now(),
    );
    let expanded = util::expand_name(&s.name_template, &vars);
    let base = if s.sanitize_file {
        util::sanitize_file_name(&expanded, 180)
    } else {
        expanded
    };
    let base = if base.trim().is_empty() {
        format!("img_{:016x}", util::fnv1a64(uri))
    } else {
        base
    };

    let mut target = dir.join(&base);
    match s.on_exists {
        crate::model::OnExists::Overwrite => {}
        crate::model::OnExists::Skip => {
            if target.exists() {
                return Err("已存在，跳过".to_owned());
            }
        }
        crate::model::OnExists::Rename => {
            if target.exists() {
                // base 是模板展开后的完整文件名（可能含扩展名），后缀插在最后一个点之前。
                let (stem, tail) = match base.rsplit_once('.') {
                    Some((a, b)) if !a.is_empty() && !b.is_empty() => (a, format!(".{b}")),
                    _ => (base.as_str(), String::new()),
                };
                let mut n = 1u32;
                loop {
                    let candidate = dir.join(format!("{stem}_{n}{tail}"));
                    if !candidate.exists() {
                        target = candidate;
                        break;
                    }
                    n += 1;
                }
            }
        }
    }

    std::fs::write(&target, res.body()).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

// ---------- 小工具 ----------

/// 把 header 块转成可读文本，超过 cap 字节就截断。
fn headers_text(headers: &HeaderBlock, cap: usize) -> String {
    let mut out = String::new();
    for field in headers.iter() {
        let name = String::from_utf8_lossy(field.name());
        let value = String::from_utf8_lossy(field.value());
        let piece = format!("{}: {}\n", name, value);
        if out.len() + piece.len() > cap {
            break;
        }
        out.push_str(&piece);
    }
    out
}

/// 自检钩子：验证 gzip 解压与 JSON 格式化。
pub fn selftest_decompress_json() -> bool {
    use std::io::Write;
    let raw = br#"{"name":"mitt","ok":true,"n":7}"#;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = enc.write_all(raw);
    let gz = enc.finish().unwrap_or_default();
    match decompress_text("gzip", &gz, 1024 * 1024) {
        Some(text) if text.trim() == std::str::from_utf8(raw).unwrap() => {}
        other => {
            println!("    解压失败: {:?}", other);
            return false;
        }
    }
    let text = String::from_utf8_lossy(raw);
    match pretty_json(&text, 1024 * 1024) {
        Some(pretty) if pretty.contains("\"name\"") && pretty.contains('\n') => true,
        other => {
            println!("    JSON 格式化失败: {:?}", other);
            false
        }
    }
}

/// 按 content-encoding 解压响应字节，输出上限 cap 字节。失败返回 None。
fn decompress_bytes(encoding: &str, bytes: &[u8], cap: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let enc = encoding.trim().to_ascii_lowercase();
    let mut out = Vec::with_capacity(bytes.len().min(cap).saturating_mul(2));
    let reader: Box<dyn Read> = match enc.as_str() {
        "gzip" | "x-gzip" => Box::new(flate2::read::GzDecoder::new(bytes)),
        "deflate" => {
            // 优先按 zlib 包装解，失败则按裸 deflate（部分服务器不按 RFC 发）
            match flate2::read::ZlibDecoder::new(bytes).read_to_end(&mut Vec::new()) {
                Ok(_) => Box::new(flate2::read::ZlibDecoder::new(bytes)),
                Err(_) => Box::new(flate2::read::DeflateDecoder::new(bytes)),
            }
        }
        "br" => Box::new(brotli::Decompressor::new(bytes, 4096)),
        "zstd" => Box::new(zstd::stream::read::Decoder::new(bytes).ok()?),
        _ => return None,
    };
    let mut limited = reader.take(cap as u64);
    let _ = limited.read_to_end(&mut out);
    if out.is_empty() {
        return None;
    }
    Some(out)
}

/// 按 content-encoding 解压响应字节并转成文本摘要，输出上限 cap 字节。
/// 失败时返回 None，由调用方回退到原始文本。
fn decompress_text(encoding: &str, bytes: &[u8], cap: usize) -> Option<String> {
    let out = decompress_bytes(encoding, bytes, cap)?;
    Some(body_text(&out, cap))
}

/// 把文本当 JSON 解析并漂亮格式化；非 JSON 返回 None。
fn pretty_json(text: &str, cap: usize) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let pretty = serde_json::to_string_pretty(&value).ok()?;
    Some(if pretty.len() > cap {
        let cut = pretty
            .char_indices()
            .take_while(|(i, _)| *i < cap)
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(0);
        format!("{}…\n[已按上限截断]", &pretty[..cut])
    } else {
        pretty
    })
}

/// 请求/响应体转文本摘要：只保留可打印字符，控制字符换成点。
fn body_text(bytes: &[u8], cap: usize) -> String {
    let slice = &bytes[..bytes.len().min(cap)];
    String::from_utf8_lossy(slice)
        .chars()
        .map(|c| match c {
            '\n' | '\r' | '\t' => c,
            c if c.is_control() => '.',
            c => c,
        })
        .collect()
}

fn fail(evt: &EventSink, msg: String) {
    let _ = evt.send(EngineEvent::StartFailed(msg));
    let _ = evt.send(EngineEvent::Stopped);
}

/// 设置里的"验证"按钮：只检查，不修改真实证书。
/// 把现有 pem/key 复制到临时目录交给 proxelar 的 Ssl::load_or_generate 校验，
/// 这样既能验证格式（私钥必须是 PKCS#8）、证书与私钥是否配对，又不会触发生成/续期写盘。
pub fn verify_ca(raw_dir: &str) -> String {
    let dir = resolve_ca_dir(raw_dir);
    let cert = dir.join("proxelar-ca.pem");
    let key = dir.join("proxelar-ca.key");

    let mut missing = Vec::new();
    if !cert.is_file() {
        missing.push("proxelar-ca.pem");
    }
    if !key.is_file() {
        missing.push("proxelar-ca.key");
    }
    if !missing.is_empty() {
        return format!(
            "未就绪：目录 {} 缺少 {}（首次启动会自动生成）",
            dir.display(),
            missing.join("、")
        );
    }

    let tmp = config::app_dir().join(format!("_ca_verify_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let result = (|| -> Result<String, String> {
        std::fs::create_dir_all(&tmp).map_err(|e| format!("创建临时目录失败: {e}"))?;
        std::fs::copy(&cert, tmp.join("proxelar-ca.pem"))
            .map_err(|e| format!("读取证书失败: {e}"))?;
        std::fs::copy(&key, tmp.join("proxelar-ca.key"))
            .map_err(|e| format!("读取私钥失败: {e}"))?;
        proxyapi::ca::Ssl::load_or_generate(&tmp)
            .map_err(|e| format!("证书或私钥不可用: {e}"))?;
        Ok(format!(
            "验证通过：{} 中的证书与私钥格式正确、相互匹配（PKCS#8）",
            dir.display()
        ))
    })();
    let _ = std::fs::remove_dir_all(&tmp);

    match result {
        Ok(msg) => msg,
        Err(e) => format!("验证失败：{e}"),
    }
}

fn resolve_ca_dir(raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        config::app_dir().join(p)
    }
}

fn expand_root(raw: &str) -> PathBuf {
    let expanded = raw.replace("%CD%", &config::app_dir().to_string_lossy());
    let p = PathBuf::from(expanded);
    if p.is_absolute() {
        p
    } else {
        config::app_dir().join(p)
    }
}

fn parse_tls(s: &str) -> UpstreamTlsConfig {
    match s.trim() {
        "insecure" => UpstreamTlsConfig::Insecure,
        v if v.starts_with("default+ca:") => {
            UpstreamTlsConfig::DefaultWithCaFile(PathBuf::from(&v["default+ca:".len()..]))
        }
        v if v.starts_with("ca-only:") => {
            UpstreamTlsConfig::CaFileOnly(PathBuf::from(&v["ca-only:".len()..]))
        }
        _ => UpstreamTlsConfig::Default,
    }
}

fn parse_body_limit(s: &str) -> Option<usize> {
    let v = s.trim();
    if v.is_empty() || v.eq_ignore_ascii_case("free") {
        None
    } else {
        v.parse::<usize>().ok()
    }
}
