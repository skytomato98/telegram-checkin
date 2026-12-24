use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BRIDGE_PROTOCOL: u64 = 3;
const MAX_WS_FRAME: usize = 4 * 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
static FLOOD_UNTIL: Mutex<Option<Instant>> = Mutex::new(None);

pub fn flood_wait_seconds(error: &str) -> Option<u64> {
    let tail = error.split_once("FLOOD_WAIT_")?.1;
    tail.chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

fn remember_flood_wait(error: &str) {
    if let Some(seconds) = flood_wait_seconds(error) {
        if let Some(until) =
            Instant::now().checked_add(Duration::from_secs(seconds.saturating_add(1)))
        {
            if let Ok(mut saved) = FLOOD_UNTIL.lock() {
                *saved = Some(saved.map_or(until, |previous| previous.max(until)));
            }
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Discovery {
    pid: u32,
    port: u16,
    #[allow(dead_code)]
    url: String,
    token: String,
    protocol: u64,
}

fn status_detail(response: &Value) -> (&'static str, &'static str) {
    if response.get("client_ready") != Some(&Value::Bool(true))
        || response.get("command_enabled") != Some(&Value::Bool(true))
        || response.get("session_alive") != Some(&Value::Bool(true))
    {
        (
            "session_unavailable",
            "本地桥接可连接，但客户端会话尚未就绪，等待客户端恢复",
        )
    } else if response.get("logged_in") != Some(&Value::Bool(true)) {
        (
            "login_required",
            "本地桥接正常，客户端尚未登录，请先登录 64Gram",
        )
    } else if response.get("api_ready") != Some(&Value::Bool(true)) {
        (
            "network_wait",
            "本地桥接正常，Telegram 网络未就绪，等待客户端重连并自动重试",
        )
    } else {
        ("ready", "本地桥接和 Telegram 网络均已就绪")
    }
}

pub fn ensure_injected() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let mut response = connection.request_with_timeout(
        json!({ "op": "status", "id": request_id }),
        Duration::from_secs(5),
    )?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err("本地桥接状态查询失败，等待自动重试".into());
    }
    let (state, detail) = status_detail(&response);
    response["connection_state"] = json!(state);
    response["detail"] = json!(detail);
    response["ready"] = json!(state == "ready");
    Ok(response)
}

pub fn health_check() -> Result<Value, String> {
    let response = ensure_injected()?;
    if response["ready"] != true {
        return Err(response["detail"]
            .as_str()
            .unwrap_or("客户端尚未就绪")
            .into());
    }
    Ok(response)
}

pub fn open_devices() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "open_devices",
        "id": request_id,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram could not open the devices page")
            .to_string());
    }
    Ok(response)
}

pub fn wait_devices_page() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "wait_devices_page",
        "id": request_id,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram devices page is not ready")
            .to_string());
    }
    Ok(response)
}

pub fn devices_page_state() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "devices_page_state",
        "id": request_id,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram devices page is not ready")
            .to_string());
    }
    Ok(response)
}

pub fn list_devices() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "list_devices",
        "id": request_id,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram could not list active sessions")
            .to_string());
    }
    Ok(response)
}

pub fn list_targets() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "list_targets",
        "id": request_id,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram could not list chats")
            .to_string());
    }
    Ok(response)
}

pub fn list_webviews() -> Result<Value, String> {
    let (_, mut connection) = connect_bridge()?;
    let response = connection.request(json!({
        "op": "webview_list",
        "id": format!("{:016x}", rand::thread_rng().next_u64()),
    }))?;
    if response["status"] != "ok" || !response["webviews"].is_array() {
        return Err("客户端未返回网页窗口列表，请使用配套的新桥接版 64Gram".into());
    }
    Ok(response)
}

fn webview_open_command(target: &str) -> Result<Value, String> {
    let target = super::auto_reply::normalize_target(target)
        .map_err(|_| "请填写 OA 机器人的 @用户名或数字 UserID（正整数）".to_owned())?;
    Ok(json!({
        "op": "webview_open",
        "id": format!("{:016x}", rand::thread_rng().next_u64()),
        "target": target,
    }))
}

pub fn open_webview(target: &str) -> Result<Value, String> {
    let command = webview_open_command(target)?;
    let (_, mut connection) = connect_bridge()?;
    let response = connection.request_with_timeout(command, Duration::from_secs(60))?;
    opened_webview_id(&response)?;
    Ok(response)
}

