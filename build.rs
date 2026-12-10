//! 构建脚本：把品牌图标嵌入 exe 资源，让资源管理器显示图标（与窗口图标一致）。
//! MSVC 工具链下调用 Windows SDK 自带的 rc.exe，无需额外 crate。

#[cfg(windows)]
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/assets/app.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    embed_icon();
}

#[cfg(windows)]
fn embed_icon() {
    use std::process::Command;

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let ico = PathBuf::from("src/assets/app.ico").canonicalize().expect("app.ico not found");

    let Some(rc) = find_rc_exe() else {
        println!("cargo:warning=未找到 rc.exe，exe 将不带图标（功能不受影响）");
        return;
    };

    // rc 源文件：ID 1 的图标资源；路径用 / 并加引号，避开反斜杠转义。
    let ico_slashes = ico.to_string_lossy().replace('\\', "/");
    let rc_src = out_dir.join("app_icon.rc");
    std::fs::write(&rc_src, format!("1 ICON \"{ico_slashes}\"\n")).expect("write rc");

    let res = out_dir.join("app_icon.res");
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc_src)
        .status();
    match status {
        Ok(s) if s.success() && res.exists() => {
            // 用 bin 专属指令，确保 .res 作为链接器输入传给最终 exe。
            println!("cargo:rustc-link-arg-bin=mitm-app={}", res.display());
        }
        other => {
            println!("cargo:warning=rc.exe 编译图标失败: {:?}，exe 将不带图标", other);
        }
    }
}

#[cfg(windows)]
fn find_rc_exe() -> Option<PathBuf> {
    // 优先用 vswhere 找到的 Windows SDK，其次遍历常见安装目录，选版本号最大的。
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(program_files_x86) = std::env::var("ProgramFiles(x86)") {
        roots.push(PathBuf::from(program_files_x86).join("Windows Kits/10/bin"));
    }
    if let Ok(program_files) = std::env::var("ProgramFiles") {
        roots.push(PathBuf::from(program_files).join("Windows Kits/10/bin"));
    }

    let mut best: Option<(String, PathBuf)> = None;
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        for e in entries.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            let ver = dir.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
            // 只认形如 10.0.x.x 的版本目录
            if !ver.starts_with("10.") {
                continue;
            }
            let rc = dir.join("x64/rc.exe");
            if rc.exists() {
                if best.as_ref().map_or(true, |(v, _)| ver.as_str() > v.as_str()) {
                    best = Some((ver, rc));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}
