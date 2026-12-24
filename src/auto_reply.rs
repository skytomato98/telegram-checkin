use crate::kotatogram_bridge::HistoryMessage;
use rand::Rng;
use serde::{Deserialize, Serialize};

pub const DEFAULT_BOT: &str = "@chagang001_bot";
pub const RULE_VERSION: u32 = 1;
const RESPONSE_WINDOW: i64 = 30 * 60;
const MAX_REPLY_DELAY: i64 = 120;

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    // Retain the stored field name for existing configurations; also accepts @username.
    pub user_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            user_id: DEFAULT_BOT.into(),
        }
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        normalize_target(&self.user_id).map(|_| ())
    }
}

pub fn normalize_target(target: &str) -> Result<String, String> {
    let target = target.trim();
    if let Ok(id) = target.parse::<i64>() {
        if id > 0 {
            return Ok(id.to_string());
        }
    }
    if let Some(username) = target.strip_prefix('@') {
        if (5..=32).contains(&username.len())
            && username.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && username
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Ok(format!("@{}", username.to_ascii_lowercase()));
        }
    }
    Err("请填写查岗机器人的 @用户名或数字 UserID（正整数）".into())
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Reply {
    pub user_id: String,
    pub message_id: i64,
    pub received_at: i64,
    pub text: String,
    pub random_id: u64,
    pub next_attempt: i64,
    pub sent: bool,
    pub expired: bool,
    #[serde(default)]
    pub receipt_status: String,
    #[serde(default)]
    pub receipt_message_id: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    pub user_id: String,
    pub resolved_user_id: String,
    pub rule_version: u32,
    pub since: i64,
    pub replies: Vec<Reply>,
    pub detail: String,
    pub last_poll: Option<i64>,
    pub next_poll: i64,
}

impl State {
    pub fn activate(&mut self, user_id: &str, now: i64) {
        self.user_id = user_id.into();
        self.resolved_user_id = if user_id.parse::<i64>().is_ok() {
            user_id.into()
        } else {
            String::new()
        };
        self.rule_version = RULE_VERSION;
        self.since = now;
        self.last_poll = None;
        self.next_poll = 0;
        self.detail = "已开启，等待新的查岗关键词提醒".into();
        for reply in &mut self.replies {
            if !reply.sent {
                reply.expired = true;
            }
        }
    }

