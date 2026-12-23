//! beaver: a pixel beaver in the terminal that watches your Claude Code sessions.
//!
//! It runs on its own, outside Claude Code, and reads the files Claude Code writes:
//! the running-session registry, the sessions report and the prompt history.

mod pixels;
mod prs;
mod search;
mod sources;

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Cell, Paragraph, Row, Table, Widget, Wrap};
use ratatui::{DefaultTerminal, Frame};

use pixels::{color_of, pixel_frame, Canvas, FrameInput, PileLog, Reaction, CELL_ROWS, MAX_PILE_LOGS, PIXEL_WIDTH};
use sources::{Prompt, Report, RunningSession, StatusDetails};

const TICK: Duration = Duration::from_millis(300);
const SESSIONS_CHECK: Duration = Duration::from_secs(3);
const FILES_RELOAD: Duration = Duration::from_secs(60);
/// Pull requests come from Azure DevOps, so they are checked less often.
const PULL_REQUESTS_RELOAD: Duration = Duration::from_secs(300);
const NEW_JOKE: Duration = Duration::from_secs(3 * 60);
const REACTION_TICKS: u64 = 8;
/// A dance lasts longer than hearts: about 4.5 seconds.
const DANCE_TICKS: u64 = 15;
/// One finished session in this many makes the beaver dance instead of showing hearts.
const DANCE_CHANCE: usize = 5;
const SLEEP_AFTER_MS: i64 = 5 * 60 * 1000;
const SESSIONS_PER_PAGE: usize = 4;
const PROMPTS_PER_PAGE: usize = 6;

const BUSY_COLOR: Color = Color::Rgb(0xff, 0xa2, 0x1f);
/// The question mark's colour: a session waits for you.
const WAITING_COLOR: Color = Color::Rgb(0xff, 0x5f, 0xd7);
const GOOD_COLOR: Color = Color::Rgb(0x8f, 0xe0, 0x8a);

const JOKES: [&str; 18] = [
    "Why did the beaver become a developer? He's great at building dams... I mean, data pipelines.",
    "My code has no bugs. It has undocumented features, like my dam has undocumented leaks.",
    "Why do beavers love Git? Lots of branches to chew on.",
    "A SQL query walks into a bar, sees two tables and asks: \"Can I join you?\"",
    "I don't always test my code. But when I do, I do it in production. (Don't. Prod is read-only.)",
    "What did the listener say to the queue? \"I'm bound to you.\"",
    "Why was the message sad? It ended up in the error queue with no one to replay it.",
    "There are 10 kinds of beavers: those who understand binary and those who chew wood.",
    "Why did the refund cross the bus? It never did. SAP never sent the REQ.",
    "I would tell you a UDP joke, but you might not get it.",
    "Why did the beaver refuse the merge? Too many logs in the conflict.",
    "Datadog retention is 15 days. My memory of what I did yesterday is shorter.",
    "How does a beaver fix a timeout? Waits 30 seconds, then blames the auth service.",
    "What's a beaver's favourite design pattern? The Builder, obviously.",
    "Why did the cache go to therapy? Someone flushed it on every deploy.",
    "Knock knock. Who's there? Race condition. Race condition wh... Knock knock.",
    "Why do beavers make good on-call engineers? They work best under pressure from the stream.",
    "My favourite exception? KnownListenerException. At least someone knew.",
];

/// The same colors as the status line: green under 50%, yellow 50-70%, red above 70%.
fn percent_color(percent: f64) -> Color {
    if percent < 50.0 {
        Color::Green
    } else if percent <= 70.0 {
        Color::Yellow
    } else {
        Color::Red
    }
}

/// A 10-block bar like the status line's: "████░░░░░░".
fn percent_bar(percent: f64) -> String {
    let width = 10;
    let filled = ((percent.round() as i64).clamp(0, 100) as usize * width) / 100;
    let mut bar = String::new();
    for i in 0..width {
        if i < filled {
            bar.push('█');
        } else {
            bar.push('░');
        }
    }
    bar
}

/// When a limit resets, in local time, and how long until then:
/// ("23:30", "4h 3m") today, ("Mon 18:00", "5d 2h") on a later day.
fn reset_parts(resets_at_seconds: i64) -> Option<(String, String)> {
    let reset_utc = chrono::DateTime::from_timestamp(resets_at_seconds, 0)?;
    let reset = reset_utc.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    let left_minutes = (reset - now).num_minutes();
    if left_minutes <= 0 {
        return Some(("now".to_string(), "0m".to_string()));
    }
    let days = left_minutes / (24 * 60);
    let hours = (left_minutes % (24 * 60)) / 60;
    let minutes = left_minutes % 60;
    let left = if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    };
    let when = if reset.date_naive() == now.date_naive() {
        reset.format("%H:%M").to_string()
    } else {
        reset.format("%a %H:%M").to_string()
    };
    Some((when, left))
}

/// A session finished its work: it was working, or waiting for the user's answer, and now is idle.
fn has_finished(status_before: Option<&str>, status_now: &str) -> bool {
    let was_working = status_before == Some("busy") || status_before == Some("waiting");
    was_working && status_now == "idle"
}

/// When the beaver stops being exhausted: the reset time (Unix seconds) of a limit at 100%,
/// the later one if both are. A reset time that has passed counts as reset, because the
/// percentages only change when a session redraws its status line, and that can be much later.
fn exhausted_until(limits: &StatusDetails, now_seconds: i64) -> Option<i64> {
    let rows = [
        (limits.five_hour_percent, limits.five_hour_resets_at),
        (limits.seven_day_percent, limits.seven_day_resets_at),
    ];
    let mut until: Option<i64> = None;
    for (percent, resets_at) in rows {
        let (Some(percent), Some(resets_at)) = (percent, resets_at) else {
            continue;
        };
        if percent < 100.0 || resets_at <= now_seconds {
            continue;
        }
        let is_later = match until {
            Some(current) => resets_at > current,
            None => true,
        };
        if is_later {
            until = Some(resets_at);
        }
    }
    until
}

