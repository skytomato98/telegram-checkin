use chrono::{Datelike, Local, NaiveDate, NaiveDateTime};
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
mod runtime;

mod auto_reply;
mod checkin;
#[cfg(not(feature = "native-ui"))]
mod desktop;
#[cfg(feature = "native-ui")]
#[path = "native_desktop.rs"]
mod desktop;
mod engine;
#[cfg(not(feature = "native-ui"))]
pub(crate) mod kotatogram_bridge;
#[cfg(feature = "native-ui")]
#[path = "oxigram_bridge.rs"]
pub(crate) mod kotatogram_bridge;
pub use engine::NativeEngine as Engine;
#[cfg(feature = "native-ui")]
pub use engine::NativeEngine;

// ---- Persisted Records ----

#[derive(Serialize, Deserialize, Default, Clone)]
struct ChosenTime {
    date: NaiveDate,
    hour: u32,
    minute: u32,
    #[serde(default)]
    follow_at: Option<NaiveDateTime>,
    #[serde(default)]
    observed_peers: u32,
    #[serde(default)]
    follow_detail: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct DeliveryTransaction {
    delivery_id: String,
    random_id: u64,
    schedule_id: Option<String>,
    scheduled_date: Option<NaiveDate>,
    target: String,
    message: String,
    image_path: String,
    created_at: NaiveDateTime,
    attempts: u32,
    next_retry_at: Option<NaiveDateTime>,
    last_error: Option<String>,
    permanent_error: bool,
    #[serde(default)]
    first_attempt_at: Option<NaiveDateTime>,
    #[serde(default)]
    photo_after_id: Option<i64>,
    #[serde(default)]
    retry_of: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Records {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    schedule_enabled: bool,
    #[serde(default)]
    last_send: HashMap<String, NaiveDate>,
    #[serde(default)]
    chosen_times: HashMap<String, ChosenTime>,
    #[serde(default)]
    pending_deliveries: HashMap<String, DeliveryTransaction>,
    #[serde(default)]
    schedule_failures: HashMap<String, u32>,
    #[serde(default)]
    schedule_retry_at: HashMap<String, NaiveDateTime>,
    #[serde(default)]
    schedule_failure_dates: HashMap<String, NaiveDate>,
    #[serde(default)]
    schedule_last_error: HashMap<String, String>,
    #[serde(default)]
    verifications: HashMap<String, checkin::Verification>,
    #[serde(default)]
    auto_reply: auto_reply::State,
}

// ---- Config ----

#[derive(Clone, Serialize, Deserialize)]
struct Schedule {
    #[serde(default)]
    id: String,
    folder_name: String,
    message: String,
    hour_start: u32,
    #[serde(default)]
    hour_end: Option<u32>,
    minute_start: u32,
    minute_end: u32,
    #[serde(default = "default_weekdays")]
    weekdays: Vec<u32>,
    #[serde(default = "default_follow_others")]
    follow_others: bool,
    #[serde(default = "default_minimum_peers")]
    minimum_peers: u32,
    #[serde(default)]
    fallback_minute_of_day: Option<u32>,
    #[serde(default)]
    checkin_kind: String,
}

impl Schedule {
    fn follow_keyword(&self) -> &str {
        match self.checkin_kind.as_str() {
            "work" => "上班",
            "off" => "下班",
            "custom" => self.message.trim(),
            _ if self.message.contains("上班") => "上班",
            _ if self.message.contains("下班") => "下班",
            _ if self.message.trim().is_empty()
                && self.hour_end.unwrap_or(self.hour_start) < 12 =>
            {
                "上班"
            }
            _ if self.message.trim().is_empty() && self.hour_start >= 12 => "下班",
            _ => self.message.trim(),
        }
    }

    fn label(&self) -> &str {
        if self.message.trim().is_empty() {
            self.follow_keyword()
        } else {
            &self.message
        }
    }
}

fn default_minimum_peers() -> u32 {
    3
}

fn default_follow_others() -> bool {
    true
}

fn default_weekdays() -> Vec<u32> {
    vec![0, 1, 2, 3, 4, 5]
}

#[derive(Clone, Serialize, Deserialize)]
struct Config {
    schedules: Vec<Schedule>,
    #[serde(default)]
    auto_reply: auto_reply::Settings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            auto_reply: auto_reply::Settings::default(),
            schedules: vec![
                Schedule {
                    id: "work".into(),
                    checkin_kind: "work".into(),
                    folder_name: String::new(),
                    message: "上班打卡".into(),
                    hour_start: 0,
                    hour_end: Some(9),
                    minute_start: 0,
                    minute_end: 29,
                    weekdays: vec![0, 1, 2, 3, 4, 5],
                    follow_others: true,
                    minimum_peers: default_minimum_peers(),
                    fallback_minute_of_day: Some(8 * 60 + 45),
                },
                Schedule {
                    id: "off".into(),
                    checkin_kind: "off".into(),
                    folder_name: String::new(),
                    message: "下班打卡".into(),
                    hour_start: 19,
                    hour_end: Some(23),
                    minute_start: 0,
                    minute_end: 59,
                    weekdays: vec![0, 1, 2, 3, 4, 5],
                    follow_others: true,
                    minimum_peers: default_minimum_peers(),
                    fallback_minute_of_day: Some(19 * 60 + 5),
                },
            ],
        }
    }
}

// ---- App State ----

struct AppState {
    schedule_enabled: AtomicBool,
    schedule_display_power: Mutex<HashMap<String, desktop::PowerRequestGuard>>,
    records: Mutex<Records>,
    in_flight: Mutex<HashSet<String>>,
    storage_ready: AtomicBool,
    storage_error: Mutex<Option<String>>,
    automation_lock: tokio::sync::Mutex<()>,
    history_poll_at: Mutex<HashMap<String, std::time::Instant>>,
}

impl AppState {
    fn new() -> Self {
        #[cfg(not(feature = "native-ui"))]
        if screenshot_test_mode() {
            return Self {
                schedule_enabled: AtomicBool::new(false),
                schedule_display_power: Mutex::new(HashMap::new()),
                records: Mutex::new(Records::default()),
                in_flight: Mutex::new(HashSet::new()),
                storage_ready: AtomicBool::new(true),
                storage_error: Mutex::new(None),
                automation_lock: tokio::sync::Mutex::new(()),
                history_poll_at: Mutex::new(HashMap::new()),
            };
        }
        migrate_legacy_data();
        let config = load_config();
        let (records, storage_error) = Self::load_records(&config);
        let storage_ready = storage_error.is_none();
        if storage_ready {
            cleanup_artifacts(&records);
        }
        let schedule_enabled = storage_ready && records.schedule_enabled;
        Self {
            schedule_enabled: AtomicBool::new(schedule_enabled),
            schedule_display_power: Mutex::new(HashMap::new()),
            records: Mutex::new(records),
            in_flight: Mutex::new(HashSet::new()),
            storage_ready: AtomicBool::new(storage_ready),
            storage_error: Mutex::new(storage_error),
            automation_lock: tokio::sync::Mutex::new(()),
            history_poll_at: Mutex::new(HashMap::new()),
        }
    }

    fn records_path() -> PathBuf {
        data_dir().join("records.json")
    }

    fn load_records(config: &Config) -> (Records, Option<String>) {
        let path = Self::records_path();
        let Some(text) = fs::read_to_string(&path).ok() else {
            return (Records::default(), None);
        };
        let mut records: Records = match serde_json::from_str(&text) {
            Ok(records) => records,
            Err(error) => {
                quarantine_file(&path, "records");
                return (
                    Records::default(),
                    Some(format!(
                        "records.json is invalid and was quarantined: {error}"
                    )),
                );
            }
        };

        let mut migrated = false;
        migrated |= resume_transient_deliveries(&mut records, Local::now().naive_local());
        for (index, schedule) in config.schedules.iter().enumerate() {
            let legacy_key = index.to_string();
            if let Some(date) = records.last_send.remove(&legacy_key) {
                records.last_send.entry(schedule.id.clone()).or_insert(date);
                migrated = true;
            }
            if let Some(chosen) = records.chosen_times.remove(&legacy_key) {
                records
                    .chosen_times
                    .entry(chosen_time_key(&schedule.id, chosen.date))
                    .or_insert(chosen);
                migrated = true;
            }
        }

        // clean records older than 7 days
        let cutoff = Local::now().date_naive() - chrono::Duration::days(7);
        let before_last = records.last_send.len();
        records.last_send.retain(|_, date| *date > cutoff);
        migrated |= before_last != records.last_send.len();
        let before_chosen = records.chosen_times.len();
        records.chosen_times.retain(|_, ct| ct.date > cutoff);
        migrated |= before_chosen != records.chosen_times.len();
        records
            .verifications
            .retain(|_, check| check.is_pending() || check.due_at.date() > cutoff);
        let next_check = Local::now().naive_local() + checkin::VERIFICATION_INTERVAL;
        for check in records
            .verifications
            .values_mut()
            .filter(|check| check.is_pending())
        {
            if let Some(sent_at) = chrono::DateTime::from_timestamp(check.since, 0) {
                let due_at =
                    sent_at.with_timezone(&Local).naive_local() + checkin::VERIFICATION_INTERVAL;
                let next_attempt_at = check
                    .next_attempt_at
                    .min(next_check)
                    .min(check.due_at.min(due_at));
                migrated |= check.due_at > due_at || check.next_attempt_at != next_attempt_at;
                check.due_at = check.due_at.min(due_at);
                check.next_attempt_at = next_attempt_at;
            }
        }
        records.version = 2;

        if migrated {
            if let Err(error) = save_json_atomic(&path, &records) {
                return (
                    records,
                    Some(format!("save migrated records failed: {error}")),
                );
            }
        }

        (records, None)
    }

    fn save_records(&self) -> Result<(), String> {
        let mut records = self
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?
            .clone();
        records.version = 2;
        records.schedule_enabled = self.schedule_enabled.load(Ordering::Relaxed);
        let result = save_json_atomic(&Self::records_path(), &records);
        match &result {
            Ok(()) => {
                self.storage_ready.store(true, Ordering::Relaxed);
                if let Ok(mut error) = self.storage_error.lock() {
                    *error = None;
                }
            }
            Err(error) => self.mark_storage_error(error.clone()),
        }
        result
    }

    fn storage_error(&self) -> Option<String> {
        self.storage_error
            .lock()
            .ok()
            .and_then(|error| error.clone())
    }

    fn mark_storage_error(&self, error: String) {
        self.storage_ready.store(false, Ordering::Relaxed);
        if let Ok(mut current) = self.storage_error.lock() {
            *current = Some(error);
        }
    }
}

// ---- Paths ----

fn data_dir() -> PathBuf {
    engine::data_directory()
}

static LEGACY_MIGRATION: OnceLock<()> = OnceLock::new();

fn legacy_data_directories() -> Vec<PathBuf> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut cursor = exe.parent().map(PathBuf::from);
    // This is the old four-parent calculation. Keep it first so an installed
    // bin build migrates the data it was actually using (for example F:\web).
    if let Some(parent) = exe.parent() {
        let mut old = PathBuf::from(parent);
        for _ in 0..3 {
            let Some(next) = old.parent() else { break };
            old = next.to_path_buf();
        }
        if let Some(next) = old.parent() {
            result.push(next.join("web"));
        }
    }
    while let Some(directory) = cursor {
        result.push(directory.join("legacy-data"));
        result.push(directory.join("web"));
        cursor = directory.parent().map(PathBuf::from);
    }
    result.sort();
    result.dedup();
    result.sort_by_key(|path| {
        let preferred = path.join("config.json").is_file() || path.join("records.json").is_file();
        (!preferred, path.to_string_lossy().len())
    });
    result
}

#[cfg(feature = "native-ui")]
fn migrate_legacy_data() {
    // Windows pending images and authorization files are not portable. Linux
    // settings are imported explicitly; never discover an unrelated web folder.
    let _ = fs::create_dir_all(data_dir().join("log"));
    let _ = fs::create_dir_all(data_dir().join("screenshots"));
}

#[cfg(not(feature = "native-ui"))]
fn migrate_legacy_data() {
    let _ = LEGACY_MIGRATION.get_or_init(|| {
        let destination = data_dir();
        let _ = fs::create_dir_all(destination.join("log"));
        let _ = fs::create_dir_all(destination.join("screenshots"));
        let sources = legacy_data_directories();

        for filename in ["config.json", "records.json"] {
            let target = destination.join(filename);
            if target.exists() {
                continue;
            }
            for source in &sources {
                let candidate = source.join(filename);
                if candidate.is_file() {
                    if let Ok(bytes) = fs::read(&candidate) {
                        let _ = save_bytes_atomic(&target, &bytes);
                    }
                    break;
                }
            }
        }

        for directory_name in ["log", "screenshots"] {
            let target_directory = destination.join(directory_name);
            let _ = fs::create_dir_all(&target_directory);
            for source in &sources {
                let Some(entries) = fs::read_dir(source.join(directory_name)).ok() else {
                    continue;
                };
                for entry in entries.flatten() {
                    let source_path = entry.path();
                    let Some(name) = source_path.file_name() else {
                        continue;
                    };
                    let target_path = target_directory.join(name);
                    if !target_path.exists() && source_path.is_file() {
                        let _ = fs::copy(source_path, target_path);
                    }
                }
            }
        }
    });
}

fn quarantine_file(path: &PathBuf, label: &str) {
    if !path.is_file() {
        return;
    }
    let stamp = Local::now().format("%Y%m%d-%H%M%S-%3f");
    let target = path.with_file_name(format!("{label}.json.corrupt-{stamp}"));
    let _ = fs::rename(path, target);
}

fn save_bytes_atomic(path: &PathBuf, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let filename = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("data");
    let temp = path.with_file_name(format!(
        ".{filename}.tmp-{}-{:016x}",
        std::process::id(),
        rand::thread_rng().next_u64()
    ));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temp)
        .map_err(|error| error.to_string())?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    file.flush().map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use winapi::um::winbase::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};

        let source = std::ffi::OsStr::new(&temp)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let destination = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        let moved = unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if moved == 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("atomic replace failed: {error}"));
        }
        return Ok(());
    }

    #[cfg(not(windows))]
    {
        fs::rename(&temp, path).map_err(|error| error.to_string())
    }
}

fn save_json_atomic<T: Serialize>(path: &PathBuf, value: &T) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    save_bytes_atomic(path, &json)
}

fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

fn log_path() -> PathBuf {
    let p = data_dir().join("log");
    let _ = std::fs::create_dir_all(&p);
    p
}

fn screenshots_path() -> PathBuf {
    let path = data_dir().join("screenshots");
    let _ = std::fs::create_dir_all(&path);
    path
}

const ARTIFACT_RETENTION_DAYS: u64 = 14;
const MAX_SCREENSHOT_BYTES: u64 = 512 * 1024 * 1024;
const MAX_DEBUG_LOG_BYTES: u64 = 512 * 1024 * 1024;

fn cleanup_artifacts(records: &Records) {
    let cutoff = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(
        ARTIFACT_RETENTION_DAYS * 24 * 60 * 60,
    ));
    let protected = records
        .pending_deliveries
        .values()
        .map(|delivery| PathBuf::from(&delivery.image_path))
        .collect::<HashSet<_>>();

    let log_directory = log_path();
    if let Ok(entries) = fs::read_dir(&log_directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            let old = cutoff.is_some_and(|cutoff| {
                fs::metadata(&path)
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .is_some_and(|modified| modified < cutoff)
            });
            if old && path.extension().and_then(|extension| extension.to_str()) == Some("jsonl") {
                let _ = fs::remove_file(path);
            }
        }
    }

    let screenshot_directory = screenshots_path();
    let mut screenshots =
        fs::read_dir(&screenshot_directory)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let path = entry.path();
                let metadata = fs::metadata(&path).ok()?;
                (path.extension().and_then(|extension| extension.to_str()) == Some("png"))
                    .then_some((path, metadata.modified().ok(), metadata.len()))
            })
            .collect::<Vec<_>>();
    screenshots.sort_by_key(|(_, modified, _)| *modified);

    for (path, modified, _) in &screenshots {
        if protected.contains(path) {
            continue;
        }
        if cutoff.is_some_and(|cutoff| modified.is_some_and(|value| value < cutoff)) {
            let _ = fs::remove_file(path);
        }
    }

    let mut total_bytes = screenshots
        .iter()
        .filter(|(path, _, _)| path.is_file())
        .map(|(_, _, size)| *size)
        .sum::<u64>();
    if total_bytes > MAX_SCREENSHOT_BYTES {
        for (path, _, size) in screenshots {
            if total_bytes <= MAX_SCREENSHOT_BYTES {
                break;
            }
            if protected.contains(&path) || !path.is_file() {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                total_bytes = total_bytes.saturating_sub(size);
            }
        }
    }
    cleanup_kotatogram_debug_logs();
}

fn cleanup_kotatogram_debug_logs() {
    let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.join("DebugLogs")))
    else {
        return;
    };
    let cutoff = std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(
        ARTIFACT_RETENTION_DAYS * 24 * 60 * 60,
    ));
    let mut files = fs::read_dir(&directory)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let metadata = fs::metadata(&path).ok()?;
            metadata
                .is_file()
                .then_some((path, metadata.modified().ok(), metadata.len()))
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|(_, modified, _)| *modified);

    for (path, modified, _) in &files {
        if cutoff.is_some_and(|cutoff| modified.is_some_and(|value| value < cutoff)) {
            let _ = fs::remove_file(path);
        }
    }

    let mut total_bytes = files
        .iter()
        .filter(|(path, _, _)| path.is_file())
        .map(|(_, _, size)| *size)
        .sum::<u64>();
    for (path, _, size) in files {
        if total_bytes <= MAX_DEBUG_LOG_BYTES {
            break;
        }
        if !path.is_file() {
            continue;
        }
        if fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
}

fn log_file_for(date: &NaiveDate) -> PathBuf {
    log_path().join(format!("{}.jsonl", date.format("%Y-%m-%d")))
}

fn append_log(target: &str, message: &str, status: &str, detail: &str) {
    let now = Local::now();
    let entry = serde_json::json!({
        "time": now.format("%Y-%m-%d %H:%M:%S").to_string(),
        "target": target,
        "message": message,
        "status": status,
        "detail": detail,
    });
    let path = log_file_for(&now.date_naive());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = writeln!(f, "{}", entry);
    }
}

fn new_schedule_id() -> String {
    format!("schedule-{:016x}", rand::thread_rng().next_u64())
}

fn chosen_time_key(schedule_id: &str, date: NaiveDate) -> String {
    format!("{schedule_id}@{date}")
}

fn same_schedule_definition(left: &Schedule, right: &Schedule) -> bool {
    left.folder_name == right.folder_name
        && left.message == right.message
        && left.checkin_kind == right.checkin_kind
        && left.hour_start == right.hour_start
        && left.hour_end.unwrap_or(left.hour_start) == right.hour_end.unwrap_or(right.hour_start)
        && left.minute_start == right.minute_start
        && left.minute_end == right.minute_end
        && left.weekdays == right.weekdays
        && left.minimum_peers == right.minimum_peers
        && left.fallback_minute_of_day == right.fallback_minute_of_day
}

