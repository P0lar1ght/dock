// Prevents additional console window on Windows in release, DO NOT REMOVE!!
// 可执行文件叫 Dock（Cargo.toml 的 [[bin]]）。
#![allow(non_snake_case)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // ssh 密码登录时经 SSH_ASKPASS 回调本程序（tunnel.rs）：打印密码就退出，不起界面。
    if dock_gui_lib::askpass() {
        return;
    }
    dock_gui_lib::run()
}
