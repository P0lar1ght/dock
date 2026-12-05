fn main() {
    // 图标经 generate_context! 嵌进二进制，tauri-build 不盯它：换了图标不重编，tauri dev 里还是旧的。
    println!("cargo:rerun-if-changed=icons");
    tauri_build::build()
}