fn normalize_config(mut config: Config) -> (Config, bool) {
    let mut changed = false;
    let mut used = HashSet::new();
    for schedule in &mut config.schedules {
        if schedule.checkin_kind.is_empty() {
            schedule.checkin_kind = match schedule.follow_keyword() {
                "上班" => "work",
                "下班" => "off",
                _ => "custom",
            }
            .into();
            changed = true;
        }
        if schedule.hour_end.is_none()
            && (schedule.message.contains("上班") || schedule.message.contains("下班"))
        {
            let work = schedule.message.contains("上班");
            schedule.hour_start = if work { 0 } else { 19 };
            schedule.hour_end = Some(if work { 9 } else { 23 });
            schedule.minute_start = 0;
            schedule.minute_end = if work { 29 } else { 59 };
            schedule.follow_others = true;
            schedule.minimum_peers = default_minimum_peers();
            schedule.fallback_minute_of_day = Some(if work { 8 * 60 + 45 } else { 19 * 60 + 5 });
            changed = true;
        }
        if schedule.id.trim().is_empty() || !used.insert(schedule.id.clone()) {
            schedule.id = new_schedule_id();
            used.insert(schedule.id.clone());
            changed = true;
        }
    }
    (config, changed)
}

fn load_config() -> Config {
    migrate_legacy_data();
    let config = fs::read_to_string(config_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let (config, changed) = normalize_config(config);
    if changed {
        let _ = save_config_to_disk_unchecked(&config);
    }
    config
}

fn save_config_to_disk_unchecked(c: &Config) -> Result<(), String> {
    save_json_atomic(&config_path(), c)
}

fn save_config_to_disk(c: &Config) -> Result<(), String> {
    let (config, _) = normalize_config(c.clone());
    save_config_to_disk_unchecked(&config)
}

fn merge_config_schedule_ids(mut config: Config, previous: &Config) -> Config {
    let mut used = HashSet::new();
    for schedule in &previous.schedules {
        if !schedule.id.is_empty() {
            used.insert(schedule.id.clone());
        }
    }

    let mut matched_previous = HashSet::new();
    for schedule in &mut config.schedules {
        if !schedule.id.is_empty() && !matched_previous.contains(&schedule.id) {
            matched_previous.insert(schedule.id.clone());
            continue;
        }
        if let Some(previous_schedule) = previous.schedules.iter().find(|candidate| {
            !matched_previous.contains(&candidate.id)
                && same_schedule_definition(schedule, candidate)
        }) {
            schedule.id = previous_schedule.id.clone();
            matched_previous.insert(schedule.id.clone());
        } else {
            loop {
                schedule.id = new_schedule_id();
                if used.insert(schedule.id.clone()) {
                    break;
                }
            }
        }
    }
    normalize_config(config).0
}

#[cfg(not(feature = "native-ui"))]
fn native_window_handle(response: &serde_json::Value) -> Option<isize> {
    let value = response.get("main_hwnd")?;
    let raw = value
        .as_str()
        .and_then(|text| text.trim().parse::<u64>().ok())
        .or_else(|| value.as_u64())?;
    isize::try_from(raw).ok().filter(|handle| *handle != 0)
}

#[cfg(not(feature = "native-ui"))]
async fn open_and_wait_kotatogram_devices() -> Result<isize, String> {
    let mut last_error = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }

        let opened =
            tokio::task::spawn_blocking(|| -> Result<(isize, serde_json::Value), String> {
                let opened = kotatogram_bridge::open_devices()?;
                // The Qt bridge owns the real MainWindow and can provide its
                // native HWND without a process-wide EnumWindows guess.  The
                // scan remains only as a compatibility fallback for an older
                // Kotatogram binary that does not return this field.
                let hwnd = match native_window_handle(&opened) {
                    Some(handle) => desktop::arrange_kotatogram_window_for_handle(handle)?,
                    None => desktop::arrange_kotatogram_window()?,
                };
                let page = kotatogram_bridge::wait_devices_page()?;
                if page.get("ready").and_then(serde_json::Value::as_bool) != Some(true) {
                    return Err(format!("native devices page is not ready: {page}"));
                }
                let devices = kotatogram_bridge::list_devices()?;
                Ok((hwnd, devices))
            })
            .await
            .map_err(|e| format!("Kotatogram 原生窗口任务失败: {e}"))?;

        match opened {
            Ok((hwnd, devices))
                if devices.get("ready").and_then(serde_json::Value::as_bool) == Some(true) =>
            {
                return Ok(hwnd);
            }
            Ok((_, devices)) => {
                let total = devices
                    .get("total")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(-1);
                let device_count = devices
                    .get("device_count")
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(-1);
                last_error = format!(
                    "第 {} 次：原生设备列表未就绪 total={total}, device_count={device_count}, {}",
                    attempt + 1,
                    devices
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("device authorization refresh timed out")
                );
            }
            Err(error) => last_error = format!("第 {} 次：{error}", attempt + 1),
        }
    }

    Err(format!(
        "打开并确认 Kotatogram 设备页失败（已重试 3 次）: {last_error}"
    ))
}

#[cfg(not(feature = "native-ui"))]
fn capture_evidence_region(hwnd: isize) -> Result<serde_json::Value, String> {
    // This covers both the full automation flow and the standalone capture
    // command. Keep the display-required request alive until a non-blank,
    // stable frame has been saved; a system-only request is not enough when
    // Windows has already powered the monitor down.
    let display_guard = desktop::PowerRequestGuard::for_capture()
        .map_err(|error| format!("屏幕唤醒保护失败: {error}"))?;
    let mut last_error = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            display_guard.wake_for_capture();
        }
        match capture_evidence_region_attempt(hwnd) {
            Ok(value) => return Ok(value),
            Err(error) => last_error = error,
        }
    }
    Err(format!("截图捕获失败，已重试 3 次: {last_error}"))
}

