//! What the beaver knows, read from files Claude Code writes:
//! - running sessions: `~/.claude/sessions/<pid>.json` (the `.key` files there are never read)
//! - the sessions report: `~/recent-claude-sessions.md`
//! - your prompts: the end of `~/.claude/history.jsonl`

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde_json::Value;

const HISTORY_TAIL_BYTES: u64 = 256 * 1024;
pub const PROMPTS_KEPT: usize = 60;
const PROMPT_MAX_CHARS: usize = 220;

pub fn home() -> PathBuf {
    match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home),
        None => PathBuf::from("."),
    }
}

/// "/Users/name/vida/x" -> "~/vida/x"
pub fn short_home(path: &str) -> String {
    let home = home();
    let home = home.to_string_lossy();
    if !home.is_empty() && path.starts_with(home.as_ref()) {
        return format!("~{}", &path[home.len()..]);
    }
    path.to_string()
}

fn format_time(timestamp_ms: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(timestamp_ms) {
        Some(time) => time.format("%m-%d %H:%M UTC").to_string(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- running sessions

#[derive(Clone, Debug)]
pub struct RunningSession {
    pub pid: u32,
    pub session_id: String,
    pub name: String,
    pub cwd: String,
    /// The git branch of the session's folder, empty outside a repo.
    pub branch: String,
    pub status: String,
    pub updated_at: i64,
}

impl RunningSession {
    pub fn is_busy(&self) -> bool {
        self.status == "busy"
    }

    /// Claude asked a question or needs permission, and does nothing until the user answers.
    pub fn is_waiting(&self) -> bool {
        self.status == "waiting"
    }
}

fn text_field(record: &Value, key: &str) -> Option<String> {
    record.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The branch checked out in the repo that holds `dir`, read from `.git/HEAD`
/// without running git. Works in worktrees (where `.git` is a file pointing elsewhere).
/// A detached HEAD gives the short commit id. `None` outside a repo.
pub fn git_branch(dir: &Path) -> Option<String> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    let mut current = Some(dir);
    while let Some(folder) = current {
        let dot_git = folder.join(".git");
        if dot_git.is_dir() {
            return read_head(&dot_git);
        }
        if dot_git.is_file() {
            // A worktree: ".git" holds "gitdir: <path to its git folder>".
            let text = fs::read_to_string(&dot_git).ok()?;
            let git_dir = text.trim().strip_prefix("gitdir:")?.trim();
            return read_head(&folder.join(git_dir));
        }
        current = folder.parent();
    }
    None
}

fn read_head(git_dir: &Path) -> Option<String> {
    let head = fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
        return Some(branch.to_string());
    }
    let short: String = head.chars().take(7).collect();
    Some(format!("{short} (detached)"))
}

/// True while a process with this id exists. Signal 0 checks without sending anything;
/// EPERM means it exists but belongs to someone else.
fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if result == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Reads Claude Code's registry of running sessions: one `<pid>.json` per process.
pub fn load_running_sessions() -> Result<Vec<RunningSession>, String> {
    let dir = home().join(".claude").join("sessions");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(_) => return Err("I cannot see the running sessions.".to_string()),
    };
    let mut records: Vec<(u32, Value)> = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        // Only "<digits>.json". The .key files next to them are never opened.
        let Some(stem) = file_name.strip_suffix(".json") else {
            continue;
        };
        if stem.is_empty() || !stem.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let file_pid: u32 = stem.parse().unwrap_or(0);
        records.push((file_pid, record));
    }
    Ok(visible_sessions(records, is_process_alive))
}

