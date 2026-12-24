use chrono::{DateTime, Duration, Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::kotatogram_bridge::HistoryMessage;

pub const VERIFICATION_INTERVAL: Duration = Duration::minutes(1);
pub const VERIFICATION_TIMEOUT: Duration = Duration::minutes(30);

#[derive(Clone, Serialize, Deserialize)]
pub struct Verification {
    pub delivery_id: String,
    pub schedule_id: Option<String>,
    pub target: String,
    pub message: String,
    pub since: i64,
    pub until: i64,
    #[serde(default)]
    pub photo_message_id: Option<i64>,
    #[serde(default)]
    pub photo_after_id: Option<i64>,
    pub due_at: NaiveDateTime,
    pub next_attempt_at: NaiveDateTime,
    pub attempts: u32,
    pub status: String,
    pub detail: String,
    #[serde(default)]
    pub retry_of: Option<String>,
    #[serde(default)]
    pub retry_delivery_id: Option<String>,
    #[serde(default)]
    pub remediation_attempts: u32,
}

impl Verification {
    pub fn history_since(&self) -> i64 {
        self.since
            - if self.photo_after_id.is_some() {
                120
            } else {
                0
            }
    }

    pub fn is_pending(&self) -> bool {
        self.status == "pending" || self.status == "read_error"
    }

    pub fn needs_remediation(&self) -> bool {
        self.status == "unconfirmed" && self.retry_delivery_id.is_none()
    }

    pub fn receipt_deadline(&self) -> Option<NaiveDateTime> {
        DateTime::from_timestamp(
            if self.photo_message_id.is_some() {
                self.until
            } else {
                self.since
            },
            0,
        )
        .map(|sent_at| sent_at.with_timezone(&Local).naive_local() + VERIFICATION_TIMEOUT)
    }
}

pub fn local_timestamp(time: NaiveDateTime) -> Result<i64, String> {
    time.and_local_timezone(Local)
        .single()
        .map(|time| time.timestamp())
        .ok_or_else(|| "本地时间处于时区歧义区间".into())
}

pub fn follow_history_bounds(
    start: NaiveDateTime,
    now: NaiveDateTime,
) -> Result<(i64, i64), String> {
    Ok((local_timestamp(start)? - 300, local_timestamp(now)?))
}

fn peer_dates(
    messages: &[HistoryMessage],
    keyword: &str,
    start: NaiveDateTime,
    now: NaiveDateTime,
) -> Vec<i64> {
    let (Ok(start_stamp), Ok(now_stamp)) = (local_timestamp(start), local_timestamp(now)) else {
        return Vec::new();
    };
    let keyword = if keyword.contains("上班") {
        "上班"
    } else if keyword.contains("下班") {
        "下班"
    } else {
        keyword.trim()
    };
    if keyword.is_empty() {
        return Vec::new();
    }
    let mut peers = HashMap::<&str, i64>::new();
    for message in messages {
        if message.date < start_stamp || message.date > now_stamp {
            continue;
        }
        let original =
            if message.photo && !message.own && !message.bot && message.text.contains(keyword) {
                Some(message)
            } else if success_receipt(message) && message.text.contains(keyword) {
                messages.iter().find(|original| {
                    original.id == message.reply_to
                        && !original.own
                        && !original.bot
                        && original.photo
                        && original.date >= start_stamp
                        && original.date <= now_stamp
                })
            } else {
                None
            };
        if let Some(original) = original {
            if !original.sender_id.is_empty() {
                peers
                    .entry(&original.sender_id)
                    .and_modify(|date| *date = (*date).min(message.date))
                    .or_insert(message.date);
            }
        }
    }
    let mut dates = peers.values().copied().collect::<Vec<_>>();
    dates.sort_unstable();
    dates
}

pub fn observed_peers(
    messages: &[HistoryMessage],
    keyword: &str,
    start: NaiveDateTime,
    now: NaiveDateTime,
) -> u32 {
    peer_dates(messages, keyword, start, now).len() as u32
}

pub fn follow_time(
    messages: &[HistoryMessage],
    keyword: &str,
    start: NaiveDateTime,
    end: NaiveDateTime,
    now: NaiveDateTime,
    delay_seconds: i64,
    minimum_peers: u32,
) -> Option<NaiveDateTime> {
    let dates = peer_dates(messages, keyword, start, now);
    let observed_at = *dates.get(minimum_peers.clamp(1, 20) as usize - 1)?;
    let observed = DateTime::from_timestamp(observed_at, 0)?
        .with_timezone(&Local)
        .naive_local();
    let target = (observed + Duration::seconds(delay_seconds.clamp(60, 180))).max(now);
    (now <= end).then_some(target.min(end))
}

fn success_receipt(message: &HistoryMessage) -> bool {
    message.bot
        && !message.own
        && message.reply_to > 0
        && (message.text.contains("打卡成功") || message.text.contains("打卡已正常记录"))
}

pub fn matching_checkin(messages: &[HistoryMessage], check: &Verification) -> Option<i64> {
    messages
        .iter()
        .find(|receipt| {
            success_receipt(receipt)
                && receipt.date >= check.history_since()
                && messages.iter().any(|original| {
                    original.id == receipt.reply_to
                        && check.photo_message_id.is_none_or(|id| original.id == id)
                        && original.own
                        && original.photo
                        && original.text.trim() == check.message.trim()
                        && check.photo_after_id.is_none_or(|id| original.id > id)
                        && original.date >= check.history_since()
                        && original.date <= check.until
                        && receipt.date >= original.date
                })
        })
        .map(|message| message.id)
}

#[cfg(test)]
pub fn delivered_photo<'a>(
    messages: &'a [HistoryMessage],
    caption: &str,
    since: i64,
) -> Result<&'a HistoryMessage, String> {
    delivered_photo_after(messages, caption, since, None)
}