    /// Return newly matched bot receipts so callers can persist and log them once.
    pub fn observe(&mut self, messages: &[HistoryMessage], now: i64) -> Vec<Reply> {
        self.replies.retain(|reply| {
            reply.received_at >= now - 2 * 86400 || (!reply.sent && !reply.expired)
        });
        let mut ordered: Vec<_> = messages
            .iter()
            .filter(|m| m.id > 0 && m.date <= now)
            .collect();
        ordered.sort_by_key(|m| m.id);
        for message in &ordered {
            if message.own
                || message.sender_id != self.resolved_user_id
                || message.date < self.since
                || message.date < now - RESPONSE_WINDOW
                || self
                    .replies
                    .iter()
                    .any(|r| r.user_id == self.resolved_user_id && r.message_id == message.id)
            {
                continue;
            }
            let text = match keyword(&message.text) {
                Ok(Some(text)) => text,
                Ok(None) => continue,
                Err(error) => {
                    self.detail = format!(
                        "查岗消息 {} 无法确定关键词，请人工处理：{error}",
                        message.id
                    );
                    continue;
                }
            };
            let delay = rand::thread_rng().gen_range(0..=MAX_REPLY_DELAY);
            self.replies.push(Reply {
                user_id: self.resolved_user_id.clone(),
                message_id: message.id,
                received_at: message.date,
                text,
                random_id: rand::thread_rng().gen_range(1..=u64::MAX),
                next_attempt: now.saturating_add(delay),
                sent: false,
                expired: false,
                receipt_status: String::new(),
                receipt_message_id: 0,
            });
            self.detail = format!(
                "已识别查岗消息 {}，随机等待 {} 秒后回复关键词“{}”",
                message.id,
                delay,
                self.replies.last().unwrap().text
            );
        }
        // Detect an existing matching outgoing reply, including one sent manually or just
        // before a crash. Require a later message ID and a valid response time window.
        for reply in &mut self.replies {
            if reply.user_id != self.resolved_user_id || reply.expired {
                continue;
            }
            if ordered.iter().any(|m| {
                m.own
                    && m.id > reply.message_id
                    && m.text == reply.text
                    && m.date >= reply.received_at
                    && m.date <= reply.received_at + RESPONSE_WINDOW
            }) {
                if !reply.sent {
                    reply.sent = true;
                    self.detail = format!("关键词“{}”已发送，等待查岗机器人确认", reply.text);
                }
            }
        }
        let mut confirmed = Vec::new();
        for receipt in &ordered {
            if receipt.own || receipt.sender_id != self.resolved_user_id {
                continue;
            }
            let Some(status) = receipt_status(&receipt.text) else {
                continue;
            };
            // A staff number repeats across checks. Associate by chronological message
            // order and the actual outgoing keyword, never by the staff number alone.
            let candidate = self
                .replies
                .iter()
                .enumerate()
                .filter(|(_, reply)| {
                    reply.user_id == self.resolved_user_id
                        && !reply.expired
                        && reply.receipt_status.is_empty()
                        && reply.message_id < receipt.id
                        && reply.received_at <= receipt.date
                        && receipt.date <= reply.received_at + RESPONSE_WINDOW + 300
                        && ordered.iter().any(|own| {
                            own.own
                                && own.text == reply.text
                                && own.id > reply.message_id
                                && own.id < receipt.id
                                && own.date >= reply.received_at
                                && own.date <= receipt.date
                                && own.date <= reply.received_at + RESPONSE_WINDOW
                        })
                        && !ordered.iter().any(|next| {
                            !next.own
                                && next.sender_id == self.resolved_user_id
                                && next.id > reply.message_id
                                && next.id < receipt.id
                                && keyword(&next.text).ok().flatten().is_some()
                        })
                })
                .max_by_key(|(_, r)| r.message_id)
                .map(|(index, _)| index);
            if let Some(index) = candidate {
                let reply = &mut self.replies[index];
                reply.sent = true;
                reply.receipt_status = status.into();
                reply.receipt_message_id = receipt.id;
                self.detail = format!(
                    "查岗机器人已确认：{}（关键词：{}）",
                    receipt_label(status),
                    reply.text
                );
                confirmed.push(reply.clone());
            }
        }
        for reply in &mut self.replies {
            if reply.user_id != self.resolved_user_id
                || reply.expired
                || !reply.receipt_status.is_empty()
            {
                continue;
            }
            if reply.received_at + RESPONSE_WINDOW < now {
                if reply.sent {
                    self.detail = format!(
                        "关键词“{}”已发送，但尚未匹配到查岗回执，请人工核对",
                        reply.text
                    );
                } else {
                    self.detail = format!(
                        "查岗消息 {} 已超过 30 分钟，停止重试，请人工处理",
                        reply.message_id
                    );
                }
                reply.expired = true;
            }
        }
        if self.detail.starts_with("自动回复读取或保存失败") {
            self.detail = "私聊读取已恢复，等待新的查岗关键词提醒".into();
        }
        self.last_poll = Some(now);
        confirmed
    }

    pub fn poll_interval(&self, now: i64) -> u64 {
        self.replies
            .iter()
            .filter(|reply| {
                reply.user_id == self.resolved_user_id
                    && !reply.sent
                    && !reply.expired
                    && reply.received_at >= self.since
                    && reply.received_at >= now - RESPONSE_WINDOW
            })
            .map(|reply| reply.next_attempt.saturating_sub(now).clamp(1, 30) as u64)
            .min()
            .unwrap_or(30)
    }