#[cfg(not(feature = "native-ui"))]
fn native_devices_page_capture_ready(page: &serde_json::Value) -> bool {
    page.get("ready").and_then(serde_json::Value::as_bool) == Some(true)
        && page
            .get("popup_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            == 0
        && page
            .get("blocking_window_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            == 0
}

const SAFE_CAPTURE_LEFT_MAX_PX: u32 = 170;
const SAFE_CAPTURE_TOP_MAX_PX: u32 = 190;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(not(feature = "native-ui"))]
struct SafeCaptureCrop {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    safe_offset_x: u32,
    safe_offset_y: u32,
}

#[cfg(not(feature = "native-ui"))]
fn choose_safe_capture_crop(
    client_x: u32,
    client_y: u32,
    client_width: u32,
    client_height: u32,
    screen_width: u32,
    screen_height: u32,
) -> Option<SafeCaptureCrop> {
    let client_right = client_x.checked_add(client_width)?;
    let client_bottom = client_y.checked_add(client_height)?;
    if client_width < 240
        || client_height < 240
        || screen_width == 0
        || screen_height == 0
        || client_right > screen_width
        || client_bottom > screen_height
    {
        return None;
    }

    // The capture origin follows the Kotatogram client's top-left corner,
    // then moves toward the client's bottom-right by a bounded random safe
    // offset. The right and bottom edges remain anchored to the monitor so
    // the captured image retains the bottom-right taskbar clock.
    let max_x = SAFE_CAPTURE_LEFT_MAX_PX.min(client_width.saturating_sub(240));
    let max_y = SAFE_CAPTURE_TOP_MAX_PX.min(client_height.saturating_sub(240));
    let mut rng = rand::thread_rng();
    let safe_offset_x = rng.gen_range(0..=max_x);
    let safe_offset_y = rng.gen_range(0..=max_y);
    let x = client_x.checked_add(safe_offset_x)?;
    let y = client_y.checked_add(safe_offset_y)?;

    Some(SafeCaptureCrop {
        x,
        y,
        width: screen_width - x,
        height: screen_height - y,
        safe_offset_x,
        safe_offset_y,
    })
}

#[cfg(not(feature = "native-ui"))]
fn validate_client_capture(image: &image::RgbaImage) -> Result<(), String> {
    if !capture_has_visible_content(image) {
        return Err(
            "Kotatogram client capture is nearly black; the display or Qt surface may still be waking"
                .to_string(),
        );
    }
    if !capture_has_page_texture(image) {
        return Err(
            "Kotatogram client capture did not contain enough page text/edges; refusing to save a non-Telegram frame"
                .to_string(),
        );
    }
    if !capture_has_devices_page_signature(image) {
        return Err(
            "Kotatogram client capture did not match the active-devices page visual signature; refusing to save"
                .to_string(),
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg(not(feature = "native-ui"))]
struct DevicesCaptureRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

#[cfg(not(feature = "native-ui"))]
fn devices_capture_rect(page: &serde_json::Value) -> Result<Option<DevicesCaptureRect>, String> {
    if page.get("client").and_then(serde_json::Value::as_str) != Some("64gram") {
        return Ok(None);
    }
    if !native_devices_page_capture_ready(page) {
        return Err("64Gram devices panel is not ready".to_string());
    }
    let rectangle = page
        .get("devices_rect")
        .ok_or("64Gram devices panel bounds are missing")?;
    let number = |key| {
        rectangle
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| format!("invalid 64Gram devices panel coordinate: {key}"))
    };
    let result = DevicesCaptureRect {
        x: number("x")?,
        y: number("y")?,
        width: number("width")?,
        height: number("height")?,
    };
    if result.width < 240 || result.height < 240 {
        return Err("64Gram devices panel is too small to capture".to_string());
    }
    Ok(Some(result))
}

#[cfg(not(feature = "native-ui"))]
fn validate_devices_capture(
    image: &image::RgbaImage,
    panel: Option<DevicesCaptureRect>,
) -> Result<(), String> {
    let Some(panel) = panel else {
        return validate_client_capture(image);
    };
    if panel
        .x
        .checked_add(panel.width)
        .is_none_or(|right| right > image.width())
        || panel
            .y
            .checked_add(panel.height)
            .is_none_or(|bottom| bottom > image.height())
    {
        return Err("64Gram devices panel is clipped by the capture".to_string());
    }
    let panel =
        image::imageops::crop_imm(image, panel.x, panel.y, panel.width, panel.height).to_image();
    if !capture_has_visible_content(&panel)
        || !capture_has_page_texture(&panel)
        || !capture_has_devices_panel_signature(&panel)
    {
        return Err("64Gram devices panel did not pass capture validation".to_string());
    }
    Ok(())
}

#[cfg(not(feature = "native-ui"))]
fn stitch_capture(
    client_frame: &image::RgbaImage,
    right_strip: Option<&image::RgbaImage>,
    bottom_strip: Option<&image::RgbaImage>,
    client_visible_width: u32,
    client_visible_height: u32,
    output_width: u32,
    output_height: u32,
) -> Result<image::RgbaImage, String> {
    if client_frame.dimensions() != (client_visible_width, client_visible_height) {
        return Err(format!(
            "client capture dimensions are {}x{}, expected {}x{}",
            client_frame.width(),
            client_frame.height(),
            client_visible_width,
            client_visible_height
        ));
    }
    let right_width = output_width
        .checked_sub(client_visible_width)
        .ok_or_else(|| "stitched capture width is smaller than the client area".to_string())?;
    let bottom_height = output_height
        .checked_sub(client_visible_height)
        .ok_or_else(|| "stitched capture height is smaller than the client area".to_string())?;
    if right_width > 0 {
        let right_strip = right_strip
            .ok_or_else(|| "stitched capture is missing the right screen strip".to_string())?;
        if right_strip.dimensions() != (right_width, output_height) {
            return Err(format!(
                "right screen strip dimensions are {}x{}, expected {}x{}",
                right_strip.width(),
                right_strip.height(),
                right_width,
                output_height
            ));
        }
    }
    if bottom_height > 0 {
        let bottom_strip = bottom_strip
            .ok_or_else(|| "stitched capture is missing the bottom screen strip".to_string())?;
        if bottom_strip.dimensions() != (output_width, bottom_height) {
            return Err(format!(
                "bottom screen strip dimensions are {}x{}, expected {}x{}",
                bottom_strip.width(),
                bottom_strip.height(),
                output_width,
                bottom_height
            ));
        }
    }

    let mut stitched = image::RgbaImage::new(output_width, output_height);
    image::imageops::replace(&mut stitched, client_frame, 0, 0);
    if let Some(right_strip) = right_strip {
        image::imageops::replace(&mut stitched, right_strip, client_visible_width as i64, 0);
    }
    if let Some(bottom_strip) = bottom_strip {
        image::imageops::replace(&mut stitched, bottom_strip, 0, client_visible_height as i64);
    }
    Ok(stitched)
}

#[cfg(not(feature = "native-ui"))]
fn capture_client_frame(
    hwnd: isize,
    screen: &screenshots::Screen,
    crop: SafeCaptureCrop,
    client_visible_width: u32,
    client_visible_height: u32,
    panel: Option<DevicesCaptureRect>,
) -> Result<image::RgbaImage, String> {
    let native_error = match desktop::capture_kotatogram_client(hwnd) {
        Ok(client_image) => {
            let native_width = crop
                .safe_offset_x
                .checked_add(client_visible_width)
                .unwrap_or(u32::MAX);
            let native_height = crop
                .safe_offset_y
                .checked_add(client_visible_height)
                .unwrap_or(u32::MAX);
            if client_image.width() >= native_width && client_image.height() >= native_height {
                let frame = image::imageops::crop_imm(
                    &client_image,
                    crop.safe_offset_x,
                    crop.safe_offset_y,
                    client_visible_width,
                    client_visible_height,
                )
                .to_image();
                match validate_devices_capture(&frame, panel) {
                    Ok(()) => return Ok(frame),
                    Err(error) => Some(error),
                }
            } else {
                Some(format!(
                    "PrintWindow returned {}x{}, expected at least {}x{}",
                    client_image.width(),
                    client_image.height(),
                    native_width,
                    native_height
                ))
            }
        }
        Err(error) => Some(error),
    };

    let screen_frame = screen
        .capture_area_ignore_area_check(
            crop.x as i32,
            crop.y as i32,
            client_visible_width,
            client_visible_height,
        )
        .map_err(|error| {
            format!(
                "screen fallback for Kotatogram client failed: {error}; PrintWindow={}",
                native_error.as_deref().unwrap_or("unknown error")
            )
        })?;
    validate_devices_capture(&screen_frame, panel).map_err(|error| {
        format!(
            "client capture validation failed for both PrintWindow and screen fallback: {error}; PrintWindow={}",
            native_error.as_deref().unwrap_or("unknown error")
        )
    })?;
    Ok(screen_frame)
}

#[cfg(not(feature = "native-ui"))]
fn capture_evidence_region_attempt(hwnd: isize) -> Result<serde_json::Value, String> {
    let page_before = kotatogram_bridge::devices_page_state()?;
    if !native_devices_page_capture_ready(&page_before) {
        return Err(format!(
            "native devices page is not capture-ready: {page_before}"
        ));
    }
    let devices_panel = devices_capture_rect(&page_before)?;
    // Showing/foregrounding is still desirable for the normal path, but it
    // is not a prerequisite for the client-surface capture. PrintWindow can
    // render the real HWND while a tray transition is still settling; a
    // failed focus attempt must not make us fall back to a taskbar thumbnail.
    let _focus_error = desktop::focus_window(hwnd).err();
    desktop::force_window_repaint(hwnd);
    let geometry = desktop::capture_geometry_for_window(hwnd)?;
    let screens = screenshots::Screen::all().map_err(|e| format!("无法枚举显示器: {e}"))?;
    let screen = screens
        .into_iter()
        .find(|screen| {
            let display = &screen.display_info;
            let right = display.x + display.width as i32;
            let bottom = display.y + display.height as i32;
            geometry.monitor.left >= display.x
                && geometry.monitor.top >= display.y
                && geometry.monitor.right <= right
                && geometry.monitor.bottom <= bottom
        })
        .ok_or_else(|| {
            let displays = screenshots::Screen::all()
                .map(|items| {
                    items
                        .into_iter()
                        .map(|screen| {
                            let display = screen.display_info;
                            format!(
                                "({},{} {}x{})",
                                display.x, display.y, display.width, display.height
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_else(|error| format!("枚举失败: {error}"));
            format!(
                "Kotatogram 窗口不在可截图区域内: region=({},{})->({},{}), displays=[{}]",
                geometry.monitor.left,
                geometry.monitor.top,
                geometry.monitor.right,
                geometry.monitor.bottom,
                displays
            )
        })?;
    // Screen capture coordinates are physical pixels. Capture only the safe
    // random region directly; its right and bottom edges stay anchored to the
    // physical monitor so the taskbar clock remains in-frame.
    let display_x = screen.display_info.x;
    let display_y = screen.display_info.y;
    let source_width = screen.display_info.width;
    let source_height = screen.display_info.height;
    let client_x = u32::try_from(geometry.client.left - display_x)
        .map_err(|_| "Kotatogram client area has an invalid horizontal offset".to_string())?;
    let client_y = u32::try_from(geometry.client.top - display_y)
        .map_err(|_| "Kotatogram client area has an invalid vertical offset".to_string())?;
    let client_width = u32::try_from(geometry.client.right - geometry.client.left)
        .map_err(|_| "Kotatogram client area has an invalid width".to_string())?;
    let client_height = u32::try_from(geometry.client.bottom - geometry.client.top)
        .map_err(|_| "Kotatogram client area has an invalid height".to_string())?;
    let mut crop = choose_safe_capture_crop(
        client_x,
        client_y,
        client_width,
        client_height,
        source_width,
        source_height,
    )
    .ok_or_else(|| "Kotatogram client area cannot fit inside the monitor safe area".to_string())?;
    let panel = devices_panel.map(|panel| {
        crop.safe_offset_x = crop.safe_offset_x.min(panel.x.saturating_sub(16));
        crop.safe_offset_y = crop.safe_offset_y.min(panel.y.saturating_sub(64));
        crop.x = client_x + crop.safe_offset_x;
        crop.y = client_y + crop.safe_offset_y;
        crop.width = source_width - crop.x;
        crop.height = source_height - crop.y;
        DevicesCaptureRect {
            x: panel.x - crop.safe_offset_x,
            y: panel.y - crop.safe_offset_y,
            ..panel
        }
    });
    let capture_x = crop.x as i32;
    let capture_y = crop.y as i32;
    let width = crop.width;
    let height = crop.height;
    let client_visible_width = client_width
        .checked_sub(crop.safe_offset_x)
        .ok_or_else(|| "safe screenshot starts beyond the Kotatogram client area".to_string())?;
    let client_visible_height = client_height
        .checked_sub(crop.safe_offset_y)
        .ok_or_else(|| "safe screenshot starts below the Kotatogram client area".to_string())?;

    let mut previous: Option<image::RgbaImage> = None;
    let mut stable_frames = 0u8;
    let mut image = None;
    for sample in 0..8 {
        let client_frame = capture_client_frame(
            hwnd,
            &screen,
            crop,
            client_visible_width,
            client_visible_height,
            panel,
        )?;
        let client_right = client_x
            .checked_add(client_width)
            .ok_or_else(|| "Kotatogram client right edge overflowed".to_string())?;
        let client_bottom = client_y
            .checked_add(client_height)
            .ok_or_else(|| "Kotatogram client bottom edge overflowed".to_string())?;
        let right_width = source_width.saturating_sub(client_right);
        let right_strip = if right_width > 0 {
            Some(
                screen
                    .capture_area_ignore_area_check(
                        client_right as i32,
                        crop.y as i32,
                        right_width,
                        height,
                    )
                    .map_err(|error| format!("right screen strip capture failed: {error}"))?,
            )
        } else {
            None
        };
        let bottom_height = source_height.saturating_sub(client_bottom);
        let bottom_strip = if bottom_height > 0 {
            Some(
                screen
                    .capture_area_ignore_area_check(
                        crop.x as i32,
                        client_bottom as i32,
                        width,
                        bottom_height,
                    )
                    .map_err(|error| format!("bottom taskbar strip capture failed: {error}"))?,
            )
        } else {
            None
        };
        let cropped = stitch_capture(
            &client_frame,
            right_strip.as_ref(),
            bottom_strip.as_ref(),
            client_visible_width,
            client_visible_height,
            width,
            height,
        )?;
        if !capture_has_visible_content(&cropped) {
            return Err("safe screenshot crop failed visual validation".to_string());
        }
        if let Some(previous_frame) = &previous {
            if frames_are_similar(previous_frame, &cropped) {
                stable_frames = stable_frames.saturating_add(1);
            } else {
                stable_frames = 0;
            }
        }
        previous = Some(cropped.clone());
        image = Some(cropped);
        if stable_frames >= 2 {
            break;
        }
        if sample < 7 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    let image = image.ok_or_else(|| "屏幕截图没有返回图像".to_string())?;
    if stable_frames < 2 {
        return Err(
            "Kotatogram client area did not reach two consecutive stable frames".to_string(),
        );
    }
    let page_after = kotatogram_bridge::devices_page_state()?;
    if !native_devices_page_capture_ready(&page_after) {
        return Err(format!(
            "Kotatogram devices page changed during capture: {page_after}"
        ));
    }
    if devices_capture_rect(&page_after)? != devices_panel {
        return Err("devices panel moved during capture; retrying".to_string());
    }
    let captured_at = Local::now();
    let path = screenshots_path().join(format!(
        "screenshot-{}.png",
        captured_at.format("%Y%m%d-%H%M%S-%3f")
    ));
    image
        .save(&path)
        .map_err(|e| format!("保存截图失败: {e}"))?;

    Ok(serde_json::json!({
        "path": path.to_string_lossy(),
        "width": crop.width,
        "height": crop.height,
        "monitor_width": source_width,
        "monitor_height": source_height,
        "capture_x": capture_x,
        "capture_y": capture_y,
        "crop_x": crop.x,
        "crop_y": crop.y,
        "client_x": client_x,
        "client_y": client_y,
        "safe_offset_x": crop.safe_offset_x,
        "safe_offset_y": crop.safe_offset_y,
        "window_debug": desktop::window_debug(hwnd),
        "taskbar_clock_retained": crop.x + crop.width == source_width
            && crop.y + crop.height == source_height,
        "captured_at": captured_at.format("%Y-%m-%d %H:%M:%S").to_string(),
    }))
}

#[cfg(not(feature = "native-ui"))]
fn capture_has_visible_content(image: &image::RgbaImage) -> bool {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width < 240 || height < 240 {
        return false;
    }
    let mut sampled = 0usize;
    let mut visible = 0usize;
    let mut total_luma = 0u64;
    let mut total_luma_squared = 0u64;
    let mut min_luma = u32::MAX;
    let mut max_luma = 0u32;
    let mut quadrants = [0usize; 4];
    for (index, pixel) in image.as_raw().chunks_exact(4).step_by(16).enumerate() {
        sampled += 1;
        let luma =
            (u32::from(pixel[0]) * 299 + u32::from(pixel[1]) * 587 + u32::from(pixel[2]) * 114)
                / 1000;
        total_luma += u64::from(luma);
        total_luma_squared += u64::from(luma) * u64::from(luma);
        min_luma = min_luma.min(luma);
        max_luma = max_luma.max(luma);
        if luma > 24 {
            visible += 1;
            let linear = index.saturating_mul(16) / width;
            let x = index.saturating_mul(16) % width;
            let quadrant =
                (if x >= width / 2 { 1 } else { 0 }) + if linear >= height / 2 { 2 } else { 0 };
            quadrants[quadrant] += 1;
        }
    }
    let nonempty_quadrants = quadrants.iter().filter(|count| **count >= 8).count();
    let mean_luma = total_luma / sampled.max(1) as u64;
    let mean_luma_squared = total_luma_squared / sampled.max(1) as u64;
    let variance = mean_luma_squared.saturating_sub(mean_luma * mean_luma);
    sampled > 0
        && visible.saturating_mul(100) >= sampled.saturating_mul(2)
        && mean_luma >= 10
        && variance >= 20
        && max_luma.saturating_sub(min_luma) >= 40
        && nonempty_quadrants >= 3
}

#[cfg(not(feature = "native-ui"))]
fn capture_has_page_texture(image: &image::RgbaImage) -> bool {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width < 240 || height < 240 {
        return false;
    }

    // The client area is expected to contain the rendered settings page, not
    // only a desktop background or a blank/white shell.  This is deliberately
    // a lightweight raster check: it does not depend on OCR or UIA, but it
    // does require both dark UI glyphs and repeated contrast transitions in
    // the client region.  The taskbar is not part of this image.
    let sample_step = 4usize;
    let compare_step = 4usize;
    let mut sampled = 0usize;
    let mut dark = 0usize;
    let mut edges = 0usize;
    let luma_at = |x: usize, y: usize| -> u32 {
        let offset = (y * width + x) * 4;
        let pixel = &image.as_raw()[offset..offset + 4];
        (u32::from(pixel[0]) * 299 + u32::from(pixel[1]) * 587 + u32::from(pixel[2]) * 114) / 1000
    };

    for y in (0..height).step_by(sample_step) {
        for x in (0..width).step_by(sample_step) {
            sampled += 1;
            let current = luma_at(x, y);
            if current <= 150 {
                dark += 1;
            }
            let right_edge =
                x + compare_step < width && current.abs_diff(luma_at(x + compare_step, y)) >= 24;
            let bottom_edge =
                y + compare_step < height && current.abs_diff(luma_at(x, y + compare_step)) >= 24;
            if right_edge || bottom_edge {
                edges += 1;
            }
        }
    }

    sampled > 0
        && dark.saturating_mul(100) >= sampled.saturating_mul(1)
        && edges.saturating_mul(100) >= sampled.saturating_mul(2)
}

#[cfg(not(feature = "native-ui"))]
fn capture_has_devices_page_signature(image: &image::RgbaImage) -> bool {
    let width = image.width() as usize;
    let height = image.height() as usize;
    if width < 240 || height < 240 {
        return false;
    }

    // The active-devices page in this client has a light content surface,
    // Telegram-blue section links, the red sign-out warning, and a green
    // Android device icon.  These broad color buckets are intentionally
    // tolerant of font rasterization and scaling, while rejecting wallpaper,
    // Explorer, and other stable desktop frames without OCR/UIA.
    let mut sampled = 0usize;
    let mut light = 0usize;
    let mut blue = 0usize;
    let mut red = 0usize;
    let mut green = 0usize;
    for pixel in image.as_raw().chunks_exact(4).step_by(16) {
        sampled += 1;
        let r = u32::from(pixel[0]);
        let g = u32::from(pixel[1]);
        let b = u32::from(pixel[2]);
        let luma = (r * 299 + g * 587 + b * 114) / 1000;
        if luma >= 205 {
            light += 1;
        }
        if b >= 120 && b > r.saturating_add(35) && b > g.saturating_add(20) {
            blue += 1;
        }
        if r >= 150 && r > g.saturating_add(45) && r > b.saturating_add(35) {
            red += 1;
        }
        if g >= 120 && g > r.saturating_add(30) && g > b.saturating_add(10) {
            green += 1;
        }
    }

    sampled > 0
        && light.saturating_mul(100) >= sampled.saturating_mul(30)
        && blue.saturating_mul(1000) >= sampled.saturating_mul(5)
        && red.saturating_mul(1000) >= sampled.saturating_mul(3)
        && green.saturating_mul(1000) >= sampled.saturating_mul(3)
}

#[cfg(not(feature = "native-ui"))]
fn capture_has_devices_panel_signature(image: &image::RgbaImage) -> bool {
    let (mut sampled, mut light, mut blue, mut red) = (0usize, 0usize, 0usize, 0usize);
    for pixel in image.as_raw().chunks_exact(4).step_by(8) {
        sampled += 1;
        let (r, g, b) = (
            u32::from(pixel[0]),
            u32::from(pixel[1]),
            u32::from(pixel[2]),
        );
        light += usize::from((r * 299 + g * 587 + b * 114) / 1000 >= 205);
        blue += usize::from(b >= 120 && b > r + 35 && g > r + 20);
        red += usize::from(r >= 150 && r > g + 45 && r > b + 35);
    }
    sampled > 0
        && light * 100 >= sampled * 30
        && blue * 1000 >= sampled * 3
        && red * 1000 >= sampled * 2
}

#[cfg(not(feature = "native-ui"))]
fn frames_are_similar(left: &image::RgbaImage, right: &image::RgbaImage) -> bool {
    if left.dimensions() != right.dimensions() {
        return false;
    }
    let mut sampled = 0usize;
    let mut similar = 0usize;
    for (left_pixel, right_pixel) in left
        .as_raw()
        .chunks_exact(4)
        .step_by(16)
        .zip(right.as_raw().chunks_exact(4).step_by(16))
    {
        sampled += 1;
        let left_luma = (u32::from(left_pixel[0]) * 299
            + u32::from(left_pixel[1]) * 587
            + u32::from(left_pixel[2]) * 114)
            / 1000;
        let right_luma = (u32::from(right_pixel[0]) * 299
            + u32::from(right_pixel[1]) * 587
            + u32::from(right_pixel[2]) * 114)
            / 1000;
        if left_luma.abs_diff(right_luma) <= 2 {
            similar += 1;
        }
    }
    sampled > 0 && similar.saturating_mul(100) >= sampled.saturating_mul(98)
}

#[cfg(feature = "native-ui")]
async fn open_and_wait_kotatogram_devices() -> Result<isize, String> {
    tokio::task::spawn_blocking(kotatogram_bridge::open_devices)
        .await
        .map_err(|error| error.to_string())??;
    Ok(0)
}

#[cfg(feature = "native-ui")]
fn capture_evidence_region(_window: isize) -> Result<serde_json::Value, String> {
    fs::create_dir_all(screenshots_path()).map_err(|error| error.to_string())?;
    let path = screenshots_path().join(format!(
        "oxigram-{}-{:08x}.png",
        Local::now().format("%Y%m%d-%H%M%S"),
        rand::thread_rng().next_u32()
    ));
    kotatogram_bridge::capture_devices(&path)
}

fn retry_delay(error: &str) -> chrono::Duration {
    chrono::Duration::seconds(
        kotatogram_bridge::flood_wait_seconds(error)
            .unwrap_or(0)
            .saturating_add(1)
            .max(60)
            .min(i64::MAX as u64) as i64,
    )
}

fn resume_transient_deliveries(records: &mut Records, now: NaiveDateTime) -> bool {
    let mut changed = false;
    for delivery in records.pending_deliveries.values_mut() {
        let active_check = records
            .verifications
            .get(&delivery.delivery_id)
            .is_none_or(|check| check.status != "verified" && check.retry_delivery_id.is_none());
        if delivery.permanent_error
            && active_check
            && delivery.last_error.as_deref().is_some_and(|error| {
                !is_permanent_delivery_error(error) && !error.contains("原事务停止重试")
            })
        {
            delivery.permanent_error = false;
            delivery.next_retry_at = Some(now + checkin::VERIFICATION_INTERVAL);
            changed = true;
        }
    }
    changed
}

fn is_permanent_delivery_error(error: &str) -> bool {
    let value = error.to_ascii_lowercase();
    [
        "invalid target",
        "unsupported target",
        "target must be",
        "target and message are required",
        "path and target are required",
        "target is empty",
        "image file not found",
        "已超出允许打卡时间",
        "原打卡任务已删除或变更",
    ]
    .iter()
    .any(|marker| value.contains(marker))
}

fn persist_pending_delivery(state: &AppState, delivery: DeliveryTransaction) -> Result<(), String> {
    let first_attempt = delivery.first_attempt_at.unwrap_or(delivery.created_at);
    let due_at = first_attempt + checkin::VERIFICATION_INTERVAL;
    let check = checkin::Verification {
        delivery_id: delivery.delivery_id.clone(),
        schedule_id: delivery.schedule_id.clone(),
        target: delivery.target.clone(),
        message: delivery.message.clone(),
        since: checkin::local_timestamp(first_attempt)?,
        until: checkin::local_timestamp(first_attempt + checkin::VERIFICATION_TIMEOUT)?,
        photo_message_id: None,
        photo_after_id: delivery.photo_after_id,
        due_at,
        next_attempt_at: due_at,
        attempts: 0,
        status: "pending".into(),
        detail: "已开始发送，1 分钟后以机器人回执确认打卡结果".into(),
        retry_of: delivery.retry_of.clone(),
        retry_delivery_id: None,
        remediation_attempts: 0,
    };
    {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        if let Some(parent_id) = &delivery.retry_of {
            let parent = records
                .verifications
                .get_mut(parent_id)
                .ok_or("missing original verification")?;
            if parent.retry_delivery_id.is_some() {
                return Err("补打任务已经创建".into());
            }
            parent.retry_delivery_id = Some(delivery.delivery_id.clone());
            parent.status = "retry_pending".into();
            parent.detail = "未收到机器人成功回执，已创建一次补打任务".into();
        }
        records
            .verifications
            .entry(delivery.delivery_id.clone())
            .or_insert(check);
        records
            .pending_deliveries
            .insert(delivery.delivery_id.clone(), delivery);
    }
    state.save_records()
}

fn record_delivery_failure(
    state: &AppState,
    delivery_id: &str,
    error: &str,
) -> Result<bool, String> {
    let permanent;
    {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        let Some(delivery) = records.pending_deliveries.get_mut(delivery_id) else {
            return Ok(true);
        };
        delivery.attempts = delivery.attempts.saturating_add(1);
        delivery.last_error = Some(error.to_string());
        permanent = is_permanent_delivery_error(error);
        delivery.permanent_error = permanent;
        delivery.next_retry_at = (!permanent).then(|| {
            Local::now()
                .naive_local()
                .checked_add_signed(retry_delay(error))
                .unwrap_or_else(|| Local::now().naive_local())
        });
    }
    state.save_records()?;
    Ok(permanent)
}

fn complete_delivery(
    state: &AppState,
    delivery: &DeliveryTransaction,
    result: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let confirmed_at = Local::now().naive_local();
    let due_at = confirmed_at + checkin::VERIFICATION_INTERVAL;
    let verification = checkin::Verification {
        delivery_id: delivery.delivery_id.clone(),
        schedule_id: delivery.schedule_id.clone(),
        target: delivery.target.clone(),
        message: delivery.message.clone(),
        since: result["readback"]["date"]
            .as_i64()
            .unwrap_or(checkin::local_timestamp(
                delivery.first_attempt_at.unwrap_or(delivery.created_at),
            )?),
        until: result["readback"]["date"]
            .as_i64()
            .unwrap_or(checkin::local_timestamp(confirmed_at)?),
        photo_message_id: result["readback"]["id"].as_i64(),
        photo_after_id: result["photo_after_id"]
            .as_i64()
            .or(delivery.photo_after_id),
        due_at,
        next_attempt_at: due_at,
        attempts: 0,
        status: "pending".into(),
        detail: "已发送，等待 1 分钟后校验机器人成功回执".into(),
        retry_of: delivery.retry_of.clone(),
        retry_delivery_id: None,
        remediation_attempts: 0,
    };
    let previous_last_send;
    {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        previous_last_send = delivery
            .schedule_id
            .as_ref()
            .and_then(|schedule_id| records.last_send.get(schedule_id).copied());
        if let (Some(schedule_id), Some(date)) = (&delivery.schedule_id, delivery.scheduled_date) {
            mark_schedule_sent(&mut records, schedule_id, date);
        }
        records.pending_deliveries.remove(&delivery.delivery_id);
        records
            .verifications
            .entry(delivery.delivery_id.clone())
            .and_modify(|check| {
                if check.is_pending() {
                    check.since = verification.since;
                    check.until = verification.until;
                    check.photo_message_id = verification.photo_message_id;
                    check.photo_after_id = verification.photo_after_id;
                    check.due_at = due_at;
                    check.next_attempt_at = due_at;
                    check.detail = verification.detail.clone();
                }
            })
            .or_insert(verification);
        if let Some(parent) = delivery
            .retry_of
            .as_ref()
            .and_then(|id| records.verifications.get_mut(id))
        {
            parent.status = "retry_sent".into();
            parent.detail = "已补打一次，等待补打后 1 分钟校验机器人回执".into();
        }
    }
    if let Err(error) = state.save_records() {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        records
            .pending_deliveries
            .insert(delivery.delivery_id.clone(), delivery.clone());
        if let Some(schedule_id) = &delivery.schedule_id {
            match previous_last_send {
                Some(previous) => {
                    records.last_send.insert(schedule_id.clone(), previous);
                }
                None => {
                    records.last_send.remove(schedule_id);
                }
            }
        }
        return Err(format!(
            "delivery confirmed but records were not committed: {error}"
        ));
    }
    let mut response = result.clone();
    if let Some(object) = response.as_object_mut() {
        object.insert(
            "delivery_id".to_string(),
            serde_json::json!(delivery.delivery_id),
        );
        object.insert(
            "random_id".to_string(),
            serde_json::json!(delivery.random_id),
        );
        object.insert(
            "image_path".to_string(),
            serde_json::json!(delivery.image_path),
        );
    }
    Ok(response)
}

async fn attempt_delivery(
    state: &AppState,
    delivery: &DeliveryTransaction,
) -> Result<serde_json::Value, String> {
    if let Some(schedule_id) = &delivery.schedule_id {
        let config = load_config();
        let schedule = config
            .schedules
            .iter()
            .find(|schedule| {
                schedule.id == *schedule_id
                    && schedule.folder_name == delivery.target
                    && schedule.message == delivery.message
            })
            .ok_or("原打卡任务已删除或变更")?;
        let now = Local::now().naive_local();
        let lower = now
            .date()
            .and_hms_opt(schedule.hour_start, schedule.minute_start, 0);
        let upper = now.date().and_hms_opt(
            schedule.hour_end.unwrap_or(schedule.hour_start),
            schedule.minute_end,
            59,
        );
        if delivery
            .scheduled_date
            .is_some_and(|date| date != now.date())
            || lower.is_none_or(|lower| now < lower)
            || (schedule.follow_keyword() == "上班" && upper.is_none_or(|upper| now > upper))
        {
            return Err("已超出允许打卡时间，请人工检查".into());
        }
    }
    let path = delivery.image_path.clone();
    let caption = delivery.message.clone();
    let target = delivery.target.clone();
    let random_id = delivery.random_id;
    let since = checkin::local_timestamp(delivery.first_attempt_at.unwrap_or(delivery.created_at))?;
    let mut after_id = delivery.photo_after_id;
    if after_id.is_none() && delivery.attempts == 0 {
        let history_target = target.clone();
        let messages = tokio::task::spawn_blocking(move || {
            kotatogram_bridge::read_history(
                &history_target,
                since - 120,
                Local::now().timestamp() + 120,
            )
        })
        .await
        .map_err(|error| error.to_string())??;
        after_id = Some(messages.iter().map(|message| message.id).max().unwrap_or(0));
        {
            let mut records = state.records.lock().unwrap();
            let pending = records
                .pending_deliveries
                .get_mut(&delivery.delivery_id)
                .ok_or("发送事务已结束，取消发图")?;
            pending.photo_after_id = after_id;
            if let Some(check) = records.verifications.get_mut(&delivery.delivery_id) {
                check.photo_after_id = after_id;
            }
        }
        state.save_records()?;
    }
    tokio::task::spawn_blocking(move || {
        if after_id.is_some() {
            let messages = kotatogram_bridge::read_history(&target, since - 120, Local::now().timestamp() + 120)?;
            match checkin::delivered_photo_after(&messages, &caption, since, after_id) {
                Ok(photo) => return Ok(serde_json::json!({"status":"ok", "photo_after_id":after_id, "readback":{"id":photo.id,"date":photo.date,"target":target}})),
                Err(error) if error.contains("多张") => return Err(error),
                Err(_) => {},
            }
        }
        let mut result =
            kotatogram_bridge::send_photo_with_random_id(&path, &caption, &target, random_id)?;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let messages = kotatogram_bridge::read_history(&target, since - 120, Local::now().timestamp() + 120)
                .map_err(|error| format!("发送接口已返回，目标={target}，但读回图片失败：{error}；保留原事务等待确认"))?;
            match checkin::delivered_photo_after(&messages, &caption, since, after_id) {
                Ok(photo) => {
                    result["readback"] = serde_json::json!({"id":photo.id,"date":photo.date,"target":target});
                    result["photo_after_id"] = serde_json::json!(after_id);
                    return Ok(result);
                }
                Err(error) if std::time::Instant::now() >= deadline => {
                    return Err(format!("{error}，目标={target}，发送前消息 ID={after_id:?}；保留原事务，重试前先读回确认"));
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_secs(3)),
            }
        }
    })
    .await
    .map_err(|error| format!("bridge send task failed: {error}"))?
}

async fn create_and_send_evidence(
    state: &AppState,
    message: &str,
    folder_name: &str,
    schedule_id: Option<&str>,
    scheduled_date: Option<NaiveDate>,
    retry_of: Option<&str>,
) -> Result<serde_json::Value, String> {
    let _window_restore = WindowRestoreGuard;
    if folder_name.trim().is_empty() {
        return Err("target is empty".to_string());
    }
    let started = std::time::Instant::now();
    let _power_guard = desktop::PowerRequestGuard::for_automation()
        .map_err(|error| format!("phase=power_guard: {error}"))?;
    let hwnd = open_and_wait_kotatogram_devices()
        .await
        .map_err(|error| format!("phase=device_page: {error}"))?;
    let screenshot = tokio::task::spawn_blocking(move || capture_evidence_region(hwnd))
        .await
        .map_err(|error| format!("phase=screenshot_task: {error}"))??;
    let image_path = screenshot
        .get("path")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "screenshot result has no path".to_string())?
        .to_string();
    let delivery = DeliveryTransaction {
        delivery_id: format!("delivery-{:016x}", rand::thread_rng().next_u64()),
        random_id: loop {
            let value = rand::thread_rng().next_u64();
            if value != 0 {
                break value;
            }
        },
        schedule_id: schedule_id.map(str::to_owned),
        scheduled_date,
        target: folder_name.to_string(),
        message: message.to_string(),
        image_path: image_path.clone(),
        created_at: Local::now().naive_local(),
        attempts: 0,
        next_retry_at: Some(Local::now().naive_local() + checkin::VERIFICATION_INTERVAL),
        last_error: None,
        permanent_error: false,
        first_attempt_at: Some(Local::now().naive_local()),
        photo_after_id: None,
        retry_of: retry_of.map(str::to_owned),
    };
    persist_pending_delivery(state, delivery.clone())?;
    let bridge = match attempt_delivery(state, &delivery).await {
        Ok(value) => value,
        Err(error) => {
            let _ = record_delivery_failure(state, &delivery.delivery_id, &error);
            desktop::restore_window_state();
            return Err(format!("phase=bridge_send: {error}"));
        }
    };
    let bridge = complete_delivery(state, &delivery, &bridge)?;
    desktop::restore_window_state();
    Ok(serde_json::json!({
        "status": "ok",
        "target": folder_name,
        "message": message,
        "image_path": image_path,
        "screenshot": screenshot,
        "bridge": bridge,
        "delivery_id": delivery.delivery_id,
        "random_id": delivery.random_id,
        "timing": { "total_ms": started.elapsed().as_millis() },
    }))
}

#[cfg(any())]
async fn create_and_send_evidence(
    message: &str,
    folder_name: &str,
) -> Result<serde_json::Value, String> {
    if folder_name.trim().is_empty() {
        return Err("未配置聊天文件夹".to_string());
    }

    let started = std::time::Instant::now();
    let mut debug = vec![serde_json::json!({
        "phase": "flow_start",
        "target": folder_name,
        "message": message,
    })];
    let _power_guard = desktop::PowerRequestGuard::for_automation()
        .map_err(|error| format!("phase=power_guard: {error}"))?;
    debug.push(serde_json::json!({
        "phase": "power_guard_ready",
        "elapsed_ms": started.elapsed().as_millis(),
    }));
    let hwnd = open_and_wait_kotatogram_devices()
        .await
        .map_err(|error| format!("phase=device_page: {error}"))?;
    let device_ready = std::time::Instant::now();
    debug.push(serde_json::json!({
        "phase": "device_page_ready",
        "elapsed_ms": device_ready.duration_since(started).as_millis(),
        "hwnd": hwnd,
    }));

    let screenshot_result =
        match tokio::task::spawn_blocking(move || capture_evidence_region(hwnd)).await {
            Ok(result) => result,
            Err(e) => Err(format!("phase=screenshot_task: {e}")),
        };
    let screenshot_captured = std::time::Instant::now();
    debug.push(serde_json::json!({
        "phase": "screenshot_finished",
        "elapsed_ms": screenshot_captured.duration_since(device_ready).as_millis(),
    }));
    let result = async {
        let screenshot = screenshot_result.map_err(|error| format!("phase=screenshot: {error}"))?;
        let image_path = screenshot
            .get("path")
            .and_then(|value| value.as_str())
            .map(str::to_owned)
            .ok_or_else(|| "截图结果缺少文件路径".to_string())?;
        debug.push(serde_json::json!({
            "phase": "bridge_send_start",
            "image_path": image_path,
        }));
        let bridge_started = std::time::Instant::now();
        let bridge_image_path = image_path.clone();
        let bridge_caption = message.to_string();
        let bridge_folder = folder_name.to_string();
        let bridge = tokio::task::spawn_blocking(move || {
            kotatogram_bridge::send_photo(&bridge_image_path, &bridge_caption, &bridge_folder)
        })
        .await
        .map_err(|error| format!("phase=bridge_send_task: {error}"))?
        .map_err(|error| format!("phase=bridge_send: {error}"))?;
        let bridge_finished = std::time::Instant::now();
        debug.push(serde_json::json!({
            "phase": "bridge_send_confirmed",
            "elapsed_ms": bridge_finished.duration_since(bridge_started).as_millis(),
        }));
        // Keep the exact image that was delivered. This is important when a
        // display wake-up race produces a black frame: deleting the local
        // source immediately after the bridge confirms delivery makes the
        // failure impossible to inspect or compare with the Telegram copy.
        let mut screenshot = screenshot;
        if let Some(object) = screenshot.as_object_mut() {
            object.insert("retained_after_send".to_string(), serde_json::json!(true));
        }

        Ok(serde_json::json!({
            "status": "ok",
            "target": folder_name,
            "message": message,
            "image_path": image_path,
            "screenshot": screenshot,
            "bridge": bridge,
            "timing": {
                "device_page_ready_ms": device_ready.duration_since(started).as_millis(),
                "screenshot_ms": screenshot_captured.duration_since(device_ready).as_millis(),
                "bridge_send_ms": bridge_finished.duration_since(bridge_started).as_millis(),
                "total_ms": bridge_finished.duration_since(started).as_millis(),
            },
            "debug": debug,
        }))
    }
    .await;
    desktop::restore_window_state();
    result
}

// ---- Native engine commands ----

#[cfg(not(feature = "native-ui"))]
fn screenshot_test_mode() -> bool {
    std::env::args_os().any(|arg| arg == "--screenshot-test")
}

#[cfg(not(feature = "native-ui"))]
fn cmd_runtime_info() -> serde_json::Value {
    serde_json::json!({
        "build": "gpui-2.0.0",
        "built_at_unix": option_env!("CHECKIN_BUILD_UNIX").unwrap_or("0"),
        "configuration": if cfg!(debug_assertions) { "Debug" } else { "Release" },
        "executable": std::env::current_exe().ok().map(|path| path.to_string_lossy().into_owned()),
        "screenshot_test_mode": screenshot_test_mode(),
        "supported_clients": ["64Gram.exe", "Kotatogram.exe"],
    })
}

#[cfg(not(feature = "native-ui"))]
async fn cmd_test_screenshot(
    app: runtime::AppHandle,
    state: runtime::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    let _automation = state
        .automation_lock
        .try_lock()
        .map_err(|_| "正在执行打卡任务，请稍后再测试".to_string())?;
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("截图测试正在运行，请等待完成".into());
    }
    struct TestGuard;
    impl Drop for TestGuard {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::SeqCst);
        }
    }
    let _guard = TestGuard;
    let started = std::time::Instant::now();
    let mut report = serde_json::json!({
        "runtime": cmd_runtime_info(),
        "started_at": Local::now().to_rfc3339(),
        "steps": [],
    });
    let window = app.main_window();
    let mut hidden = false;
    for step in 1..=3 {
        app.emit("screenshot-test-progress", step).ok();
        let result = match step {
            1 => tokio::task::spawn_blocking(kotatogram_bridge::health_check)
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result),
            2 => match open_and_wait_kotatogram_devices().await {
                Ok(hwnd) => {
                    report["hwnd"] = serde_json::json!(hwnd);
                    report["window"] = serde_json::json!(desktop::window_debug(hwnd));
                    tokio::task::spawn_blocking(kotatogram_bridge::devices_page_state)
                        .await
                        .map_err(|error| error.to_string())
                        .and_then(|result| result)
                }
                Err(error) => Err(error),
            },
            _ => {
                let hide = window.as_ref().map_or(Ok(()), |window| {
                    window
                        .hide()
                        .map_err(|error| format!("隐藏打卡窗口失败: {error}"))
                });
                match hide {
                    Ok(()) => {
                        hidden = true;
                        let hwnd = report["hwnd"].as_i64().unwrap_or_default() as isize;
                        tokio::task::spawn_blocking(move || capture_evidence_region(hwnd))
                            .await
                            .map_err(|error| error.to_string())
                            .and_then(|result| result)
                    }
                    Err(error) => Err(error),
                }
            }
        };
        let failed = result.is_err();
        let entry = match result {
            Ok(value) => serde_json::json!({"step": step, "status": "ok", "result": value}),
            Err(error) => serde_json::json!({"step": step, "status": "failed", "error": error}),
        };
        report["steps"].as_array_mut().unwrap().push(entry);
        if failed {
            break;
        }
    }
    desktop::restore_window_state();
    if hidden {
        if let Some(window) = window {
            window.show().ok();
            window.set_focus().ok();
        }
    }
    report["elapsed_ms"] = serde_json::json!(started.elapsed().as_millis());
    report["status"] = serde_json::json!(if report["steps"]
        .as_array()
        .unwrap()
        .iter()
        .all(|entry| entry["status"] == "ok")
    {
        "ok"
    } else {
        "failed"
    });
    let directory = data_dir().join("diagnostics");
    let path = directory.join(format!(
        "screenshot-test-{}-{:08x}.json",
        Local::now().format("%Y%m%d-%H%M%S"),
        rand::thread_rng().next_u32()
    ));
    report["report_path"] = serde_json::json!(path.to_string_lossy());
    if let Err(error) = fs::create_dir_all(&directory)
        .and_then(|_| fs::write(&path, serde_json::to_vec_pretty(&report)?))
    {
        report["report_save_error"] = serde_json::json!(error.to_string());
    }
    Ok(report)
}

async fn cmd_capture_screen(app: runtime::AppHandle) -> Result<serde_json::Value, String> {
    let window = app.main_window();
    if let Some(window) = &window {
        window.hide().map_err(|e| format!("隐藏窗口失败: {e}"))?;
    }

    let result = match open_and_wait_kotatogram_devices().await {
        Ok(hwnd) => {
            match tokio::task::spawn_blocking(move || capture_evidence_region(hwnd)).await {
                Ok(result) => result,
                Err(e) => Err(format!("截图任务失败: {e}")),
            }
        }
        Err(e) => Err(e),
    };
    desktop::restore_window_state();

    if let Some(window) = window {
        window.show().ok();
        window.set_focus().ok();
    }
    result
}

async fn cmd_open_kotatogram_devices() -> Result<(), String> {
    open_and_wait_kotatogram_devices().await?;
    Ok(())
}

async fn cmd_start_kotatogram_bridge() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(kotatogram_bridge::ensure_injected)
        .await
        .map_err(|error| format!("Kotatogram 原生桥接任务失败: {error}"))?
}

async fn cmd_list_kotatogram_targets() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(kotatogram_bridge::list_targets)
        .await
        .map_err(|error| format!("Kotatogram chat list task failed: {error}"))?
}