fn opened_webview_id(response: &Value) -> Result<&str, String> {
    if response["status"] != "ok" || response["ready"] != true {
        return Err(response["message"]
            .as_str()
            .unwrap_or("OA 小程序未就绪，请在 64Gram 检查首次打开确认或网络状态")
            .into());
    }
    response["webview_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| "客户端没有返回 OA 窗口 ID，请更新配套 64Gram".into())
}

pub fn open_and_eval_webview(target: &str, script: &str, timeout_ms: u64) -> Result<Value, String> {
    webview_eval_command("validate-before-open", script, timeout_ms)?;
    let opened = open_webview(target)?;
    let webview_id = opened_webview_id(&opened)?;
    let mut result = eval_webview(webview_id, script, timeout_ms)?;
    result["opened"] = opened;
    Ok(result)
}

fn webview_eval_command(webview_id: &str, script: &str, timeout_ms: u64) -> Result<Value, String> {
    if webview_id.trim().is_empty() {
        return Err("请先刷新并选择小程序窗口".into());
    }
    if script.trim().is_empty() || script.len() > 256 * 1024 {
        return Err("脚本不能为空，且不能超过 256 KiB".into());
    }
    if !(1..=60_000).contains(&timeout_ms) {
        return Err("脚本超时必须在 1～60000 毫秒之间".into());
    }
    Ok(json!({
        "op": "webview_eval",
        "id": format!("{:016x}", rand::thread_rng().next_u64()),
        "webview_id": webview_id,
        "script": script,
        "timeout_ms": timeout_ms,
    }))
}

pub fn eval_webview(webview_id: &str, script: &str, timeout_ms: u64) -> Result<Value, String> {
    let command = webview_eval_command(webview_id, script, timeout_ms)?;
    let (_, mut connection) = connect_bridge()?;
    connection.request_with_timeout(command, Duration::from_millis(timeout_ms + 5000))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HistoryMessage {
    pub id: i64,
    pub date: i64,
    pub text: String,
    pub own: bool,
    pub photo: bool,
    pub bot: bool,
    pub reply_to: i64,
    pub sender_id: String,
}

pub fn read_history(target: &str, since: i64, until: i64) -> Result<Vec<HistoryMessage>, String> {
    let (_, mut connection) = connect_bridge()?;
    let mut messages = Vec::new();
    let mut offset = 0;
    let deadline = Instant::now() + Duration::from_secs(50);
    for _ in 0..20 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let response = connection.request_with_timeout(
            json!({
                "op": "read_history",
                "id": format!("{:016x}", rand::thread_rng().next_u64()),
                "target": target,
                "offset_id": offset,
                "before": until + 1,
            }),
            remaining.min(Duration::from_secs(35)),
        )?;
        if response.get("status").and_then(Value::as_str) != Some("ok") {
            return Err(format!(
                "聊天记录读取失败，目标={target}：{}",
                response
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("未知桥接错误")
            ));
        }
        let page: Vec<HistoryMessage> = serde_json::from_value(
            response
                .get("messages")
                .cloned()
                .ok_or("history response has no messages")?,
        )
        .map_err(|error| format!("invalid history response: {error}"))?;
        messages.extend(
            page.into_iter()
                .filter(|message| message.date >= since && message.date <= until),
        );
        let oldest = response.get("oldest").and_then(Value::as_i64).unwrap_or(0);
        let next = response
            .get("next_offset")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if response.get("empty").and_then(Value::as_bool) == Some(true)
            || (oldest > 0 && oldest < since)
            || next == 0
        {
            return Ok(messages);
        }
        if offset != 0 && next >= offset {
            return Err("聊天记录分页没有前进，无法完成校验".into());
        }
        offset = next;
    }
    Err("聊天记录读取达到分页或时间上限，尚不能确认完整结果".into())
}

pub fn send_photo(image_path: &str, caption: &str, target: &str) -> Result<Value, String> {
    let random_id = loop {
        let value = rand::thread_rng().next_u64();
        if value != 0 {
            break value;
        }
    };
    send_photo_with_random_id(image_path, caption, target, random_id)
}

pub fn send_photo_with_random_id(
    image_path: &str,
    caption: &str,
    target: &str,
    random_id: u64,
) -> Result<Value, String> {
    if !std::path::Path::new(image_path).is_file() {
        return Err(format!("image file not found: {image_path}"));
    }
    if target.trim().is_empty() {
        return Err("Kotatogram target is empty".to_string());
    }
    if random_id == 0 {
        return Err("Kotatogram random_id must be non-zero".to_string());
    }

    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(photo_command(
        &request_id,
        image_path,
        caption,
        target,
        random_id,
    ))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram did not confirm the message")
            .to_string());
    }
    Ok(json!({
        "status": "ok",
        "target": target,
        "chat_id": response.get("chat_id").cloned().unwrap_or(Value::Null),
        "caption": caption,
        "delivery": response,
        "delivery_confirmed": true,
        "random_id": random_id,
        "engine": "kotatogram-apiwrap",
    }))
}