/// A colored bar and percentage, e.g. "████░░░░░░  42%".
fn bar_spans(percent: f64) -> Vec<Span<'static>> {
    let color = percent_color(percent);
    vec![
        Span::styled(percent_bar(percent), Style::new().fg(color)),
        Span::styled(format!(" {percent:>3.0}%"), Style::new().fg(color)),
    ]
}

/// "/Users/me/vida/workspace/esb-op" or "~/vida/workspace/esb-op" -> "esb-op"
fn last_folder(path: &str) -> String {
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(last) if !last.is_empty() => last.to_string(),
        _ => path.to_string(),
    }
}

/// Cuts text to at most `max_width` columns, ending with "…" when it was longer.
fn shorten(text: &str, max_width: usize) -> String {
    if Line::raw(text).width() <= max_width {
        return text.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    let mut result = String::new();
    for character in text.chars() {
        let mut candidate = result.clone();
        candidate.push(character);
        if Line::raw(candidate.as_str()).width() > max_width - 1 {
            break;
        }
        result = candidate;
    }
    result.push('…');
    result
}

fn panel(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(Color::DarkGray))
        .title(Span::styled(format!(" {title} "), Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD)))
}

/// A colored tag for a pull request: draft, open, merged or abandoned.
fn pull_request_state(pull_request: &prs::PullRequest) -> Vec<Span<'static>> {
    let (label, color) = if pull_request.is_draft {
        ("draft", Color::DarkGray)
    } else {
        match pull_request.status.as_str() {
            "active" => ("open", Color::Yellow),
            "completed" => ("merged", Color::Green),
            "abandoned" => ("abandoned", Color::Red),
            _ => ("?", Color::Gray),
        }
    };
    vec![Span::styled(format!("[{label}]"), Style::new().fg(color).add_modifier(Modifier::BOLD))]
}

/// Where the R key's Claude run writes its output, for when it fails.
fn report_log_path() -> PathBuf {
    sources::home().join(".claude").join("beaver-report.log")
}

/// The Claude Code command: the usual install place, else whatever `claude` the PATH finds.
fn claude_command() -> PathBuf {
    let installed = sources::home().join(".local").join("bin").join("claude");
    if installed.exists() {
        return installed;
    }
    PathBuf::from("claude")
}

/// What the headless report run may do without asking: run the extract script,
/// read files, and write only the report file. Everything else is refused.
fn report_allowed_tools() -> Vec<String> {
    let home = sources::home().to_string_lossy().to_string();
    vec![
        "Bash(python3 -I ~/luka/extract_sessions.py:*)".to_string(),
        format!("Bash(python3 -I {home}/luka/extract_sessions.py:*)"),
        "Read".to_string(),
        format!("Write(/{home}/recent-claude-sessions.md)"),
        format!("Edit(/{home}/recent-claude-sessions.md)"),
    ]
}

fn elapsed_text(started: Instant) -> String {
    let seconds = started.elapsed().as_secs();
    if seconds < 60 {
        return format!("{seconds}s");
    }
    format!("{}m {}s", seconds / 60, seconds % 60)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Jokes,
    Sessions,
    Prompts,
    Search,
    PullRequests,
}

struct App {
    tick: u64,
    reaction: Reaction,
    reaction_start: u64,

    running: Vec<RunningSession>,
    running_error: String,
    details: HashMap<String, StatusDetails>,
    last_status_by_pid: HashMap<u32, String>,
    has_seen_sessions: bool,
    last_activity_ms: i64,
    note: String,
    is_note_good: bool,

    report: Report,
    report_error: String,
    prompts: Vec<Prompt>,
    prompts_error: String,

    mode: Mode,
    joke_index: usize,
    session_index: usize,
    prompt_page: usize,
    scroll: u16,

    last_sessions_check: Instant,
    last_files_reload: Instant,
    last_joke_change: Instant,
    should_quit: bool,

    /// The `claude -p "/sessions-report"` run started with R, while it runs.
    report_job: Option<Child>,
    report_started: Instant,

    /// True while you type a search after pressing "/".
    is_typing_search: bool,
    search_query: String,
    search_words: Vec<String>,
    search_results: search::Results,
    search_error: String,

    pull_requests: Vec<prs::PullRequest>,
    pull_requests_error: String,
    /// The az run in the background, while it runs.
    pull_requests_loading: Option<Receiver<Result<Vec<prs::PullRequest>, String>>>,
    last_pull_requests_load: Instant,
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// A random-enough index that is not `not_this`, without an extra crate.
fn next_index(length: usize, not_this: usize) -> usize {
    if length < 2 {
        return 0;
    }
    let seed = (now_ms() as u64).wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let mut index = (seed >> 33) as usize % length;
    if index == not_this {
        index = (index + 1) % length;
    }
    index
}

impl App {
    fn new() -> App {
        let mut app = App {
            tick: 0,
            reaction: Reaction::None,
            reaction_start: 0,
            running: Vec::new(),
            running_error: String::new(),
            details: HashMap::new(),
            last_status_by_pid: HashMap::new(),
            has_seen_sessions: false,
            last_activity_ms: now_ms(),
            note: String::new(),
            is_note_good: true,
            report: Report::default(),
            report_error: String::new(),
            prompts: Vec::new(),
            prompts_error: String::new(),
            mode: Mode::Jokes,
            joke_index: next_index(JOKES.len(), usize::MAX),
            session_index: 0,
            prompt_page: 0,
            scroll: 0,
            last_sessions_check: Instant::now(),
            last_files_reload: Instant::now(),
            last_joke_change: Instant::now(),
            should_quit: false,
            report_job: None,
            report_started: Instant::now(),
            is_typing_search: false,
            search_query: String::new(),
            search_words: Vec::new(),
            search_results: search::Results::default(),
            search_error: String::new(),
            pull_requests: Vec::new(),
            pull_requests_error: String::new(),
            pull_requests_loading: Some(prs::start_loading()),
            last_pull_requests_load: Instant::now(),
        };
        app.check_sessions();
        app.reload_files();
        app
    }

    fn react(&mut self, reaction: Reaction) {
        self.reaction = reaction;
        self.reaction_start = self.tick;
    }