async fn cmd_list_kotatogram_devices() -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(kotatogram_bridge::list_devices)
        .await
        .map_err(|error| format!("Kotatogram device list task failed: {error}"))?
}

async fn cmd_read_kotatogram_history(folder_name: String) -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(move || {
        let until = Local::now().timestamp();
        let messages = kotatogram_bridge::read_history(&folder_name, until - 30 * 60, until)?;
        Ok(serde_json::json!({ "status": "ok", "target": folder_name, "messages": messages }))
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn cmd_send_message_bridge_test(
    state: runtime::State<'_, AppState>,
    folder_name: String,
    message: String,
) -> Result<serde_json::Value, String> {
    let _automation_guard = state.automation_lock.lock().await;
    if folder_name.trim().is_empty() {
        return Err("Kotatogram target is empty".to_string());
    }
    if message.trim().is_empty() {
        return Err("Kotatogram message is empty".to_string());
    }
    tokio::task::spawn_blocking(move || kotatogram_bridge::send_message(&message, &folder_name))
        .await
        .map_err(|error| format!("Kotatogram message task failed: {error}"))?
}

async fn cmd_send_image_bridge_test(
    state: runtime::State<'_, AppState>,
    folder_name: String,
    message: String,
    image_path: String,
) -> Result<serde_json::Value, String> {
    let _automation_guard = state.automation_lock.lock().await;
    let result = if !PathBuf::from(&image_path).is_file() {
        Err(format!("截图文件不存在: {image_path}"))
    } else {
        let folder_name = folder_name.clone();
        let message = message.clone();
        tokio::task::spawn_blocking(move || {
            kotatogram_bridge::send_photo(&image_path, &message, &folder_name)
        })
        .await
        .map_err(|error| format!("Kotatogram 原生桥接任务失败: {error}"))?
    };
    result
}

async fn cmd_run_kotatogram_flow(
    app: runtime::AppHandle,
    state: runtime::State<'_, AppState>,
    folder_name: String,
    message: String,
) -> Result<serde_json::Value, String> {
    let _automation_guard = state.automation_lock.lock().await;
    let window = app.main_window();
    if let Some(window) = &window {
        window.hide().map_err(|e| format!("隐藏窗口失败: {e}"))?;
    }

    let started = std::time::Instant::now();
    let result = create_and_send_evidence(&state, &message, &folder_name, None, None, None)
        .await
        .map(|mut value| {
            if let Some(object) = value.as_object_mut() {
                object.insert(
                    "elapsed_ms".to_string(),
                    serde_json::json!(started.elapsed().as_millis()),
                );
            }
            value
        });
    desktop::restore_window_state();

    if let Some(window) = window {
        window.show().ok();
        window.set_focus().ok();
    }
    result
}

async fn cmd_send_now(
    state: runtime::State<'_, AppState>,
) -> Result<Vec<serde_json::Value>, String> {
    let config = load_config();
    let mut results = Vec::new();
    let _automation_guard = state.automation_lock.lock().await;
    for s in manual_schedule_targets(&config) {
        if !s.folder_name.is_empty() {
            match create_and_send_evidence(&state, &s.message, &s.folder_name, None, None, None)
                .await
            {
                Ok(v) => {
                    append_log(&s.folder_name, &s.message, "success", &v.to_string());
                    results.push(serde_json::json!({"status": "ok", "target": s.folder_name, "message": s.message, "data": v}));
                }
                Err(e) => {
                    append_log(&s.folder_name, &s.message, "failed", &e);
                    results.push(
                        serde_json::json!({"status": "error", "target": s.folder_name, "error": e}),
                    );
                }
            }
        }
    }
    Ok(results)
}

fn manual_schedule_targets(config: &Config) -> Vec<&Schedule> {
    let mut seen = HashSet::new();
    config
        .schedules
        .iter()
        .filter(|schedule| {
            !schedule.folder_name.trim().is_empty()
                && seen.insert((schedule.folder_name.trim(), schedule.message.trim()))
        })
        .collect()
}

async fn cmd_save_config(
    config: Config,
    state: runtime::State<'_, AppState>,
) -> Result<(), String> {
    let previous = load_config();
    let config = merge_config_schedule_ids(config, &previous);
    let (mut config, _) = normalize_config(config);
    config.auto_reply.user_id = auto_reply::normalize_target(&config.auto_reply.user_id)?;
    for schedule in &config.schedules {
        if !(1..=20).contains(&schedule.minimum_peers)
            || schedule.hour_start > 23
            || schedule.hour_end.unwrap_or(schedule.hour_start) > 23
            || schedule.hour_start * 60 + schedule.minute_start
                > schedule.hour_end.unwrap_or(schedule.hour_start) * 60 + schedule.minute_end
            || schedule.minute_start > 59
            || schedule.minute_end > 59
            || (schedule.follow_others && schedule.follow_keyword().is_empty())
            || !["work", "off", "custom"].contains(&schedule.checkin_kind.as_str())
            || schedule.weekdays.iter().any(|day| *day > 6)
        {
            return Err("请填写打卡类型、有效时间段及执行日；自定义跟随需要填写消息关键词".into());
        }
        let start = schedule.hour_start * 60 + schedule.minute_start;
        let end = schedule.hour_end.unwrap_or(schedule.hour_start) * 60 + schedule.minute_end;
        if schedule
            .fallback_minute_of_day
            .is_some_and(|minute| minute < start || minute > end)
        {
            return Err("兜底时间必须位于允许打卡时间段内".into());
        }
    }
    save_config_to_disk(&config)?;
    {
        let mut records = state.records.lock().map_err(|_| "records lock poisoned")?;
        if config.auto_reply.enabled
            && (!previous.auto_reply.enabled
                || config.auto_reply.user_id != previous.auto_reply.user_id)
        {
            records
                .auto_reply
                .activate(&config.auto_reply.user_id, Local::now().timestamp());
        }
        for schedule in &config.schedules {
            if previous.schedules.iter().any(|old| {
                old.id == schedule.id
                    && (!same_schedule_definition(old, schedule)
                        || old.follow_others != schedule.follow_others)
            }) {
                let prefix = format!("{}@", schedule.id);
                records
                    .chosen_times
                    .retain(|key, _| !key.starts_with(&prefix));
            }
        }
    }
    state.save_records()?;
    ensure_chosen_times(&state, &config, Local::now().date_naive())
}

fn schedule_time_for(
    records: &Records,
    schedule: &Schedule,
    date: NaiveDate,
) -> Option<ChosenTime> {
    records
        .chosen_times
        .get(&chosen_time_key(&schedule.id, date))
        .filter(|chosen| chosen.date == date)
        .cloned()
}

fn stable_schedule_seed(schedule_id: &str, date: NaiveDate) -> u64 {
    let mut hash = 1469598103934665603u64;
    for byte in schedule_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1099511628211);
    }
    for byte in date.format("%Y%m%d").to_string().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

fn choose_schedule_time(schedule: &Schedule, date: NaiveDate) -> ChosenTime {
    let start = schedule.hour_start.min(23) * 60 + schedule.minute_start.min(59);
    let end = (schedule.hour_end.unwrap_or(schedule.hour_start).min(23) * 60
        + schedule.minute_end.min(59))
    .max(start);
    let fallback_start = if schedule.follow_others {
        schedule
            .fallback_minute_of_day
            .unwrap_or_else(|| {
                if schedule.follow_keyword() == "上班" {
                    8 * 60 + 45
                } else if schedule.follow_keyword() == "下班" {
                    19 * 60 + 5
                } else {
                    start
                }
            })
            .clamp(start, end)
    } else {
        start
    };
    let mut rng = StdRng::seed_from_u64(stable_schedule_seed(&schedule.id, date));
    let fallback_end = if schedule.follow_others {
        (fallback_start + 5).min(end)
    } else {
        end
    };
    let minute = rng.gen_range(fallback_start..=fallback_end);
    ChosenTime {
        date,
        hour: minute / 60,
        minute: minute % 60,
        follow_at: None,
        observed_peers: 0,
        follow_detail: String::new(),
    }
}

fn ensure_chosen_times(state: &AppState, config: &Config, anchor: NaiveDate) -> Result<(), String> {
    let mut changed = false;
    {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        changed |= reset_schedule_failures_for_date(&mut records, config, anchor);
        for offset in 0..=14 {
            let date = anchor + chrono::Duration::days(offset);
            let weekday = date.weekday().num_days_from_monday();
            for schedule in &config.schedules {
                if !schedule.weekdays.contains(&weekday) {
                    continue;
                }
                let key = chosen_time_key(&schedule.id, date);
                let valid = records.chosen_times.get(&key).is_some_and(|chosen| {
                    let minute = chosen.hour * 60 + chosen.minute;
                    let end = schedule.hour_end.unwrap_or(schedule.hour_start).min(23) * 60
                        + schedule.minute_end.min(59);
                    let start = schedule.hour_start.min(23) * 60 + schedule.minute_start.min(59);
                    let expected = choose_schedule_time(schedule, date);
                    chosen.date == date
                        && chosen.hour <= 23
                        && chosen.minute <= 59
                        && minute >= start
                        && minute <= end
                        && chosen.hour == expected.hour
                        && chosen.minute == expected.minute
                });
                if !valid {
                    records
                        .chosen_times
                        .insert(key, choose_schedule_time(schedule, date));
                    changed = true;
                }
            }
        }
    }
    if changed {
        state.save_records()?;
    }
    Ok(())
}

fn reset_schedule_failures_for_date(
    records: &mut Records,
    config: &Config,
    date: NaiveDate,
) -> bool {
    let mut changed = false;
    for schedule in &config.schedules {
        if records.schedule_failure_dates.get(&schedule.id) != Some(&date) {
            records.schedule_failures.remove(&schedule.id);
            records.schedule_retry_at.remove(&schedule.id);
            records.schedule_last_error.remove(&schedule.id);
            records
                .schedule_failure_dates
                .insert(schedule.id.clone(), date);
            changed = true;
        }
    }
    changed
}

fn mark_schedule_sent(records: &mut Records, schedule_id: &str, date: NaiveDate) {
    records
        .last_send
        .entry(schedule_id.to_string())
        .and_modify(|previous| *previous = (*previous).max(date))
        .or_insert(date);
    if records
        .schedule_failure_dates
        .get(schedule_id)
        .is_none_or(|failed_date| *failed_date <= date)
    {
        records.schedule_failures.remove(schedule_id);
        records.schedule_retry_at.remove(schedule_id);
        records.schedule_last_error.remove(schedule_id);
    }
}

struct ScheduleExecution {
    phase: &'static str,
    detail: String,
}

fn schedule_execution(
    records: &Records,
    schedule: &Schedule,
    now: NaiveDateTime,
    enabled: bool,
    in_flight: bool,
) -> ScheduleExecution {
    let result = |phase, detail: String| ScheduleExecution { phase, detail };
    let date = now.date();
    if !enabled {
        return result("disabled", "定时打卡未开启".into());
    }
    if schedule.folder_name.trim().is_empty() {
        return result("no_target", "未设置目标聊天".into());
    }
    if !schedule
        .weekdays
        .contains(&date.weekday().num_days_from_monday())
    {
        return result("day_off", "今天不在执行日内".into());
    }
    if records.last_send.get(&schedule.id) == Some(&date) {
        return result("sent", "今天的图片已确认发送，回执校验结果见下方".into());
    }
    if let Some(delivery) = records
        .pending_deliveries
        .values()
        .filter(|delivery| {
            delivery.schedule_id.as_deref() == Some(&schedule.id)
                && delivery.scheduled_date == Some(date)
        })
        .max_by_key(|delivery| delivery.created_at)
    {
        let error = delivery
            .last_error
            .as_deref()
            .unwrap_or("等待目标聊天读回本人图片");
        return if delivery.permanent_error {
            result(
                "manual_required",
                format!("今天发送未确认，已停止自动重试，请人工检查：{error}"),
            )
        } else {
            result(
                "delivery_pending",
                format!("今天发送尚未确认（尝试 {} 次）：{error}", delivery.attempts),
            )
        };
    }
    let failures = if records.schedule_failure_dates.get(&schedule.id) == Some(&date) {
        records
            .schedule_failures
            .get(&schedule.id)
            .copied()
            .unwrap_or(0)
    } else {
        0
    };
    let error = records
        .schedule_last_error
        .get(&schedule.id)
        .map(String::as_str)
        .unwrap_or("未记录错误详情");
    if in_flight {
        return result("running", "正在截图、发送或读回确认".into());
    }
    let start = date.and_hms_opt(schedule.hour_start, schedule.minute_start, 0);
    let end = date.and_hms_opt(
        schedule.hour_end.unwrap_or(schedule.hour_start),
        schedule.minute_end,
        59,
    );
    if start.is_none_or(|start| now < start) {
        return result("before_window", "尚未进入允许打卡时间段".into());
    }
    if schedule.follow_keyword() == "上班" && end.is_none_or(|end| now > end) {
        return result(
            "expired",
            "今天尚未确认自动发送，已超过上班截止时间，请人工检查".into(),
        );
    }
    if records.schedule_failure_dates.get(&schedule.id) == Some(&date) {
        if let Some(retry_at) = records
            .schedule_retry_at
            .get(&schedule.id)
            .filter(|retry| **retry > now)
        {
            return result(
                "retry_wait",
                format!(
                    "截图/准备失败 {failures} 次，{} 重试：{error}",
                    retry_at.format("%H:%M:%S")
                ),
            );
        }
    }
    let Some(chosen) = schedule_time_for(records, schedule, date) else {
        return result("no_plan", "正在生成今天的计划".into());
    };
    let Some(target) = target_for_schedule(schedule, &chosen) else {
        return result("no_plan", "今天的计划时间无效".into());
    };
    if target > now {
        return result(
            "waiting",
            format!(
                "等待今天 {} 的{}",
                target.format("%H:%M:%S"),
                if chosen.follow_at.is_some() && schedule.follow_others {
                    "跟随发送"
                } else if schedule.follow_others {
                    "兜底发送"
                } else {
                    "随机发送"
                }
            ),
        );
    }
    result(
        "due",
        format!("今天计划 {} 已到，等待执行", target.format("%H:%M:%S")),
    )
}

fn verification_on_date<'a>(
    records: &'a Records,
    schedule: &Schedule,
    date: NaiveDate,
) -> Option<&'a checkin::Verification> {
    records
        .verifications
        .values()
        .filter(|check| {
            check.schedule_id.as_deref() == Some(&schedule.id)
                && check.target == schedule.folder_name
                && check.message == schedule.message
                && chrono::DateTime::from_timestamp(check.since, 0)
                    .is_some_and(|time| time.with_timezone(&Local).date_naive() == date)
        })
        .max_by_key(|check| check.since)
}

