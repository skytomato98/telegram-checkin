use crate::text_input::{self, Changed, NextField, PreviousField, TextInput};
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, Div, ElementId, Entity, FontWeight,
    KeyBinding, ObjectFit, SharedString, Subscription, Task, TitlebarOptions, Window, WindowBounds,
    WindowOptions, actions, div, img, prelude::*, px, rgb, rgba, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use telegram_checkin::Engine;
use tray_icon::{
    TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};

actions!(checkin, [SaveSettings]);

const INK: u32 = 0x243449;
const MUTED: u32 = 0x718096;
const BLUE: u32 = 0x2876d2;
const BORDER: u32 = 0xe2e8f0;
const ATTENDANCE_SCRIPT: &str = include_str!("../assets/oa-open-attendance.js");
const PAGE_SCRIPT: &str = "return {\n  title: document.title,\n  url: location.origin + location.pathname,\n  text: document.body.innerText\n};";
const BUTTON_SCRIPT: &str = "return Array.from(document.querySelectorAll('button, [role=button], a')).map(el => ({\n  text: el.innerText,\n  disabled: el.disabled === true,\n  visible: el.getClientRects().length > 0\n}));";
const ASYNC_SCRIPT: &str = "await new Promise(resolve => setTimeout(resolve, 500));\nreturn { readyState: document.readyState, title: document.title };";