/// Keeps the sessions a person actually has open:
/// - drops spare processes Claude Code starts ahead of time (`spare: true`)
/// - drops a background job another session has parked (`parkedJobId`), so it isn't counted twice.
///   The job does the work, so the session's row shows the job's state: the session's own record
///   stays `idle` from the moment it parked the job.
/// - drops entries whose process has ended (a file a crashed session left behind)
///
/// Sorted with sessions waiting for the user first, then busy ones, then the most recently active.
fn visible_sessions(records: Vec<(u32, Value)>, is_alive: impl Fn(u32) -> bool) -> Vec<RunningSession> {
    let mut parked_job_ids: Vec<String> = Vec::new();
    for (_, record) in &records {
        if let Some(job_id) = text_field(record, "parkedJobId") {
            parked_job_ids.push(job_id);
        }
    }

    // A parked job's record, by its job ID, for the session that parked it.
    let mut parked_jobs: HashMap<String, Value> = HashMap::new();
    for (file_pid, record) in &records {
        let Some(job_id) = text_field(record, "jobId") else {
            continue;
        };
        if !parked_job_ids.contains(&job_id) {
            continue;
        }
        let pid = record.get("pid").and_then(Value::as_u64).map(|pid| pid as u32).unwrap_or(*file_pid);
        if is_alive(pid) {
            parked_jobs.insert(job_id, record.clone());
        }
    }

    let mut sessions = Vec::new();
    for (file_pid, record) in records {
        let is_spare = record.get("spare").and_then(Value::as_bool).unwrap_or(false);
        if is_spare {
            continue;
        }
        if let Some(job_id) = text_field(&record, "jobId") {
            if parked_job_ids.contains(&job_id) {
                continue;
            }
        }
        let pid = record.get("pid").and_then(Value::as_u64).map(|pid| pid as u32).unwrap_or(file_pid);
        if !is_alive(pid) {
            continue;
        }
        let name = text_field(&record, "name").unwrap_or_else(|| pid.to_string());
        let cwd_path = text_field(&record, "cwd").unwrap_or_default();
        let branch = git_branch(Path::new(&cwd_path)).unwrap_or_default();
        let cwd = short_home(&cwd_path);
        // The record that knows the session's state: its parked job if it has one running.
        let mut state_record = &record;
        if let Some(job_id) = text_field(&record, "parkedJobId") {
            if let Some(job_record) = parked_jobs.get(&job_id) {
                state_record = job_record;
            }
        }
        let session_id = text_field(state_record, "sessionId").unwrap_or_default();
        let status = text_field(state_record, "status").unwrap_or_else(|| "unknown".to_string());
        let updated_at = state_record.get("updatedAt").and_then(Value::as_i64).unwrap_or(0);
        sessions.push(RunningSession {
            pid,
            session_id,
            name,
            cwd,
            branch,
            status,
            updated_at,
        });
    }
    sessions.sort_by(|a, b| {
        let waiting_order = b.is_waiting().cmp(&a.is_waiting());
        let busy_order = b.is_busy().cmp(&a.is_busy());
        waiting_order.then(busy_order).then(b.updated_at.cmp(&a.updated_at))
    });
    sessions
}

// ---------------------------------------------------------------- status line details

/// What the status line shows for one session, saved by `~/.claude/statusline.sh`
/// to `~/.claude/beaver-status/<session-id>.json` each time it draws.
#[derive(Clone, Debug, Default)]
pub struct StatusDetails {
    pub model: String,
    /// The session's effort level ("low" … "max"); empty when the model has none
    /// or the status line has not saved it yet.
    pub effort: String,
    pub cost_usd: f64,
    pub context_percent: Option<f64>,
    pub five_hour_percent: Option<f64>,
    /// Unix time in seconds.
    pub five_hour_resets_at: Option<i64>,
    pub seven_day_percent: Option<f64>,
    /// Unix time in seconds.
    pub seven_day_resets_at: Option<i64>,
    pub updated_at: i64,
}

/// Status line details by session id. A missing folder just means none were saved yet.
pub fn load_status_details() -> HashMap<String, StatusDetails> {
    let mut details = HashMap::new();
    let dir = home().join(".claude").join("beaver-status");
    let Ok(entries) = fs::read_dir(&dir) else {
        return details;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name().to_string_lossy().to_string();
        let Some(session_id) = file_name.strip_suffix(".json") else {
            continue;
        };
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        details.insert(
            session_id.to_string(),
            StatusDetails {
                model: text_field(&record, "model").unwrap_or_default(),
                effort: text_field(&record, "effort").unwrap_or_default(),
                cost_usd: record.get("cost_usd").and_then(Value::as_f64).unwrap_or(0.0),
                context_percent: record.get("context_percent").and_then(Value::as_f64),
                five_hour_percent: record.get("five_hour_percent").and_then(Value::as_f64),
                five_hour_resets_at: record.get("five_hour_resets_at").and_then(Value::as_i64),
                seven_day_percent: record.get("seven_day_percent").and_then(Value::as_f64),
                seven_day_resets_at: record.get("seven_day_resets_at").and_then(Value::as_i64),
                updated_at: record.get("updated_at").and_then(Value::as_i64).unwrap_or(0),
            },
        );
    }
    details
}