fn target_for_schedule(schedule: &Schedule, chosen: &ChosenTime) -> Option<NaiveDateTime> {
    if schedule.follow_others {
        if let Some(target) = chosen.follow_at {
            return Some(target);
        }
    }
    chosen
        .date
        .and_hms_opt(chosen.hour.min(23), chosen.minute.min(59), 0)
}

fn cmd_get_status(state: runtime::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let config = load_config();
    let records = state
        .records
        .lock()
        .map_err(|_| "records lock poisoned".to_string())?;
    let now = Local::now();
    let today = now.date_naive();
    let mut schedule_status = Vec::new();
    let mut overall_next: Option<NaiveDateTime> = None;

    for schedule in &config.schedules {
        let in_flight = state
            .in_flight
            .lock()
            .map_err(|_| "in-flight lock poisoned")?
            .contains(&format!("schedule:{}", schedule.id));
        let execution = schedule_execution(
            &records,
            schedule,
            now.naive_local(),
            state.schedule_enabled.load(Ordering::Relaxed),
            in_flight,
        );
        let last_date = records.last_send.get(&schedule.id).map(ToString::to_string);
        let today_target = schedule_time_for(&records, schedule, today)
            .and_then(|chosen| target_for_schedule(schedule, &chosen))
            .map(|target| target.format("%Y-%m-%d %H:%M").to_string());
        let next_send = (0..=14).find_map(|offset| {
            let date = today + chrono::Duration::days(offset);
            if !schedule
                .weekdays
                .contains(&date.weekday().num_days_from_monday())
                || records.last_send.get(&schedule.id) == Some(&date)
            {
                return None;
            }
            let chosen = schedule_time_for(&records, schedule, date)
                .unwrap_or_else(|| choose_schedule_time(schedule, date));
            let target = target_for_schedule(schedule, &chosen)?;
            (target > now.naive_local()
                || (date == today
                    && ["due", "running", "retry_wait", "delivery_pending"]
                        .contains(&execution.phase)))
            .then_some(target)
        });
        if let Some(next) = next_send {
            if overall_next.is_none_or(|current| next < current) {
                overall_next = Some(next);
            }
        }
        let weekdays = schedule
            .weekdays
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let verification = verification_on_date(&records, schedule, today);
        schedule_status.push(serde_json::json!({
            "id": schedule.id,
            "folder_name": schedule.folder_name,
            "message": schedule.message,
            "label": schedule.label(),
            "checkin_kind": schedule.checkin_kind,
            "time_range": format!("{:02}:{:02}~{:02}:{:02}", schedule.hour_start, schedule.minute_start, schedule.hour_end.unwrap_or(schedule.hour_start), schedule.minute_end),
            "last_send": last_date,
            "today_target": today_target,
            "next_send": next_send.map(|target| target.format("%Y-%m-%d %H:%M").to_string()),
            "weekdays": weekdays,
            "follow_others": schedule.follow_others,
            "follow_at": schedule_time_for(&records, schedule, today).and_then(|chosen| chosen.follow_at),
            "observed_peers": schedule_time_for(&records, schedule, today).map(|chosen| chosen.observed_peers).unwrap_or(0),
            "minimum_peers": schedule.minimum_peers,
            "follow_detail": schedule_time_for(&records, schedule, today).map(|chosen| chosen.follow_detail),
            "verification": verification,
            "execution_phase": execution.phase,
            "execution_detail": execution.detail,
        }));
    }

    let pending = records
        .pending_deliveries
        .values()
        .map(|delivery| {
            serde_json::json!({
                "delivery_id": delivery.delivery_id,
                "schedule_id": delivery.schedule_id,
                "target": delivery.target,
                "attempts": delivery.attempts,
                "next_retry_at": delivery.next_retry_at.map(|time| time.to_string()),
                "last_error": delivery.last_error,
                "permanent_error": delivery.permanent_error,
            })
        })
        .collect::<Vec<_>>();

    Ok(serde_json::json!({
        "schedule_enabled": state.schedule_enabled.load(Ordering::Relaxed),
        "today": today.to_string(),
        "storage_ready": state.storage_ready.load(Ordering::Relaxed),
        "storage_error": state.storage_error(),
        "next_send": overall_next.map(|target| target.format("%Y-%m-%d %H:%M").to_string()),
        "pending_deliveries": pending,
        "verifications": records.verifications.values().collect::<Vec<_>>(),
        "schedules": schedule_status,
        "auto_reply": {
            "enabled": config.auto_reply.enabled,
            "user_id": config.auto_reply.user_id,
            "detail": records.auto_reply.detail,
            "last_poll": records.auto_reply.last_poll,
            "resolved_user_id": records.auto_reply.resolved_user_id,
            "replies": records.auto_reply.replies,
        },
    }))
}

#[cfg(any())]
fn cmd_get_status(state: runtime::State<'_, AppState>) -> Result<serde_json::Value, String> {
    let config = load_config();
    let records = state.records.lock().unwrap();

    let now = Local::now();
    let mut schedule_status = Vec::new();
    let mut overall_next: Option<String> = None;
    for (i, s) in config.schedules.iter().enumerate() {
        let last_date = records.last_send.get(&i).map(|d| d.to_string());
        let today_str = records
            .chosen_times
            .get(&i)
            .map(|ct| format!("{} {:02}:{:02}", ct.date, ct.hour, ct.minute));
        let wd_labels: Vec<&str> = s
            .weekdays
            .iter()
            .map(|d| match d {
                0 => "一",
                1 => "二",
                2 => "三",
                3 => "四",
                4 => "五",
                5 => "六",
                6 => "日",
                _ => "?",
            })
            .collect();
        let next_send = (0..14).find_map(|offset| {
            let date = now.date_naive() + chrono::Duration::days(offset);
            let weekday = date.weekday().num_days_from_monday();
            if !s.weekdays.contains(&weekday) || records.last_send.get(&i) == Some(&date) {
                return None;
            }
            let date_int = date
                .format("%Y%m%d")
                .to_string()
                .parse::<u32>()
                .unwrap_or(0);
            let minute = records
                .chosen_times
                .get(&i)
                .filter(|chosen| chosen.date == date)
                .map(|chosen| chosen.minute)
                .unwrap_or_else(|| {
                    pick_random_minute(s.minute_start, s.minute_end, date_int + i as u32)
                });
            if date == now.date_naive() && (s.hour_start, minute) < (now.hour(), now.minute()) {
                return None;
            }
            Some(format!("{} {:02}:{:02}", date, s.hour_start, minute))
        });
        if let Some(next) = &next_send {
            if overall_next.as_ref().is_none_or(|current| next < current) {
                overall_next = Some(next.clone());
            }
        }
        schedule_status.push(serde_json::json!({
            "index": i,
            "folder_name": s.folder_name,
            "message": s.message,
            "time_range": format!("{:02}:{:02}~{:02}:{:02}", s.hour_start, s.minute_start, s.hour_start, s.minute_end),
            "last_send": last_date,
            "today_target": today_str,
            "next_send": next_send,
            "weekdays": wd_labels.join(","),
        }));
    }

    Ok(serde_json::json!({
        "schedule_enabled": state.schedule_enabled.load(Ordering::Relaxed),
        "next_send": overall_next,
        "schedules": schedule_status,
    }))
}

fn cmd_start_schedule(state: runtime::State<'_, AppState>) -> Result<(), String> {
    if !state.storage_ready.load(Ordering::Relaxed) {
        return Err(state
            .storage_error()
            .unwrap_or_else(|| "persistent storage is not ready".to_string()));
    }
    let config = load_config();
    if config
        .schedules
        .iter()
        .any(|schedule| schedule.folder_name.trim().is_empty() || schedule.weekdays.is_empty())
    {
        return Err("every schedule needs a target and at least one weekday".to_string());
    }
    ensure_chosen_times(&state, &config, Local::now().date_naive())?;
    state.schedule_display_power.lock().unwrap().clear();
    state.schedule_enabled.store(true, Ordering::Relaxed);
    if let Err(error) = state.save_records() {
        state.schedule_enabled.store(false, Ordering::Relaxed);
        return Err(error);
    }
    Ok(())
}

fn cmd_stop_schedule(state: runtime::State<'_, AppState>) -> Result<(), String> {
    state.schedule_enabled.store(false, Ordering::Relaxed);
    state.schedule_display_power.lock().unwrap().clear();
    state.save_records()
}

fn cmd_get_logs(days: u32) -> Result<Vec<serde_json::Value>, String> {
    let today = Local::now().date_naive();
    let mut entries = Vec::new();
    for offset in (0..days).rev() {
        let date = today - chrono::Duration::days(offset as i64);
        let path = log_file_for(&date);
        if path.exists() {
            if let Ok(content) = std::fs::read_to_string(&path) {
                for line in content.lines() {
                    if let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) {
                        entries.push(entry);
                    }
                }
            }
        }
    }
    Ok(entries)
}

// ---- Scheduler ----

struct WindowRestoreGuard;

impl Drop for WindowRestoreGuard {
    fn drop(&mut self) {
        desktop::restore_window_state();
    }
}

fn pending_for_schedule(records: &Records, schedule_id: &str, date: NaiveDate) -> bool {
    records.pending_deliveries.values().any(|delivery| {
        delivery.schedule_id.as_deref() == Some(schedule_id)
            && delivery.scheduled_date == Some(date)
    })
}

fn record_schedule_capture_failure(
    state: &AppState,
    schedule_id: &str,
    date: NaiveDate,
    error: &str,
) -> Result<bool, String> {
    let permanent;
    {
        let mut records = state
            .records
            .lock()
            .map_err(|_| "records lock poisoned".to_string())?;
        if records.schedule_failure_dates.get(schedule_id) != Some(&date) {
            records.schedule_failures.remove(schedule_id);
            records.schedule_retry_at.remove(schedule_id);
            records
                .schedule_failure_dates
                .insert(schedule_id.to_string(), date);
        }
        records
            .schedule_last_error
            .insert(schedule_id.to_string(), error.to_string());
        {
            let failures = records
                .schedule_failures
                .entry(schedule_id.to_string())
                .or_default();
            *failures = failures.saturating_add(1);
        };
        permanent = is_permanent_delivery_error(error);
        {
            records.schedule_retry_at.insert(
                schedule_id.to_string(),
                Local::now()
                    .naive_local()
                    .checked_add_signed(retry_delay(error))
                    .unwrap_or_else(|| Local::now().naive_local()),
            );
        }
    }
    state.save_records()?;
    append_log(
        schedule_id,
        "scheduled delivery",
        if permanent { "failed" } else { "retrying" },
        error,
    );
    Ok(permanent)
}