    pub fn next_reply(&self, now: i64) -> Option<Reply> {
        if self.rule_version != RULE_VERSION {
            return None;
        }
        self.replies
            .iter()
            .filter(|reply| {
                reply.user_id == self.resolved_user_id
                    && !reply.sent
                    && !reply.expired
                    && reply.received_at >= self.since
                    && reply.received_at <= now
                    && reply.received_at >= now - RESPONSE_WINDOW
                    && reply.next_attempt <= now
            })
            .min_by_key(|reply| (reply.received_at, reply.message_id))
            .cloned()
    }
}

/// Match the real reminder template and require one standalone 【keyword】 line.
/// Notifications, registration, reports and example instructions are not challenges.
fn keyword(text: &str) -> Result<Option<String>, &'static str> {
    let compact: String = text.chars().filter(|ch| !ch.is_whitespace()).collect();
    let title = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    if !title.contains("查岗提醒")
        || !(title.contains("(编号") || title.contains("（编号"))
        || !compact.contains("请在30分钟内回复以下关键词")
        || !compact.contains("以确认当前在岗状态")
    {
        return Ok(None);
    }
    if text.matches('【').count() != 1 || text.matches('】').count() != 1 {
        return Err("应当只有一个【关键词】");
    }
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with('【') && line.ends_with('】'))
        .ok_or("关键词没有单独成行")?;
    let word = line
        .strip_prefix('【')
        .and_then(|value| value.strip_suffix('】'))
        .unwrap()
        .trim();
    if !(2..=3).contains(&word.chars().count())
        || !word
            .chars()
            .all(|ch| matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'))
    {
        return Err("关键词应为 2～3 个汉字");
    }
    Ok(Some(word.into()))
}

fn receipt_status(text: &str) -> Option<&'static str> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let title = lines.next()?.trim();
    if !text.contains("已记录") {
        return None;
    }
    match title {
        "✅ 按时响应" | "✅ 正常响应" => Some("normal"),
        "⚠️ 超时回复" | "⚠️ 超时响应" => Some("late"),
        _ => None,
    }
}

