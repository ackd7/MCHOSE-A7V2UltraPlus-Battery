#![cfg_attr(not(test), windows_subsystem = "windows")]

mod autostart;
mod diag;
mod hid;
mod logging;
mod monitor;
mod settings;
mod single_instance;
mod tray;
mod ui;
mod updater;

use crate::logging::{app_log, install_panic_hook, APP_VERSION};
use crate::ui::window::{run_app, LaunchOptions};

fn main() {
    install_panic_hook();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--diag") {
        std::process::exit(diag::run_cli_diag());
    }

    let start_minimized = args.iter().any(|a| a == "--minimized");
    let narrow = args.iter().any(|a| a == "--narrow");
    let theme_override = args
        .iter()
        .find_map(|a| a.strip_prefix("--theme="))
        .map(|s| s.to_string());
    let initial_page = args
        .iter()
        .find_map(|a| a.strip_prefix("--page="))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(2);

    let _instance_guard = {
        let Some(g) = single_instance::try_acquire(!start_minimized) else {
            app_log("检测到已有运行中实例，已发送唤醒信号并退出");
            return;
        };
        Some(g)
    };

    app_log(&format!(
        "=== 启动原生 Rust 版 v{} args={} ===",
        APP_VERSION,
        args[1..].join(" ")
    ));

    let open_about = args.iter().any(|a| a == "--about");
    let code = run_app(LaunchOptions {
        start_minimized,
        initial_page,
        narrow,
        open_about,
        theme_override,
    });
    std::process::exit(code);
}