    fn is_any_busy(&self) -> bool {
        self.running.iter().any(RunningSession::is_busy)
    }

    /// See `exhausted_until`.
    fn exhausted_until(&self) -> Option<i64> {
        let limits = self.newest_limits()?;
        exhausted_until(limits, now_ms() / 1000)
    }

    fn is_any_waiting(&self) -> bool {
        self.running.iter().any(RunningSession::is_waiting)
    }

    fn is_sleeping(&self) -> bool {
        let is_quiet = !self.is_any_busy() && !self.is_any_waiting() && self.report_job.is_none();
        is_quiet && now_ms() - self.last_activity_ms > SLEEP_AFTER_MS
    }

    fn check_sessions(&mut self) {
        let sessions = match sources::load_running_sessions() {
            Ok(sessions) => sessions,
            Err(error) => {
                self.running_error = error;
                return;
            }
        };
        self.running_error.clear();
        self.details = sources::load_status_details();

        let mut finished: Vec<String> = Vec::new();
        for session in &sessions {
            self.last_activity_ms = self.last_activity_ms.max(session.updated_at);
            let before = self.last_status_by_pid.insert(session.pid, session.status.clone());
            if self.has_seen_sessions && has_finished(before.as_deref(), &session.status) {
                finished.push(session.name.clone());
            }
        }
        self.has_seen_sessions = true;
        self.running = sessions;

        if !finished.is_empty() {
            let time = chrono::Local::now().format("%H:%M");
            self.note = format!("✔ {} finished · {}", finished.join(", "), time);
            self.is_note_good = true;
            self.last_activity_ms = now_ms();
            if next_index(DANCE_CHANCE, usize::MAX) == 0 {
                self.react(Reaction::Dance);
            } else {
                self.react(Reaction::Love);
            }
        }
    }

    fn reload_files(&mut self) {
        match sources::load_report() {
            Ok(report) => {
                self.report = report;
                self.report_error.clear();
                if self.session_index >= self.report.sessions.len() {
                    self.session_index = 0;
                }
            }
            Err(error) => self.report_error = error,
        }
        match sources::load_prompts() {
            Ok(prompts) => {
                self.prompts = prompts;
                self.prompts_error.clear();
                if self.prompt_page * PROMPTS_PER_PAGE >= self.prompts.len() {
                    self.prompt_page = 0;
                }
            }
            Err(error) => self.prompts_error = error,
        }
    }

    fn set_note(&mut self, note: String, is_good: bool) {
        self.note = note;
        self.is_note_good = is_good;
        self.last_activity_ms = now_ms();
        if is_good {
            self.react(Reaction::Love);
        }
    }

    /// R: makes a new sessions report with a headless Claude run in the background.
    fn start_report(&mut self) {
        if self.report_job.is_some() {
            self.set_note(format!("A new report is already being made ({}).", elapsed_text(self.report_started)), false);
            return;
        }
        let log_path = report_log_path();
        let log = match File::create(&log_path) {
            Ok(log) => log,
            Err(error) => {
                self.set_note(format!("✖ Cannot write {}: {error}", log_path.display()), false);
                return;
            }
        };
        let log_for_errors = match log.try_clone() {
            Ok(log) => log,
            Err(error) => {
                self.set_note(format!("✖ Cannot write {}: {error}", log_path.display()), false);
                return;
            }
        };
        let mut command = Command::new(claude_command());
        command
            .arg("-p")
            .arg("/sessions-report")
            .arg("--allowedTools")
            .args(report_allowed_tools())
            .current_dir(sources::home())
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(log_for_errors);
        match command.spawn() {
            Ok(child) => {
                self.report_job = Some(child);
                self.report_started = Instant::now();
                self.note = "Making a new sessions report with Claude…".to_string();
                self.is_note_good = true;
                self.last_activity_ms = now_ms();
            }
            Err(error) => self.set_note(format!("✖ Could not start claude: {error}"), false),
        }
    }

    /// Notices when the report run has ended, and loads the new report.
    fn check_report_job(&mut self) {
        let Some(child) = self.report_job.as_mut() else {
            return;
        };
        let finished = match child.try_wait() {
            Ok(Some(status)) => Some(status.success()),
            Ok(None) => None,
            Err(_) => Some(false),
        };
        let Some(is_success) = finished else {
            return;
        };
        let took = elapsed_text(self.report_started);
        self.report_job = None;
        if is_success {
            self.reload_files();
            self.last_files_reload = Instant::now();
            self.set_note(format!("✔ New sessions report ready ({took}). Press s to read it."), true);
        } else {
            let log = report_log_path();
            self.set_note(format!("✖ The report run failed after {took}. See {}", log.display()), false);
        }
    }

    /// Starts a new az run, unless one is already running.
    fn reload_pull_requests(&mut self) {
        self.last_pull_requests_load = Instant::now();
        if self.pull_requests_loading.is_none() {
            self.pull_requests_loading = Some(prs::start_loading());
        }
    }

    /// Takes the result of the az run when it has arrived.
    fn check_pull_requests(&mut self) {
        let Some(receiver) = self.pull_requests_loading.as_ref() else {
            return;
        };
        let Ok(result) = receiver.try_recv() else {
            return;
        };
        self.pull_requests_loading = None;
        match result {
            Ok(pull_requests) => {
                self.pull_requests = pull_requests;
                self.pull_requests_error.clear();
            }
            Err(error) => self.pull_requests_error = error,
        }
    }

    fn show_pull_requests(&mut self) {
        if self.mode == Mode::PullRequests {
            self.reload_pull_requests();
        }
        self.mode = Mode::PullRequests;
        self.scroll = 0;
        self.react(Reaction::Talk);
    }

