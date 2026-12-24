#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod text_input;
mod ui;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let offline = args.iter().any(|arg| arg == "--offline");
    let screenshot_only = args.iter().any(|arg| arg == "--screenshot-test");
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "Telegram 自动打卡 (GPUI)\n  --offline          预览界面，不启动后台任务\n  --screenshot-test  打开截图诊断，不启动后台任务\n数据目录可通过 TELEGRAM_CHECKIN_DATA_DIR 指定。"
        );
        return;
    }
    match telegram_checkin::Engine::open(!offline && !screenshot_only) {
        Ok(engine) => ui::run(engine, offline, screenshot_only),
        Err(error) => {
            eprintln!("启动失败：{error}");
            #[cfg(windows)]
            unsafe {
                use std::os::windows::ffi::OsStrExt;
                let message: Vec<u16> = std::ffi::OsStr::new(&format!("启动失败：{error}"))
                    .encode_wide()
                    .chain(Some(0))
                    .collect();
                let title: Vec<u16> = std::ffi::OsStr::new("Telegram 自动打卡")
                    .encode_wide()
                    .chain(Some(0))
                    .collect();
                winapi::um::winuser::MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    title.as_ptr(),
                    winapi::um::winuser::MB_ICONERROR,
                );
            }
            std::process::exit(1);
        }
    }
}