fn spawn_existing_delivery_worker(handle: &runtime::AppHandle, delivery: DeliveryTransaction) {
    let state = handle.state::<AppState>();
    let key = format!("delivery:{}", delivery.delivery_id);
    if !state.in_flight.lock().unwrap().insert(key.clone()) {
        return;
    }
    let handle = handle.clone();
    std::thread::spawn(move || {
        let result = tokio::runtime::Runtime::new()
            .map_err(|error| format!("runtime creation failed: {error}"))
            .and_then(|runtime| {
                let state = handle.state::<AppState>();
                runtime.block_on(async {
                    let _automation_guard = state.automation_lock.lock().await;
                    let current = state
                        .records
                        .lock()
                        .map_err(|_| "records lock poisoned".to_string())?
                        .pending_deliveries
                        .get(&delivery.delivery_id)
                        .filter(|current| delivery_retry_due(current, Local::now().naive_local()))
                        .cloned();
                    let Some(current) = current else {
                        return Ok(None);
                    };
                    attempt_delivery(&state, &current)
                        .await
                        .map(|value| Some((current, value)))
                })
            });
        let state = handle.state::<AppState>();
        match result {
            Ok(Some((current, value))) => match complete_delivery(&state, &current, &value) {
                Ok(_) => {
                    append_log(
                        &delivery.target,
                        &delivery.message,
                        "success",
                        "recovered pending delivery",
                    );
                    handle
                        .emit(
                            "schedule-result",
                            format!(
                                "图片已在目标={}读回，消息 ID={}，等待机器人回执（事务 {}）",
                                delivery.target, value["readback"]["id"], delivery.delivery_id
                            ),
                        )
                        .ok();
                }
                Err(error) => {
                    append_log(&delivery.target, &delivery.message, "retrying", &error);
                }
            },
            Ok(None) => {}
            Err(error) => {
                let permanent =
                    record_delivery_failure(&state, &delivery.delivery_id, &error).unwrap_or(true);
                append_log(
                    &delivery.target,
                    &delivery.message,
                    if permanent { "failed" } else { "retrying" },
                    &error,
                );
                handle
                    .emit(
                        "schedule-result",
                        format!("delivery {} failed: {}", delivery.delivery_id, error),
                    )
                    .ok();
            }
        }
        state.in_flight.lock().unwrap().remove(&key);
    });
}

fn delivery_retry_due(delivery: &DeliveryTransaction, now: NaiveDateTime) -> bool {
    !delivery.permanent_error && delivery.next_retry_at.is_none_or(|retry| retry <= now)
}

fn spawn_new_schedule_worker(handle: &runtime::AppHandle, schedule: Schedule, date: NaiveDate) {
    let state = handle.state::<AppState>();
    if !state
        .in_flight
        .lock()
        .unwrap()
        .insert(format!("schedule:{}", schedule.id))
    {
        return;
    }
    let mode = if !schedule.follow_others {
        "随机触发"
    } else if state
        .records
        .lock()
        .ok()
        .and_then(|records| schedule_time_for(&records, &schedule, date))
        .is_some_and(|chosen| chosen.follow_at.is_some())
    {
        "跟随触发"
    } else {
        "兜底触发"
    };
    let detail = format!(
        "{}：{}，目标={}",
        schedule.label(),
        mode,
        schedule.folder_name
    );
    append_log(
        &schedule.folder_name,
        &schedule.message,
        "triggered",
        &detail,
    );
    let _ = handle.emit("schedule-result", detail);
    let handle = handle.clone();
    let schedule_id = schedule.id.clone();
    std::thread::spawn(move || {
        let message = schedule.message.clone();
        let target = schedule.folder_name.clone();
        let result = tokio::runtime::Runtime::new()
            .map_err(|error| format!("runtime creation failed: {error}"))
            .and_then(|runtime| {
                let state = handle.state::<AppState>();
                runtime.block_on(async {
                    let _automation_guard = state.automation_lock.lock().await;
                    create_and_send_evidence(
                        &state,
                        &message,
                        &target,
                        Some(&schedule_id),
                        Some(date),
                        None,
                    )
                    .await
                })
            });
        let state = handle.state::<AppState>();
        if let Err(error) = result {
            let has_pending = state
                .records
                .lock()
                .ok()
                .is_some_and(|records| pending_for_schedule(&records, &schedule_id, date));
            if !has_pending {
                let _ = record_schedule_capture_failure(&state, &schedule_id, date, &error);
            }
            handle
                .emit(
                    "schedule-result",
                    format!("{}（{}）发送失败：{}", schedule.label(), date, error),
                )
                .ok();
        } else {
            append_log(&target, &message, "success", "scheduled delivery confirmed");
            handle
                .emit("schedule-result", format!("{} sent to {}", message, target))
                .ok();
        }
        state
            .schedule_display_power
            .lock()
            .unwrap()
            .remove(&schedule_id);
        state
            .in_flight
            .lock()
            .unwrap()
            .remove(&format!("schedule:{}", schedule_id));
    });
}