    fn on_tick(&mut self) {
        self.tick += 1;
        self.check_report_job();
        self.check_pull_requests();
        if self.last_pull_requests_load.elapsed() >= PULL_REQUESTS_RELOAD {
            self.reload_pull_requests();
        }
        let mut reaction_ticks = REACTION_TICKS;
        if self.reaction == Reaction::Dance {
            reaction_ticks = DANCE_TICKS;
        }
        if self.reaction != Reaction::None && self.tick - self.reaction_start >= reaction_ticks {
            self.reaction = Reaction::None;
        }
        if self.last_sessions_check.elapsed() >= SESSIONS_CHECK {
            self.check_sessions();
            self.last_sessions_check = Instant::now();
        }
        if self.last_files_reload.elapsed() >= FILES_RELOAD {
            self.reload_files();
            self.last_files_reload = Instant::now();
        }
        // "✔ x finished" is news only until the beaver sleeps; next to "Asleep" it reads as a contradiction.
        // Error notes stay: they still need attention.
        if self.is_note_good && !self.note.is_empty() && self.is_sleeping() {
            self.note.clear();
        }
        if self.last_joke_change.elapsed() >= NEW_JOKE {
            self.joke_index = next_index(JOKES.len(), self.joke_index);
            self.last_joke_change = Instant::now();
            if self.mode == Mode::Jokes {
                self.react(Reaction::Talk);
            }
        }
    }

    fn next_joke(&mut self) {
        self.mode = Mode::Jokes;
        self.joke_index = next_index(JOKES.len(), self.joke_index);
        self.last_joke_change = Instant::now();
        self.scroll = 0;
        self.react(Reaction::Laugh);
    }

    fn show_sessions(&mut self) {
        self.reload_files();
        if self.mode == Mode::Sessions {
            self.session_index += SESSIONS_PER_PAGE;
        } else {
            self.session_index = 0;
        }
        if self.session_index >= self.report.sessions.len() {
            self.session_index = 0;
        }
        self.mode = Mode::Sessions;
        self.scroll = 0;
        self.react(Reaction::Talk);
    }

    fn show_prompts(&mut self) {
        self.reload_files();
        if self.mode == Mode::Prompts {
            self.prompt_page += 1;
        } else {
            self.prompt_page = 0;
        }
        if self.prompt_page * PROMPTS_PER_PAGE >= self.prompts.len() {
            self.prompt_page = 0;
        }
        self.mode = Mode::Prompts;
        self.scroll = 0;
        self.react(Reaction::Talk);
    }

    /// "b": the previous page of sessions.
    fn previous_sessions(&mut self) {
        if self.mode != Mode::Sessions {
            return;
        }
        self.session_index = self.session_index.saturating_sub(SESSIONS_PER_PAGE);
        self.scroll = 0;
    }

    /// "n": newer prompts.
    fn newer_prompts(&mut self) {
        if self.mode != Mode::Prompts {
            return;
        }
        self.prompt_page = self.prompt_page.saturating_sub(1);
        self.scroll = 0;
    }

    /// Runs the typed search over all prompts and the sessions report.
    fn run_search(&mut self) {
        self.search_words = search::query_words(&self.search_query);
        self.reload_files();
        let all_prompts = match sources::load_all_prompts() {
            Ok(prompts) => {
                self.search_error.clear();
                prompts
            }
            Err(error) => {
                self.search_error = error;
                Vec::new()
            }
        };
        self.search_results = search::search(&self.search_words, &self.report, &all_prompts);
        self.mode = Mode::Search;
        self.scroll = 0;
        self.react(Reaction::Talk);
    }