#[derive(Clone)]
enum Action {
    Page(usize),
    Save,
    Reload,
    Command(&'static str),
    Webview(String),
    WebviewExample(&'static str),
    Pick(Option<usize>),
    PickReply,
    Folder(Option<String>),
    Target(String),
    CancelPick,
    Kind(usize, &'static str),
    Day(usize, u32),
    Follow(usize),
    ReplyEnabled,
    UseCheckinBot,
    Add,
    Remove(usize),
    Copy,
    OpenData,
    Hide,
    Quit,
}

struct ScheduleForm {
    id: String,
    kind: String,
    target: Entity<TextInput>,
    message: Entity<TextInput>,
    start: Entity<TextInput>,
    end: Entity<TextInput>,
    peers: Entity<TextInput>,
    fallback: Entity<TextInput>,
    follow: bool,
    weekdays: Vec<u32>,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
fn time(hour: u64, minute: u64) -> String {
    format!("{hour:02}:{minute:02}")
}
fn parse_time(value: &str, name: &str) -> Result<(u32, u32), String> {
    let (hour, minute) = value
        .trim()
        .split_once(':')
        .ok_or_else(|| format!("{name}请使用 HH:MM 格式"))?;
    let hour: u32 = hour.parse().map_err(|_| format!("{name}小时无效"))?;
    let minute: u32 = minute.parse().map_err(|_| format!("{name}分钟无效"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("{name}必须在 00:00～23:59 之间"));
    }
    Ok((hour, minute))
}

struct Completion {
    command: String,
    result: Result<Value, String>,
}

pub struct CheckinApp {
    engine: Engine,
    offline: bool,
    page: usize,
    schedules: Vec<ScheduleForm>,
    reply_enabled: bool,
    reply_user: Entity<TextInput>,
    tool_target: Entity<TextInput>,
    tool_message: Entity<TextInput>,
    webview_script: Entity<TextInput>,
    webview_bot: Entity<TextInput>,
    webview_timeout: Entity<TextInput>,
    webviews: Vec<Value>,
    selected_webview: Option<String>,
    webview_output: String,
    subscriptions: Vec<Subscription>,
    dirty: bool,
    status: Value,
    bridge: Value,
    notice: String,
    error: bool,
    busy: Option<String>,
    output: String,
    image_path: Option<PathBuf>,
    logs: Vec<Value>,
    targets: Vec<Value>,
    folders: Vec<Value>,
    pick_folder: Option<String>,
    pick_reply: bool,
    picking: bool,
    pick_schedule: Option<usize>,
    tx: Sender<Completion>,
    rx: Receiver<Completion>,
    refresh_at: Instant,
    status_pending: bool,
    _timer: Task<()>,
    _tray: Option<TrayIcon>,
    show_menu: String,
    quit_menu: String,
}

impl CheckinApp {
    fn input(&mut self, value: String, hint: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(value, hint.to_owned(), cx));
        self.subscriptions
            .push(cx.subscribe(&input, |this, _, _: &Changed, cx| {
                this.dirty = true;
                cx.notify();
            }));
        input
    }

    fn load_form(&mut self, config: Value, cx: &mut Context<Self>) {
        self.subscriptions.clear();
        self.schedules.clear();
        for schedule in config["schedules"].as_array().into_iter().flatten() {
            self.add_form(schedule, cx);
        }
        self.reply_enabled = config["auto_reply"]["enabled"] == true;
        let user = config["auto_reply"]["user_id"]
            .as_str()
            .unwrap_or("@chagang001_bot");
        self.reply_user = self.input(user.into(), "@chagang001_bot / 数字 UserID", cx);
        self.dirty = false;
    }

    fn add_form(&mut self, schedule: &Value, cx: &mut Context<Self>) {
        let hour = schedule["hour_start"].as_u64().unwrap_or(0);
        let end = schedule["hour_end"].as_u64().unwrap_or(hour);
        let fallback = schedule["fallback_minute_of_day"].as_u64();
        let form = ScheduleForm {
            id: text(&schedule["id"]),
            kind: schedule["checkin_kind"].as_str().unwrap_or("work").into(),
            target: self.input(
                text(&schedule["folder_name"]),
                "@用户名 / chat_id / saved",
                cx,
            ),
            message: self.input(
                text(&schedule["message"]),
                "图片说明（上班、下班可留空）",
                cx,
            ),
            start: self.input(
                time(hour, schedule["minute_start"].as_u64().unwrap_or(0)),
                "00:00",
                cx,
            ),
            end: self.input(
                time(end, schedule["minute_end"].as_u64().unwrap_or(0)),
                "23:59",
                cx,
            ),
            peers: self.input(
                schedule["minimum_peers"].as_u64().unwrap_or(3).to_string(),
                "3",
                cx,
            ),
            fallback: self.input(
                fallback.map(|v| time(v / 60, v % 60)).unwrap_or_default(),
                "留空不设兜底",
                cx,
            ),
            follow: schedule["follow_others"] != false,
            weekdays: schedule["weekdays"]
                .as_array()
                .map(|values| {
                    values
                        .iter()
                        .filter_map(|v| v.as_u64().map(|v| v as u32))
                        .collect()
                })
                .unwrap_or_else(|| (0..6).collect()),
        };
        self.schedules.push(form);
    }

    fn collect(&self, cx: &App) -> Result<Value, String> {
        let mut schedules = Vec::new();
        for (index, form) in self.schedules.iter().enumerate() {
            let label = format!("任务 {}", index + 1);
            let target = form.target.read(cx).value().trim().to_owned();
            if target.is_empty() {
                return Err(format!("{label}请填写目标聊天"));
            }
            let (hour_start, minute_start) =
                parse_time(&form.start.read(cx).value(), &format!("{label}开始时间"))?;
            let (hour_end, minute_end) =
                parse_time(&form.end.read(cx).value(), &format!("{label}结束时间"))?;
            let minimum_peers: u32 = form
                .peers
                .read(cx)
                .value()
                .trim()
                .parse()
                .map_err(|_| format!("{label}参考人数需要填写整数"))?;
            let fallback = form.fallback.read(cx).value();
            let fallback = if fallback.trim().is_empty() {
                None
            } else {
                let (h, m) = parse_time(&fallback, &format!("{label}兜底时间"))?;
                Some(h * 60 + m)
            };
            schedules.push(json!({
                "id": form.id, "folder_name": target, "checkin_kind": form.kind,
                "message": form.message.read(cx).value(), "hour_start": hour_start, "hour_end": hour_end,
                "minute_start": minute_start, "minute_end": minute_end, "minimum_peers": minimum_peers,
                "fallback_minute_of_day": fallback, "follow_others": form.follow, "weekdays": form.weekdays,
            }));
        }
        Ok(json!({"schedules": schedules, "auto_reply": {
            "enabled": self.reply_enabled, "user_id": self.reply_user.read(cx).value().trim(),
        }}))
    }

    pub fn new(
        engine: Engine,
        offline: bool,
        screenshot_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Ok(handle) = window.window_handle() {
            if let RawWindowHandle::Win32(handle) = handle.as_raw() {
                engine.set_window_handle(handle.hwnd.get());
            }
        }
        let (tray, show_menu, quit_menu) = if offline {
            (None, String::new(), String::new())
        } else {
            match make_tray() {
                Ok((tray, show, quit)) => (Some(tray), show, quit),
                Err(error) => {
                    eprintln!("托盘创建失败：{error}");
                    (None, String::new(), String::new())
                }
            }
        };
        let close_engine = engine.clone();
        let has_tray = tray.is_some();
        window.on_window_should_close(cx, move |_, cx| {
            if has_tray {
                close_engine.hide_window();
                false
            } else {
                cx.quit();
                true
            }
        });
        let timer = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |this, cx| this.pulse(cx)).is_err() {
                    break;
                }
            }
        });
        let empty = cx.new(|cx| TextInput::new("", "", cx));
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            status: engine
                .status()
                .unwrap_or_else(|error| json!({"storage_error": error})),
            engine,
            offline,
            page: if screenshot_only { 2 } else { 0 },
            schedules: Vec::new(),
            reply_enabled: false,
            reply_user: empty.clone(),
            tool_target: empty.clone(),
            tool_message: empty.clone(),
            webview_script: empty.clone(),
            webview_bot: empty.clone(),
            webview_timeout: empty,
            webviews: Vec::new(),
            selected_webview: None,
            webview_output: String::new(),
            subscriptions: Vec::new(),
            dirty: false,
            bridge: Value::Null,
            notice: if offline {
                "离线预览：后台任务未启动"
            } else {
                "已读取现有配置。关闭窗口后继续在托盘运行。"
            }
            .into(),
            error: false,
            busy: None,
            output: String::new(),
            image_path: None,
            logs: Vec::new(),
            targets: Vec::new(),
            folders: Vec::new(),
            pick_folder: None,
            pick_reply: false,
            picking: false,
            pick_schedule: None,
            tx,
            rx,
            refresh_at: Instant::now(),
            status_pending: false,
            _timer: timer,
            _tray: tray,
            show_menu,
            quit_menu,
        };
        app.tool_target =
            cx.new(|cx| TextInput::new("saved", "选择聊天或填写 @用户名 / chat_id", cx));
        app.tool_message = cx.new(|cx| TextInput::new("", "测试消息 / 图片说明", cx));
        let script_path = Engine::directory().join("webview-debug.js");
        let script = std::fs::metadata(&script_path)
            .ok()
            .filter(|info| info.len() <= 256 * 1024)
            .and_then(|_| std::fs::read_to_string(script_path).ok())
            .unwrap_or_else(|| PAGE_SCRIPT.into());
        app.webview_script = cx
            .new(|cx| TextInput::multiline(script, "JavaScript 函数体，使用 return 返回结果", cx));
        app.webview_bot =
            cx.new(|cx| TextInput::new("@hub_oa_prod_bot", "OA 机器人 @用户名 / 数字 ID", cx));
        app.webview_timeout = cx.new(|cx| TextInput::new("10000", "1～60000", cx));
        app.load_form(app.engine.config(), cx);
        app
    }

    fn run(&mut self, command: &str, args: Value, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if self.offline
            && ![
                "save_config",
                "logs",
                "webview_save_script",
                "webview_load_script",
            ]
            .contains(&command)
        {
            self.notice = "当前为离线模式，请正常启动程序后执行此操作".into();
            self.error = true;
            cx.notify();
            return;
        }
        self.busy = Some(command.into());
        self.notice = format!("{}…", command_label(command));
        self.error = false;
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        let command = command.to_owned();
        Engine::spawn(async move {
            let result = engine.command(&command, args).await;
            tx.send(Completion { command, result }).ok();
        });
        cx.notify();
    }

    fn pulse(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        while let Ok(done) = self.rx.try_recv() {
            if done.command == "status" {
                self.status_pending = false;
                match done.result {
                    Ok(status) => self.status = status,
                    Err(error) => {
                        self.notice = error;
                        self.error = true;
                    }
                }
                changed = true;
                continue;
            }
            self.busy = None;
            match done.result {
                Ok(result) => {
                    self.notice = format!("{}完成", command_label(&done.command));
                    self.error = false;
                    match done.command.as_str() {
                        "save_config" => {
                            self.load_form(result.clone(), cx);
                        }
                        "targets" => {
                            self.folders =
                                result["folders"].as_array().cloned().unwrap_or_default();
                            if !self
                                .folders
                                .iter()
                                .any(|folder| folder["id"].as_str() == self.pick_folder.as_deref())
                            {
                                self.pick_folder = None;
                            }
                            self.targets = result["targets"]
                                .as_array()
                                .cloned()
                                .or_else(|| result["chats"].as_array().cloned())
                                .unwrap_or_default();
                        }
                        "webview_list" => {
                            self.webviews =
                                result["webviews"].as_array().cloned().unwrap_or_default();
                            if !self.webviews.iter().any(|view| {
                                view["webview_id"].as_str() == self.selected_webview.as_deref()
                            }) {
                                self.selected_webview = if self.webviews.len() == 1 {
                                    self.webviews[0]["webview_id"].as_str().map(str::to_owned)
                                } else {
                                    None
                                };
                            }
                            if self.webviews.is_empty() {
                                self.notice =
                                    "没有已打开的小程序窗口，请在 64Gram 打开 OA 后刷新".into();
                            }
                        }
                        "webview_open" | "webview_open_eval" => {
                            let opened = if done.command == "webview_open" {
                                &result
                            } else {
                                &result["opened"]
                            };
                            if let Some(id) = opened["webview_id"].as_str() {
                                self.selected_webview = Some(id.to_owned());
                                self.webviews
                                    .retain(|view| view["webview_id"].as_str() != Some(id));
                                self.webviews.push(opened.clone());
                            }
                            if result["status"] != "ok" {
                                self.notice = format!(
                                    "脚本执行失败：{}",
                                    result["message"].as_str().unwrap_or("未知错误")
                                );
                                self.error = true;
                            }
                        }
                        "webview_eval" => {
                            if result["status"] != "ok" {
                                self.notice = format!(
                                    "脚本执行失败：{}",
                                    result["message"].as_str().unwrap_or("未知错误")
                                );
                                self.error = true;
                            }
                        }
                        "webview_load_script" => {
                            self.webview_script.update(cx, |input, cx| {
                                input.set_value(text(&result["script"]), cx)
                            });
                        }
                        "health" => {
                            self.bridge = result.clone();
                        }
                        "logs" => {
                            self.logs = result.as_array().cloned().unwrap_or_default();
                        }
                        "capture" => {
                            self.image_path = result["path"].as_str().map(PathBuf::from);
                        }
                        "test_screenshot" => {
                            self.image_path = result["steps"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .find(|step| step["step"] == 3)
                                .and_then(|step| step["result"]["path"].as_str())
                                .map(PathBuf::from);
                            if result["status"] != "ok" {
                                self.notice = "截图测试未通过，请查看诊断报告".into();
                                self.error = true;
                            }
                        }
                        _ => {}
                    }
                    let formatted = serde_json::to_string_pretty(&result).unwrap_or_default();
                    if done.command.starts_with("webview_") {
                        self.webview_output = formatted;
                    } else {
                        self.output = formatted;
                    }
                }
                Err(error) => {
                    self.notice = error.clone();
                    if done.command.starts_with("webview_") {
                        self.webview_output = error;
                    } else {
                        self.output = error;
                    }
                    self.error = true;
                }
            }
            self.refresh_at = Instant::now();
            changed = true;
        }
        for event in self.engine.take_events() {
            match event.name.as_str() {
                "bridge-status" => self.bridge = event.payload,
                "screenshot-test-progress" => {
                    self.notice = format!("截图诊断：第 {}/3 步…", event.payload)
                }
                "schedule-result" => {
                    if self.busy.is_none() {
                        self.notice = text(&event.payload);
                        self.error = false;
                    }
                }
                _ => {}
            }
            changed = true;
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id.0 == self.show_menu {
                self.engine.show_window();
            }
            if event.id.0 == self.quit_menu {
                cx.quit();
            }
        }
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                }
            ) {
                self.engine.show_window();
            }
        }
        if self.refresh_at.elapsed() >= Duration::from_secs(2) && !self.status_pending {
            self.status_pending = true;
            self.refresh_at = Instant::now();
            let engine = self.engine.clone();
            let tx = self.tx.clone();
            Engine::spawn(async move {
                let result = tokio::task::spawn_blocking(move || engine.status())
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result);
                tx.send(Completion {
                    command: "status".into(),
                    result,
                })
                .ok();
            });
        }
        if changed {
            cx.notify();
        }
    }

    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Page(page) => {
                self.page = page;
                if page == 3 {
                    self.run("logs", json!({}), cx);
                } else if page == 4 && !self.offline {
                    self.run("webview_list", json!({}), cx);
                }
            }
            Action::Save => match self.collect(cx) {
                Ok(config) => self.run("save_config", config, cx),
                Err(error) => {
                    self.notice = error;
                    self.error = true;
                }
            },
            Action::Reload => {
                if !self.dirty {
                    self.load_form(self.engine.config(), cx);
                    self.notice = "已重新读取配置".into();
                } else {
                    self.notice = "当前有未保存的修改，请先保存配置".into();
                    self.error = true;
                }
            }
            Action::Webview(id) => self.selected_webview = Some(id),
            Action::WebviewExample(script) => {
                self.webview_script
                    .update(cx, |input, cx| input.set_value(script, cx));
            }
            Action::Command(command) if command.starts_with("webview_") => {
                let timeout = self.webview_timeout.read(cx).value().trim().parse::<u64>();
                if matches!(command, "webview_eval" | "webview_open_eval")
                    && timeout
                        .as_ref()
                        .map_or(true, |ms| !(1..=60000).contains(ms))
                {
                    self.notice = "脚本超时需要填写 1～60000 的整数毫秒".into();
                    self.error = true;
                } else {
                    self.run(
                        command,
                        json!({
                            "webview_id": self.selected_webview,
                            "target": self.webview_bot.read(cx).value(),
                            "script": self.webview_script.read(cx).value(),
                            "timeout_ms": timeout.unwrap_or(10000),
                        }),
                        cx,
                    );
                }
            }
            Action::Command(command) => {
                if ["start", "send_now"].contains(&command) && self.dirty {
                    self.notice = "请先保存配置，再启动或立即发送".into();
                    self.error = true;
                } else {
                    let args = json!({"target": self.tool_target.read(cx).value().trim(), "message": self.tool_message.read(cx).value(),
                        "path": self.image_path.as_ref().map(|path| path.to_string_lossy().into_owned())});
                    self.run(command, args, cx);
                }
            }
            Action::Pick(index) => {
                self.picking = true;
                self.pick_reply = false;
                self.pick_folder = None;
                self.pick_schedule = index;
                self.run("targets", json!({}), cx);
            }
            Action::PickReply => {
                self.picking = true;
                self.pick_reply = true;
                self.pick_folder = None;
                self.pick_schedule = None;
                self.run("targets", json!({}), cx);
            }
            Action::Folder(folder) => self.pick_folder = folder,
            Action::CancelPick => self.picking = false,
            Action::Target(target) => {
                let input = if self.pick_reply {
                    self.reply_user.clone()
                } else {
                    self.pick_schedule
                        .and_then(|index| self.schedules.get(index).map(|form| form.target.clone()))
                        .unwrap_or_else(|| self.tool_target.clone())
                };
                input.update(cx, |input, cx| input.set_value(target, cx));
                if self.pick_reply || self.pick_schedule.is_some() {
                    self.dirty = true;
                }
                self.picking = false;
            }
            Action::Kind(index, kind) => {
                self.schedules[index].kind = kind.into();
                self.dirty = true;
            }
            Action::Day(index, day) => {
                let weekdays = &mut self.schedules[index].weekdays;
                if weekdays.contains(&day) {
                    weekdays.retain(|value| *value != day);
                } else {
                    weekdays.push(day);
                    weekdays.sort();
                }
                self.dirty = true;
            }
            Action::Follow(index) => {
                self.schedules[index].follow = !self.schedules[index].follow;
                self.dirty = true;
            }
            Action::UseCheckinBot => {
                self.reply_user
                    .update(cx, |input, cx| input.set_value("@chagang001_bot", cx));
                self.dirty = true;
            }
            Action::ReplyEnabled => {
                self.reply_enabled = !self.reply_enabled;
                self.dirty = true;
            }
            Action::Add => {
                self.add_form(&json!({"checkin_kind":"custom","hour_start":9,"hour_end":18,"minute_start":0,"minute_end":0,
                    "follow_others": false,"weekdays":[0,1,2,3,4]}), cx);
                self.dirty = true;
            }
            Action::Remove(index) => {
                self.schedules.remove(index);
                self.dirty = true;
            }
            Action::Copy => {
                cx.write_to_clipboard(ClipboardItem::new_string(if self.page == 4 {
                    self.webview_output.clone()
                } else {
                    self.output.clone()
                }));
                self.notice = "已复制诊断结果".into();
            }
            Action::OpenData => {
                if let Err(error) = std::process::Command::new("explorer.exe")
                    .arg(Engine::directory())
                    .spawn()
                {
                    self.notice = format!("打开数据目录失败：{error}");
                    self.error = true;
                }
            }
            Action::Hide => {
                if self._tray.is_some() {
                    self.engine.hide_window();
                } else {
                    window.minimize_window();
                }
            }
            Action::Quit => cx.quit(),
        }
        cx.notify();
    }

    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        action: Action,
        primary: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let disabled = self.busy.is_some()
            && matches!(
                action,
                Action::Save
                    | Action::Command(_)
                    | Action::Reload
                    | Action::Add
                    | Action::Remove(_)
            );
        div()
            .id(id)
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(if primary { BLUE } else { BORDER }))
            .bg(rgb(if primary { BLUE } else { 0xffffff }))
            .text_color(rgb(if primary { 0xffffff } else { INK }))
            .text_sm()
            .cursor_pointer()
            .when(disabled, |this| this.opacity(0.45))
            .hover(move |this| this.bg(rgb(if primary { 0x1d63b5 } else { 0xf1f5f9 })))
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| {
                if !disabled {
                    this.act(action.clone(), window, cx);
                }
            }))
    }

    fn field(label: &str, input: &Entity<TextInput>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child(label.to_owned()),
            )
            .child(input.clone())
    }

    fn schedules_page(&self, cx: &Context<Self>) -> AnyElement {
        let mut page = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .child("打卡任务"),
                )
                .child(self.button("add", "+ 添加任务", Action::Add, false, cx)),
        );
        for (index, form) in self.schedules.iter().enumerate() {
            let title = match form.kind.as_str() {
                "work" => "上班打卡",
                "off" => "下班打卡",
                _ => "自定义打卡",
            };
            let saved_status = self.status["schedules"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|s| s["id"] == form.id);
            let card = card()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{:02}  {title}", index + 1)),
                        )
                        .child(self.button(
                            ("remove", index),
                            "删除",
                            Action::Remove(index),
                            false,
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_end()
                        .gap_3()
                        .child(Self::field("目标聊天", &form.target))
                        .child(self.button(
                            ("pick", index),
                            "选择聊天",
                            Action::Pick(Some(index)),
                            false,
                            cx,
                        )),
                )
                .child(
                    div().flex().gap_2().children(
                        [("work", "上班"), ("off", "下班"), ("custom", "自定义")]
                            .into_iter()
                            .map(|(kind, label)| {
                                self.button(
                                    SharedString::from(format!("kind-{index}-{kind}")),
                                    label,
                                    Action::Kind(index, kind),
                                    form.kind == kind,
                                    cx,
                                )
                            }),
                    ),
                )
                .child(Self::field("图片说明 / 自定义匹配关键词", &form.message))
                .child(
                    div()
                        .flex()
                        .gap_4()
                        .child(Self::field("开始时间", &form.start))
                        .child(Self::field("结束时间", &form.end))
                        .child(Self::field("兜底时间（可留空）", &form.fallback))
                        .child(Self::field("参考人数", &form.peers)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(self.button(
                            ("follow", index),
                            if form.follow {
                                "✓ 跟随别人打卡"
                            } else {
                                "跟随别人打卡"
                            },
                            Action::Follow(index),
                            form.follow,
                            cx,
                        ))
                        .child(
                            div().flex().gap_2().children(
                                ["一", "二", "三", "四", "五", "六", "日"]
                                    .into_iter()
                                    .enumerate()
                                    .map(|(day, label)| {
                                        self.button(
                                            SharedString::from(format!("day-{index}-{day}")),
                                            label,
                                            Action::Day(index, day as u32),
                                            form.weekdays.contains(&(day as u32)),
                                            cx,
                                        )
                                    }),
                            ),
                        ),
                )
                .when_some(saved_status, |card, status| {
                    card.child(div().text_sm().text_color(rgb(MUTED)).child(format!(
                            "{}  ·  {}",
                            status["execution_detail"].as_str().unwrap_or("等待执行"),
                            status["next_send"]
                                .as_str()
                                .map(|s| format!("下一次 {s}"))
                                .unwrap_or_else(|| "暂无下次时间".into())
                        )))
                });
            page = page.child(card);
        }
        page.child(div().text_sm().text_color(rgb(MUTED)).child("跟随达到参考人数后延迟 1～3 分钟；兜底从设定时间起 5 分钟内随机发送。失败按原有规则重试并检查回执。"))
            .child(div().flex().gap_3()
                .child(self.button("save-schedules", "保存配置", Action::Save, true, cx))
                .child(self.button("reload", "重新读取", Action::Reload, false, cx))
                .child(self.button("send-now", "立即发送全部", Action::Command("send_now"), false, cx)))
            .into_any_element()
    }

    fn reply_page(&self, cx: &Context<Self>) -> AnyElement {
        div().flex().flex_col().gap_4()
            .child(div().text_xl().font_weight(FontWeight::BOLD).child("私聊查岗"))
            .child(card().gap_4()
                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child("抽查自动回复"))
                .child(self.button("reply-enabled", if self.reply_enabled { "✓ 已开启自动回复" } else { "开启自动回复" }, Action::ReplyEnabled, self.reply_enabled, cx))
                .child(Self::field("查岗机器人（@用户名或数字 UserID）", &self.reply_user))
                .child(div().flex().gap_3()
                    .child(self.button("reply-pick", "从聊天文件夹选择", Action::PickReply, false, cx))
                    .child(self.button("use-checkin-bot", "使用 @chagang001_bot", Action::UseCheckinBot, false, cx)))
                .child(div().text_sm().text_color(rgb(MUTED)).child("每 30 秒读取指定私聊。识别“查岗提醒”中的唯一【关键词】，随机等待 0～120 秒后，只回复括号里的 2～3 个汉字。例如收到【彩虹】，发送“彩虹”。每条提醒回复一次；重启保留已选发送时间，已手动回复时不重复发送。"))
                .child(div().text_sm().text_color(rgb(MUTED)).child("20 分钟内回复为正常，20～30 分钟为超时；超过 30 分钟停止发送。发送后继续读取机器人回执，区分“等待确认”“按时响应”和“超时回复”。关键词缺失或不唯一时提示人工处理。请先在机器人私聊中完成 /start 登记。"))
                .child(div().text_sm().child(format!("运行状态：{}", if self.status["auto_reply"]["enabled"] == true {
                    self.status["auto_reply"]["detail"].as_str().unwrap_or("等待抽查消息")
                } else { "未开启" })))
                .child(self.button("save-reply", "保存配置", Action::Save, true, cx)))
            .child(card().gap_3().child("最近查岗记录")
                .children(self.status["auto_reply"]["replies"].as_array().into_iter().flatten().rev().take(10).map(|reply| {
                    let status = match reply["receipt_status"].as_str().unwrap_or_default() {
                        "normal" => "按时响应（机器人已确认）".to_owned(),
                        "late" => "超时回复（机器人已确认）".to_owned(),
                        _ if reply["expired"] == true => "已结束，请核对聊天记录".to_owned(),
                        _ if reply["sent"] == true => "关键词已发送，等待确认".to_owned(),
                        _ => reply["next_attempt"].as_i64().and_then(|stamp| chrono::DateTime::from_timestamp(stamp, 0))
                            .map(|date| format!("等待发送 · 计划 {}", date.with_timezone(&chrono::Local).format("%H:%M:%S")))
                            .unwrap_or_else(|| "等待发送".into()),
                    };
                    let received = reply["received_at"].as_i64().and_then(|stamp| chrono::DateTime::from_timestamp(stamp, 0))
                        .map(|date| date.with_timezone(&chrono::Local).format("%m-%d %H:%M").to_string()).unwrap_or_default();
                    div().text_sm().child(format!("{}  ·  {}  ·  {}", received, reply["text"].as_str().unwrap_or_default(), status))
                })))
            .into_any_element()
    }

    fn tools_page(&self, cx: &Context<Self>) -> AnyElement {
        div().flex().flex_col().gap_4()
            .child(div().text_xl().font_weight(FontWeight::BOLD).child("工具与诊断"))
            .child(card().gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("截图测试"))
                .child(div().text_sm().text_color(rgb(MUTED)).child("检查客户端桥接 → 打开设备页并定位 → 截取并保存图片。测试结果包含截图路径和诊断报告。"))
                .child(div().flex().flex_wrap().gap_2()
                    .child(self.button("test-screenshot", "执行截图测试", Action::Command("test_screenshot"), true, cx))
                    .child(self.button("health", "检查客户端", Action::Command("health"), false, cx))
                    .child(self.button("devices", "读取设备列表", Action::Command("devices"), false, cx))
                    .child(self.button("open-devices", "打开设备页", Action::Command("open_devices"), false, cx)))
                .when_some(self.image_path.as_ref(), |card, path| card
                    .child(img(path.clone()).w_full().max_h(px(280.)).object_fit(ObjectFit::Contain))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(path.to_string_lossy().into_owned()))))
            .child(card().gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("聊天与发送测试"))
                .child(div().flex().items_end().gap_3().child(Self::field("目标聊天", &self.tool_target))
                    .child(self.button("tool-pick", "选择聊天", Action::Pick(None), false, cx)))
                .child(Self::field("消息 / 图片说明", &self.tool_message))
                .child(div().flex().flex_wrap().gap_2()
                    .child(self.button("history", "读取最近 30 分钟聊天", Action::Command("history"), false, cx))
                    .child(self.button("send-text", "发送文本", Action::Command("send_text"), false, cx))
                    .child(self.button("capture", "截取设备区域", Action::Command("capture"), false, cx))
                    .when(self.image_path.is_some(), |row| row.child(self.button("send-image", "发送截图", Action::Command("send_image"), false, cx)))
                    .child(self.button("full-flow", "截图并发送", Action::Command("send"), false, cx))))
            .child(card().gap_3()
                .child(div().flex().justify_between().items_center().child("诊断结果")
                    .child(self.button("copy", "复制结果", Action::Copy, false, cx)))
                .child(div().text_xs().text_color(rgb(MUTED)).children(
                    if self.output.is_empty() { vec!["操作结果会显示在这里".to_owned()] } else { self.output.lines().map(str::to_owned).collect() })))
            .into_any_element()
    }

    fn webview_page(&self, cx: &Context<Self>) -> AnyElement {
        let mut windows = div().flex().flex_col().gap_2();
        for (index, view) in self.webviews.iter().enumerate() {
            let id = view["webview_id"].as_str().unwrap_or_default();
            let ready = view["ready"] == true;
            windows = windows.child(self.button(
                ("webview", index),
                format!(
                    "{} · {} · {}",
                    view["title"].as_str().unwrap_or("小程序"),
                    if ready { "已就绪" } else { "加载中" },
                    view["url"].as_str().unwrap_or_default()
                ),
                Action::Webview(id.into()),
                self.selected_webview.as_deref() == Some(id),
                cx,
            ));
        }
        if self.webviews.is_empty() {
            windows = windows.child(
                div()
                    .text_sm()
                    .text_color(rgb(MUTED))
                    .child("填写 OA 机器人，点击“打开 OA”；已有窗口可直接刷新选择。"),
            );
        }
        div().flex().flex_col().gap_4()
            .child(div().text_xl().font_weight(FontWeight::BOLD).child("网页调试"))
            .child(card().gap_3()
                .child(div().flex().items_end().gap_3()
                    .child(Self::field("OA 机器人", &self.webview_bot))
                    .child(self.button("webview-open", "打开 OA", Action::Command("webview_open"), true, cx)))
                .child(div().text_sm().text_color(rgb(MUTED)).child("通过机器人的底部网页菜单打开 OA，等待加载完成后自动选择窗口。首次使用时请在 64Gram 完成打开确认。"))
                .child(div().flex().justify_between().items_center().child("小程序窗口")
                    .child(self.button("webview-refresh", "刷新窗口", Action::Command("webview_list"), false, cx)))
                .child(windows))
            .child(card().gap_3()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("JavaScript"))
                .child(div().text_sm().text_color(rgb(MUTED)).child("填写异步函数体，用 return 返回结果，支持 await。“进入考勤示例”只进入考勤页并读取状态；实际打卡提交需配置对应页面脚本。"))
                .child(div().flex().flex_wrap().gap_2()
                    .child(self.button("script-page", "页面信息", Action::WebviewExample(PAGE_SCRIPT), false, cx))
                    .child(self.button("script-buttons", "列出按钮", Action::WebviewExample(BUTTON_SCRIPT), false, cx))
                    .child(self.button("script-async", "异步示例", Action::WebviewExample(ASYNC_SCRIPT), false, cx))
                    .child(self.button("script-attendance", "进入考勤示例", Action::WebviewExample(ATTENDANCE_SCRIPT), false, cx)))
                .child(self.webview_script.clone())
                .child(div().flex().items_end().gap_3()
                    .child(Self::field("超时（毫秒）", &self.webview_timeout))
                    .child(self.button("webview-run", "执行脚本", Action::Command("webview_eval"), true, cx))
                    .child(self.button("webview-open-run", "打开并执行", Action::Command("webview_open_eval"), false, cx))
                    .child(self.button("webview-save", "保存脚本", Action::Command("webview_save_script"), false, cx))
                    .child(self.button("webview-load", "重新读取", Action::Command("webview_load_script"), false, cx)))
                .child(div().text_xs().text_color(rgb(MUTED)).child("保存位置：数据目录 / webview-debug.js，可用外部编辑器修改后重新读取。超时只停止等待，不会终止已经运行的脚本。")))
            .child(card().gap_3()
                .child(div().flex().justify_between().items_center().child("执行结果")
                    .child(self.button("webview-copy", "复制结果", Action::Copy, false, cx)))
                .child(div().id("webview-result").h(px(240.)).overflow_y_scroll().flex().flex_col().text_xs().text_color(rgb(MUTED)).children(
                    if self.webview_output.is_empty() { vec!["执行结果和错误会显示在这里".into()] }
                    else { self.webview_output.lines().take(2000).map(str::to_owned).collect::<Vec<_>>() })))
            .into_any_element()
    }

    fn logs_page(&self, cx: &Context<Self>) -> AnyElement {
        let mut page = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .child("运行日志"),
                )
                .child(self.button(
                    "refresh-logs",
                    "刷新最近三天",
                    Action::Command("logs"),
                    false,
                    cx,
                )),
        );
        if self.logs.is_empty() {
            page = page.child(card().child("最近三天暂无运行日志"));
        }
        for log in self.logs.iter().rev().take(200) {
            let state = log["status"].as_str().unwrap_or("info");
            let failed = state.contains("fail") || state.contains("error");
            page = page.child(
                card()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_sm()
                            .child(text(&log["time"]))
                            .child(
                                div()
                                    .text_color(rgb(if failed { 0xc34b4b } else { BLUE }))
                                    .child(state.to_owned()),
                            ),
                    )
                    .child(div().text_sm().child(text(&log["detail"])))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(format!(
                        "{}  {}",
                        text(&log["target"]),
                        text(&log["message"])
                    ))),
            );
        }
        page.into_any_element()
    }

    fn target_picker(&self, cx: &Context<Self>) -> AnyElement {
        let mut list = div()
            .id("chat-list")
            .overflow_y_scroll()
            .max_h(px(420.))
            .flex()
            .flex_col()
            .gap_2()
            .when(!self.pick_reply && self.pick_folder.is_none(), |list| {
                list.child(self.button(
                    "saved-target",
                    "收藏夹 / Saved Messages",
                    Action::Target("saved".into()),
                    false,
                    cx,
                ))
            });
        let mut visible = 0;
        for (index, target) in self.targets.iter().enumerate() {
            let selector = target["target"]
                .as_str()
                .or_else(|| target["selector"].as_str())
                .or_else(|| target["chat_id"].as_str())
                .unwrap_or_default();
            if selector.is_empty()
                || selector == "saved"
                || (self.pick_reply && !selector.parse::<i64>().is_ok_and(|id| id > 0))
                || self.pick_folder.as_ref().is_some_and(|folder| {
                    !target["folder_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|id| id.as_str() == Some(folder.as_str()))
                })
            {
                continue;
            }
            visible += 1;
            let name = target["name"]
                .as_str()
                .or_else(|| target["title"].as_str())
                .unwrap_or(selector);
            list = list.child(self.button(
                ("chat", index),
                name.to_owned(),
                Action::Target(selector.into()),
                false,
                cx,
            ));
        }
        if visible == 0 {
            list = list.child(div().text_sm().text_color(rgb(MUTED)).child(
                if self.busy.is_some() {
                    "正在读取聊天…"
                } else {
                    "没有可选聊天。请在客户端打开对应文件夹后刷新。"
                },
            ));
        }
        let folders = div()
            .id("folder-list")
            .max_h(px(120.))
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(self.button(
                "all-folders",
                "全部聊天",
                Action::Folder(None),
                self.pick_folder.is_none(),
                cx,
            ))
            .children(
                self.folders
                    .iter()
                    .enumerate()
                    .filter_map(|(index, folder)| {
                        let id = folder["id"].as_str()?;
                        let name = folder["name"].as_str().unwrap_or("未命名文件夹");
                        Some(self.button(
                            ("folder", index),
                            name.to_owned(),
                            Action::Folder(Some(id.into())),
                            self.pick_folder.as_deref() == Some(id),
                            cx,
                        ))
                    }),
            );
        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x14233988))
            .flex()
            .items_center()
            .justify_center()
            .child(
                card()
                    .w(px(620.))
                    .max_w_full()
                    .gap_4()
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child("选择目标聊天")
                            .child(self.button(
                                "close-picker",
                                "关闭",
                                Action::CancelPick,
                                false,
                                cx,
                            )),
                    )
                    .child(self.button(
                        "refresh-targets",
                        "刷新聊天列表",
                        Action::Command("targets"),
                        false,
                        cx,
                    ))
                    .child(folders)
                    .when(self.folders.is_empty() && self.busy.is_none(), |card| {
                        card.child(div().text_sm().text_color(rgb(MUTED)).child(
                            "未读到聊天文件夹。请使用新版配套 64Gram 客户端；也可从全部聊天选择。",
                        ))
                    })
                    .child(list),
            )
            .into_any_element()
    }
}

