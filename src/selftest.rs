//! 纯后端自检：不起 GUI，验证进程内代理 → 事件流 → 规则匹配 → 存图全链路。
//! 用法：mitm-app.exe --selftest

use crate::model::{AppConfig, MatchField, Rule};
use crate::proxy::{self, EngineEvent};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1,
    8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 8, 215, 99, 248, 207,
    192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

pub fn run() {
    println!("=== MITM 后端自检 ===\n");

    // 0) 解压与 JSON 视图
    let dec_ok = proxy::selftest_decompress_json();
    println!("[0] gzip 解压 + JSON 格式化: {}", if dec_ok { "通过" } else { "失败" });

    // 1) 本地图片服务器（HTTP 明文，无需 CA）
    let img_server = TcpListener::bind("127.0.0.1:19991").expect("图片服务器端口被占用");
    std::thread::spawn(move || {
        for stream in img_server.incoming() {
            if let Ok(mut s) = stream {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    PNG.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.write_all(PNG);
                let _ = s.flush();
            }
        }
    });
    println!("[1] 本地图片服务器 :19991 已启动");

    // 2) 构造配置：代理 :18081；保存目录 _selftest_saved；规则匹配 .png
    let base = std::env::current_dir().unwrap();
    let saved = base.join("_selftest_saved");
    let _ = std::fs::remove_dir_all(&saved);
    let ca = base.join("_selftest_ca");
    let _ = std::fs::create_dir_all(&ca);

    let mut cfg = AppConfig::default();
    cfg.proxy.mode = "forward".into();
    cfg.proxy.addr = "127.0.0.1".into();
    cfg.proxy.port = 18081;
    cfg.proxy.ca_dir = ca.to_string_lossy().into_owned();
    cfg.proxy.body_capture_limit = "2097152".into();
    cfg.cleanup.backend_auto = false;
    cfg.rules = vec![Rule {
        name: "selftest".into(),
        enabled: true,
        matched: crate::model::RuleMatch {
            host: MatchField::new(true, &["127.0.0.1"]),
            host_fuzzy: false,
            url_prefix: MatchField::new(false, &[]),
            url_suffix: MatchField::new(true, &[".png"]),
            url_contains: MatchField::new(false, &[]),
        },
        save: crate::model::SaveConfig {
            dir: saved.to_string_lossy().into_owned(),
            subdir_from_url_parent: true,
            subdir_from_host: false,
            name_template: "<filename>.<ext>".into(),
            sanitize_dir: true,
            sanitize_file: true,
            on_exists: crate::model::OnExists::Rename,
            min_bytes: 0,
        },
    }];
    println!("[2] 配置就绪（代理 :18081，规则匹配 .png）");

    // 3) 启动进程内代理
    let state = Arc::new(Mutex::new(crate::model::AppState::default()));
    let (evt_tx, evt_rx) = mpsc::channel::<EngineEvent>();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_for_waker = Arc::clone(&wakes);
    let waker = cpui::Waker::new(move || {
        wakes_for_waker.fetch_add(1, Ordering::Relaxed);
    });
    let sink = proxy::EventSink::new(evt_tx, waker);
    let (thread, handle) = match proxy::start_engine(cfg, Arc::clone(&state), sink) {
        Ok(v) => v,
        Err(e) => {
            println!("[X] 引擎启动失败: {e}");
            return;
        }
    };
    std::thread::sleep(Duration::from_millis(800));
    println!("[3] 进程内代理已启动");
    println!("[3a] CA 验证按钮: {}", proxy::verify_ca(&ca.to_string_lossy()));

    // [3b] 端口占用诊断：此刻 18081 正被本进程监听，应能查出至少一个进程。
    let listeners = crate::sysinfo::find_listeners(18081);
    println!(
        "[3b] 端口占用诊断 18081: 找到 {} 个进程 {}",
        listeners.len(),
        if listeners.is_empty() {
            "（预期应有 1 个：本进程）"
        } else {
            ""
        }
    );
    for p in &listeners {
        println!("       PID {} {} path={}", p.pid, p.name, p.path);
    }

    // 4) 通过代理请求图片（明文 HTTP，绝对 URI 形式）
    match std::net::TcpStream::connect("127.0.0.1:18081") {
        Ok(mut s) => {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let req = "GET http://127.0.0.1:19991/gallery/photo.png HTTP/1.1\r\nHost: 127.0.0.1:19991\r\n\r\n";
            let _ = s.write_all(req.as_bytes());
            let mut resp = Vec::new();
            let _ = s.read_to_end(&mut resp);
            println!("[4] 经代理请求完成，响应 {} 字节", resp.len());
        }
        Err(e) => {
            println!("[X] 连接代理失败: {e}");
            handle.stop();
            return;
        }
    }

    // 5) 轮询事件，等待 saved=true 的流量行
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saved_row = false;
    let mut saw_started = false;
    while Instant::now() < deadline {
        while let Ok(evt) = evt_rx.try_recv() {
            match evt {
                EngineEvent::Status(s) if s.starts_with("已启动") => {
                    saw_started = true;
                    println!("    status: {s}");
                }
                EngineEvent::Flow(row) => {
                    println!(
                        "    flow #{} {} {} {} host=[{}] path=[{}] size={} -> rule={} saved={} img_bytes={}",
                        row.id, row.method, row.status, row.mime, row.host, row.path, row.size,
                        row.rule, row.saved, row.image_bytes.len()
                    );
                    if row.saved {
                        saved_row = true;
                    }
                }
                _ => {}
            }
        }
        if saved_row {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!(
        "[5] 事件唤醒自检：收到启动状态={}，wake 调用 {} 次",
        if saw_started { "是" } else { "否" },
        wakes.load(Ordering::Relaxed)
    );

    // 6) 检查落盘文件
    let mut found: Option<std::path::PathBuf> = None;
    if let Ok(walk) = std::fs::read_dir(&saved) {
        for e in walk.flatten() {
            if e.path().is_file() {
                found = Some(e.path());
            }
        }
        // 再深入一层（subdir_from_url_parent）
        for e in std::fs::read_dir(&saved).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                if let Ok(w) = std::fs::read_dir(e.path()) {
                    for f in w.flatten() {
                        if f.path().is_file() {
                            found = Some(f.path());
                        }
                    }
                }
            }
        }
    }

    println!();
    match found {
        Some(p) => {
            let data = std::fs::read(&p).unwrap_or_default();
            let ok = data == PNG;
            println!("[{}] 落盘文件: {}", if ok { "✓" } else { "!" }, p.display());
            println!("      字节数 {}，与原始 PNG 完全一致: {}", data.len(), ok);
            let st = state.lock().unwrap();
            println!("      统计 saved_total={} rule_hits={:?}", st.saved_total, st.hits);
        }
        None => println!("[X] 未找到落盘文件——存图链路可能有问题"),
    }

    // 7) 停止流程：必须收到 Stopped，且引擎线程能退出（否则界面会卡在"正在停止…"）
    handle.stop();
    let stop_deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_stopped = false;
    while Instant::now() < stop_deadline {
        while let Ok(evt) = evt_rx.try_recv() {
            if matches!(evt, EngineEvent::Stopped) {
                saw_stopped = true;
            }
        }
        if saw_stopped {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if saw_stopped {
        let _ = thread.join();
        println!("[7] 停止流程自检：收到 Stopped，引擎线程已退出");
    } else {
        println!("[X] 停止流程自检：5 秒内未收到 Stopped，界面会卡在\"正在停止…\"");
    }

    let _ = std::fs::remove_dir_all(&saved);
    let _ = std::fs::remove_dir_all(&ca);
    println!("\n=== 自检结束（已清理测试目录）===");
}