pub fn delivered_photo_after<'a>(
    messages: &'a [HistoryMessage],
    caption: &str,
    since: i64,
    after_id: Option<i64>,
) -> Result<&'a HistoryMessage, String> {
    let mut candidates = messages.iter().filter(|message| {
        message.own
            && message.photo
            && after_id.is_none_or(|id| message.id > id)
            && message.date >= since - if after_id.is_some() { 120 } else { 0 }
            && message.text.trim() == caption.trim()
    });
    let photo = candidates.next().ok_or("目标聊天中尚未读到本次本人图片")?;
    if candidates.next().is_some() {
        return Err("目标聊天中有多张同说明的本人图片，无法唯一确认本次发送".into());
    }
    Ok(photo)
}

pub fn verification_diagnostic(messages: &[HistoryMessage], check: &Verification) -> String {
    let own_photos = messages
        .iter()
        .filter(|message| message.own && message.photo)
        .count();
    let matching_photos = messages
        .iter()
        .filter(|message| {
            message.own && message.photo && message.text.trim() == check.message.trim()
        })
        .count();
    let receipts = messages
        .iter()
        .filter(|message| success_receipt(message))
        .count();
    format!(
        "目标={}，读取 {} 条消息，本人图片 {} 张，同说明图片 {} 张，机器人成功回复 {} 条，本次图片 ID={}",
        check.target,
        messages.len(),
        own_photos,
        matching_photos,
        receipts,
        check
            .photo_message_id
            .map(|id| id.to_string())
            .unwrap_or_else(|| "旧记录未保存".into())
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    fn message(date: NaiveDateTime, own: bool, photo: bool, text: &str) -> HistoryMessage {
        HistoryMessage {
            id: 42,
            date: local_timestamp(date).unwrap(),
            own,
            photo,
            text: text.into(),
            bot: false,
            reply_to: 0,
            sender_id: "100".into(),
        }
    }

    #[test]
    fn follows_only_other_peoples_matching_checkins_in_the_window() {
        let start = time("2026-10-27 15:00:00");
        let now = start + Duration::seconds(90);
        let end = start + Duration::minutes(15);
        let invalid = vec![
            message(start, true, true, "上班打卡"),
            message(start, false, true, "下班打卡"),
            message(start, false, false, "上班打卡"),
            message(start - Duration::seconds(1), false, true, "上班打卡"),
        ];
        assert_eq!(
            follow_time(&invalid, "上班打卡", start, end, now, 120, 1),
            None
        );
        let valid = vec![message(start, false, true, "张三 上班打卡")];
        assert_eq!(
            follow_time(&valid, "上班打卡", start, end, now, 120, 1),
            Some(start + Duration::seconds(120))
        );
        assert_eq!(
            follow_time(&valid, "上班打卡", start, end, end, 120, 1),
            Some(end)
        );
        assert_eq!(
            follow_time(
                &valid,
                "上班打卡",
                start,
                end,
                end + Duration::seconds(1),
                120,
                1
            ),
            None
        );
    }

    #[test]
    fn follow_polls_keep_earlier_peers_across_the_entire_scheduled_window() {
        let start = time("2026-12-23 19:00:00");
        let end = time("2026-12-23 23:59:59");
        let mut history = Vec::new();
        for (index, minute) in [0, 15, 40, 60, 90, 123, 126, 127, 128, 129]
            .into_iter()
            .enumerate()
        {
            let mut original = message(start + Duration::minutes(minute), false, true, "下班打卡");
            original.id += index as i64;
            original.sender_id = (100 + index).to_string();
            history.push(original);
        }
        history.push(history[0].clone());
        let mut before_window = message(start - Duration::seconds(1), false, true, "下班打卡");
        before_window.sender_id = "before-window".into();
        history.push(before_window);
        let mut other_kind = message(start, false, true, "上班打卡");
        other_kind.sender_id = "other-kind".into();
        history.push(other_kind);
        for (minute, expected) in [(107, 5), (124, 6), (126, 7), (127, 8), (129, 10)] {
            let now = start + Duration::minutes(minute);
            let (since, until) = follow_history_bounds(start, now).unwrap();
            assert_eq!(
                since,
                local_timestamp(start - Duration::minutes(5)).unwrap()
            );
            assert_eq!(until, local_timestamp(now).unwrap());
            let page = history
                .iter()
                .filter(|message| message.date >= since && message.date <= until)
                .cloned()
                .collect::<Vec<_>>();
            assert_eq!(observed_peers(&page, "下班打卡", start, now), expected);
            assert_eq!(
                follow_time(&page, "下班打卡", start, end, now, 120, 10),
                (expected >= 10).then_some(now + Duration::seconds(120))
            );
        }
    }

    #[test]
    fn midnight_follow_stays_on_its_scheduled_date() {
        let start = time("2026-10-28 00:00:00");
        let end = start + Duration::minutes(1);
        let messages = vec![message(start, false, true, "下班打卡")];
        assert_eq!(
            follow_time(&messages, "下班打卡", start, end, start, 180, 1),
            Some(end)
        );
    }

    #[test]
    fn waits_for_distinct_peers_and_ignores_the_afternoon_shift() {
        let start = time("2026-10-27 00:00:00");
        let end = time("2026-10-27 09:29:59");
        let now = time("2026-10-27 08:35:30");
        let mut originals = Vec::new();
        let mut receipts = Vec::new();
        for index in 0..3 {
            let mut original = message(now - Duration::seconds(30 - index * 10), false, true, "");
            original.id = 100 + index;
            original.sender_id = (200 + index).to_string();
            let mut receipt = message(
                now - Duration::seconds(29 - index * 10),
                false,
                false,
                "✅ 打卡成功! 上班 | 08:35:00",
            );
            receipt.bot = true;
            receipt.reply_to = original.id;
            receipt.id = 300 + index;
            originals.push(original);
            receipts.push(receipt);
        }
        let mut history = originals.clone();
        history.extend(receipts[..2].iter().cloned());
        history.push(receipts[0].clone());
        assert_eq!(
            follow_time(&history, "上班打卡", start, end, now, 120, 3),
            None
        );
        history.push(receipts[2].clone());
        assert_eq!(
            follow_time(&history, "上班打卡", start, end, now, 120, 3),
            Some(now + Duration::seconds(111))
        );
        let afternoon = time("2026-10-27 14:45:20");
        assert_eq!(
            follow_time(&history, "上班打卡", start, end, afternoon, 120, 3),
            None
        );
        assert_eq!(
            follow_time(&history, "下班打卡", start, end, now, 120, 3),
            None
        );
    }

    #[test]
    fn verifies_author_photo_caption_and_delivery_time() {
        let start = time("2026-10-27 23:59:59");
        let check = Verification {
            delivery_id: "delivery".into(),
            schedule_id: None,
            target: "saved".into(),
            message: "上班打卡".into(),
            since: local_timestamp(start).unwrap(),
            until: local_timestamp(start + Duration::seconds(10)).unwrap(),
            photo_message_id: Some(42),
            photo_after_id: None,
            due_at: start + VERIFICATION_INTERVAL,
            next_attempt_at: start + VERIFICATION_INTERVAL,
            attempts: 0,
            status: "pending".into(),
            detail: String::new(),
            retry_of: None,
            retry_delivery_id: None,
            remediation_attempts: 0,
        };
        let mut retry = check.clone();
        retry.status = "unconfirmed".into();
        retry.retry_of = Some("older-delivery".into());
        retry.remediation_attempts = 100;
        assert!(retry.needs_remediation());
        retry.status = "verified".into();
        assert!(!retry.needs_remediation());
        retry.status = "unconfirmed".into();
        retry.retry_delivery_id = Some("next-delivery".into());
        assert!(!retry.needs_remediation());
        for candidate in [
            message(start, false, true, "上班打卡"),
            message(start, true, false, "上班打卡"),
            message(start, true, true, "别人 上班打卡"),
            message(start - Duration::seconds(1), true, true, "上班打卡"),
            message(start + Duration::seconds(11), true, true, "上班打卡"),
        ] {
            assert_eq!(matching_checkin(&[candidate], &check), None);
        }
        let original = message(start, true, true, "上班打卡");
        assert_eq!(matching_checkin(&[original.clone()], &check), None);
        let mut receipt = message(
            start + Duration::seconds(20),
            false,
            false,
            "✅ Kimoji 打卡成功! 上班 | 09:24:26 ⚠️ 设备地址异常!",
        );
        receipt.id = 43;
        receipt.bot = true;
        receipt.reply_to = 42;
        assert_eq!(
            matching_checkin(&[original.clone(), receipt.clone()], &check),
            Some(43)
        );
        receipt.text = "设备地址异常警报！打卡已正常记录，请核实后决定是否处理。".into();
        assert_eq!(
            matching_checkin(&[original.clone(), receipt.clone()], &check),
            Some(43)
        );
        receipt.reply_to = 999;
        assert_eq!(
            matching_checkin(&[original.clone(), receipt.clone()], &check),
            None
        );
        receipt.reply_to = 42;
        receipt.bot = false;
        assert_eq!(matching_checkin(&[original, receipt], &check), None);
        let restored: Verification =
            serde_json::from_str(&serde_json::to_string(&check).unwrap()).unwrap();
        assert!(restored.is_pending());
        assert_eq!(restored.due_at, check.due_at);
        assert_eq!(restored.due_at - start, Duration::seconds(60));
        assert_eq!(
            restored.receipt_deadline(),
            Some(start + Duration::seconds(10) + VERIFICATION_TIMEOUT)
        );
        assert!(restored.receipt_deadline().unwrap() > restored.due_at);
        let mut unconfirmed = restored;
        unconfirmed.status = "unconfirmed".into();
        assert!(unconfirmed.needs_remediation());
        unconfirmed.retry_of = Some("parent".into());
        assert!(unconfirmed.needs_remediation());
        unconfirmed.photo_message_id = None;
        assert_eq!(
            unconfirmed.receipt_deadline(),
            Some(start + VERIFICATION_TIMEOUT)
        );
        unconfirmed.retry_of = None;
        unconfirmed.retry_delivery_id = Some("already-created".into());
        assert!(!unconfirmed.needs_remediation());
    }

    #[test]
    fn readback_requires_a_unique_own_photo_from_this_attempt() {
        let start = time("2026-10-27 19:32:05");
        let since = local_timestamp(start).unwrap();
        let photo = message(start, true, true, "下班打卡");
        assert_eq!(
            delivered_photo(&[photo.clone()], "下班打卡", since)
                .unwrap()
                .id,
            42
        );
        for candidate in [
            message(start, false, true, "下班打卡"),
            message(start, true, false, "下班打卡"),
            message(start, true, true, "上班打卡"),
            message(start - Duration::seconds(1), true, true, "下班打卡"),
        ] {
            assert!(delivered_photo(&[candidate], "下班打卡", since).is_err());
        }
        assert!(delivered_photo(&[], "下班打卡", since).is_err());
        let mut other = photo.clone();
        other.id = 43;
        assert!(delivered_photo(&[photo, other], "下班打卡", since).is_err());
    }

    #[test]
    fn another_own_photo_receipt_cannot_confirm_the_saved_message_id() {
        let start = time("2026-10-27 19:32:05");
        let check = Verification {
            delivery_id: "test".into(),
            schedule_id: None,
            target: "-5156419021".into(),
            message: "下班打卡".into(),
            since: local_timestamp(start).unwrap(),
            until: local_timestamp(start + Duration::seconds(10)).unwrap(),
            photo_message_id: Some(43),
            photo_after_id: None,
            due_at: start + VERIFICATION_INTERVAL,
            next_attempt_at: start + VERIFICATION_INTERVAL,
            attempts: 0,
            status: "pending".into(),
            detail: String::new(),
            retry_of: None,
            retry_delivery_id: None,
            remediation_attempts: 0,
        };
        let mut receipt = message(
            start + Duration::seconds(5),
            false,
            false,
            "✅ 下班打卡成功！",
        );
        receipt.bot = true;
        receipt.id = 44;
        receipt.reply_to = 42;
        let history = [message(start, true, true, "下班打卡"), receipt];
        assert_eq!(matching_checkin(&history, &check), None);
        let mut old = check.clone();
        old.photo_message_id = None;
        assert_eq!(matching_checkin(&history, &old), Some(44));
    }

    #[test]
    fn message_boundary_handles_clock_skew_without_accepting_an_old_photo() {
        let start = time("2026-11-19 09:02:16");
        let since = local_timestamp(start).unwrap();
        let mut old = message(start - Duration::seconds(5), true, true, "");
        old.id = 100;
        let mut sent = old.clone();
        sent.id = 102;
        let mut other = sent.clone();
        other.id = 101;
        other.own = false;
        let history = [old.clone(), other, sent.clone()];
        assert_eq!(
            delivered_photo_after(&history, "", since, Some(100))
                .unwrap()
                .id,
            102
        );
        assert!(delivered_photo_after(&[old], "", since, Some(100)).is_err());
        assert!(delivered_photo_after(&[sent.clone()], "", since, None).is_err());
        sent.date = since - 121;
        assert!(delivered_photo_after(&[sent], "", since, Some(100)).is_err());
    }

    #[test]
    fn pending_receipt_uses_persisted_boundary_after_a_restart() {
        let start = time("2026-11-19 09:02:16");
        let check: Verification = serde_json::from_value(serde_json::json!({
            "delivery_id":"test", "schedule_id":null, "target":"-5156419021", "message":"",
            "since":local_timestamp(start).unwrap(), "until":local_timestamp(start).unwrap()+1800,
            "photo_after_id":100, "photo_message_id":null, "due_at":start, "next_attempt_at":start,
            "attempts":1, "status":"pending", "detail":""
        }))
        .unwrap();
        let mut original = message(start - Duration::seconds(5), true, true, "");
        original.id = 102;
        let mut receipt = message(
            start - Duration::seconds(4),
            false,
            false,
            "✅ 打卡成功！ 上班",
        );
        receipt.id = 103;
        receipt.bot = true;
        receipt.reply_to = 102;
        assert_eq!(
            matching_checkin(&[original.clone(), receipt.clone()], &check),
            Some(103)
        );
        original.id = 99;
        receipt.reply_to = 99;
        assert_eq!(matching_checkin(&[original, receipt], &check), None);
    }
}