fn card() -> Div {
    div()
        .flex()
        .flex_col()
        .p_5()
        .rounded_lg()
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(0xffffff))
}

impl Render for CheckinApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.status["schedule_enabled"] == true;
        let content = match self.page {
            1 => self.reply_page(cx),
            2 => self.tools_page(cx),
            3 => self.logs_page(cx),
            4 => self.webview_page(cx),
            _ => self.schedules_page(cx),
        };
        let client_detail = self.bridge["detail"]
            .as_str()
            .or_else(|| self.bridge["message"].as_str())
            .unwrap_or("点击“检查客户端”查看连接状态");
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xf4f7fb))
            .text_color(rgb(INK))
            .font_family("Microsoft YaHei UI")
            .text_size(px(14.))
            .on_action(cx.listener(|this, _: &SaveSettings, window, cx| {
                let action = if this.page == 4 {
                    Action::Command("webview_save_script")
                } else {
                    Action::Save
                };
                this.act(action, window, cx)
            }))
            .on_action(|_: &NextField, window, cx| window.focus_next(cx))
            .on_action(|_: &PreviousField, window, cx| window.focus_prev(cx))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .px_6()
                    .py_4()
                    .bg(rgb(0xffffff))
                    .border_b_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Telegram 自动打卡"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(if self.offline {
                                        "离线预览 · 后台任务未启动"
                                    } else {
                                        "打卡计划、私聊查岗与运行记录"
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.button("save-global", "保存配置", Action::Save, false, cx))
                            .child(self.button(
                                "toggle-schedule",
                                if enabled {
                                    "暂停定时打卡"
                                } else {
                                    "启动定时打卡"
                                },
                                Action::Command(if enabled { "stop" } else { "start" }),
                                !enabled,
                                cx,
                            ))
                            .child(self.button("hide", "收起", Action::Hide, false, cx))
                            .child(self.button("quit", "退出", Action::Quit, false, cx)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .px_6()
                    .py_4()
                    .child(
                        card()
                            .flex_1()
                            .p_4()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(MUTED)).child("定时任务"))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(if enabled { 0x18846b } else { MUTED }))
                                    .child(if enabled { "运行中" } else { "已暂停" }),
                            ),
                    )
                    .child(
                        card()
                            .flex_1()
                            .p_4()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child("下一次预定打卡"),
                            )
                            .child(
                                self.status["next_send"]
                                    .as_str()
                                    .unwrap_or("暂无计划")
                                    .to_owned(),
                            ),
                    )
                    .child(
                        card()
                            .flex_1()
                            .p_4()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(MUTED)).child("待处理发送"))
                            .child(format!(
                                "{} 项",
                                self.status["pending_deliveries"]
                                    .as_array()
                                    .map_or(0, Vec::len)
                            )),
                    ),
            )
            .child(
                div().flex().gap_2().px_6().pb_3().children(
                    ["打卡任务", "私聊查岗", "工具与诊断", "运行日志", "网页调试"]
                        .into_iter()
                        .enumerate()
                        .map(|(page, label)| {
                            self.button(
                                ("page", page),
                                label,
                                Action::Page(page),
                                page == self.page,
                                cx,
                            )
                        }),
                ),
            )
            .child(
                div()
                    .id(("page-content", self.page))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_6()
                    .pb_6()
                    .child(content),
            )
            .child(
                div()
                    .px_6()
                    .py_3()
                    .bg(rgb(if self.error { 0xfff0ef } else { 0xffffff }))
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if self.error { 0xb54640 } else { INK }))
                            .child(format!(
                                "{}{}",
                                if self.dirty {
                                    "● 未保存修改  ·  "
                                } else {
                                    ""
                                },
                                self.notice
                            )),
                    )
                    .when_some(self.status["storage_error"].as_str(), |footer, error| {
                        footer.child(
                            div()
                                .text_sm()
                                .text_color(rgb(0xb54640))
                                .child(error.to_owned()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(MUTED))
                                    .child(client_detail.to_owned()),
                            )
                            .child(self.button(
                                "data-dir",
                                "数据目录",
                                Action::OpenData,
                                false,
                                cx,
                            )),
                    ),
            )
            .when(self.picking, |root| root.child(self.target_picker(cx)))
    }
}