pub fn receipt_label(status: &str) -> &str {
    match status {
        "normal" => "按时响应",
        "late" => "超时回复",
        _ => "等待确认",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BOT: &str = "123456789";
    const NOTICE: &str = "🔔 查岗提醒(编号 GE7759)\n\n嗨, 云曦 👋\n\n查岗小助手来啦~\n\n请在30分钟内回复以下关键词, 以确认当前在岗状态:\n\n【彩虹】\n\n20分钟内回复: 正常响应。\n20–30分钟内回复: 超时回复。\n超过30分钟未正确回复: 未响应。\n\n⚠️ 考勤提醒: 消息慢回(超20分钟)扣 10 USD/次; 脱岗(工作时段失联满30分)按旷工 0.5 天计。\n\n祝工作顺利 🌷";
    const RECEIPT: &str = "✅ 按时响应\n编号 GE7759 · 已记录 · 感谢配合!";
    fn message(id: i64, date: i64, own: bool, sender: &str, text: &str) -> HistoryMessage {
        HistoryMessage {
            id,
            date,
            own,
            sender_id: sender.into(),
            text: text.into(),
            photo: false,
            bot: !own,
            reply_to: 0,
        }
    }
    fn active() -> State {
        let mut state = State::default();
        state.activate(BOT, 10000);
        state
    }

    #[test]
    fn extracts_the_real_keyword_without_brackets_and_accepts_three_characters() {
        assert_eq!(keyword(NOTICE).unwrap(), Some("彩虹".into()));
        assert_eq!(
            keyword(&NOTICE.replace("【彩虹】", "【向日葵】")).unwrap(),
            Some("向日葵".into())
        );
        assert_eq!(
            keyword(
                &NOTICE
                    .replace("(编号", "（编号")
                    .replace(')', "）")
                    .replace('\n', "\r\n")
            )
            .unwrap(),
            Some("彩虹".into())
        );
    }
    #[test]
    fn does_not_reply_to_reports_examples_old_notices_or_ambiguous_words() {
        for text in [
            "📢 查岗机器人上线通知\n例如【苹果】",
            "欢迎登记【成功】",
            "📣 SSC正在进行在线抽查，请回复任意内容确认在岗。",
            RECEIPT,
        ] {
            assert_eq!(keyword(text).unwrap(), None);
        }
        for word in [
            "【彩虹】【苹果】",
            "【/start】",
            "【】",
            "【彩 虹】",
            "【彩虹苹果】",
            "例如【彩虹】",
        ] {
            assert!(
                keyword(&NOTICE.replace("【彩虹】", word)).is_err(),
                "{word}"
            );
        }
        let mut state = active();
        state.observe(
            &[message(
                1,
                10001,
                false,
                BOT,
                &NOTICE.replace("【彩虹】", "【彩虹】【苹果】"),
            )],
            10002,
        );
        assert!(state.next_reply(10002).is_none());
        assert!(state.detail.contains("人工处理"));
    }
    #[test]
    fn matches_only_new_notices_from_the_selected_sender() {
        let mut state = active();
        state.observe(
            &[
                message(1, 9999, false, BOT, NOTICE),
                message(2, 10001, false, "999", NOTICE),
                message(3, 10001, true, BOT, NOTICE),
                message(4, 10001, false, BOT, "好的"),
                message(5, 10001, false, BOT, "在线抽查结果"),
                message(6, 10001, false, BOT, NOTICE),
                message(7, 10005, false, BOT, NOTICE),
            ],
            10002,
        );
        assert_eq!(state.replies.len(), 1);
        assert_eq!(state.next_reply(10122).unwrap().text, "彩虹");
    }
    #[test]
    fn restart_and_retry_preserve_keyword_and_random_id() {
        let mut state = active();
        let messages = [message(6, 10001, false, BOT, NOTICE)];
        state.observe(&messages, 10002);
        let first = state.replies[0].clone();
        assert!((10002..=10122).contains(&first.next_attempt));
        assert_ne!(first.random_id, 0);
        let mut restored: State =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        restored.observe(&messages, 10003);
        assert_eq!(restored.replies.len(), 1);
        assert_eq!(restored.replies[0].next_attempt, first.next_attempt);
        assert!(restored.next_reply(first.next_attempt - 1).is_none());
        let due = restored.next_reply(first.next_attempt).unwrap();
        assert_eq!(due.random_id, first.random_id);
        assert_eq!(due.text, "彩虹");
        restored.replies[0].next_attempt = 10060;
        assert!(restored.next_reply(10059).is_none());
        restored.replies[0].sent = true;
        assert!(restored.next_reply(10061).is_none());
    }
    #[test]
    fn confirms_the_bot_receipt_after_the_actual_outgoing_keyword_only_once() {
        let mut state = active();
        // Newest first is the order returned by the Telegram history API.
        let messages = [
            message(8, 10020, false, BOT, RECEIPT),
            message(7, 10010, true, "self", "彩虹"),
            message(6, 10001, false, BOT, NOTICE),
        ];
        let confirmed = state.observe(&messages, 10021);
        assert_eq!(confirmed.len(), 1);
        assert_eq!(confirmed[0].receipt_status, "normal");
        assert!(state.next_reply(10021).is_none());
        assert!(state.observe(&messages, 10022).is_empty());
        assert!(state.detail.contains("按时响应"));
    }
    #[test]
    fn manual_keyword_suppresses_duplicate_reply_but_waits_for_bot_confirmation() {
        let mut state = active();
        state.observe(
            &[
                message(6, 10001, false, BOT, NOTICE),
                message(7, 10010, true, "self", "彩虹"),
            ],
            10011,
        );
        assert!(state.next_reply(10011).is_none());
        assert!(state.replies[0].receipt_status.is_empty());
        assert!(state.detail.contains("等待"));
    }
    #[test]
    fn ignores_old_foreign_or_unrelated_receipts_and_outgoing_words() {
        let mut state = active();
        state.observe(
            &[
                message(1, 10000, true, "self", "彩虹"),
                message(2, 10000, false, BOT, RECEIPT),
                message(6, 10001, false, BOT, NOTICE),
                message(7, 10010, false, "other", RECEIPT),
                message(8, 10011, false, BOT, RECEIPT),
            ],
            10012,
        );
        assert!(state.next_reply(10132).is_some());
        assert!(state.replies[0].receipt_status.is_empty());
    }
    #[test]
    fn a_later_check_cannot_be_confirmed_by_a_receipt_for_an_earlier_keyword() {
        let mut state = active();
        state.observe(
            &[
                message(6, 10001, false, BOT, NOTICE),
                message(7, 10010, true, "self", "彩虹"),
                message(8, 10011, false, BOT, &NOTICE.replace("彩虹", "苹果")),
                message(9, 10012, false, BOT, RECEIPT),
            ],
            10013,
        );
        assert!(
            state
                .replies
                .iter()
                .all(|reply| reply.receipt_status.is_empty())
        );
        assert_eq!(state.next_reply(10133).unwrap().text, "苹果");
    }
    #[test]
    fn reports_late_bot_receipts_without_claiming_a_normal_response() {
        let mut state = active();
        let confirmed = state.observe(
            &[
                message(6, 10001, false, BOT, NOTICE),
                message(7, 11300, true, "self", "彩虹"),
                message(
                    8,
                    11301,
                    false,
                    BOT,
                    &RECEIPT.replace("✅ 按时响应", "⚠️ 超时回复"),
                ),
            ],
            11302,
        );
        assert_eq!(confirmed[0].receipt_status, "late");
        assert!(state.detail.contains("超时回复"));
    }
    #[test]
    fn expires_after_thirty_minutes_and_never_replays_disabled_period_or_legacy_replies() {
        let mut state = active();
        state.observe(&[message(6, 10001, false, BOT, NOTICE)], 10002);
        assert!(state.next_reply(11801).is_some());
        assert!(state.next_reply(11802).is_none());
        state.activate(BOT, 12000);
        state.observe(&[message(7, 11900, false, BOT, NOTICE)], 12001);
        assert!(state.next_reply(12001).is_none());
        let mut legacy = active();
        legacy.observe(&[message(6, 10001, false, BOT, NOTICE)], 10002);
        legacy.rule_version = 0;
        legacy.replies[0].text = "here".into();
        assert!(legacy.next_reply(10002).is_none());
        legacy.activate(BOT, 10003);
        assert!(legacy.next_reply(10003).is_none());
    }
    #[test]
    fn schedules_each_notice_once_in_seconds_and_polls_when_it_becomes_due() {
        let mut state = active();
        assert_eq!(state.poll_interval(10002), 30);
        let messages = [message(6, 10001, false, BOT, NOTICE)];
        state.observe(&messages, 10002);
        let due = state.replies[0].next_attempt;
        assert!((10002..=10122).contains(&due));
        assert_eq!(state.poll_interval(due - 1), 1);
        assert_eq!(state.poll_interval(due - 10), 10);
        assert_eq!(state.poll_interval(due - 31), 30);
        assert!(state.next_reply(due - 1).is_none());
        assert!(state.next_reply(due).is_some());
        state.observe(&messages, 10003);
        assert_eq!(state.replies[0].next_attempt, due);
        state.replies[0].sent = true;
        assert_eq!(state.poll_interval(due), 30);
    }

    #[test]
    fn accepts_bot_usernames_or_positive_ids_and_preserves_existing_targets() {
        assert_eq!(normalize_target(" @CHAGANG001_BOT ").unwrap(), DEFAULT_BOT);
        assert_eq!(normalize_target("06072269840").unwrap(), "6072269840");
        for value in ["-5156419021", "saved", "@", "@bad name", "@1name", "0"] {
            assert!(normalize_target(value).is_err());
        }
        let settings: Settings =
            serde_json::from_str("{\"enabled\":true,\"user_id\":\"6072269840\"}").unwrap();
        assert_eq!(settings.user_id, "6072269840");
        assert!(!Settings::default().enabled);
    }
}