    /// Keys while typing a search: letters go into the query, Enter searches, Esc stops typing.
    fn on_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => {
                self.is_typing_search = false;
                self.run_search();
            }
            KeyCode::Esc => self.is_typing_search = false,
            KeyCode::Backspace => {
                self.search_query.pop();
            }
            KeyCode::Char(c) => self.search_query.push(c),
            _ => {}
        }
    }

    fn on_key(&mut self, key: KeyEvent) {
        let is_ctrl_c = key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c');
        if is_ctrl_c {
            self.should_quit = true;
            return;
        }
        if self.is_typing_search {
            self.on_search_key(key);
            return;
        }
        match key.code {
            KeyCode::Char('/') => {
                self.is_typing_search = true;
                self.search_query.clear();
            }
            KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
            KeyCode::Char('j') => self.next_joke(),
            KeyCode::Char('s') => self.show_sessions(),
            KeyCode::Char('b') => self.previous_sessions(),
            KeyCode::Char('r') => self.show_prompts(),
            KeyCode::Char('n') => self.newer_prompts(),
            KeyCode::Char('R') => self.start_report(),
            KeyCode::Char('p') => self.show_pull_requests(),
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(10),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::Home => self.scroll = 0,
            _ => {}
        }
    }

    fn picture(&self) -> Canvas {
        let logs: Vec<PileLog> = self
            .running
            .iter()
            .map(|session| PileLog {
                is_busy: session.is_busy(),
                is_waiting: session.is_waiting(),
            })
            .collect();
        let input = FrameInput {
            tick: self.tick,
            reaction: self.reaction,
            reaction_age: self.tick - self.reaction_start,
            is_sleeping: self.is_sleeping(),
            is_exhausted: self.exhausted_until().is_some(),
            is_working: self.is_any_busy() || self.report_job.is_some(),
            is_waiting: self.is_any_waiting(),
            logs: &logs,
        };
        pixel_frame(&input)
    }

    /// The usage limits are the account's, the same for every session,
    /// so the newest values from any running session are shown once.
    fn newest_limits(&self) -> Option<&StatusDetails> {
        let mut newest: Option<&StatusDetails> = None;
        for session in &self.running {
            let Some(details) = self.details.get(&session.session_id) else {
                continue;
            };
            if details.five_hour_percent.is_none() && details.seven_day_percent.is_none() {
                continue;
            }
            let is_newer = match newest {
                Some(current) => details.updated_at > current.updated_at,
                None => true,
            };
            if is_newer {
                newest = Some(details);
            }
        }
        newest
    }

    fn total_cost(&self) -> f64 {
        let mut total = 0.0;
        for session in &self.running {
            if let Some(details) = self.details.get(&session.session_id) {
                total += details.cost_usd;
            }
        }
        total
    }

    /// The panel right of the beaver: what is happening, the usage limits and the cost.
    /// `width` is the space inside the panel's borders, so long PR titles can be cut to fit.
    fn usage_lines(&self, width: usize) -> Vec<Line<'static>> {
        let dim = Style::new().fg(Color::DarkGray);
        let status = self.status_line();
        let status_text = shorten(&status.to_string(), width);
        let mut lines = vec![Line::styled(status_text, status.style), Line::raw("")];

        match self.newest_limits() {
            None => lines.push(Line::styled("No usage data yet.", dim)),
            Some(limits) => {
                let rows = [
                    ("⏳ 5h  ", limits.five_hour_percent, limits.five_hour_resets_at),
                    ("📅 7d  ", limits.seven_day_percent, limits.seven_day_resets_at),
                ];
                for (label, percent, resets_at) in rows {
                    let Some(percent) = percent else {
                        continue;
                    };
                    let mut spans = vec![Span::raw(label)];
                    spans.extend(bar_spans(percent));
                    lines.push(Line::from(spans));
                    if let Some((when, left)) = resets_at.and_then(reset_parts) {
                        lines.push(Line::from(vec![
                            Span::raw("       "),
                            Span::raw(when),
                            Span::styled(format!(" · in {left}"), dim),
                        ]));
                    }
                }
            }
        }

        lines.push(Line::raw(""));
        lines.push(Line::from(vec![
            Span::raw("💰 "),
            Span::styled(format!("${:.2}", self.total_cost()), Style::new().add_modifier(Modifier::BOLD)),
            Span::styled(format!(" across {} sessions", self.running.len()), dim),
        ]));

        lines.push(Line::raw(""));
        match self.pull_requests.first() {
            Some(pull_request) => {
                let mut title_spans = vec![Span::raw("🔀 ")];
                title_spans.extend(pull_request_state(pull_request));
                let title_room = width.saturating_sub(Line::from(title_spans.clone()).width() + 1);
                title_spans.push(Span::raw(format!(" {}", shorten(&pull_request.title, title_room))));
                lines.push(Line::from(title_spans));
                let place = format!(
                    // No repo: the Sessions table already shows the folders, and the date is worth more.
                    "   {} → {} · {}",
                    pull_request.source_branch, pull_request.target_branch, pull_request.created
                );
                lines.push(Line::styled(shorten(&place, width), dim));
            }
            None if !self.pull_requests_error.is_empty() => {
                lines.push(Line::styled("🔀 PRs: Azure sign-in needed (press p)", Style::new().fg(Color::Red)));
            }
            None => lines.push(Line::styled("🔀 Loading your pull requests…", dim)),
        }
        lines
    }

    /// The running sessions as a table, top-down in the same order as the woodpile.
    /// Each session takes two lines:
    ///   ● name                    state   context bar  %
    ///     folder · branch         model   cost
    fn sessions_table(&self) -> Table<'static> {
        let dim = Style::new().fg(Color::DarkGray);

        let header = Row::new(vec![
            Cell::from(""),
            Cell::from("Session · folder · branch"),
            Cell::from("State"),
            Cell::from("Context · cost"),
        ])
        .style(dim.add_modifier(Modifier::BOLD));

        let piled: Vec<&RunningSession> = self.running.iter().take(MAX_PILE_LOGS).collect();
        let mut rows = Vec::new();
        for session in piled.iter().rev() {
            let mut state_color = Color::Gray;
            if session.is_busy() {
                state_color = BUSY_COLOR;
            }
            if session.is_waiting() {
                state_color = WAITING_COLOR;
            }
            let details = self.details.get(&session.session_id);

            // Column 2: the name, then where it runs.
            let name_line = Line::styled(session.name.clone(), Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD));
            let mut place_spans = vec![Span::styled(last_folder(&session.cwd), Style::new().fg(Color::Blue))];
            if !session.branch.is_empty() {
                place_spans.push(Span::styled(" · ", dim));
                place_spans.push(Span::styled(session.branch.clone(), Style::new().fg(Color::Green)));
            }
            let session_cell = Cell::from(Text::from(vec![name_line, Line::from(place_spans)]));

            // Column 3: the state, then the model and its effort.
            let state_line = Line::styled(session.status.clone(), Style::new().fg(state_color));
            let model_line = match details {
                Some(details) if !details.model.is_empty() => {
                    let mut spans = vec![Span::styled(details.model.clone(), Style::new().fg(Color::Magenta))];
                    if !details.effort.is_empty() {
                        spans.push(Span::styled(" · ", dim));
                        spans.push(Span::styled(details.effort.clone(), Style::new().fg(Color::Magenta)));
                    }
                    Line::from(spans)
                }
                Some(_) => Line::styled("—", dim),
                None => Line::styled("no status", dim),
            };
            let state_cell = Cell::from(Text::from(vec![state_line, model_line]));

            // Column 4: the context bar, then the cost.
            let context_line = match details.and_then(|details| details.context_percent) {
                Some(percent) => Line::from(bar_spans(percent)),
                None => Line::styled("—", dim),
            };
            let cost_line = match details {
                Some(details) => Line::from(format!("${:.2}", details.cost_usd)),
                None => Line::styled("—", dim),
            };
            let usage_cell = Cell::from(Text::from(vec![context_line, cost_line]));

            rows.push(
                Row::new(vec![
                    Cell::from(Span::styled("●", Style::new().fg(state_color))),
                    session_cell,
                    state_cell,
                    usage_cell,
                ])
                .height(2),
            );
        }

        let mut title = format!("Sessions · {} running", self.running.len());
        if self.running.len() > piled.len() {
            title = format!("{title} · {} more not shown", self.running.len() - piled.len());
        }
        // Fixed widths kept together on the left; a wide window leaves the space at the end.
        let widths = [
            Constraint::Length(1),
            Constraint::Max(48),
            // Wide enough for "Opus 5.5 · xhigh".
            Constraint::Length(16),
            Constraint::Length(15),
        ];
        Table::new(rows, widths)
            .flex(Flex::Start)
            .header(header)
            .column_spacing(2)
            .block(panel(&title))
    }

    fn status_line(&self) -> Line<'static> {
        if let Some(until) = self.exhausted_until() {
            let mut when = "later".to_string();
            if let Some((reset_time, _)) = reset_parts(until) {
                when = reset_time;
            }
            return Line::styled(format!("✖ Exhausted · back at {when}"), Style::new().fg(Color::Red));
        }
        let waiting: Vec<String> = self
            .running
            .iter()
            .filter(|session| session.is_waiting())
            .map(|session| session.name.clone())
            .collect();
        if !waiting.is_empty() {
            return Line::styled(format!("? Waiting for you: {}", waiting.join(", ")), Style::new().fg(WAITING_COLOR));
        }
        if self.report_job.is_some() {
            return Line::styled(
                format!("● Making a new sessions report… {}", elapsed_text(self.report_started)),
                Style::new().fg(Color::Yellow),
            );
        }
        let busy: Vec<String> = self
            .running
            .iter()
            .filter(|session| session.is_busy())
            .map(|session| session.name.clone())
            .collect();
        if !busy.is_empty() {
            return Line::styled(format!("● Working: {}", busy.join(", ")), Style::new().fg(Color::Yellow));
        }
        if self.is_sleeping() {
            return Line::styled(
                "z Asleep · idle 5m+",
                Style::new().fg(Color::DarkGray),
            );
        }
        Line::styled(
            format!("○ Watching {} sessions", self.running.len()),
            Style::new().fg(Color::DarkGray),
        )
    }

    fn speech_lines(&self) -> Vec<Line<'static>> {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        match self.mode {
            Mode::Jokes => vec![Line::raw(JOKES[self.joke_index % JOKES.len()])],
            Mode::Sessions => {
                if !self.report_error.is_empty() {
                    return vec![Line::styled(self.report_error.clone(), Style::new().fg(Color::Red))];
                }
                let total = self.report.sessions.len();
                let first = self.session_index;
                let page: Vec<_> = self.report.sessions.iter().skip(first).take(SESSIONS_PER_PAGE).collect();
                if page.is_empty() {
                    return vec![Line::raw("I don't know any sessions yet. Run /sessions-report in Claude.")];
                }
                let mut lines = vec![Line::styled(
                    format!(
                        "Your sessions ({}–{} of {}, report {}):",
                        first + 1,
                        first + page.len(),
                        total,
                        self.report.generated
                    ),
                    bold,
                )];
                for session in page {
                    let mut name = session.directory.clone();
                    if !session.title.is_empty() {
                        name = format!("{} · {}", session.title, session.directory);
                    }
                    let mut heading = vec![Span::styled(format!("{}. {}", session.number, name), bold)];
                    if session.has_credentials {
                        heading.push(Span::styled(" ⚠️ credentials", Style::new().fg(Color::Red)));
                    }
                    lines.push(Line::raw(""));
                    lines.push(Line::from(heading));
                    lines.push(Line::styled(session.when.clone(), dim));
                    lines.push(Line::raw(session.summary.clone()));
                    lines.push(Line::styled(session.resume_command(), Style::new().fg(Color::Cyan)));
                }
                lines
            }
            Mode::Prompts => {
                if !self.prompts_error.is_empty() {
                    return vec![Line::styled(self.prompts_error.clone(), Style::new().fg(Color::Red))];
                }
                let first = self.prompt_page * PROMPTS_PER_PAGE;
                let page: Vec<_> = self.prompts.iter().skip(first).take(PROMPTS_PER_PAGE).collect();
                if page.is_empty() {
                    return vec![Line::raw("I don't remember any prompts yet.")];
                }
                let mut lines = vec![Line::styled(
                    format!(
                        "Your last prompts ({}–{} of {}):",
                        first + 1,
                        first + page.len(),
                        self.prompts.len()
                    ),
                    bold,
                )];
                for (offset, prompt) in page.iter().enumerate() {
                    let short_id: String = prompt.session_id.chars().take(8).collect();
                    lines.push(Line::raw(""));
                    lines.push(Line::styled(
                        format!("{}. {} · {} · {}", first + offset + 1, prompt.when, prompt.project, short_id),
                        dim,
                    ));
                    lines.push(Line::raw(prompt.text.clone()));
                }
                lines
            }
            Mode::Search => self.search_lines(),
            Mode::PullRequests => self.pull_request_lines(),
        }
    }

    fn pull_request_lines(&self) -> Vec<Line<'static>> {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let mut lines = Vec::new();
        if !self.pull_requests_error.is_empty() {
            lines.push(Line::styled(self.pull_requests_error.clone(), Style::new().fg(Color::Red)));
            lines.push(Line::raw(""));
        }
        if self.pull_requests.is_empty() {
            if self.pull_requests_loading.is_some() {
                lines.push(Line::styled("Asking Azure DevOps for your pull requests…", dim));
            } else if self.pull_requests_error.is_empty() {
                lines.push(Line::raw("You have no pull requests yet."));
            }
            return lines;
        }
        let mut heading = format!("Your last {} pull requests (↑↓ to scroll):", self.pull_requests.len());
        if self.pull_requests_loading.is_some() {
            heading = format!("Your last {} pull requests (refreshing…):", self.pull_requests.len());
        }
        lines.push(Line::styled(heading, bold));
        for pull_request in &self.pull_requests {
            lines.push(Line::raw(""));
            let mut title_spans = pull_request_state(pull_request);
            title_spans.push(Span::styled(format!(" !{} ", pull_request.id), dim));
            title_spans.push(Span::styled(pull_request.title.clone(), bold));
            lines.push(Line::from(title_spans));

            let mut when = format!("opened {}", pull_request.created);
            if !pull_request.closed.is_empty() {
                when = format!("{when} · closed {}", pull_request.closed);
            }
            let mut votes = format!("{}/{} approved", pull_request.approvals, pull_request.reviewers);
            if pull_request.reviewers == 0 {
                votes = "no reviewers".to_string();
            }
            if pull_request.waiting_for_author > 0 {
                votes = format!("{votes} · {} waiting for you", pull_request.waiting_for_author);
            }
            if pull_request.rejections > 0 {
                votes = format!("{votes} · {} rejected", pull_request.rejections);
            }
            lines.push(Line::from(vec![
                Span::styled(pull_request.repo.clone(), Style::new().fg(Color::Blue)),
                Span::styled(" · ", dim),
                Span::styled(pull_request.source_branch.clone(), Style::new().fg(Color::Green)),
                Span::styled(" → ", dim),
                Span::styled(pull_request.target_branch.clone(), Style::new().fg(Color::Green)),
                Span::styled(format!(" · {when} · {votes}"), dim),
            ]));
            if !pull_request.url.is_empty() {
                lines.push(Line::styled(pull_request.url.clone(), Style::new().fg(Color::Cyan)));
            }
        }
        lines
    }

    fn search_lines(&self) -> Vec<Line<'static>> {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        let dim = Style::new().fg(Color::DarkGray);
        let found = Style::new().fg(Color::Black).bg(Color::Yellow);
        if !self.search_error.is_empty() {
            return vec![Line::styled(self.search_error.clone(), Style::new().fg(Color::Red))];
        }
        let results = &self.search_results;
        let total = results.session_matches + results.prompt_matches;
        if total == 0 {
            return vec![Line::raw(format!("Nothing found for “{}”.", self.search_query))];
        }
        let mut summary = format!(
            "“{}”: {} sessions, {} prompts",
            self.search_query, results.session_matches, results.prompt_matches
        );
        if total > results.hits.len() {
            summary = format!("{summary} (showing the first {})", results.hits.len());
        }
        let mut lines = vec![Line::styled(summary, bold)];
        for hit in &results.hits {
            lines.push(Line::raw(""));
            let heading_style = match hit.kind {
                search::HitKind::Session => Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                search::HitKind::Prompt => dim,
            };
            lines.push(Line::styled(hit.heading.clone(), heading_style));
            let mut text_spans = Vec::new();
            for (piece, is_match) in search::highlight(&hit.text, &self.search_words) {
                if is_match {
                    text_spans.push(Span::styled(piece, found));
                } else {
                    text_spans.push(Span::raw(piece));
                }
            }
            lines.push(Line::from(text_spans));
            if !hit.resume_command.is_empty() {
                lines.push(Line::styled(hit.resume_command.clone(), Style::new().fg(Color::Cyan)));
            }
        }
        lines
    }

    /// The key hints. When they do not fit in `width`, only the key caps are shown.
    fn keys_line(&self, width: usize) -> Line<'static> {
        let key = Style::new().fg(Color::Black).bg(Color::Gray);
        if self.is_typing_search {
            return Line::from(vec![
                Span::styled(" / ", Style::new().fg(Color::Black).bg(Color::Yellow)),
                Span::raw(format!(" {}", self.search_query)),
                Span::styled("█", Style::new().fg(Color::Yellow)),
                Span::styled("   Enter search · Esc cancel", Style::new().fg(Color::DarkGray)),
            ]);
        }
        let mut hints: Vec<(&str, &str)> = Vec::new();
        hints.push(("/", "search"));
        hints.push(("j", "joke"));
        if self.mode == Mode::Sessions {
            hints.push(("s", "next sessions"));
        } else {
            hints.push(("s", "sessions"));
        }
        if self.mode == Mode::Sessions && self.session_index > 0 {
            hints.push(("b", "back"));
        }
        if self.mode == Mode::Prompts {
            hints.push(("r", "older prompts"));
        } else {
            hints.push(("r", "prompts"));
        }
        if self.mode == Mode::PullRequests {
            hints.push(("p", "refresh PRs"));
        } else {
            hints.push(("p", "PRs"));
        }
        hints.push(("R", "new report"));
        if self.mode == Mode::Prompts && self.prompt_page > 0 {
            hints.push(("n", "newer"));
        }
        hints.push(("↑↓", "scroll"));
        hints.push(("q", "quit"));

        // Too wide: first leave out the hints everyone knows (quit, then scroll, the last two),
        // and only then fall back to the key caps without labels.
        let mut shown = hints.len();
        let fewest_with_labels = hints.len().saturating_sub(2);
        while shown >= fewest_with_labels {
            let mut spans = Vec::new();
            for (cap, label) in &hints[..shown] {
                spans.push(Span::styled(format!(" {cap} "), key));
                spans.push(Span::raw(format!(" {label}  ")));
            }
            let line = Line::from(spans);
            if line.width() <= width {
                return line;
            }
            if shown == 0 {
                break;
            }
            shown -= 1;
        }

        let mut caps_only = Vec::new();
        for (cap, _) in &hints {
            caps_only.push(Span::styled(format!(" {cap} "), key));
            caps_only.push(Span::raw(" "));
        }
        Line::from(caps_only)
    }

    fn draw(&self, frame: &mut Frame) {
        let has_note = !self.note.is_empty();
        let shown_sessions = self.running.len().min(MAX_PILE_LOGS) as u16;
        // Rows: two lines per session, a header row and the two borders.
        let mut sessions_height = shown_sessions * 2 + 3;
        if !self.running_error.is_empty() {
            sessions_height = 3;
        }
        let [top_area, sessions_area, note_area, speech_area, keys_area] = Layout::vertical([
            Constraint::Length(CELL_ROWS as u16 + 1),
            Constraint::Length(sessions_height),
            Constraint::Length(if has_note { 1 } else { 0 }),
            Constraint::Min(5),
            Constraint::Length(1),
        ])
        .areas(frame.area());

        // The beaver and its woodpile on the left, the usage panel beside it.
        let [picture_area, usage_area] =
            Layout::horizontal([Constraint::Length(PIXEL_WIDTH as u16 + 2), Constraint::Min(30)]).areas(top_area);
        let picture_inner = Rect {
            x: picture_area.x + 1,
            y: picture_area.y,
            width: picture_area.width.saturating_sub(1),
            height: picture_area.height,
        };
        frame.render_widget(PixelPicture { canvas: self.picture() }, picture_inner);
        let usage_inner_width = usage_area.width.saturating_sub(2) as usize;
        frame.render_widget(Paragraph::new(self.usage_lines(usage_inner_width)).block(panel("Usage")), usage_area);

        if self.running_error.is_empty() {
            frame.render_widget(self.sessions_table(), sessions_area);
        } else {
            let error = Line::styled(self.running_error.clone(), Style::new().fg(Color::Red));
            frame.render_widget(Paragraph::new(error).block(panel("Sessions")), sessions_area);
        }

        if has_note {
            let color = if self.is_note_good { GOOD_COLOR } else { Color::Red };
            let note = Line::styled(format!(" {}", self.note), Style::new().fg(color));
            frame.render_widget(Paragraph::new(note), note_area);
        }

        let speech = Paragraph::new(self.speech_lines())
            .wrap(Wrap { trim: false })
            .scroll((self.scroll, 0))
            .block(panel("💬 Beaver says"));
        frame.render_widget(speech, speech_area);
        frame.render_widget(Paragraph::new(self.keys_line(keys_area.width as usize)), keys_area);
    }
}