// ---------------------------------------------------------------- sessions report

#[derive(Clone, Debug, Default)]
pub struct ReportSession {
    pub number: String,
    pub id: String,
    pub title: String,
    pub directory: String,
    pub when: String,
    pub summary: String,
    pub has_credentials: bool,
}

impl ReportSession {
    /// "~/vida/workspace/esb-op (branch feature/X)" -> "~/vida/workspace/esb-op"
    pub fn path(&self) -> &str {
        match self.directory.find(" (") {
            Some(cut) => &self.directory[..cut],
            None => &self.directory,
        }
    }

    pub fn resume_command(&self) -> String {
        format!("cd {} && claude --resume {}", self.path(), self.id)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub generated: String,
    pub sessions: Vec<ReportSession>,
}

/// Removes markdown marks (backticks, bold, italics) for plain display.
fn plain(text: &str) -> String {
    text.replace('`', "").replace('*', "")
}

/// Reads the value after "- **Label:**" in one session section of the report.
fn report_field(section: &str, label: &str) -> String {
    let prefix = format!("- **{label}:**");
    for line in section.lines() {
        if let Some(rest) = line.strip_prefix(&prefix) {
            return rest.trim().to_string();
        }
    }
    String::new()
}

/// Reads the sessions report. Claude writes it in one of two layouts, and both are read:
/// - `## 1. <session-id> — "Title"`
/// - `## 1. Title` with the id on its own line: `- **Session ID:** `<session-id>``
pub fn parse_report(markdown: &str) -> Report {
    static HEADING: OnceLock<Regex> = OnceLock::new();
    static SESSION_ID: OnceLock<Regex> = OnceLock::new();
    let heading_pattern = HEADING.get_or_init(|| Regex::new(r"^(\d+)\.\s+(.*)$").expect("valid heading regex"));
    let id_pattern = SESSION_ID.get_or_init(|| {
        Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").expect("valid id regex")
    });

    let mut generated = String::new();
    for line in markdown.lines() {
        if let Some(rest) = line.strip_prefix("Generated:") {
            generated = rest.trim().to_string();
            break;
        }
    }

    let mut sessions = Vec::new();
    // Every session starts with a "## " heading line.
    let parts: Vec<&str> = markdown.split("\n## ").skip(1).collect();
    for part in parts {
        let heading = part.lines().next().unwrap_or("");
        let Some(captures) = heading_pattern.captures(heading) else {
            continue;
        };
        let rest = captures[2].to_string();

        // The id is in the heading (first layout) or on its own line (second layout).
        let mut id = String::new();
        let mut title = rest.clone();
        if let Some(found) = id_pattern.find(&rest) {
            id = found.as_str().to_string();
            title = rest.replace(found.as_str(), "");
        } else if let Some(found) = id_pattern.find(&report_field(part, "Session ID")) {
            id = found.as_str().to_string();
        }
        if id.is_empty() {
            continue;
        }
        let title = plain(&title)
            .replace('"', "")
            .trim_matches(|c: char| c.is_whitespace() || c == '—' || c == '-' || c == ':')
            .to_string();

        sessions.push(ReportSession {
            number: captures[1].to_string(),
            id,
            title,
            directory: plain(&report_field(part, "Directory")),
            when: report_field(part, "When"),
            summary: plain(&report_field(part, "Summary")),
            has_credentials: part.contains("⚠️"),
        });
    }
    Report {
        generated,
        sessions,
    }
}

pub fn load_report() -> Result<Report, String> {
    let path = home().join("recent-claude-sessions.md");
    match fs::read_to_string(&path) {
        Ok(markdown) => Ok(parse_report(&markdown)),
        Err(_) => Err("I cannot find the sessions report. Run /sessions-report in Claude.".to_string()),
    }
}

// ---------------------------------------------------------------- prompt history

#[derive(Clone, Debug)]
pub struct Prompt {
    pub text: String,
    pub project: String,
    /// The project folder as written in the history, for the resume command.
    pub project_path: String,
    pub when: String,
    pub session_id: String,
}

fn short_project(project: &str) -> String {
    match project.trim_end_matches('/').rsplit('/').next() {
        Some(last) if !last.is_empty() => last.to_string(),
        _ => project.to_string(),
    }
}

const HIDDEN: &str = "•••hidden•••";

fn has_letter(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_alphabetic())
}

