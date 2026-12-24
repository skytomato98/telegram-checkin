//! Authenticated loopback JSON protocol exposed by our Oxigram build.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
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

fn endpoint_path() -> PathBuf {
    super::data_dir().join("oxigram-bridge.json")
}

pub fn request(op: &str, mut args: Value) -> Result<Value, String> {
    let endpoint: Value = serde_json::from_slice(
        &std::fs::read(endpoint_path())
            .map_err(|_| "Oxigram 桥接未启动，请先启动本包附带的 Oxigram 并登录".to_string())?,
    )
    .map_err(|e| format!("Oxigram 桥接地址无效：{e}"))?;
    let port = endpoint["port"]
        .as_u64()
        .filter(|p| *p > 0 && *p <= 65535)
        .ok_or("Oxigram 桥接端口无效")?;
    if endpoint["protocol"] != 1 {
        return Err("Oxigram 桥接版本不匹配".into());
    }
    let token = endpoint["token"]
        .as_str()
        .filter(|token| token.len() == 64)
        .ok_or("Oxigram 桥接凭据无效")?;
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port as u16)),
        Duration::from_secs(3),
    )
    .map_err(|e| format!("Oxigram 桥接连接失败：{e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(125)))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| e.to_string())?;
    args["op"] = json!(op);
    args["token"] = json!(token);
    serde_json::to_writer(&mut stream, &args).map_err(|e| e.to_string())?;
    stream.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    let mut reader = BufReader::new(stream);
    // Server caps both requests and responses; avoid an unbounded local allocation.
    use std::io::Read;
    reader
        .by_ref()
        .take(4 * 1024 * 1024 + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| format!("读取 Oxigram 响应失败：{e}"))?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("Oxigram 响应超过上限".into());
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if value["status"] != "ok" {
        return Err(value["message"]
            .as_str()
            .unwrap_or("Oxigram 操作失败")
            .into());
    }
    Ok(value)
}

pub fn flood_wait_seconds(error: &str) -> Option<u64> {
    error
        .split_once("FLOOD_WAIT_")?
        .1
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}
pub fn ensure_injected() -> Result<Value, String> {
    health_check()
}
pub fn health_check() -> Result<Value, String> {
    request("status", json!({}))
}
pub fn open_devices() -> Result<Value, String> {
    request("open_devices", json!({}))
}
pub fn list_devices() -> Result<Value, String> {
    request("list_devices", json!({}))
}
pub fn list_targets() -> Result<Value, String> {
    request("list_targets", json!({}))
}
pub fn capture_devices(path: &Path) -> Result<Value, String> {
    request("capture_devices", json!({"path": path.to_string_lossy()}))
}
pub fn read_history(target: &str, since: i64, until: i64) -> Result<Vec<HistoryMessage>, String> {
    let result = request(
        "read_history",
        json!({"target": target, "since": since, "until": until}),
    )?;
    serde_json::from_value(result["messages"].clone()).map_err(|e| e.to_string())
}
pub fn send_photo_with_random_id(
    path: &str,
    caption: &str,
    target: &str,
    random_id: u64,
) -> Result<Value, String> {
    if random_id == 0 {
        return Err("发送编号不能为零".into());
    }
    request(
        "send_photo",
        json!({"path": path, "caption": caption, "target": target,
        "random_id": random_id.to_string()}),
    )
}
pub fn send_photo(path: &str, caption: &str, target: &str) -> Result<Value, String> {
    send_photo_with_random_id(path, caption, target, rand::random::<u64>().max(1))
}
pub fn resolve_private_target(target: &str) -> Result<String, String> {
    let target = super::auto_reply::normalize_target(target)?;
    if target.starts_with('@') {
        return Err("Oxigram 实验桥接需要填写数字 UserID".into());
    }
    Ok(target)
}

pub fn send_private_reply(target: &str, text: &str, random_id: u64) -> Result<(), String> {
    if !target.parse::<i64>().is_ok_and(|id| id > 0) || text.trim().is_empty() || random_id == 0 {
        return Err("私聊回复参数无效".into());
    }
    request(
        "send_private_reply",
        json!({"target": target, "message": text,
        "random_id": random_id.to_string()}),
    )
    .map(|_| ())
}
pub fn send_message(message: &str, target: &str) -> Result<Value, String> {
    request(
        "send_message",
        json!({"target": target, "message": message,
        "random_id": rand::random::<u64>().max(1).to_string()}),
    )
}
