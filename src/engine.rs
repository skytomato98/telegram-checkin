//! Public engine API shared by the native UI and offline checks.
use super::*;
use std::sync::Arc;

pub fn data_directory() -> PathBuf {
    if let Some(path) = std::env::var_os("TELEGRAM_CHECKIN_DATA_DIR") {
        return PathBuf::from(path);
    }
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(not(windows))]
    let root = std::env::var_os("XDG_DATA_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    root.join("telegram-checkin").join("data")
}

#[derive(Clone)]
pub struct NativeEngine {
    handle: runtime::AppHandle,
    _instance_lock: Arc<fs::File>,
}

impl NativeEngine {
    pub fn new() -> Result<Self, String> {
        Self::open(true)
    }
    pub fn directory() -> PathBuf {
        data_directory()
    }

    /// Offline mode creates no network or scheduler workers.
    pub fn open(start_workers: bool) -> Result<Self, String> {
        fs::create_dir_all(data_directory()).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(data_directory(), fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data_directory().join("native.lock"))
            .map_err(|e| e.to_string())?;
        lock.try_lock()
            .map_err(|e| format!("已有打卡程序使用此数据目录：{e}"))?;
        #[cfg(not(feature = "native-ui"))]
        {
            if start_workers {
                desktop::acquire_single_instance()?;
            }
            desktop::initialize_desktop()?;
        }
        let handle = runtime::AppHandle {
            inner: Arc::new(AppState::new()),
            events: Arc::new(Mutex::new(Default::default())),
            window: Arc::new(std::sync::atomic::AtomicIsize::new(0)),
        };
        if start_workers {
            scheduler_loop(handle.clone());
            #[cfg(not(feature = "native-ui"))]
            kotatogram_watchdog_loop(handle.clone());
        }
        Ok(Self {
            handle,
            _instance_lock: Arc::new(lock),
        })
    }

    pub fn config(&self) -> serde_json::Value {
        serde_json::to_value(load_config()).expect("serializable config")
    }
    pub fn status(&self) -> Result<serde_json::Value, String> {
        cmd_get_status(self.handle.state())
    }
    pub fn take_events(&self) -> Vec<runtime::Event> {
        self.handle
            .events
            .lock()
            .map(|mut events| events.drain(..).collect())
            .unwrap_or_default()
    }
    pub fn events(&self) -> String {
        self.handle
            .events
            .lock()
            .map(|events| {
                events
                    .iter()
                    .rev()
                    .map(|event| {
                        event
                            .payload
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| event.payload.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    }
    pub fn set_window_handle(&self, hwnd: isize) {
        self.handle.window.store(hwnd, Ordering::Relaxed);
    }
    pub fn hide_window(&self) {
        if let Some(window) = self.handle.main_window() {
            window.hide().ok();
        }
    }
    pub fn show_window(&self) {
        if let Some(window) = self.handle.main_window() {
            window.show().ok();
            window.set_focus().ok();
        }
    }
    pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        runtime::async_runtime::spawn(future)
    }
    pub async fn command(
        &self,
        command: &str,
        args: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let text = |key: &str| {
            args.get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        match command {
            "save_config" => {
                let config: Config = serde_json::from_value(args).map_err(|e| e.to_string())?;
                cmd_save_config(config, self.handle.state()).await?;
                Ok(self.config())
            }
            "start" => {
                cmd_start_schedule(self.handle.state())?;
                Ok(serde_json::json!(true))
            }
            "stop" => {
                cmd_stop_schedule(self.handle.state())?;
                Ok(serde_json::json!(false))
            }
            "health" => cmd_start_kotatogram_bridge().await,
            "targets" => cmd_list_kotatogram_targets().await,
            "devices" => cmd_list_kotatogram_devices().await,
            "webview_list" => tokio::task::spawn_blocking(kotatogram_bridge::list_webviews)
                .await
                .map_err(|error| error.to_string())?,
            "webview_open" => {
                let target = text("target");
                tokio::task::spawn_blocking(move || kotatogram_bridge::open_webview(&target))
                    .await
                    .map_err(|error| error.to_string())?
            }
            "webview_eval" | "webview_open_eval" => {
                let open_first = command == "webview_open_eval";
                let target = text("target");
                let webview_id = text("webview_id");
                let script = text("script");
                let timeout_ms = match args.get("timeout_ms") {
                    None => 10_000,
                    Some(value) => value.as_u64().ok_or("脚本超时需要填写正整数毫秒")?,
                };
                tokio::task::spawn_blocking(move || {
                    if open_first {
                        kotatogram_bridge::open_and_eval_webview(&target, &script, timeout_ms)
                    } else {
                        kotatogram_bridge::eval_webview(&webview_id, &script, timeout_ms)
                    }
                })
                .await
                .map_err(|error| error.to_string())?
            }
            "webview_save_script" => {
                let script = text("script");
                if script.len() > 256 * 1024 {
                    return Err("脚本不能超过 256 KiB".into());
                }
                let path = data_directory().join("webview-debug.js");
                fs::write(&path, script).map_err(|error| error.to_string())?;
                Ok(serde_json::json!({"path": path}))
            }
            "webview_load_script" => {
                let path = data_directory().join("webview-debug.js");
                let size = fs::metadata(&path)
                    .map_err(|error| error.to_string())?
                    .len();
                if size > 256 * 1024 {
                    return Err("脚本文件超过 256 KiB".into());
                }
                let script = fs::read_to_string(&path).map_err(|error| error.to_string())?;
                Ok(serde_json::json!({"script": script, "path": path}))
            }
            "open_devices" => {
                cmd_open_kotatogram_devices().await?;
                Ok(serde_json::json!(true))
            }
            "history" => cmd_read_kotatogram_history(text("target")).await,
            "capture" => cmd_capture_screen(self.handle.clone()).await,
            "send" => {
                cmd_run_kotatogram_flow(
                    self.handle.clone(),
                    self.handle.state(),
                    text("target"),
                    text("message"),
                )
                .await
            }
            "send_text" => {
                cmd_send_message_bridge_test(self.handle.state(), text("target"), text("message"))
                    .await
            }
            "send_image" => {
                cmd_send_image_bridge_test(
                    self.handle.state(),
                    text("target"),
                    text("message"),
                    text("path"),
                )
                .await
            }
            "send_now" => Ok(serde_json::json!(cmd_send_now(self.handle.state()).await?)),
            #[cfg(not(feature = "native-ui"))]
            "test_screenshot" => {
                cmd_test_screenshot(self.handle.clone(), self.handle.state()).await
            }
            "logs" => Ok(serde_json::json!(cmd_get_logs(3)?)),
            _ => Err(format!("未知操作：{command}")),
        }
    }
}