fn photo_command(
    request_id: &str,
    image_path: &str,
    caption: &str,
    target: &str,
    random_id: u64,
) -> Value {
    json!({
        "op": "send_photo",
        "id": request_id,
        "target": target,
        "path": image_path,
        "caption": caption,
        "random_id": random_id.to_string(),
    })
}

pub fn resolve_private_target(target: &str) -> Result<String, String> {
    let target = super::auto_reply::normalize_target(target)?;
    if !target.starts_with('@') {
        return Ok(target);
    }
    let (_, mut connection) = connect_bridge()?;
    let response = connection.request(json!({
        "op": "resolve_target",
        "id": format!("{:016x}", rand::thread_rng().next_u64()),
        "target": target,
    }))?;
    private_target_id(&response)
}

fn private_target_id(response: &Value) -> Result<String, String> {
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("无法解析查岗机器人用户名")
            .into());
    }
    let id = response
        .get("chat_id")
        .and_then(|id| {
            id.as_i64()
                .or_else(|| id.as_str().and_then(|value| value.parse().ok()))
        })
        .filter(|id| *id > 0)
        .ok_or("查岗目标必须是机器人或个人私聊，不能是群组或频道")?;
    Ok(id.to_string())
}

pub fn send_private_reply(target: &str, text: &str, random_id: u64) -> Result<(), String> {
    if !target.parse::<i64>().is_ok_and(|id| id > 0) || text.trim().is_empty() || random_id == 0 {
        return Err("自动回复的私聊 UserID、内容或发送编号无效".into());
    }
    let (_, mut connection) = connect_bridge()?;
    let response = connection.request(json!({
        "op": "send_private_reply",
        "id": format!("{:016x}", rand::thread_rng().next_u64()),
        "target": target,
        "message": text,
        "random_id": random_id.to_string(),
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram 未确认私聊回复，请确认已更新 Kotatogram.exe")
            .into());
    }
    Ok(())
}

pub fn send_message(message: &str, target: &str) -> Result<Value, String> {
    if message.trim().is_empty() {
        return Err("Kotatogram message is empty".to_string());
    }
    if target.trim().is_empty() {
        return Err("Kotatogram target is empty".to_string());
    }

    let (_, mut connection) = connect_bridge()?;
    let request_id = format!("{:016x}", rand::thread_rng().next_u64());
    let response = connection.request(json!({
        "op": "send_message",
        "id": request_id,
        "target": target,
        "message": message,
    }))?;
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Err(response
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Kotatogram did not confirm the message")
            .to_string());
    }
    Ok(json!({
        "status": "ok",
        "target": target,
        "chat_id": response.get("chat_id").cloned().unwrap_or(Value::Null),
        "message": message,
        "delivery": response,
        "delivery_confirmed": true,
        "engine": "kotatogram-apiwrap",
    }))
}

fn discovery_directory() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("telegram-checkin")
}

fn connect_bridge() -> Result<(Discovery, BridgeConnection), String> {
    let mut last_error = String::new();
    for attempt in 0..2 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        match connect_bridge_once(&discovery_directory()) {
            Ok(connection) => return Ok(connection),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

fn connect_bridge_once(
    directory: &std::path::Path,
) -> Result<(Discovery, BridgeConnection), String> {
    let mut paths = fs::read_dir(directory)
        .map_err(|error| format!("read Kotatogram bridge directory failed: {error}"))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("kotatogram-bridge-") && name.ends_with(".json")
                })
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| {
        fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
    });
    paths.reverse();

    let mut last_error = None;
    for path in paths {
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                last_error = Some(error.to_string());
                continue;
            }
        };
        let info = match serde_json::from_str::<Discovery>(&text) {
            Ok(info) if info.protocol == BRIDGE_PROTOCOL => info,
            Ok(_) => continue,
            Err(error) => {
                last_error = Some(error.to_string());
                continue;
            }
        };
        match BridgeConnection::open(&info) {
            Ok(connection) => return Ok((info, connection)),
            Err(error) => last_error = Some(format!("PID {}: {error}", info.pid)),
        }
    }

    let suffix = last_error
        .map(|error| format!("; last discovery error: {error}"))
        .unwrap_or_default();
    Err(format!(
        "本地桥接暂不可连接（已重新发现并连接 2 次），后台将继续重试；请确认 64Gram 正在运行{suffix}"
    ))
}