fn command_label(command: &str) -> &str {
    match command {
        "save_config" => "保存配置",
        "start" => "启动定时打卡",
        "stop" => "暂停定时打卡",
        "health" => "检查客户端",
        "targets" => "读取聊天列表",
        "devices" => "读取设备列表",
        "open_devices" => "打开设备页",
        "history" => "读取聊天记录",
        "capture" => "截取设备区域",
        "send" => "截图并发送",
        "send_text" => "发送文本",
        "send_image" => "发送截图",
        "send_now" => "立即发送全部",
        "test_screenshot" => "截图诊断",
        "webview_open" => "打开 OA 并等待网页",
        "webview_open_eval" => "打开 OA 并执行脚本",
        "webview_list" => "读取网页窗口",
        "webview_eval" => "执行网页脚本",
        "webview_save_script" => "保存网页脚本",
        "webview_load_script" => "读取网页脚本",
        "logs" => "读取运行日志",
        _ => "操作",
    }
}

fn make_tray() -> Result<(TrayIcon, String, String), Box<dyn std::error::Error>> {
    let menu = Menu::new();
    let show = MenuItem::new("显示窗口", true, None);
    let quit = MenuItem::new("退出", true, None);
    menu.append(&show)?;
    menu.append(&quit)?;
    let image = image::load_from_memory(include_bytes!("../assets/icon.png"))?.to_rgba8();
    let (width, height) = image.dimensions();
    let icon = tray_icon::Icon::from_rgba(image.into_raw(), width, height)?;
    let tray = TrayIconBuilder::new()
        .with_tooltip("Telegram 自动打卡")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    Ok((tray, show.id().0.clone(), quit.id().0.clone()))
}

pub fn run(engine: Engine, offline: bool, screenshot_only: bool) {
    let platform = gpui_platform_windows::WindowsPlatform::new(false)
        .expect("failed to initialize the GPUI Windows platform");
    gpui::Application::with_platform(std::rc::Rc::new(platform)).run(move |cx| {
        text_input::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("ctrl-s", SaveSettings, None)]);
        let bounds = Bounds::centered(None, size(px(1120.), px(860.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(920.), px(640.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Telegram 自动打卡".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| CheckinApp::new(engine, offline, screenshot_only, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_user_entered_time_without_silently_changing_it() {
        assert_eq!(parse_time("09:05", "开始").unwrap(), (9, 5));
        assert_eq!(parse_time(" 23:59 ", "结束").unwrap(), (23, 59));
        for value in ["24:00", "10:60", "", "九点", "12", "12:30:00"] {
            assert!(parse_time(value, "时间").is_err(), "{value}");
        }
    }
}