/// Draws the canvas with half blocks: two pixels per terminal cell.
struct PixelPicture {
    canvas: Canvas,
}

impl Widget for PixelPicture {
    fn render(self, area: Rect, buf: &mut Buffer) {
        for row in 0..CELL_ROWS {
            if row as u16 >= area.height {
                break;
            }
            for x in 0..PIXEL_WIDTH {
                if x as u16 >= area.width {
                    break;
                }
                let top = self.canvas[row * 2][x].and_then(color_of);
                let bottom = self.canvas[row * 2 + 1][x].and_then(color_of);
                let Some(cell) = buf.cell_mut((area.x + x as u16, area.y + row as u16)) else {
                    continue;
                };
                match (top, bottom) {
                    (Some((r1, g1, b1)), Some((r2, g2, b2))) => {
                        cell.set_symbol("▀");
                        cell.set_fg(Color::Rgb(r1, g1, b1));
                        cell.set_bg(Color::Rgb(r2, g2, b2));
                    }
                    (Some((r, g, b)), None) => {
                        cell.set_symbol("▀");
                        cell.set_fg(Color::Rgb(r, g, b));
                        cell.set_bg(Color::Reset);
                    }
                    (None, Some((r, g, b))) => {
                        cell.set_symbol("▄");
                        cell.set_fg(Color::Rgb(r, g, b));
                        cell.set_bg(Color::Reset);
                    }
                    (None, None) => {}
                }
            }
        }
    }
}