struct BridgeConnection {
    stream: TcpStream,
}

impl BridgeConnection {
    fn open(info: &Discovery) -> Result<Self, String> {
        let address = format!("127.0.0.1:{}", info.port);
        let socket = address
            .to_socket_addrs()
            .map_err(|error| format!("resolve Kotatogram bridge address failed: {error}"))?
            .next()
            .ok_or_else(|| "Kotatogram bridge address has no socket".to_string())?;
        let mut stream = TcpStream::connect_timeout(&socket, Duration::from_secs(3))
            .map_err(|error| format!("connect Kotatogram bridge failed: {error}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(|error| error.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .map_err(|error| error.to_string())?;

        let mut key_bytes = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut key_bytes);
        let key = BASE64.encode(key_bytes);
        let request = format!(
            "GET /?token={} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {}\r\n\r\n",
            info.token, key, info.token
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|error| format!("send Kotatogram bridge handshake failed: {error}"))?;
        let headers = read_http_headers(&mut stream)?;
        if !headers.starts_with("HTTP/1.1 101") {
            return Err(format!("Kotatogram bridge handshake rejected: {headers}"));
        }

        let mut connection = Self { stream };
        let (opcode, payload) = connection.read_frame(Instant::now() + Duration::from_secs(3))?;
        if opcode != 0x1 {
            return Err("Kotatogram bridge did not send a status frame".to_string());
        }
        let status: Value = serde_json::from_slice(&payload)
            .map_err(|error| format!("invalid Kotatogram bridge status: {error}"))?;
        if status.get("event").and_then(Value::as_str) != Some("status")
            || status.get("command_enabled") != Some(&Value::Bool(true))
        {
            return Err("Kotatogram bridge status is not ready".to_string());
        }
        Ok(connection)
    }

    fn request(&mut self, command: Value) -> Result<Value, String> {
        self.request_with_timeout(command, COMMAND_TIMEOUT)
    }

    fn request_with_timeout(&mut self, command: Value, timeout: Duration) -> Result<Value, String> {
        if !matches!(
            command.get("op").and_then(Value::as_str),
            Some("status" | "devices_page_state" | "webview_list" | "webview_eval")
        ) {
            if let Some(remaining) = FLOOD_UNTIL
                .lock()
                .ok()
                .and_then(|saved| *saved)
                .map(|until| until.saturating_duration_since(Instant::now()))
                .filter(|remaining| !remaining.is_zero())
            {
                return Err(format!(
                    "FLOOD_WAIT_{}：Telegram 限流等待中，稍后自动重试",
                    remaining.as_secs().saturating_add(1)
                ));
            }
        }
        let request_id = command
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut debug = Vec::new();
        self.send_text(&command.to_string())?;
        let deadline = Instant::now() + timeout;
        loop {
            let (opcode, payload) = self.read_frame(deadline)?;
            match opcode {
                0x9 => self.send_frame(0xA, &payload)?,
                0x8 => return Err("Kotatogram bridge closed the connection".to_string()),
                0x1 => {
                    let event: Value = serde_json::from_slice(&payload)
                        .map_err(|error| format!("invalid Kotatogram bridge event: {error}"))?;
                    if event.get("id").and_then(Value::as_str) != Some(&request_id) {
                        continue;
                    }
                    match event.get("event").and_then(Value::as_str) {
                        Some("accepted") | Some("progress") => debug.push(event),
                        Some("error") => {
                            let message = event
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Kotatogram bridge command failed")
                                .to_string();
                            let state = event
                                .get("state")
                                .map(|value| format!("; state={value}"))
                                .unwrap_or_default();
                            remember_flood_wait(&message);
                            return Err(format!(
                                "{message}{state}; bridge_debug={}",
                                Value::Array(debug)
                            ));
                        }
                        Some("result") => {
                            let mut result = event;
                            if let Some(message) = result.get("message").and_then(Value::as_str) {
                                remember_flood_wait(message);
                            }
                            if let Some(object) = result.as_object_mut() {
                                object.insert("debug".to_string(), Value::Array(debug));
                            }
                            return Ok(result);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(0x1, text.as_bytes())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        if payload.len() > MAX_WS_FRAME {
            return Err("Kotatogram bridge WebSocket frame is too large".to_string());
        }
        let mut header = Vec::with_capacity(14);
        header.push(0x80 | (opcode & 0x0f));
        match payload.len() {
            0..=125 => header.push(0x80 | payload.len() as u8),
            126..=65_535 => {
                header.push(0x80 | 126);
                header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            length => {
                header.push(0x80 | 127);
                header.extend_from_slice(&(length as u64).to_be_bytes());
            }
        }
        let mut mask = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut mask);
        header.extend_from_slice(&mask);
        self.stream
            .write_all(&header)
            .map_err(|error| format!("write Kotatogram bridge frame failed: {error}"))?;
        let mut masked = payload.to_vec();
        for (index, byte) in masked.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
        self.stream
            .write_all(&masked)
            .map_err(|error| format!("write Kotatogram bridge payload failed: {error}"))
    }

    fn read_frame(&mut self, deadline: Instant) -> Result<(u8, Vec<u8>), String> {
        let mut first = [0u8; 2];
        self.read_exact_until(&mut first, deadline)?;
        let opcode = first[0] & 0x0f;
        let masked = first[1] & 0x80 != 0;
        let mut length = (first[1] & 0x7f) as usize;
        if length == 126 {
            let mut bytes = [0u8; 2];
            self.read_exact_until(&mut bytes, deadline)?;
            length = u16::from_be_bytes(bytes) as usize;
        } else if length == 127 {
            let mut bytes = [0u8; 8];
            self.read_exact_until(&mut bytes, deadline)?;
            length = usize::try_from(u64::from_be_bytes(bytes))
                .map_err(|_| "Kotatogram bridge frame length overflow".to_string())?;
        }
        if length > MAX_WS_FRAME {
            return Err("Kotatogram bridge WebSocket frame is too large".to_string());
        }
        let mut mask = [0u8; 4];
        if masked {
            self.read_exact_until(&mut mask, deadline)?;
        }
        let mut payload = vec![0u8; length];
        self.read_exact_until(&mut payload, deadline)?;
        if masked {
            for (index, byte) in payload.iter_mut().enumerate() {
                *byte ^= mask[index % 4];
            }
        }
        Ok((opcode, payload))
    }

    fn read_exact_until(&mut self, buffer: &mut [u8], deadline: Instant) -> Result<(), String> {
        let mut offset = 0usize;
        while offset < buffer.len() {
            if Instant::now() >= deadline {
                return Err("timed out waiting for Kotatogram bridge response".to_string());
            }
            match self.stream.read(&mut buffer[offset..]) {
                Ok(0) => return Err("Kotatogram bridge closed the WebSocket".to_string()),
                Ok(count) => offset += count,
                Err(error)
                    if error.kind() == ErrorKind::WouldBlock
                        || error.kind() == ErrorKind::TimedOut =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => return Err(format!("read Kotatogram bridge frame failed: {error}")),
            }
        }
        Ok(())
    }
}

fn read_http_headers(stream: &mut TcpStream) -> Result<String, String> {
    let mut bytes = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while bytes.len() < 16 * 1024 {
        stream
            .read_exact(&mut byte)
            .map_err(|error| format!("read Kotatogram bridge handshake failed: {error}"))?;
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return String::from_utf8(bytes)
                .map_err(|_| "Kotatogram bridge returned non-UTF8 handshake".to_string());
        }
    }
    Err("Kotatogram bridge handshake headers are too large".to_string())
}

#[cfg(test)]
mod tests {
    use super::photo_command;

    #[test]
    fn private_username_resolution_requires_a_positive_private_chat_id() {
        use serde_json::json;
        assert_eq!(
            super::private_target_id(&json!({"status":"ok","chat_id":"123456789"})).unwrap(),
            "123456789"
        );
        assert_eq!(
            super::private_target_id(&json!({"status":"ok","chat_id":123456789})).unwrap(),
            "123456789"
        );
        for result in [
            json!({"status":"ok","chat_id":"-100123456"}),
            json!({"status":"ok"}),
            json!({"status":"error","message":"USERNAME_NOT_OCCUPIED"}),
            json!({"status":"ok","chat_id":0}),
        ] {
            assert!(super::private_target_id(&result).is_err());
        }
    }

    #[test]
    fn bridge_status_distinguishes_network_wait_login_and_session_failure() {
        use serde_json::json;
        let mut status = json!({"client_ready":true, "command_enabled":true,
            "session_alive":true, "logged_in":true, "api_ready":true});
        assert_eq!(super::status_detail(&status).0, "ready");
        status["api_ready"] = json!(false);
        assert_eq!(super::status_detail(&status).0, "network_wait");
        status["logged_in"] = json!(false);
        assert_eq!(super::status_detail(&status).0, "login_required");
        status["session_alive"] = json!(false);
        assert_eq!(super::status_detail(&status).0, "session_unavailable");
        assert_ne!(super::status_detail(&json!({})).0, "ready");
    }

    #[test]
    fn discovery_returns_the_verified_socket_and_retains_connection_failures() {
        use super::*;
        let directory = std::env::temp_dir().join(format!(
            "checkin-bridge-test-{:016x}",
            rand::random::<u64>()
        ));
        fs::create_dir_all(&directory).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let path = directory.join("kotatogram-bridge-123.json");
        fs::write(
            &path,
            json!({"pid":123, "port":port, "url":"", "token":"test-only", "protocol":3})
                .to_string(),
        )
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let headers = read_http_headers(&mut stream).unwrap();
            assert!(headers.contains("Bearer test-only"));
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
                .unwrap();
            let status = br#"{"event":"status","command_enabled":true}"#;
            stream.write_all(&[0x81, status.len() as u8]).unwrap();
            stream.write_all(status).unwrap();
            let mut first_byte = [0];
            stream.read_exact(&mut first_byte).unwrap();
            assert_eq!(first_byte[0], 0x81);
        });
        let (info, mut connection) = connect_bridge_once(&directory).unwrap();
        assert_eq!(info.pid, 123);
        connection.send_text("{}").unwrap();
        server.join().unwrap();
        drop(connection);
        let error = connect_bridge_once(&directory).err().unwrap();
        assert!(error.contains("PID 123"));
        assert!(error.contains("connect Kotatogram bridge failed"));
        assert!(!error.contains("test-only"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn parses_flood_wait_without_debug_numbers_or_overflow() {
        assert_eq!(
            super::flood_wait_seconds("FLOOD_WAIT_180; id=123"),
            Some(180)
        );
        assert_eq!(super::flood_wait_seconds("timed out 120"), None);
        assert_eq!(super::flood_wait_seconds("FLOOD_WAIT_invalid"), None);
        assert_eq!(
            super::flood_wait_seconds("FLOOD_WAIT_9999999999999999999999999"),
            None
        );
    }

    #[test]
    fn oa_open_validates_bot_target_and_requires_a_ready_exact_window() {
        use serde_json::json;
        assert_eq!(
            super::webview_open_command(" @HUB_OA_PROD_BOT ").unwrap()["target"],
            "@hub_oa_prod_bot"
        );
        assert_eq!(
            super::webview_open_command("123456789").unwrap()["target"],
            "123456789"
        );
        for target in ["", "saved", "-123", "https://example.invalid", "@x"] {
            assert!(super::webview_open_command(target).is_err());
        }
        assert_eq!(
            super::opened_webview_id(&json!({"status":"ok","ready":true,"webview_id":"oa-42"}))
                .unwrap(),
            "oa-42"
        );
        for response in [
            json!({"status":"ok","ready":false,"webview_id":"oa"}),
            json!({"status":"ok","ready":true}),
            json!({"status":"ok","ready":true,"webview_id":""}),
            json!({"status":"error","message":"menu unavailable"}),
        ] {
            assert!(super::opened_webview_id(&response).is_err());
        }
    }

    #[test]
    fn webview_commands_preserve_multiline_scripts_and_reject_invalid_limits() {
        let script = "// 保留换行\nawait Promise.resolve();\nreturn '中文🍎';";
        let command = super::webview_eval_command("view-1", script, 60000).unwrap();
        assert_eq!(command["script"], script);
        assert_eq!(command["timeout_ms"], 60000);
        for (window, source, timeout) in [
            ("", script, 1),
            ("view", " ", 1),
            ("view", script, 0),
            ("view", script, 60001),
        ] {
            assert!(super::webview_eval_command(window, source, timeout).is_err());
        }
        assert!(super::webview_eval_command("view", &"中".repeat(90000), 1000).is_err());
    }

    #[test]
    fn photo_command_preserves_delivery_random_id() {
        let command = photo_command("request", "capture.png", "hello", "saved", 42);
        assert_eq!(command["random_id"], "42");
        assert_eq!(command["path"], "capture.png");
        assert_eq!(command["target"], "saved");
    }
}