fn has_digit(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit())
}

/// Hides what looks like passwords, tokens or keys:
/// - long words (16+) with both letters and digits, except UUIDs and plain links
/// - words of 8+ with letters, digits and a symbol (the usual password shape)
/// - a word with a digit or symbol right after "password", "pass", "token", "secret" or "key"
pub fn mask_secrets(text: &str) -> String {
    static LONG_WORD: OnceLock<Regex> = OnceLock::new();
    static ANY_WORD: OnceLock<Regex> = OnceLock::new();
    static KEYWORD: OnceLock<Regex> = OnceLock::new();
    static UUID: OnceLock<Regex> = OnceLock::new();
    static SECRET_IN_LINK: OnceLock<Regex> = OnceLock::new();
    static SYMBOL: OnceLock<Regex> = OnceLock::new();
    static NOT_PLAIN_WORD: OnceLock<Regex> = OnceLock::new();
    let long_word = LONG_WORD.get_or_init(|| Regex::new(r"[A-Za-z0-9_\-+/=$.!@#%:?&]{16,}").expect("regex"));
    let any_word = ANY_WORD.get_or_init(|| Regex::new(r"\S{8,}").expect("regex"));
    let keyword = KEYWORD.get_or_init(|| {
        Regex::new(r"(?i)\b(password|passwd|pwd|pass|token|secret|key)(\s*(?:is|=|:)?\s*)(\S+)").expect("regex")
    });
    let uuid = UUID.get_or_init(|| {
        Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("regex")
    });
    let secret_in_link =
        SECRET_IN_LINK.get_or_init(|| Regex::new(r"(?i)(token|key|secret|password|pass)=").expect("regex"));
    let symbol = SYMBOL.get_or_init(|| Regex::new(r"[@#$%!&*^]").expect("regex"));
    let not_plain_word = NOT_PLAIN_WORD.get_or_init(|| Regex::new(r#"[^A-Za-z.,!?'"()]"#).expect("regex"));

    let step_one = long_word.replace_all(text, |caps: &Captures| {
        let word = &caps[0];
        if uuid.is_match(word) {
            return word.to_string();
        }
        if word.contains("://") && !secret_in_link.is_match(word) {
            return word.to_string();
        }
        if word.contains('/') && !has_digit(word) {
            return word.to_string();
        }
        if has_letter(word) && has_digit(word) {
            return HIDDEN.to_string();
        }
        word.to_string()
    });

    let step_two = any_word.replace_all(&step_one, |caps: &Captures| {
        let word = &caps[0];
        if word.contains("://") || word.contains(HIDDEN) {
            return word.to_string();
        }
        let without_end_marks = word.trim_end_matches(['.', ',', '!', '?']);
        if has_letter(word) && has_digit(word) && symbol.is_match(without_end_marks) {
            return HIDDEN.to_string();
        }
        word.to_string()
    });

    let step_three = keyword.replace_all(&step_two, |caps: &Captures| {
        let value = &caps[3];
        let looks_secret = has_digit(value) || not_plain_word.is_match(value);
        if !looks_secret || value.contains(HIDDEN) {
            return caps[0].to_string();
        }
        format!("{}{}{}", &caps[1], &caps[2], HIDDEN)
    });

    step_three.into_owned()
}

/// The newest prompts first, read from the end of the history file.
pub fn load_prompts() -> Result<Vec<Prompt>, String> {
    read_prompts(Some(HISTORY_TAIL_BYTES), PROMPTS_KEPT)
}

/// Every prompt in the history file, newest first, for search.
pub fn load_all_prompts() -> Result<Vec<Prompt>, String> {
    read_prompts(None, usize::MAX)
}

/// Reads prompts from the history file: only its last `tail_bytes` when given, at most `max_count`.
fn read_prompts(tail_bytes: Option<u64>, max_count: usize) -> Result<Vec<Prompt>, String> {
    let path = home().join(".claude").join("history.jsonl");
    let error = || "I cannot read your prompt history.".to_string();
    let mut file = fs::File::open(&path).map_err(|_| error())?;
    let size = file.metadata().map_err(|_| error())?.len();
    let offset = match tail_bytes {
        Some(tail) => size.saturating_sub(tail),
        None => 0,
    };
    file.seek(SeekFrom::Start(offset)).map_err(|_| error())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|_| error())?;
    let tail = String::from_utf8_lossy(&bytes);

    let mut prompts = Vec::new();
    // Newest last in the file, so walk backwards. The first line may be cut; it fails to parse.
    for line in tail.lines().rev() {
        if prompts.len() >= max_count {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(display) = record.get("display").and_then(Value::as_str) else {
            continue;
        };
        let one_line = display.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.is_empty() {
            continue;
        }
        let mut text = mask_secrets(&one_line);
        if text.chars().count() > PROMPT_MAX_CHARS {
            text = text.chars().take(PROMPT_MAX_CHARS).collect::<String>() + "…";
        }
        let when = record
            .get("timestamp")
            .and_then(Value::as_i64)
            .map(format_time)
            .unwrap_or_default();
        let project_path = short_home(&text_field(&record, "project").unwrap_or_default());
        let project = short_project(&project_path);
        let session_id = text_field(&record, "sessionId").unwrap_or_default();
        prompts.push(Prompt {
            text,
            project,
            project_path,
            when,
            session_id,
        });
    }
    Ok(prompts)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made-up values only: never put real credentials in tests.
    #[test]
    fn masks_passwords_and_keeps_ids() {
        assert_eq!(
            mask_secrets("pass for acc is Xy7fakeValue123abc ok"),
            "pass for acc is •••hidden••• ok"
        );
        assert_eq!(mask_secrets("example99@ is the password"), "•••hidden••• is the password");
        assert_eq!(mask_secrets("This is the password Sample42#"), "This is the password •••hidden•••");
        let kept = "see https://example.atlassian.net/browse/OP-1234 order 0012345678901 in 00000000-1111-2222-3333-444444444444";
        assert_eq!(mask_secrets(kept), kept);
        assert_eq!(mask_secrets("Get me the password field"), "Get me the password field");
    }

    #[test]
    fn reads_the_branch_from_git_head() {
        let root = std::env::temp_dir().join(format!("beaver-branch-test-{}", std::process::id()));
        let inner = root.join("src").join("deep");
        fs::create_dir_all(root.join(".git")).expect("create .git");
        fs::create_dir_all(&inner).expect("create folders");
        fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/feature/OP-1234\n").expect("write HEAD");
        assert_eq!(git_branch(&inner).as_deref(), Some("feature/OP-1234"));

        fs::write(root.join(".git").join("HEAD"), "0123456789abcdef\n").expect("write HEAD");
        assert_eq!(git_branch(&root).as_deref(), Some("0123456 (detached)"));
        fs::remove_dir_all(&root).expect("clean up");
    }

    #[test]
    fn hides_spares_parked_jobs_and_ended_processes() {
        let records = vec![
            (1, serde_json::json!({"pid": 1, "sessionId": "s-1", "name": "open-session", "status": "idle", "parkedJobId": "job-b"})),
            (2, serde_json::json!({"pid": 2, "sessionId": "s-2", "name": "parked-job", "status": "busy", "updatedAt": 50, "jobId": "job-b"})),
            (3, serde_json::json!({"pid": 3, "name": "spare", "status": "idle", "spare": true})),
            (4, serde_json::json!({"pid": 4, "name": "ended", "status": "idle"})),
            (5, serde_json::json!({"pid": 5, "name": "background-work", "status": "busy", "jobId": "job-c"})),
        ];
        let sessions = visible_sessions(records, |pid| pid != 4);
        let names: Vec<&str> = sessions.iter().map(|session| session.name.as_str()).collect();
        assert_eq!(names, vec!["open-session", "background-work"]);
        // The open session shows its parked job's state: the job does the work.
        assert_eq!(sessions[0].session_id, "s-2");
        assert_eq!(sessions[0].status, "busy");
        assert_eq!(sessions[0].updated_at, 50);
    }

    #[test]
    fn sessions_waiting_for_the_user_come_first() {
        let records = vec![
            (1, serde_json::json!({"pid": 1, "name": "busy", "status": "busy", "updatedAt": 3})),
            (2, serde_json::json!({"pid": 2, "name": "waiting", "status": "waiting", "updatedAt": 1})),
            (3, serde_json::json!({"pid": 3, "name": "idle", "status": "idle", "updatedAt": 2})),
        ];
        let sessions = visible_sessions(records, |_| true);
        let names: Vec<&str> = sessions.iter().map(|session| session.name.as_str()).collect();
        assert_eq!(names, vec!["waiting", "busy", "idle"]);
    }

    #[test]
    fn a_session_whose_parked_job_ended_keeps_its_own_state() {
        let records = vec![
            (1, serde_json::json!({"pid": 1, "sessionId": "s-1", "name": "open-session", "status": "idle", "parkedJobId": "job-b"})),
            (2, serde_json::json!({"pid": 2, "sessionId": "s-2", "name": "parked-job", "status": "busy", "jobId": "job-b"})),
        ];
        let sessions = visible_sessions(records, |pid| pid != 2);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "s-1");
        assert_eq!(sessions[0].status, "idle");
    }

    /// Checks your real report: `cargo test real_report -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_report() {
        let report = load_report().expect("report readable");
        println!("generated {} · {} sessions", report.generated, report.sessions.len());
        for session in report.sessions.iter().take(4) {
            println!("{}. {} · {} · {}", session.number, session.title, session.id, session.path());
        }
        assert!(!report.sessions.is_empty());
    }

    #[test]
    fn parses_the_layout_with_the_id_on_its_own_line() {
        let markdown = "Generated: 2026-12-15\n\n## 2. Sessions panel and beaver pane\n\n- **Session ID:** `00000000-1111-2222-3333-444444444444`\n- **Directory:** `~/playwright` (no branch)\n- **When:** 2026-12-15 20:51 – 20:53 UTC\n- **Summary:** Built the pane.\n";
        let report = parse_report(markdown);
        assert_eq!(report.sessions.len(), 1);
        let session = &report.sessions[0];
        assert_eq!(session.number, "2");
        assert_eq!(session.id, "00000000-1111-2222-3333-444444444444");
        assert_eq!(session.title, "Sessions panel and beaver pane");
        assert_eq!(session.path(), "~/playwright");
    }

    #[test]
    fn parses_a_report_section() {
        let markdown = "# Title\n\nGenerated: 2026-12-15\n\n## 1. 00000000-1111-2222-3333-444444444444 — \"OP-1234 Example\"\n- **Directory:** `~/work/repo` (branch `feature/OP-1234`)\n- **When:** 2026-12-02 → 2026-12-15 UTC\n- **Summary:** It **worked**.\n- ⚠️ The transcript holds credentials.\n";
        let report = parse_report(markdown);
        assert_eq!(report.generated, "2026-12-15");
        assert_eq!(report.sessions.len(), 1);
        let session = &report.sessions[0];
        assert_eq!(session.number, "1");
        assert_eq!(session.title, "OP-1234 Example");
        assert_eq!(session.path(), "~/work/repo");
        assert_eq!(session.summary, "It worked.");
        assert!(session.has_credentials);
    }
}