fn process_pending_deliveries(handle: &runtime::AppHandle) {
    let state = handle.state::<AppState>();
    let now = Local::now().naive_local();
    let pending = state
        .records
        .lock()
        .ok()
        .map(|records| {
            let records = records.clone();
            records
                .pending_deliveries
                .values()
                .filter(|delivery| delivery_retry_due(delivery, now))
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    for delivery in pending {
        spawn_existing_delivery_worker(handle, delivery);
    }
}

fn prewarm_scheduled_display(
    handle: &runtime::AppHandle,
    config: &Config,
    today: NaiveDate,
    now: chrono::DateTime<Local>,
) {
    let state = handle.state::<AppState>();
    let now_local = now.naive_local();
    let candidates = state
        .records
        .lock()
        .ok()
        .map(|records| {
            let records = records.clone();
            (0..=1)
                .flat_map(|offset| {
                    let date = today + chrono::Duration::days(offset);
                    let records = &records;
                    config.schedules.iter().filter_map(move |schedule| {
                        if schedule.folder_name.trim().is_empty()
                            || !schedule
                                .weekdays
                                .contains(&date.weekday().num_days_from_monday())
                            || records.last_send.get(&schedule.id) == Some(&date)
                        {
                            return None;
                        }
                        let retry_at = records.schedule_retry_at.get(&schedule.id);
                        if records.schedule_failure_dates.get(&schedule.id) == Some(&date)
                            && retry_at.is_some_and(|retry_at| *retry_at > now_local)
                        {
                            return None;
                        }
                        let chosen = schedule_time_for(&records, schedule, date)
                            .unwrap_or_else(|| choose_schedule_time(schedule, date));
                        let target = target_for_schedule(schedule, &chosen)?;
                        let prewarm_at = target - chrono::Duration::minutes(2);
                        (now_local >= prewarm_at && now_local < target).then(|| schedule.id.clone())
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    for schedule_id in candidates {
        if !state.schedule_enabled.load(Ordering::Relaxed) {
            return;
        }
        if state
            .schedule_display_power
            .lock()
            .unwrap()
            .contains_key(&schedule_id)
        {
            continue;
        }
        if let Ok(guard) = desktop::PowerRequestGuard::for_capture() {
            state
                .schedule_display_power
                .lock()
                .unwrap()
                .insert(schedule_id.clone(), guard);
            handle
                .emit(
                    "schedule-result",
                    format!("display prewarmed for schedule {schedule_id}"),
                )
                .ok();
        }
    }
}

#[cfg(any())]
fn prewarm_scheduled_display(
    handle: &runtime::AppHandle,
    config: &Config,
    today: NaiveDate,
    now: chrono::DateTime<Local>,
) {
    let state = handle.state::<AppState>();
    let now_local = now.naive_local();
    let candidates = {
        let records = state.records.lock().unwrap();
        let in_flight = state.in_flight.lock().unwrap();
        config
            .schedules
            .iter()
            .enumerate()
            .filter_map(|(index, schedule)| {
                if schedule.folder_name.trim().is_empty()
                    || !schedule
                        .weekdays
                        .contains(&today.weekday().num_days_from_monday())
                    || records.last_send.get(&index) == Some(&today)
                    || in_flight.contains(&index)
                {
                    return None;
                }

                let chosen = records.chosen_times.get(&index)?;
                if chosen.date != today {
                    return None;
                }
                let target = today.and_hms_opt(chosen.hour, chosen.minute, 0)?;
                let prewarm_at = target - chrono::Duration::minutes(2);
                (now_local >= prewarm_at && now_local < target)
                    .then(|| (index, schedule.folder_name.clone()))
            })
            .collect::<Vec<_>>()
    };

    for (index, folder_name) in candidates {
        if !state.schedule_enabled.load(Ordering::Relaxed) {
            return;
        }

        if state
            .schedule_display_power
            .lock()
            .unwrap()
            .contains_key(&index)
        {
            continue;
        }

        match desktop::PowerRequestGuard::for_capture() {
            Ok(guard) => {
                let mut display_guards = state.schedule_display_power.lock().unwrap();
                if state.schedule_enabled.load(Ordering::Relaxed)
                    && !display_guards.contains_key(&index)
                {
                    display_guards.insert(index, guard);
                    handle
                        .emit(
                            "schedule-result",
                            format!(
                                "🖥️ {} 已提前 2 分钟唤醒显示器，等待执行完整流程",
                                folder_name
                            ),
                        )
                        .ok();
                }
            }
            Err(error) => {
                handle
                    .emit(
                        "schedule-result",
                        format!(
                            "⚠️ {} 提前唤醒显示器失败，将在下一轮重试: {}",
                            folder_name, error
                        ),
                    )
                    .ok();
            }
        }
    }
}

fn process_follow_history(handle: &runtime::AppHandle, config: &Config, now: NaiveDateTime) {
    let state = handle.state::<AppState>();
    for schedule in &config.schedules {
        if !schedule.follow_others
            || schedule.folder_name.trim().is_empty()
            || !schedule
                .weekdays
                .contains(&now.date().weekday().num_days_from_monday())
        {
            continue;
        }
        let Some(start) = now
            .date()
            .and_hms_opt(schedule.hour_start, schedule.minute_start, 0)
        else {
            continue;
        };
        let Some(end) = now.date().and_hms_opt(
            schedule.hour_end.unwrap_or(schedule.hour_start),
            schedule.minute_end,
            59,
        ) else {
            continue;
        };
        if now < start || now >= end {
            continue;
        }
        let key = format!("history:{}", schedule.id);
        {
            let records = state.records.lock().unwrap();
            if records.last_send.get(&schedule.id) == Some(&now.date())
                || pending_for_schedule(&records, &schedule.id, now.date())
                || schedule_time_for(&records, schedule, now.date())
                    .is_none_or(|chosen| chosen.follow_at.is_some())
            {
                continue;
            }
            let mut polls = state.history_poll_at.lock().unwrap();
            if polls
                .get(&key)
                .is_some_and(|last| last.elapsed().as_secs() < 30)
            {
                continue;
            }
            let mut in_flight = state.in_flight.lock().unwrap();
            if !in_flight.insert(key.clone()) {
                continue;
            }
            polls.insert(key.clone(), std::time::Instant::now());
        }
        let handle = handle.clone();
        let schedule = schedule.clone();
        runtime::async_runtime::spawn(async move {
            let state = handle.state::<AppState>();
            let target = schedule.folder_name.clone();
            let result = match checkin::follow_history_bounds(start, now) {
                Ok((since, until)) => tokio::task::spawn_blocking(move || {
                    kotatogram_bridge::read_history(&target, since, until)
                })
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result),
                Err(error) => Err(error),
            };
            let current = load_config();
            if state.schedule_enabled.load(Ordering::Relaxed)
                && current.schedules.iter().any(|item| {
                    item.id == schedule.id
                        && item.follow_others
                        && same_schedule_definition(item, &schedule)
                })
            {
                match result {
                    Ok(messages) => {
                        let now = Local::now().naive_local();
                        let delay = rand::thread_rng().gen_range(60..=180);
                        let peers = checkin::observed_peers(
                            &messages,
                            schedule.follow_keyword(),
                            start,
                            now,
                        );
                        let follow_at = checkin::follow_time(
                            &messages,
                            schedule.follow_keyword(),
                            start,
                            end,
                            now,
                            delay,
                            schedule.minimum_peers,
                        );
                        let detail = match follow_at {
                            Some(target) => format!(
                                "{}：已识别 {}/{} 位不同成员，跟随调整为 {}（随机延迟 {} 秒，受截止时间限制），目标={}",
                                schedule.label(),
                                peers,
                                schedule.minimum_peers,
                                target.format("%H:%M:%S"),
                                delay,
                                schedule.folder_name
                            ),
                            None => format!(
                                "{}：跟随监测已识别 {}/{} 位不同成员，仅统计 {}～{} 的同类打卡，未满足则按兜底时间发送，目标={}",
                                schedule.label(),
                                peers,
                                schedule.minimum_peers,
                                start.format("%H:%M"),
                                end.format("%H:%M"),
                                schedule.folder_name
                            ),
                        };
                        let changed = {
                            let mut records = state.records.lock().unwrap();
                            if records.last_send.get(&schedule.id) == Some(&start.date())
                                || pending_for_schedule(&records, &schedule.id, start.date())
                                || state
                                    .in_flight
                                    .lock()
                                    .unwrap()
                                    .contains(&format!("schedule:{}", schedule.id))
                            {
                                false
                            } else if let Some(chosen) = records
                                .chosen_times
                                .get_mut(&chosen_time_key(&schedule.id, start.date()))
                            {
                                if chosen.follow_at.is_none() {
                                    let changed = chosen.observed_peers != peers
                                        || chosen.follow_detail != detail;
                                    chosen.follow_at = follow_at;
                                    chosen.observed_peers = peers;
                                    chosen.follow_detail = detail.clone();
                                    changed
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        };
                        if changed && state.save_records().is_ok() {
                            append_log(
                                &schedule.folder_name,
                                &schedule.message,
                                if follow_at.is_some() {
                                    "adjusted"
                                } else {
                                    "monitoring"
                                },
                                &detail,
                            );
                            let _ = handle.emit("schedule-result", detail);
                        }
                    }
                    Err(error) => {
                        let detail =
                            format!("{}：跟随查询失败，保留兜底计划：{error}", schedule.label());
                        let changed = {
                            let mut records = state.records.lock().unwrap();
                            if let Some(chosen) = records
                                .chosen_times
                                .get_mut(&chosen_time_key(&schedule.id, start.date()))
                            {
                                let changed = chosen.follow_detail != detail;
                                chosen.follow_detail = detail.clone();
                                changed
                            } else {
                                false
                            }
                        };
                        if changed {
                            let _ = state.save_records();
                            append_log(
                                &schedule.folder_name,
                                &schedule.message,
                                "read_error",
                                &detail,
                            );
                            let _ = handle.emit("schedule-result", detail);
                        }
                    }
                }
            }
            state.in_flight.lock().unwrap().remove(&key);
        });
    }
}

fn process_verifications(handle: &runtime::AppHandle) {
    let state = handle.state::<AppState>();
    let now = Local::now().naive_local();
    let checks = state
        .records
        .lock()
        .unwrap()
        .verifications
        .values()
        .filter(|check| check.is_pending() && check.next_attempt_at <= now)
        .cloned()
        .collect::<Vec<_>>();
    for check in checks {
        let key = format!("verify:{}", check.delivery_id);
        if !state.in_flight.lock().unwrap().insert(key.clone()) {
            continue;
        }
        let handle = handle.clone();
        runtime::async_runtime::spawn(async move {
            let state = handle.state::<AppState>();
            let target = check.target.clone();
            let history_since = check.history_since();
            let result = tokio::task::spawn_blocking(move || {
                kotatogram_bridge::read_history(
                    &target,
                    history_since,
                    Local::now().timestamp() + 120,
                )
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result);
            let mut updated = check.clone();
            updated.attempts = updated.attempts.saturating_add(1);
            match result {
                Ok(messages) => {
                    if let Some(id) = checkin::matching_checkin(&messages, &check) {
                        updated.status = "verified".into();
                        updated.detail =
                            format!("校验通过：机器人已回复本次打卡成功（回执消息 {id}）");
                        if messages
                            .iter()
                            .any(|message| message.id == id && message.text.contains("异常"))
                        {
                            updated
                                .detail
                                .push_str("；回执含设备异常提醒，打卡仍已记录");
                        }
                    } else if check
                        .receipt_deadline()
                        .is_some_and(|deadline| Local::now().naive_local() < deadline)
                    {
                        updated.status = "pending".into();
                        updated.detail = format!(
                            "暂未找到机器人成功回执，1 分钟后再次读取聊天记录；{}",
                            checkin::verification_diagnostic(&messages, &check)
                        );
                        updated.next_attempt_at =
                            Local::now().naive_local() + checkin::VERIFICATION_INTERVAL;
                    } else {
                        updated.status = "unconfirmed".into();
                        let detail = "等待期限内未找到机器人针对本次图片的成功回执，将继续自动补打并校验，直到成功或达到允许时间边界";
                        updated.detail = format!(
                            "{detail}；{}",
                            checkin::verification_diagnostic(&messages, &check)
                        );
                        updated.next_attempt_at = Local::now().naive_local();
                    }
                }
                Err(error) => {
                    updated.status = "read_error".into();
                    updated.detail = format!("校验读取失败，1 分钟后重试：{error}");
                    updated.next_attempt_at = Local::now().naive_local() + retry_delay(&error);
                }
            }
            let notify = updated.status != check.status || updated.detail != check.detail;
            {
                let mut records = state.records.lock().unwrap();
                if records
                    .verifications
                    .get(&check.delivery_id)
                    .is_none_or(|current| {
                        current.photo_after_id != check.photo_after_id
                            || current.photo_message_id != check.photo_message_id
                            || current.since != check.since
                            || current.status != check.status
                    })
                {
                    state.in_flight.lock().unwrap().remove(&key);
                    return;
                }
                if updated.status == "verified" {
                    if let Some(delivery) = records.pending_deliveries.remove(&check.delivery_id) {
                        if let (Some(schedule_id), Some(date)) =
                            (delivery.schedule_id, delivery.scheduled_date)
                        {
                            mark_schedule_sent(&mut records, &schedule_id, date);
                        }
                    }
                }
                records
                    .verifications
                    .insert(check.delivery_id.clone(), updated.clone());
            }
            if state.save_records().is_ok() && notify {
                append_log(
                    &check.target,
                    &check.message,
                    &updated.status,
                    &updated.detail,
                );
                let _ = handle.emit(
                    "schedule-result",
                    format!("{}：{}", check.message, updated.detail),
                );
            }
            state.in_flight.lock().unwrap().remove(&key);
        });
    }
}

fn process_remediations(handle: &runtime::AppHandle) {
    let state = handle.state::<AppState>();
    let now = Local::now().naive_local();
    let checks = state
        .records
        .lock()
        .unwrap()
        .verifications
        .values()
        .filter(|check| check.needs_remediation() && check.next_attempt_at <= now)
        .cloned()
        .collect::<Vec<_>>();
    for check in checks {
        let key = format!("verify:{}", check.delivery_id);
        if !state.in_flight.lock().unwrap().insert(key.clone()) {
            continue;
        }
        let handle = handle.clone();
        runtime::async_runtime::spawn(async move {
            let state = handle.state::<AppState>();
            let _guard = state.automation_lock.lock().await;
            let current = state
                .records
                .lock()
                .unwrap()
                .verifications
                .get(&check.delivery_id)
                .filter(|current| {
                    current.needs_remediation()
                        && current.next_attempt_at <= Local::now().naive_local()
                })
                .cloned();
            let Some(check) = current else {
                state.in_flight.lock().unwrap().remove(&key);
                return;
            };
            if chrono::DateTime::from_timestamp(check.since, 0).is_none_or(|time| {
                time.with_timezone(&Local).date_naive() != Local::now().date_naive()
            }) {
                if let Some(current) = state
                    .records
                    .lock()
                    .unwrap()
                    .verifications
                    .get_mut(&check.delivery_id)
                {
                    current.status = "manual_required".into();
                    current.detail = "已跨过本次打卡日期，停止发送旧日期图片，请人工检查".into();
                }
                let _ = state.save_records();
                state.in_flight.lock().unwrap().remove(&key);
                return;
            }
            if let Some(original) = state
                .records
                .lock()
                .unwrap()
                .pending_deliveries
                .get_mut(&check.delivery_id)
            {
                original.permanent_error = true;
                original.next_retry_at = None;
                original.last_error = Some("未找到机器人成功回执，原事务停止重试，准备补打".into());
            }
            let current_config = load_config();
            let current_schedule = current_config.schedules.iter().find(|schedule| {
                Some(schedule.id.as_str()) == check.schedule_id.as_deref()
                    && schedule.folder_name == check.target
                    && schedule.message == check.message
            });
            if check.schedule_id.is_some() && current_schedule.is_none() {
                if let Some(current) = state
                    .records
                    .lock()
                    .unwrap()
                    .verifications
                    .get_mut(&check.delivery_id)
                {
                    current.status = "manual_required".into();
                    current.detail = "原打卡任务已删除或变更，请人工检查".into();
                }
                let _ = state.save_records();
                state.in_flight.lock().unwrap().remove(&key);
                return;
            }
            if let Some(schedule) = current_schedule {
                let sent_date = chrono::DateTime::from_timestamp(check.since, 0)
                    .map(|date| date.with_timezone(&Local).date_naive());
                let now = Local::now().naive_local();
                let upper = now.date().and_hms_opt(
                    schedule.hour_end.unwrap_or(schedule.hour_start),
                    schedule.minute_end,
                    59,
                );
                let lower = now
                    .date()
                    .and_hms_opt(schedule.hour_start, schedule.minute_start, 0);
                let outside_window = sent_date != Some(now.date())
                    || lower.is_none_or(|lower| now < lower)
                    || (schedule.follow_keyword() == "上班"
                        && upper.is_none_or(|upper| now > upper));
                if outside_window {
                    if let Some(current) = state
                        .records
                        .lock()
                        .unwrap()
                        .verifications
                        .get_mut(&check.delivery_id)
                    {
                        current.status = "manual_required".into();
                        current.detail = "未收到成功回执，已超出允许打卡时间，请人工检查".into();
                    }
                    let _ = state.save_records();
                    let _ = handle.emit(
                        "schedule-result",
                        format!("{} 未确认，已超出允许打卡时间，请人工检查", check.message),
                    );
                    state.in_flight.lock().unwrap().remove(&key);
                    return;
                }
            }
            let result = create_and_send_evidence(
                &state,
                &check.message,
                &check.target,
                check.schedule_id.as_deref(),
                check.schedule_id.as_ref().and_then(|_| {
                    chrono::DateTime::from_timestamp(check.since, 0)
                        .map(|date| date.with_timezone(&Local).date_naive())
                }),
                Some(&check.delivery_id),
            )
            .await;
            if let Err(error) = result {
                {
                    let mut records = state.records.lock().unwrap();
                    if let Some(current) = records.verifications.get_mut(&check.delivery_id) {
                        if current.retry_delivery_id.is_none() {
                            current.remediation_attempts =
                                current.remediation_attempts.saturating_add(1);
                            current.next_attempt_at =
                                Local::now().naive_local() + checkin::VERIFICATION_INTERVAL;
                            current.detail = format!(
                                "补打截图或准备失败（累计 {} 次），1 分钟后继续重试：{error}",
                                current.remediation_attempts
                            );
                        }
                    }
                }
                let _ = state.save_records();
                append_log(&check.target, &check.message, "retry_error", &error);
                let _ = handle.emit(
                    "schedule-result",
                    format!("{} 补打失败：{}", check.message, error),
                );
            } else {
                let _ = handle.emit(
                    "schedule-result",
                    format!("{} 已补打一次，将在 1 分钟后校验机器人回执", check.message),
                );
            }
            state.in_flight.lock().unwrap().remove(&key);
        });
    }
}

async fn poll_auto_reply(
    state: &AppState,
    settings: &auto_reply::Settings,
) -> Result<Option<String>, String> {
    let now = Local::now().timestamp();
    let since = state.records.lock().unwrap().auto_reply.since;
    let target = settings.user_id.clone();
    let resolved = state
        .records
        .lock()
        .unwrap()
        .auto_reply
        .resolved_user_id
        .clone();
    let messages = tokio::task::spawn_blocking(move || {
        let resolved = if resolved.is_empty() {
            kotatogram_bridge::resolve_private_target(&target)?
        } else {
            resolved
        };
        let messages = kotatogram_bridge::read_history(&resolved, since.max(now - 3600), now)?;
        Ok::<_, String>((resolved, messages))
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    if load_config().auto_reply != *settings
        || state.records.lock().unwrap().auto_reply.since != since
    {
        return Ok(None);
    }
    {
        let mut records = state.records.lock().unwrap();
        records.auto_reply.last_poll = Some(Local::now().timestamp());
    }
    let (resolved, messages) = messages?;
    let confirmations = {
        let mut records = state.records.lock().unwrap();
        records.auto_reply.resolved_user_id = resolved;
        records
            .auto_reply
            .observe(&messages, Local::now().timestamp())
    };
    state.save_records()?;
    for reply in &confirmations {
        append_log(
            &reply.user_id,
            &reply.text,
            if reply.receipt_status == "normal" {
                "auto_reply_confirmed"
            } else {
                "auto_reply_late"
            },
            &format!(
                "查岗机器人已确认：{}（消息 {}，回执 {}）",
                auto_reply::receipt_label(&reply.receipt_status),
                reply.message_id,
                reply.receipt_message_id
            ),
        );
    }
    let _automation = state.automation_lock.lock().await;
    if !state.storage_ready.load(Ordering::Relaxed)
        || load_config().auto_reply != *settings
        || state.records.lock().unwrap().auto_reply.since != since
    {
        return Ok(None);
    }
    let reply = state
        .records
        .lock()
        .unwrap()
        .auto_reply
        .next_reply(Local::now().timestamp());
    let Some(reply) = reply else {
        return Ok((!confirmations.is_empty())
            .then(|| state.records.lock().unwrap().auto_reply.detail.clone()));
    };
    let sending = reply.clone();
    let result = tokio::task::spawn_blocking(move || {
        kotatogram_bridge::send_private_reply(&sending.user_id, &sending.text, sending.random_id)
    })
    .await
    .map_err(|error| error.to_string())
    .and_then(|result| result);
    let detail = match &result {
        Ok(()) => format!(
            "关键词“{}”已发送至 {}（查岗消息 {}），等待查岗机器人确认",
            reply.text, reply.user_id, reply.message_id
        ),
        Err(error) => format!(
            "自动回复发送失败，将等待 {} 秒后重试：{}",
            retry_delay(error).num_seconds(),
            error
        ),
    };
    {
        let mut records = state.records.lock().unwrap();
        if let Some(pending) = records
            .auto_reply
            .replies
            .iter_mut()
            .find(|item| item.random_id == reply.random_id)
        {
            match &result {
                Ok(()) => pending.sent = true,
                Err(error) => {
                    pending.next_attempt = Local::now()
                        .timestamp()
                        .saturating_add(retry_delay(error).num_seconds())
                }
            }
        }
        if records.auto_reply.since == since {
            records.auto_reply.detail = detail.clone();
        }
    }
    state.save_records()?;
    append_log(
        &reply.user_id,
        &reply.text,
        if result.is_ok() {
            "auto_replied"
        } else {
            "auto_reply_failed"
        },
        &detail,
    );
    Ok(Some(detail))
}

fn process_auto_reply(handle: &runtime::AppHandle, config: &Config) {
    let settings = &config.auto_reply;
    if !settings.enabled || settings.validate().is_err() {
        return;
    }
    let state = handle.state::<AppState>();
    let now = Local::now().timestamp();
    let activated = {
        let mut records = state.records.lock().unwrap();
        if records.auto_reply.user_id != settings.user_id
            || records.auto_reply.since == 0
            || records.auto_reply.rule_version != auto_reply::RULE_VERSION
        {
            records.auto_reply.activate(&settings.user_id, now);
            true
        } else {
            false
        }
    };
    if activated && state.save_records().is_err() {
        return;
    }
    if state.records.lock().unwrap().auto_reply.next_poll > now {
        return;
    }
    let poll_interval = {
        let records = state.records.lock().unwrap();
        let reply = &records.auto_reply;
        reply.poll_interval(reply.last_poll.unwrap_or(now))
    };
    let key = "auto-reply".to_string();
    {
        let mut polls = state.history_poll_at.lock().unwrap();
        if polls
            .get(&key)
            .is_some_and(|last| last.elapsed().as_secs() < poll_interval)
        {
            return;
        }
        if !state.in_flight.lock().unwrap().insert(key.clone()) {
            return;
        }
        polls.insert(key.clone(), std::time::Instant::now());
    }
    let handle = handle.clone();
    let settings = settings.clone();
    runtime::async_runtime::spawn(async move {
        let state = handle.state::<AppState>();
        match poll_auto_reply(&state, &settings).await {
            Ok(Some(detail)) => {
                let _ = handle.emit("schedule-result", detail);
            }
            Ok(None) => {}
            Err(error) => {
                if load_config().auto_reply == settings {
                    let delay = retry_delay(&error).num_seconds();
                    let detail = format!("自动回复读取或保存失败，{} 秒后重试：{}", delay, error);
                    {
                        let mut records = state.records.lock().unwrap();
                        records.auto_reply.detail = detail.clone();
                        records.auto_reply.next_poll =
                            Local::now().timestamp().saturating_add(delay);
                    }
                    let _ = state.save_records();
                    append_log(&settings.user_id, "", "auto_reply_read_failed", &detail);
                    let _ = handle.emit("schedule-result", detail);
                }
            }
        }
        state.in_flight.lock().unwrap().remove(&key);
    });
}

fn scheduler_loop(handle: runtime::AppHandle) {
    std::thread::spawn(move || {
        let cleanup_interval = std::time::Duration::from_secs(60 * 60);
        let mut last_cleanup = std::time::Instant::now() - cleanup_interval;
        loop {
            let state = handle.state::<AppState>();
            if state.storage_ready.load(Ordering::Relaxed) {
                if last_cleanup.elapsed() >= cleanup_interval {
                    if let Ok(records) = state.records.lock() {
                        cleanup_artifacts(&records);
                    }
                    last_cleanup = std::time::Instant::now();
                }
                process_pending_deliveries(&handle);
                process_verifications(&handle);
                process_remediations(&handle);
                process_auto_reply(&handle, &load_config());
                if state.schedule_enabled.load(Ordering::Relaxed) {
                    let config = load_config();
                    let now = Local::now();
                    let today = now.date_naive();
                    if ensure_chosen_times(&state, &config, today).is_ok() {
                        process_follow_history(&handle, &config, now.naive_local());
                        prewarm_scheduled_display(&handle, &config, today, now);
                        let candidates = state
                            .records
                            .lock()
                            .ok()
                            .map(|records| {
                                let in_flight = state.in_flight.lock().ok();
                                config
                                    .schedules
                                    .iter()
                                    .filter_map(|schedule| {
                                        let running = in_flight.as_ref().is_some_and(|set| {
                                            set.contains(&format!("schedule:{}", schedule.id))
                                        });
                                        let execution = schedule_execution(
                                            &records,
                                            schedule,
                                            now.naive_local(),
                                            true,
                                            running,
                                        );
                                        (execution.phase == "due")
                                            .then(|| (schedule.clone(), today))
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        for (schedule, date) in candidates {
                            spawn_new_schedule_worker(&handle, schedule, date);
                        }
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

#[cfg(any())]
fn scheduler_loop(handle: runtime::AppHandle) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            let state = handle.state::<AppState>();
            if !state.schedule_enabled.load(Ordering::Relaxed) {
                continue;
            }

            let config = load_config();
            if config.schedules.is_empty() {
                continue;
            }

            let now = Local::now();
            let today = now.date_naive();
            let wd = now.weekday().num_days_from_monday(); // 0=Mon .. 6=Sun
            let today_int = today
                .format("%Y%m%d")
                .to_string()
                .parse::<u32>()
                .unwrap_or(0);

            // pick random times for today if not yet picked
            {
                let mut records = state.records.lock().unwrap();
                for (i, s) in config.schedules.iter().enumerate() {
                    // skip if today not in weekdays
                    if !s.weekdays.contains(&wd) {
                        continue;
                    }
                    let needs_new = match records.chosen_times.get(&i) {
                        Some(ct) => ct.date != today,
                        None => true,
                    };
                    if needs_new {
                        let minutes =
                            pick_random_minute(s.minute_start, s.minute_end, today_int + i as u32);
                        records.chosen_times.insert(
                            i,
                            ChosenTime {
                                date: today,
                                hour: s.hour_start,
                                minute: minutes,
                            },
                        );
                    }
                }
                drop(records);
                state.save_records();
            }

            // Wake and hold the display two minutes before the original send
            // time. The actual automation below still starts at the chosen
            // minute; this only gives the monitor and compositor time to
            // recover before GDI captures the evidence frame.
            prewarm_scheduled_display(&handle, &config, today, now);

            // check each schedule
            let mut to_send: Vec<(usize, String, String)> = Vec::new();

            {
                let records = state.records.lock().unwrap();
                let mut in_flight = state.in_flight.lock().unwrap();
                for (i, s) in config.schedules.iter().enumerate() {
                    if s.folder_name.is_empty() {
                        continue;
                    }
                    if !s.weekdays.contains(&wd) {
                        continue;
                    }
                    if let Some(ct) = records.chosen_times.get(&i) {
                        if ct.date != today {
                            continue;
                        }
                        if (now.hour(), now.minute()) < (ct.hour, ct.minute) {
                            continue;
                        }
                        if records.last_send.get(&i) == Some(&today) {
                            continue;
                        }
                        if !in_flight.insert(i) {
                            continue;
                        }
                        to_send.push((i, s.message.clone(), s.folder_name.clone()));
                    }
                }
            }

            // Send outside the locks. A failed attempt remains eligible for the next loop.
            for (index, message, folder_name) in to_send {
                let handle2 = handle.clone();
                let msg_c = message.clone();
                let folder_c = folder_name.clone();
                let scheduled_date = today;
                std::thread::spawn(move || {
                    let rt = tokio::runtime::Runtime::new().unwrap();
                    let mut attempt = 0u32;
                    let mut last_reported_error = String::new();
                    loop {
                        let state = handle2.state::<AppState>();
                        if !state.schedule_enabled.load(Ordering::Relaxed) {
                            state.schedule_display_power.lock().unwrap().remove(&index);
                            state.in_flight.lock().unwrap().remove(&index);
                            return;
                        }
                        attempt = attempt.saturating_add(1);
                        let result = rt.block_on(async {
                            let _automation_guard = state.automation_lock.lock().await;
                            create_and_send_evidence(&msg_c, &folder_c).await
                        });
                        // The two-minute prewarm request is only for this
                        // transaction. Each capture attempt has its own
                        // short display guard and will reacquire it if a
                        // retry is needed.
                        state.schedule_display_power.lock().unwrap().remove(&index);
                        match result {
                            Ok(v) => {
                                if let Ok(mut records) = state.records.lock() {
                                    records.last_send.insert(index, scheduled_date);
                                }
                                state.save_records();
                                state.in_flight.lock().unwrap().remove(&index);
                                append_log(&folder_c, &msg_c, "success", "");
                                let msg = format!(
                                    "✅ {} 已发送到 {}",
                                    msg_c,
                                    v.get("target")
                                        .and_then(|t| t.as_str())
                                        .unwrap_or(&folder_c)
                                );
                                handle2.emit("schedule-result", msg).ok();
                                return;
                            }
                            Err(e) => {
                                let should_report =
                                    attempt == 1 || e != last_reported_error || attempt % 20 == 0;
                                if should_report {
                                    last_reported_error = e.clone();
                                    append_log(&folder_c, &msg_c, "retrying", &e);
                                    handle2
                                        .emit(
                                            "schedule-result",
                                            format!(
                                                "⚠️ {} 尚未完成，将持续重试（第 {} 次）: {}",
                                                msg_c, attempt, e
                                            ),
                                        )
                                        .ok();
                                }
                                std::thread::sleep(std::time::Duration::from_secs(15));
                            }
                        }
                    }
                });
            }
        }
    });
}

#[cfg(not(feature = "native-ui"))]
fn kotatogram_watchdog_loop(handle: runtime::AppHandle) {
    std::thread::spawn(move || {
        let mut missing_checks = 0u32;
        let mut last_restart: Option<std::time::Instant> = None;
        let mut last_health_check =
            std::time::Instant::now().checked_sub(std::time::Duration::from_secs(30));
        let mut health_failures = 0u32;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let state = handle.state::<AppState>();
            let has_pending_delivery = state.records.lock().ok().is_some_and(|records| {
                records
                    .pending_deliveries
                    .values()
                    .any(|delivery| !delivery.permanent_error)
                    || records
                        .verifications
                        .values()
                        .any(|check| check.is_pending() || check.needs_remediation())
            });
            if !state.schedule_enabled.load(Ordering::Relaxed)
                && !has_pending_delivery
                && !load_config().auto_reply.enabled
            {
                missing_checks = 0;
                health_failures = 0;
                continue;
            }
            if desktop::kotatogram_process_running() {
                missing_checks = 0;
                if last_health_check
                    .is_none_or(|instant| instant.elapsed() >= std::time::Duration::from_secs(30))
                {
                    last_health_check = Some(std::time::Instant::now());
                    match kotatogram_bridge::ensure_injected() {
                        Ok(status) => {
                            let ready = status["ready"] == true;
                            handle.emit("bridge-status", &status).ok();
                            if ready {
                                if health_failures > 0 {
                                    let detail =
                                        "64Gram 本地桥接和 Telegram 网络已恢复，自动任务继续重试";
                                    append_log("watchdog", "64Gram", "bridge_recovered", detail);
                                    handle.emit("schedule-result", detail).ok();
                                }
                                health_failures = 0;
                            } else {
                                health_failures = health_failures.saturating_add(1);
                                desktop::nudge_virtual_desktop();
                                if health_failures == 1 || health_failures % 6 == 0 {
                                    let detail =
                                        status["detail"].as_str().unwrap_or("客户端尚未就绪");
                                    append_log("watchdog", "64Gram", "network_wait", detail);
                                    handle.emit("schedule-result", detail).ok();
                                }
                            }
                        }
                        Err(error) => {
                            health_failures = health_failures.saturating_add(1);
                            desktop::nudge_virtual_desktop();
                            handle.emit("bridge-status", serde_json::json!({
                                "ready": false, "connection_state": "bridge_unavailable", "detail": error,
                            })).ok();
                            if health_failures == 1 || health_failures % 6 == 0 {
                                append_log("watchdog", "64Gram", "bridge_unavailable", &error);
                                handle.emit("schedule-result", &error).ok();
                            }
                        }
                    }
                }
                continue;
            }

            missing_checks = missing_checks.saturating_add(1);
            handle
                .emit(
                    "bridge-status",
                    serde_json::json!({
                        "ready": false, "connection_state": "client_missing",
                        "detail": "64Gram 未运行，后台将尝试重新启动客户端",
                    }),
                )
                .ok();
            if missing_checks < 3 {
                continue;
            }
            if last_restart
                .map(|instant| instant.elapsed() < std::time::Duration::from_secs(120))
                .unwrap_or(false)
            {
                continue;
            }

            let start_result = desktop::ensure_kotatogram_running();
            last_restart = Some(std::time::Instant::now());
            missing_checks = 0;
            match start_result {
                Ok(true) => {
                    handle
                        .emit(
                            "schedule-result",
                            "Kotatogram exited; restarting the logged-in client",
                        )
                        .ok();
                }
                Ok(false) => {}
                Err(error) => {
                    handle
                        .emit(
                            "schedule-result",
                            format!("Kotatogram is not running: {error}"),
                        )
                        .ok();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(feature = "native-ui"))]
    use image::{Rgba, RgbaImage};

    fn schedule(id: &str, hour: u32, minute_start: u32, minute_end: u32) -> Schedule {
        Schedule {
            id: id.to_string(),
            folder_name: "saved".to_string(),
            message: "check-in".to_string(),
            hour_start: hour,
            hour_end: None,
            minute_start,
            minute_end,
            weekdays: vec![0, 1, 2, 3, 4, 5, 6],
            follow_others: true,
            minimum_peers: default_minimum_peers(),
            fallback_minute_of_day: None,
            checkin_kind: "custom".into(),
        }
    }

    #[test]
    fn capture_failures_keep_retrying_and_reset_on_next_day() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let yesterday = date - chrono::Duration::days(1);
        let mut config = Config::default();
        config.schedules[0].folder_name = "-5156419021".into();
        let work = &config.schedules[0];
        let now = date.and_hms_opt(8, 38, 0).unwrap();
        let mut records = Records::default();
        let mut chosen = choose_schedule_time(work, date);
        chosen.follow_at = date.and_hms_opt(8, 37, 10);
        chosen.observed_peers = 3;
        records
            .chosen_times
            .insert(chosen_time_key(&work.id, date), chosen);
        records.schedule_failures.insert(work.id.clone(), 100);
        records
            .schedule_retry_at
            .insert(work.id.clone(), now + chrono::Duration::hours(1));
        records
            .schedule_last_error
            .insert(work.id.clone(), "test capture error".into());
        assert!(reset_schedule_failures_for_date(
            &mut records,
            &config,
            date
        ));
        assert!(!records.schedule_failures.contains_key(&work.id));
        assert!(!records.schedule_retry_at.contains_key(&work.id));
        assert_eq!(
            schedule_execution(&records, work, now, true, false).phase,
            "due"
        );
        records.schedule_failures.insert(work.id.clone(), 100);
        records
            .schedule_last_error
            .insert(work.id.clone(), "test capture error".into());
        assert!(!reset_schedule_failures_for_date(
            &mut records,
            &config,
            date
        ));
        let execution = schedule_execution(&records, work, now, true, false);
        assert_eq!(execution.phase, "due");
        records
            .schedule_retry_at
            .insert(work.id.clone(), now + chrono::Duration::minutes(1));
        let waiting = schedule_execution(&records, work, now, true, false);
        assert_eq!(waiting.phase, "retry_wait");
        assert!(waiting.detail.contains("100") && waiting.detail.contains("test capture error"));
        records
            .schedule_failure_dates
            .insert(work.id.clone(), yesterday);
        assert_eq!(
            schedule_execution(&records, work, now, true, false).phase,
            "due"
        );
        assert!(reset_schedule_failures_for_date(
            &mut records,
            &config,
            date
        ));
        assert_eq!(
            schedule_time_for(&records, work, date).unwrap().follow_at,
            date.and_hms_opt(8, 37, 10)
        );
        assert_eq!(
            schedule_execution(&records, work, now, true, true).phase,
            "running"
        );
        assert_eq!(
            schedule_execution(&records, work, now, false, false).phase,
            "disabled"
        );
        assert_eq!(
            schedule_execution(
                &records,
                work,
                date.and_hms_opt(9, 31, 0).unwrap(),
                true,
                false
            )
            .phase,
            "expired"
        );
        mark_schedule_sent(&mut records, &work.id, date);
        assert_eq!(
            schedule_execution(&records, work, now, true, false).phase,
            "sent"
        );
        mark_schedule_sent(&mut records, &work.id, yesterday);
        assert_eq!(records.last_send.get(&work.id), Some(&date));
    }

    #[test]
    fn network_failures_resume_after_old_attempt_limit_but_invalid_targets_stop() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let now = date.and_hms_opt(8, 38, 0).unwrap();
        let mut records = Records::default();
        for (id, error) in [
            (
                "network",
                "timed out waiting for Kotatogram bridge response",
            ),
            ("invalid", "invalid target"),
        ] {
            let delivery: DeliveryTransaction = serde_json::from_value(serde_json::json!({
                "delivery_id":id, "random_id":123, "schedule_id":"work", "scheduled_date":date,
                "target":"saved", "message":"", "image_path":"test.png", "created_at":now,
                "attempts":100, "next_retry_at":null, "last_error":error, "permanent_error":true
            }))
            .unwrap();
            records.pending_deliveries.insert(id.into(), delivery);
        }
        assert!(resume_transient_deliveries(&mut records, now));
        let delivery = &records.pending_deliveries["network"];
        assert!(!delivery.permanent_error);
        assert!(!delivery_retry_due(delivery, now));
        assert!(delivery_retry_due(
            delivery,
            now + checkin::VERIFICATION_INTERVAL
        ));
        assert!(records.pending_deliveries["invalid"].permanent_error);
        assert_eq!(
            retry_delay("FLOOD_WAIT_180; bridge_debug=[]"),
            chrono::Duration::seconds(181)
        );
        assert_eq!(retry_delay("timeout"), chrono::Duration::minutes(1));
    }

    #[test]
    fn manual_send_deduplicates_identical_group_and_caption() {
        let mut config = Config::default();
        for schedule in &mut config.schedules {
            schedule.folder_name = "-5156419021".into();
            schedule.message.clear();
        }
        assert_eq!(manual_schedule_targets(&config).len(), 1);
        config.schedules[1].message = "different caption".into();
        assert_eq!(manual_schedule_targets(&config).len(), 2);
        config.schedules[1].message.clear();
        config.schedules[1].folder_name = "other-chat".into();
        assert_eq!(manual_schedule_targets(&config).len(), 2);
    }

    #[test]
    fn a_pending_delivery_remains_blocking_after_daily_failure_reset() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let now = date.and_hms_opt(8, 38, 0).unwrap();
        let mut config = Config::default();
        config.schedules[0].folder_name = "-5156419021".into();
        let work = &config.schedules[0];
        let mut records = Records::default();
        let delivery: DeliveryTransaction = serde_json::from_value(serde_json::json!({
            "delivery_id":"pending", "random_id":123, "schedule_id":work.id, "scheduled_date":date,
            "target":work.folder_name, "message":work.message, "image_path":"test.png", "created_at":now,
            "attempts":12, "next_retry_at":null, "last_error":"readback timed out", "permanent_error":true
        })).unwrap();
        records
            .pending_deliveries
            .insert("pending".into(), delivery);
        assert!(reset_schedule_failures_for_date(
            &mut records,
            &config,
            date
        ));
        assert_eq!(
            schedule_execution(&records, work, now, true, false).phase,
            "manual_required"
        );
        records
            .pending_deliveries
            .get_mut("pending")
            .unwrap()
            .permanent_error = false;
        let delivery = records.pending_deliveries.get_mut("pending").unwrap();
        delivery.next_retry_at = Some(now + checkin::VERIFICATION_INTERVAL);
        assert!(!delivery_retry_due(delivery, now));
        assert!(delivery_retry_due(
            delivery,
            now + checkin::VERIFICATION_INTERVAL
        ));
        delivery.permanent_error = true;
        assert!(!delivery_retry_due(
            delivery,
            now + checkin::VERIFICATION_INTERVAL
        ));
        delivery.permanent_error = false;
        assert_eq!(
            schedule_execution(&records, work, now, true, false).phase,
            "delivery_pending"
        );
    }

    #[test]
    fn todays_status_excludes_historical_manual_and_other_target_receipts() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        let work = &Config::default().schedules[0];
        let mut records = Records::default();
        let stamp = checkin::local_timestamp(date.and_hms_opt(8, 38, 0).unwrap()).unwrap();
        let check: checkin::Verification = serde_json::from_value(serde_json::json!({
            "delivery_id":"old", "schedule_id":work.id, "target":work.folder_name, "message":work.message,
            "since":stamp - 86400, "until":stamp - 86400, "due_at":"2026-10-29T08:39:00", "next_attempt_at":"2026-10-29T08:39:00", "attempts":1, "status":"verified", "detail":"old receipt"
        })).unwrap();
        records.verifications.insert("old".into(), check.clone());
        assert!(verification_on_date(&records, work, date).is_none());
        let mut manual = check.clone();
        manual.since = stamp;
        manual.schedule_id = None;
        records.verifications.insert("manual".into(), manual);
        assert!(verification_on_date(&records, work, date).is_none());
        let mut wrong_target = check.clone();
        wrong_target.since = stamp;
        wrong_target.target = "other-chat".into();
        records
            .verifications
            .insert("wrong_target".into(), wrong_target);
        assert!(verification_on_date(&records, work, date).is_none());
        let mut current = check;
        current.since = stamp;
        current.delivery_id = "today".into();
        current.detail = "today receipt".into();
        records.verifications.insert("today".into(), current);
        assert_eq!(
            verification_on_date(&records, work, date)
                .unwrap()
                .delivery_id,
            "today"
        );
    }

    #[test]
    fn blank_captions_keep_user_times_and_follow_bot_receipts_by_shift() {
        let config: Config = serde_json::from_value(serde_json::json!({"schedules": [
            {"id":"work", "folder_name":"-5156419021", "message":"", "hour_start":8, "hour_end":8, "minute_start":30, "minute_end":45, "fallback_minute_of_day":510},
            {"id":"off", "folder_name":"-5156419021", "message":"", "hour_start":20, "hour_end":20, "minute_start":0, "minute_end":15, "fallback_minute_of_day":1200}
        ]})).unwrap();
        let (mut config, changed) = normalize_config(config);
        assert!(changed);
        assert_eq!(config.schedules[0].checkin_kind, "work");
        assert_eq!(config.schedules[0].follow_keyword(), "上班");
        assert_eq!(config.schedules[0].hour_start, 8);
        assert_eq!(config.schedules[0].minute_start, 30);
        assert_eq!(config.schedules[0].minute_end, 45);
        assert_eq!(config.schedules[0].fallback_minute_of_day, Some(510));
        assert_eq!(config.schedules[1].checkin_kind, "off");
        assert_eq!(config.schedules[1].hour_start, 20);
        assert_eq!(config.schedules[1].hour_end, Some(20));
        assert_eq!(config.schedules[1].fallback_minute_of_day, Some(1200));
        assert!(
            config
                .schedules
                .iter()
                .all(|s| s.message.is_empty() && s.folder_name == "-5156419021")
        );
        let date = NaiveDate::from_ymd_opt(2026, 10, 27).unwrap();
        let now = date.and_hms_opt(19, 42, 50).unwrap();
        let mut history = Vec::new();
        for (index, (minute, second)) in [(23, 18), (38, 27), (42, 39)].into_iter().enumerate() {
            let stamp =
                checkin::local_timestamp(date.and_hms_opt(19, minute, second).unwrap()).unwrap();
            let id = index as i64 + 100;
            history.push(kotatogram_bridge::HistoryMessage {
                id,
                date: stamp,
                own: false,
                photo: true,
                bot: false,
                reply_to: 0,
                sender_id: format!("peer-{index}"),
                text: String::new(),
            });
            history.push(kotatogram_bridge::HistoryMessage {
                id: id + 100,
                date: stamp + 4,
                own: false,
                photo: false,
                bot: true,
                reply_to: id,
                sender_id: "bot".into(),
                text: "✅ 打卡成功！\n🕐 下班 | 19:42:39\n⚠️ 设备地址异常！".into(),
            });
        }
        let off = &mut config.schedules[1];
        let end = date.and_hms_opt(20, 15, 59).unwrap();
        assert_eq!(
            checkin::follow_time(
                &history,
                off.follow_keyword(),
                date.and_hms_opt(20, 0, 0).unwrap(),
                end,
                now,
                120,
                3
            ),
            None
        );
        off.hour_start = 19;
        let start = date.and_hms_opt(19, 0, 0).unwrap();
        assert_eq!(
            checkin::observed_peers(&history, off.follow_keyword(), start, now),
            3
        );
        assert_eq!(
            checkin::follow_time(&history, off.follow_keyword(), start, end, now, 120, 3),
            date.and_hms_opt(19, 44, 43)
        );
        assert_eq!(checkin::observed_peers(&history, "上班", start, now), 0);
        off.checkin_kind = "custom".into();
        off.message = "自定义签到".into();
        assert_eq!(off.follow_keyword(), "自定义签到");
    }

    #[test]
    fn midnight_schedule_keeps_the_next_day_as_its_identity() {
        let date = NaiveDate::from_ymd_opt(2026, 8, 23).expect("valid date");
        let schedule = schedule("midnight", 0, 0, 15);
        let chosen = choose_schedule_time(&schedule, date);
        assert_eq!(chosen.date, date);
        assert_eq!(chosen.hour, 0);
        assert!(chosen.minute <= 15);
        let target = target_for_schedule(&schedule, &chosen).expect("target");
        assert_eq!(target.date(), date);
        assert_eq!(chosen_time_key("midnight", date), "midnight@2026-08-23");
    }

    #[test]
    fn fallback_leaves_time_for_verification_and_network_retries() {
        let date = NaiveDate::from_ymd_opt(2026, 10, 27).unwrap();
        let config = Config::default();
        let work = choose_schedule_time(&config.schedules[0], date);
        assert_eq!(work.hour, 8);
        assert!((45..=50).contains(&work.minute));
        let check_at = target_for_schedule(&config.schedules[0], &work).unwrap()
            + checkin::VERIFICATION_INTERVAL;
        assert!(date.and_hms_opt(9, 30, 0).unwrap() - check_at >= chrono::Duration::minutes(10));
        let off = choose_schedule_time(&config.schedules[1], date);
        assert_eq!(off.hour, 19);
        assert!((5..=10).contains(&off.minute));
    }

    #[test]
    fn old_chinese_schedules_migrate_to_the_users_shift_boundaries() {
        let config: Config = serde_json::from_value(serde_json::json!({"schedules": [
            {"id":"work", "folder_name":"saved", "message":"上班打卡", "hour_start":15, "minute_start":0, "minute_end":15},
            {"id":"off", "folder_name":"saved", "message":"下班打卡", "hour_start":0, "minute_start":0, "minute_end":15}
        ]})).unwrap();
        let (config, changed) = normalize_config(config);
        assert!(changed);
        assert_eq!(config.schedules[0].id, "work");
        assert_eq!(config.schedules[0].hour_end, Some(9));
        assert_eq!(config.schedules[0].fallback_minute_of_day, Some(525));
        assert_eq!(config.schedules[1].hour_start, 19);
        assert_eq!(config.schedules[1].fallback_minute_of_day, Some(1145));
    }

    #[test]
    fn schedule_ids_survive_reordering() {
        let previous = Config {
            schedules: vec![schedule("work", 15, 0, 15), schedule("off", 0, 0, 15)],
            ..Config::default()
        };
        let incoming = Config {
            schedules: vec![
                Schedule {
                    id: String::new(),
                    ..schedule("", 0, 0, 15)
                },
                Schedule {
                    id: String::new(),
                    ..schedule("", 15, 0, 15)
                },
            ],
            ..Config::default()
        };
        let merged = merge_config_schedule_ids(incoming, &previous);
        assert_eq!(merged.schedules[0].id, "off");
        assert_eq!(merged.schedules[1].id, "work");
    }

    #[test]
    fn old_config_and_records_do_not_enable_private_replies_on_upgrade() {
        let config: Config = serde_json::from_value(serde_json::json!({"schedules": []})).unwrap();
        assert!(!config.auto_reply.enabled);
        assert_eq!(config.auto_reply.user_id, auto_reply::DEFAULT_BOT);
        let records: Records = serde_json::from_str("{}").unwrap();
        assert_eq!(records.auto_reply.since, 0);
        assert!(records.auto_reply.replies.is_empty());
    }

    #[test]
    #[cfg(not(feature = "native-ui"))]
    fn screenshot_validation_rejects_black_and_accepts_visual_content() {
        let black = RgbaImage::from_pixel(512, 512, Rgba([0, 0, 0, 255]));
        assert!(!capture_has_visible_content(&black));

        let mut visual = RgbaImage::from_pixel(512, 512, Rgba([28, 28, 28, 255]));
        for y in 0..512 {
            for x in 0..512 {
                if ((x / 24) + (y / 24)) % 2 == 0 {
                    visual.put_pixel(x, y, Rgba([180, 180, 180, 255]));
                }
            }
        }
        assert!(capture_has_visible_content(&visual));
        assert!(frames_are_similar(&visual, &visual));
    }

    #[test]
    #[cfg(not(feature = "native-ui"))]
    fn modal_devices_panel_does_not_require_an_android_session() {
        use image::{Rgba, RgbaImage};
        let mut frame = RgbaImage::from_pixel(780, 1000, Rgba([64, 82, 68, 255]));
        for y in 0..600 {
            for x in 0..390 {
                let color = if y % 60 < 8 && (20..300).contains(&x) {
                    if y < 120 {
                        [0, 153, 255, 255]
                    } else if y < 180 {
                        [240, 60, 60, 255]
                    } else {
                        [30, 30, 30, 255]
                    }
                } else {
                    [250, 250, 250, 255]
                };
                frame.put_pixel(200 + x, 100 + y, Rgba(color));
            }
        }
        let panel = DevicesCaptureRect {
            x: 200,
            y: 100,
            width: 390,
            height: 600,
        };
        assert!(validate_devices_capture(&frame, Some(panel)).is_ok());
        assert!(validate_client_capture(&frame).is_err());
        let black = RgbaImage::from_pixel(780, 1000, Rgba([0, 0, 0, 255]));
        assert!(validate_devices_capture(&black, Some(panel)).is_err());
        assert!(
            validate_devices_capture(&frame, Some(DevicesCaptureRect { x: 600, ..panel })).is_err()
        );
        let ready = serde_json::json!({ "client": "64gram", "ready": true,
            "devices_rect": { "x": 200, "y": 100, "width": 390, "height": 600 } });
        assert_eq!(devices_capture_rect(&ready).unwrap(), Some(panel));
        assert!(
            devices_capture_rect(&serde_json::json!({ "client": "64gram", "ready": true }))
                .is_err()
        );
    }

    #[test]
    #[cfg(not(feature = "native-ui"))]
    fn safe_crop_starts_from_client_and_keeps_bottom_right_monitor_corner() {
        let crop = choose_safe_capture_crop(1100, 400, 780, 600, 1920, 1080).expect("valid crop");
        assert!(crop.x >= 1100);
        assert!(crop.x <= 1100 + SAFE_CAPTURE_LEFT_MAX_PX);
        assert!(crop.y >= 400);
        assert!(crop.y <= 400 + SAFE_CAPTURE_TOP_MAX_PX);
        assert_eq!(crop.x, 1100 + crop.safe_offset_x);
        assert_eq!(crop.y, 400 + crop.safe_offset_y);
        assert!(crop.x + crop.width >= 1880);
        assert!(crop.y + crop.height >= 1000);
        assert_eq!(crop.x + crop.width, 1920);
        assert_eq!(crop.y + crop.height, 1080);
    }

    #[test]
    fn data_directory_is_not_derived_from_the_executable_location() {
        let path = data_dir();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("data")
        );
        assert_eq!(
            path.parent()
                .and_then(|parent| parent.file_name().and_then(|name| name.to_str())),
            Some("telegram-checkin")
        );
    }
}