fn run(terminal: &mut DefaultTerminal) -> io::Result<()> {
    let mut app = App::new();
    let mut last_tick = Instant::now();
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        let timeout = TICK.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    app.on_key(key);
                }
            }
        }
        if app.should_quit {
            return Ok(());
        }
        if last_tick.elapsed() >= TICK {
            app.on_tick();
            last_tick = Instant::now();
        }
    }
}

fn main() -> io::Result<()> {
    let mut terminal = ratatui::init();
    let result = run(&mut terminal);
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn a_session_finishes_also_after_waiting_for_the_user() {
        assert!(has_finished(Some("busy"), "idle"));
        // busy → waiting (a question or permission) → idle is a finish too.
        assert!(has_finished(Some("waiting"), "idle"));
        assert!(!has_finished(Some("busy"), "waiting"));
        assert!(!has_finished(Some("idle"), "idle"));
        assert!(!has_finished(None, "idle"));
    }

    #[test]
    fn exhausted_only_at_the_limit_and_until_the_reset() {
        let now = 1_000_000;
        let mut limits = StatusDetails {
            five_hour_percent: Some(100.0),
            five_hour_resets_at: Some(now + 600),
            seven_day_percent: Some(40.0),
            seven_day_resets_at: Some(now + 90_000),
            ..StatusDetails::default()
        };
        assert_eq!(exhausted_until(&limits, now), Some(now + 600));

        // The reset time has passed, but no session has redrawn its status line yet.
        assert_eq!(exhausted_until(&limits, now + 601), None);

        limits.five_hour_percent = Some(99.0);
        assert_eq!(exhausted_until(&limits, now), None);

        // Both at the limit: back only when the later one resets.
        limits.five_hour_percent = Some(100.0);
        limits.seven_day_percent = Some(100.0);
        assert_eq!(exhausted_until(&limits, now), Some(now + 90_000));
    }

    #[test]
    fn shorten_keeps_short_text_and_cuts_long_text() {
        assert_eq!(shorten("abc", 5), "abc");
        assert_eq!(shorten("abcdef", 5), "abcd…");
        assert_eq!(shorten("abcdef", 0), "");
    }

    #[test]
    fn keys_line_drops_labels_when_too_narrow() {
        let app = App::new();
        let wide = app.keys_line(200);
        assert!(wide.to_string().contains("search"));
        let full_width = wide.width();
        let a_bit_short = app.keys_line(full_width - 1).to_string();
        assert!(a_bit_short.contains("search"), "{a_bit_short}");
        assert!(!a_bit_short.contains("quit"), "{a_bit_short}");
        let narrow = app.keys_line(60);
        assert!(!narrow.to_string().contains("search"));
        assert!(narrow.to_string().contains(" q "));
    }

    /// Prints one frame with your real data: `cargo test preview -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn preview() {
        let mut app = App::new();
        // Wait up to 20 seconds for the pull requests from az.
        for _ in 0..200 {
            app.check_pull_requests();
            if app.pull_requests_loading.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if std::env::var("PREVIEW_MODE").as_deref() == Ok("prs") {
            app.mode = Mode::PullRequests;
        }
        let mut terminal = Terminal::new(TestBackend::new(
            std::env::var("PREVIEW_WIDTH").ok().and_then(|w| w.parse().ok()).unwrap_or(110),
            44,
        )).expect("test terminal");
        terminal.draw(|frame| app.draw(frame)).expect("draw");
        let buffer = terminal.backend().buffer();
        for y in 0..buffer.area.height {
            let mut line = String::new();
            for x in 0..buffer.area.width {
                line.push_str(buffer[(x, y)].symbol());
            }
            println!("{}", line.trim_end());
        }
    }
}
