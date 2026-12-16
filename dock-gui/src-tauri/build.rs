use std::path::PathBuf;
use std::process::Command;

fn main() {
    // 图标经 generate_context! 嵌进二进制，tauri-build 不盯它：换了图标不重编，tauri dev 里还是旧的。
    println!("cargo:rerun-if-changed=icons");
    build_dictation();
    tauri_build::build()
}

/// 语音输入的听写助手（dictation/main.swift，macOS 26 的 SpeechAnalyzer 只有 Swift 接口）：
/// 编到 binaries/dock-dictation-<目标三元组>（Tauri sidecar 的命名），开发时 dictation.rs 直接用它，
/// 打包时 tauri.bundle.conf.json 的 externalBin 把它装进 Contents/MacOS/dock-dictation。
/// 编不出来（没有 Xcode / SDK 太旧）只警告：GUI 照常编，语音输入点了报「听写助手没编出来」。
fn build_dictation() {
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=DOCK_GUI_TARGET={target}");
    println!("cargo:rerun-if-changed=dictation/main.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let arch = match target.split('-').next() {
        Some("aarch64") => "arm64",
        Some("x86_64") => "x86_64",
        _ => return,
    };
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = manifest
        .join("binaries")
        .join(format!("dock-dictation-{target}"));
    let _ = std::fs::create_dir_all(out.parent().unwrap());
    let status = Command::new("xcrun")
        .args(["swiftc", "-parse-as-library", "-O", "-target"])
        .arg(format!("{arch}-apple-macos14.0"))
        .arg(manifest.join("dictation/main.swift"))
        .arg("-o")
        .arg(&out)
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => println!("cargo:warning=听写助手没编出来（swiftc 退出码 {s}），语音输入不可用"),
        Err(e) => println!("cargo:warning=听写助手没编出来（{e}），语音输入不可用"),
    }
}
