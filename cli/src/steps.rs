//! Step files (`.steps`): the parser, the linter and the interpreter that plays one file over one DeviceBridge
//! connection. Moved from the game repo's Tools/devbridge (release/1.0.4) and extended: events, account, type, key,
//! screencap verbs, a failure bundle on every failed row, per-run variable overrides (lanes run in threads, so the
//! process environment cannot carry them), and an optional nickname watcher for fresh accounts.

use crate::device::{join_str, ok, render, render_state, round1, s, Bridge, GATE_WARNING};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::cell::RefCell;
use std::io::Write;

thread_local! {
    /// Where this thread's run output goes: a lane's row log in the suite runner, the terminal otherwise.
    static SINK: RefCell<Option<fs::File>> = const { RefCell::new(None) };
}

/// Sends this thread's step output to a file (None: back to stdout).
pub fn set_sink(f: Option<fs::File>) {
    SINK.with(|s| *s.borrow_mut() = f);
}

pub fn emit(line: String) {
    SINK.with(|s| match s.borrow_mut().as_mut() {
        Some(f) => {
            let _ = writeln!(f, "{line}");
        }
        None => println!("{line}"),
    })
}

thread_local! {
    /// The live status of this thread's lane (suite runner): the row and the step now running, for `lanes view`.
    static STATUS: RefCell<Option<std::sync::Arc<std::sync::Mutex<Value>>>> = const { RefCell::new(None) };
}

pub fn set_status(h: Option<std::sync::Arc<std::sync::Mutex<Value>>>) {
    STATUS.with(|s| *s.borrow_mut() = h);
}

pub fn note_status(key: &str, value: &str) {
    STATUS.with(|s| {
        if let Some(h) = s.borrow().as_ref() {
            if let Ok(mut v) = h.lock() {
                v[key] = json!(value);
            }
        }
    })
}

macro_rules! say {
    ($($a:tt)*) => { emit(format!($($a)*)) };
}

// =====================================================================================================================
// Step files: `devbridge run FILE`
// =====================================================================================================================

/// The step verbs `run` knows (exec_inner), for `lint`.
pub const STEP_VERBS: &[&str] = &[
    "tap", "tap?", "wait", "expect", "if", "unless", "repeat", "call", "needs", "require", "sleep", "mark", "shot", "shots3",
    "note", "fail", "skip", "sounds", "fault", "state", "texts", "clickables", "ping", "log", "kill", "launch", "home", "back",
    "resume", "net", "install", "echo", "cheat", "devmatch", "gacha", "single", "lang", "inventory", "hero", "style", "pick", "reset", "ui",
    "dump", "check", "let", "allow_error", "events", "account", "type", "key", "screencap",
];

/// The verb a step really runs: `if C then X`, `unless C then X` and `repeat N X` lead to X.
pub fn inner_verb(words: &[String]) -> Option<(&str, &[String])> {
    match words.first().map(String::as_str)? {
        "if" | "unless" => {
            let then = words.iter().position(|x| x == "then")?;
            let rest = &words[then + 1..];
            inner_verb(rest).or(Some(("", rest)))
        }
        "repeat" if words.len() > 2 => inner_verb(&words[2..]),
        v => Some((v, words)),
    }
}

/// What `lint` found in one step file.
#[derive(Debug, Default)]
pub struct Lint {
    pub rows: Vec<String>,
    pub defs: usize,
    pub problems: Vec<String>,
}

/// Checks a step file without a device: unknown verbs, calls without a def, rows not closed, if without then,
/// duplicate row ids.
pub fn lint(file: &Path) -> Result<Lint, String> {
    let mut defs = HashMap::new();
    let mut vars = HashMap::new();
    let steps = load(file, &mut defs, &mut vars, &HashMap::new())?;
    let mut l = Lint { defs: defs.len(), ..Default::default() };
    let mut open: Option<String> = None;
    let all: Vec<&Step> = steps.iter().chain(defs.values().flatten()).collect();
    for st in &all {
        let w = &st.words;
        if w[0] == "row" {
            continue;
        }
        let words: &[String] = if w[0] == "finally" { &w[1..] } else { &w[..] };
        match inner_verb(words) {
            Some((v, rest)) => {
                if !STEP_VERBS.contains(&v) {
                    l.problems.push(format!("{}:{}: unknown step '{}'", st.file, st.line, if v.is_empty() { "(nothing after then)" } else { v }));
                }
                if v == "call" && !rest.get(1).map_or(false, |n| defs.contains_key(n)) {
                    l.problems.push(format!("{}:{}: call of an undefined def '{}'", st.file, st.line, rest.get(1).cloned().unwrap_or_default()));
                }
            }
            None => l.problems.push(format!("{}:{}: if/unless without then", st.file, st.line)),
        }
    }
    for st in &steps {
        if st.words[0] == "row" {
            if st.words.get(1).map(String::as_str) == Some("end") {
                if open.take().is_none() {
                    l.problems.push(format!("{}:{}: row end without a row", st.file, st.line));
                }
            } else {
                let id = st.words.get(1).cloned().unwrap_or_default();
                if let Some(prev) = open.replace(id.clone()) {
                    l.problems.push(format!("{}:{}: row {prev} not closed before the next row", st.file, st.line));
                }
                if l.rows.iter().any(|r| r.eq_ignore_ascii_case(&id)) {
                    l.problems.push(format!("{}:{}: row {id} defined twice", st.file, st.line));
                }
                l.rows.push(id);
            }
        }
    }
    if let Some(id) = open {
        l.problems.push(format!("row {id} not closed at the end of the file"));
    }
    Ok(l)
}

/// `lint FILE`: prints the problems and a summary line; exit 0 clean, 1 problems, 2 unreadable.
pub fn lint_file(file: &str) -> i32 {
    match lint(Path::new(file)) {
        Ok(l) => {
            for p in &l.problems {
                say!("{p}");
            }
            say!("lint {file}: {} rows, {} defs, {} problems", l.rows.len(), l.defs, l.problems.len());
            if l.problems.is_empty() { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("lint: {e}");
            2
        }
    }
}

/// One step line, tokenized ("double quoted" tokens keep their spaces).
#[derive(Clone)]
pub struct Step {
    file: String,
    line: usize,
    words: Vec<String>,
    raw: String,
}

/// `!COND` is the negation of one condition (host side). `!A & B` and `!A | B` are refused: ambiguous.
pub fn split_negation(cond: &str) -> Result<(bool, &str), String> {
    let c = cond.trim();
    match c.strip_prefix('!') {
        Some(rest) => {
            let rest = rest.trim();
            if rest.contains(" & ") || rest.contains(" | ") {
                Err(format!("'{cond}': ! negates one condition only (no & or |)"))
            } else {
                Ok((true, rest))
            }
        }
        None => Ok((false, c)),
    }
}

/// What a row has changed on the device and not yet put back.
#[derive(Default, Clone, Debug)]
pub struct Tracker {
    net_off: bool,
    faulted: bool,
    homed: bool,
}

impl Tracker {
    /// Before a step runs: things it may leave changed even when it fails halfway.
    pub fn before(&mut self, w: &[String]) {
        match w.first().map(String::as_str) {
            Some("net") if w.get(1).map(String::as_str) != Some("on") => self.net_off = true,
            Some("home") => self.homed = true,
            Some("fault") if !fault_clears(&w[1..]) => self.faulted = true,
            _ => {}
        }
    }

    /// After a step succeeded: things it put back.
    pub fn after(&mut self, w: &[String]) {
        match w.first().map(String::as_str) {
            Some("net") if w.get(1).map(String::as_str) == Some("on") => self.net_off = false,
            Some("resume") | Some("launch") => self.homed = false,
            Some("fault") if fault_clears(&w[1..]) => self.faulted = false,
            // a new process: faults are gone, the app is in front (the network setting stays)
            Some("kill") => {
                self.faulted = false;
                self.homed = false;
            }
            _ => {}
        }
    }

    /// The steps the row end must run, in order.
    pub fn cleanup(&self) -> Vec<&'static str> {
        let mut v = vec![];
        if self.net_off {
            v.push("net on");
        }
        if self.homed {
            v.push("resume");
        }
        if self.faulted {
            v.push("fault off");
        }
        v
    }
}

/// "3", "2.5" or "3s": seconds.
pub fn parse_seconds(x: &str) -> Option<f64> {
    let t = x.strip_suffix('s').filter(|r| r.chars().next().map_or(false, |c| c.is_ascii_digit())).unwrap_or(x);
    t.parse().ok()
}

/// At a row end: leave the match when the menu shows the active-match block (the next row must start clean).
/// In a match (not the menu) nothing is done: ensure_match and start_match of the next row take it from there.
pub fn leave_needed(state: &Value) -> bool {
    ok(state) && state["menu"].as_bool() == Some(true) && state["menu_block"].as_bool() == Some(true)
}

pub fn fault_clears(spec: &[String]) -> bool {
    let s = spec.join(" ");
    let s = s.trim();
    s.is_empty() || s == "off" || s == "clear" || s == "none"
}

pub enum Halt {
    Fail(String),
    NotRun(String),
    /// `skip`: the row ran but could not be checked (NOT RUN in the report); unlike NotRun it is cleaned up and gated.
    Skip(String),
}

pub struct RowState {
    id: String,
    title: String,
    started: Instant,
    mark: i64,
    notes: Vec<String>,
    vision: Vec<String>,
    shots: Vec<String>,
    halted: Option<Halt>,
    track: Tracker,
    finally: Vec<Step>,
    /// Every machine check of the row (expect, check, wait), passed or not, for the JSON report.
    assertions: Vec<Value>,
    /// `dump` answers (one game state object each), for the JSON report.
    dumps: Vec<Value>,
    /// Expected error substrings allowed by the row's error gate (still written to log.txt).
    allow_errors: Vec<String>,
}

/// One finished row, as RESULTS.md, the JSON report and the JUnit file give it.
pub struct RowResult {
    id: String,
    title: String,
    status: String,
    secs: f64,
    errors: i64,
    note: String,
    shots: Vec<String>,
    vision: Vec<String>,
    assertions: Vec<Value>,
    dumps: Vec<Value>,
    log: Vec<String>,
}

pub struct Runner<'a> {
    b: &'a mut Bridge,
    out: PathBuf,
    defs: HashMap<String, Vec<Step>>,
    vars: HashMap<String, String>,
    rows_wanted: Option<Vec<String>>,
    results: Vec<RowResult>,
    row: Option<RowState>,
    file: String,
    serial: Option<String>,
    logcat: Option<PathBuf>,
}

pub fn tokenize(line: &str) -> Vec<String> {
    let mut words = vec![];
    let mut cur = String::new();
    let mut quoted = false;
    let mut had = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                had = true;
            }
            ' ' | '\t' if !quoted => {
                if had || !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                    had = false;
                }
            }
            _ => cur.push(ch),
        }
    }
    if had || !cur.is_empty() {
        words.push(cur);
    }
    words
}

/// Reads a step file: comments (#), `include FILE`, `def NAME` ... `end` blocks; everything else is a step.
pub fn load(path: &Path, defs: &mut HashMap<String, Vec<Step>>, vars: &mut HashMap<String, String>, overrides: &HashMap<String, String>) -> Result<Vec<Step>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut steps = vec![];
    let mut def: Option<(String, Vec<Step>)> = None;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words = tokenize(line);
        let step = Step { file: path.file_name().unwrap_or_default().to_string_lossy().into(), line: n + 1, words: words.clone(), raw: line.into() };
        match words[0].as_str() {
            "include" => {
                let inc = path.parent().unwrap_or(Path::new(".")).join(&words[1]);
                let more = load(&inc, defs, vars, overrides)?;
                steps.extend(more);
            }
            "set" if words.len() >= 3 => {
                // set NAME VALUE: a default that the run's overrides (a scenario's env) or the environment replace.
                let v = overrides.get(&words[1]).cloned()
                    .or_else(|| std::env::var(&words[1]).ok().filter(|v| !v.is_empty()))
                    .unwrap_or_else(|| words[2].clone());
                vars.insert(words[1].clone(), v);
            }
            "def" => def = Some((words[1].clone(), vec![])),
            "end" if def.is_some() => {
                let (name, body) = def.take().unwrap();
                defs.insert(name, body);
            }
            _ => match def.as_mut() {
                Some((_, body)) => body.push(step),
                None => steps.push(step),
            },
        }
    }
    Ok(steps)
}

/// Options of one step-file run.
#[derive(Default, Clone)]
pub struct RunOpts {
    pub out: Option<String>,
    pub rows: Option<String>,
    pub report: Option<String>,
    pub junit: Option<String>,
    /// The lane's logcat file: its last lines go into the failure bundle.
    pub logcat: Option<String>,
    /// `set NAME DEFAULT` overrides for this run (a scenario's env), ahead of the process environment.
    pub env: Vec<(String, String)>,
    /// Fill and confirm the fresh-account nickname screen whenever it shows, with this nickname.
    pub watch_nickname: Option<String>,
}

/// `run FILE`: the exit code (0 no FAIL, 1 a FAIL, 2 unreadable file).
pub fn run_file(b: &mut Bridge, file: &str, o: &RunOpts) -> i32 {
    match run(b, file, o) {
        Ok(doc) => if doc["fail"].as_u64().unwrap_or(0) > 0 { 1 } else { 0 },
        Err(e) => {
            eprintln!("run: {e}");
            if e.starts_with("outside a row") { 1 } else { 2 }
        }
    }
}

/// Plays a step file (the rows asked for) and returns the JSON report (also written to --report when given).
pub fn run(b: &mut Bridge, file: &str, o: &RunOpts) -> Result<Value, String> {
    let mut defs = HashMap::new();
    let mut vars = HashMap::new();
    let overrides: HashMap<String, String> = o.env.iter().cloned().collect();
    let steps = load(Path::new(file), &mut defs, &mut vars, &overrides)?;
    let out = PathBuf::from(o.out.as_deref().unwrap_or("devbridge_out"));
    let _ = fs::create_dir_all(&out);
    let out = fs::canonicalize(&out).unwrap_or(out);
    let serial = b.serial.clone();
    let rows = o.rows.as_deref();
    let watcher = o.watch_nickname.clone().filter(|_| b.adb).map(|nick| NicknameWatcher::start(b.serial.clone(), b.port, nick));
    let mut r = Runner {
        b,
        out,
        defs,
        vars,
        rows_wanted: rows.map(|r| r.split(',').map(|x| x.trim().to_uppercase()).filter(|x| !x.is_empty()).collect()),
        results: vec![],
        row: None,
        file: file.to_string(),
        serial,
        logcat: o.logcat.clone().map(PathBuf::from),
    };
    say!("run {file} -> {}", r.out.display());
    let t0 = Instant::now();
    let mut skipping = false;
    for step in &steps {
        let w0 = step.words[0].as_str();
        if w0 == "row" {
            if step.words.get(1).map(String::as_str) == Some("end") {
                if !skipping {
                    r.end_row();
                }
                skipping = false;
                continue;
            }
            let id = step.words.get(1).cloned().unwrap_or_default().to_uppercase();
            if let Some(w) = &r.rows_wanted {
                if !w.contains(&id) {
                    skipping = true;
                    continue;
                }
            }
            r.begin_row(id, step.words.get(2).cloned().unwrap_or_default());
            continue;
        }
        if skipping {
            continue;
        }
        if w0 == "finally" {
            // registered even when the row already failed: it runs at the row end
            if let Some(row) = r.row.as_mut() {
                row.finally.push(Step { file: step.file.clone(), line: step.line, words: step.words[1..].to_vec(), raw: step.raw.clone() });
            }
            continue;
        }
        if r.row.as_ref().map_or(false, |row| row.halted.is_some()) {
            continue; // the row already failed: skip to its end
        }
        if let Err(h) = r.exec(step, 0) {
            match r.row.as_mut() {
                Some(row) => row.halted = Some(h),
                None => {
                    let msg = match h {
                        Halt::Fail(m) | Halt::NotRun(m) | Halt::Skip(m) => m,
                    };
                    if let Some(w) = watcher {
                        w.stop();
                    }
                    return Err(format!("outside a row: {}:{}: {msg}", step.file, step.line));
                }
            }
        }
    }
    if r.row.is_some() {
        r.end_row();
    }
    if let Some(w) = &r.rows_wanted {
        // a row asked for that the file does not have is a mistake in the shard list: say so, do not pass silently
        for id in w.clone() {
            if !r.results.iter().any(|x| x.id == id) {
                say!("{id:<4} NOT RUN      0s  no row {id} in {file}");
                r.results.push(RowResult { id: id.clone(), title: String::new(), status: "NOT RUN".into(), secs: 0.0, errors: 0, note: format!("no row {id} in {file}"), shots: vec![], vision: vec![], assertions: vec![], dumps: vec![], log: vec![] });
            }
        }
    }
    let total = t0.elapsed().as_secs_f64();
    if let Some(w) = watcher {
        w.stop();
    }
    r.write_report(total);
    let doc = r.json_doc(total);
    if let Some(p) = &o.report {
        write_json_file(Path::new(p), &doc);
    }
    if let Some(p) = &o.junit {
        r.write_junit(Path::new(p), total);
    }
    Ok(doc)
}

fn write_json_file(path: &Path, doc: &Value) {
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    match fs::write(path, serde_json::to_string_pretty(doc).unwrap_or_default()) {
        Ok(()) => say!("json: {}", path.display()),
        Err(e) => eprintln!("run: cannot write {}: {e}", path.display()),
    }
}

/// Fresh accounts open the nickname screen at a moment no step file can predict (the 1.0.4 suite's `Lane.dismiss_nickname`):
/// a second connection checks the state every second and fills it in. Stopped at the end of the run.
pub struct NicknameWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

pub const NICKNAME_VIEW: &str = "Nickname Enter View";

/// Does a state answer show the nickname screen (in `popups` or `open`).
pub fn nickname_showing(st: &Value) -> bool {
    if !ok(st) {
        return false;
    }
    let mut text = join_str(&st["popups"], " ");
    text.push(' ');
    text.push_str(&join_str(&st["open"], " "));
    if let Some(p) = st["popups"].as_str() {
        text.push_str(p);
    }
    text.contains(NICKNAME_VIEW)
}

impl NicknameWatcher {
    pub fn start(serial: Option<String>, port: u16, nick: String) -> NicknameWatcher {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let handle = std::thread::spawn(move || {
            let mut b = Bridge::new(serial, Some(port));
            b.forwarded = true; // the lane's own connection set up the forward
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(1)); // a poll on purpose: the screen has no event the host can wait on
                let st = b.ask(json!({"cmd": "state"}), 5.0);
                if !nickname_showing(&st) {
                    continue;
                }
                say!("    watcher: nickname screen, filling in {nick}");
                b.tap("InputField (TMP)", 2.0);
                std::thread::sleep(Duration::from_millis(500));
                let _ = b.type_text(&nick);
                std::thread::sleep(Duration::from_millis(500));
                let _ = b.key("key", "66");
                std::thread::sleep(Duration::from_millis(500));
                b.tap("Confirm Button", 2.0);
                std::thread::sleep(Duration::from_secs(1));
            }
            b.close();
        });
        NicknameWatcher { stop, handle: Some(handle) }
    }

    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl<'a> Runner<'a> {
    pub fn begin_row(&mut self, id: String, title: String) {
        note_status("row", &id);
        let mark = self.b.ask(json!({"cmd": "log_mark"}), 10.0)["mark"].as_i64().unwrap_or(-1);
        let _ = fs::create_dir_all(self.out.join(&id));
        let halted = if mark < 0 && !self.b.adb { Some(Halt::NotRun("bridge unreachable (Play mode or the app not running)".into())) } else { None };
        say!("{id:<4} ...      {title}");
        self.row = Some(RowState { id, title, started: Instant::now(), mark: mark.max(0), notes: vec![], vision: vec![], shots: vec![], halted, track: Tracker::default(), finally: vec![], assertions: vec![], dumps: vec![], allow_errors: vec![] });
    }

    pub fn end_row(&mut self) {
        let Some(mut row) = self.row.take() else { return };
        let mut result = "PASS".to_string();
        let mut note = String::new();
        match &row.halted {
            Some(Halt::NotRun(m)) | Some(Halt::Skip(m)) => {
                result = "NOT RUN".into();
                note = m.clone();
            }
            Some(Halt::Fail(m)) => {
                result = "FAIL".into();
                note = m.clone();
                self.row = Some(row);
                let _ = self.shot("fail", None);
                self.failure_bundle(&note);
                row = self.row.take().unwrap();
            }
            None => {}
        }
        if !matches!(row.halted, Some(Halt::NotRun(_))) {
            self.row = Some(row);
            self.cleanup();
            row = self.row.take().unwrap();
        }
        let mut errors = 0;
        let mut log = vec![];
        if !matches!(row.halted, Some(Halt::NotRun(_))) {
            match self.gate(row.mark, &row.allow_errors) {
                Ok((n, lines)) => {
                    errors = n;
                    log = lines.iter().take(20).cloned().collect();
                    let _ = fs::write(self.out.join(&row.id).join("log.txt"), lines.join("\n") + "\n");
                    if n > 0 && result != "FAIL" {
                        result = "FAIL".into();
                        note = format!("{n} errors in the log: {}", lines.iter().take(3).map(|l| l.chars().take(90).collect::<String>()).collect::<Vec<_>>().join("; "));
                    }
                }
                Err(e) => note.push_str(&format!(" (log gate unavailable: {e})")),
            }
        }
        if result == "PASS" {
            note = row.notes.join("; ");
        }
        if !row.vision.is_empty() {
            note.push_str(&format!(" | vision: {}", row.vision.join("; ")));
        }
        let secs = row.started.elapsed().as_secs_f64();
        say!("{:<4} {:<8} {:>5.0}s  {}", row.id, result, secs, note.trim());
        self.results.push(RowResult {
            id: row.id,
            title: row.title,
            status: result,
            secs,
            errors,
            note: note.trim().to_string(),
            shots: row.shots,
            vision: row.vision,
            assertions: row.assertions,
            dumps: row.dumps,
            log,
        });
    }

    /// Always at a row end (pass, fail or abort): the `finally` steps, then whatever the row left changed.
    pub fn cleanup(&mut self) {
        let fin = self.row.as_ref().map(|r| r.finally.clone()).unwrap_or_default();
        for step in &fin {
            say!("    cleanup: finally {}", step.words.join(" "));
            if let Err(Halt::Fail(m) | Halt::NotRun(m) | Halt::Skip(m)) = self.exec(step, 0) {
                say!("    cleanup failed: {m}");
            }
        }
        let left = self.row.as_ref().map(|r| r.track.cleanup()).unwrap_or_default();
        for act in left {
            say!("    cleanup: {act}");
            let r = match act {
                "net on" => self.b.net(true).map(|_| ()),
                "resume" => self.b.resume().map(|_| ()),
                _ => {
                    let a = self.b.ask(json!({"cmd": "fault", "spec": "off"}), 10.0);
                    if ok(&a) { Ok(()) } else { Err(s(&a, "error").to_string()) }
                }
            };
            match r {
                Ok(()) => {
                    if let Some(row) = self.row.as_mut() {
                        match act {
                            "net on" => row.track.net_off = false,
                            "resume" => row.track.homed = false,
                            _ => row.track.faulted = false,
                        }
                    }
                }
                Err(e) => say!("    cleanup failed ({act}): {e}"),
            }
        }
        self.leave_match();
    }

    /// Menu with the active-match block at the row end: run the scenarios' `leave_match` (common.steps), at most ~15 s.
    /// A failure is printed and ignored.
    pub fn leave_match(&mut self) {
        let Some(body) = self.defs.get("leave_match").cloned() else { return };
        let state = self.b.ask(json!({"cmd": "state"}), 5.0);
        if !leave_needed(&state) {
            return;
        }
        say!("    cleanup: leave match");
        let t0 = Instant::now();
        for st in &body {
            if t0.elapsed().as_secs_f64() > 15.0 {
                say!("    cleanup failed (leave match): over 15 s");
                return;
            }
            if let Err(Halt::Fail(m) | Halt::NotRun(m) | Halt::Skip(m)) = self.exec(st, 1) {
                say!("    cleanup failed (leave match): {m}");
                return;
            }
        }
    }

    /// Errors + exceptions + the gate warnings since the mark; the lines for log.txt.
    pub fn gate(&mut self, mark: i64, allowed: &[String]) -> Result<(i64, Vec<String>), String> {
        let a = self.b.raw(&json!({"cmd": "log", "since": mark, "warnings": true, "max": 200}), 10.0)?;
        if !ok(&a) {
            return Err(s(&a, "error").to_string());
        }
        let mut count = a["errors"].as_i64().unwrap_or(0) + a["exceptions"].as_i64().unwrap_or(0);
        let mut lines = vec![];
        for e in a["entries"].as_array().cloned().unwrap_or_default() {
            let etype = s(&e, "type");
            let msg = s(&e, "msg");
            let warning = etype == "Warning";
            let is_allowed = etype == "Error" && allowed.iter().any(|p| msg.contains(p.as_str()));
            if is_allowed {
                count = (count - e["count"].as_i64().unwrap_or(0)).max(0);
            }
            if warning && msg.contains(GATE_WARNING) {
                count += e["count"].as_i64().unwrap_or(0);
            }
            if !warning || msg.contains(GATE_WARNING) {
                let tag = if is_allowed { " [allowed]" } else { "" };
                lines.push(format!("{}x {} @{}s{}: {}\n    at {}", e["count"], etype, e["t"], tag, msg, s(&e, "stack")));
            }
        }
        Ok((count, lines))
    }

    pub fn shot(&mut self, name: &str, vision: Option<String>) -> Result<(), Halt> {
        let Some(row) = self.row.as_ref() else { return Ok(()) };
        let rel = format!("{}/{name}.png", row.id);
        let a = self.b.shot(&self.out.join(&rel));
        let row = self.row.as_mut().unwrap();
        if ok(&a) {
            row.shots.push(rel);
            if let Some(v) = vision {
                row.vision.push(format!("{name}.png: {v}"));
            }
        } else {
            row.notes.push(format!("shot {name} failed: {}", s(&a, "error")));
        }
        Ok(())
    }

    pub fn note(&mut self, text: String) {
        say!("    {text}");
        if let Some(row) = self.row.as_mut() {
            row.notes.push(text);
        }
    }

    pub fn subst(&self, w: &str) -> String {
        let mut out = w.to_string();
        let mut keys: Vec<&String> = self.vars.keys().collect();
        keys.sort_by_key(|k| std::cmp::Reverse(k.len())); // $HP0 before $HP
        for k in keys {
            out = out.replace(&format!("${k}"), &self.vars[k]);
        }
        out
    }

    /// Records one machine check of the row (for the JSON report).
    pub fn assertion(&mut self, step: &str, pass: bool, detail: String) {
        if let Some(row) = self.row.as_mut() {
            row.assertions.push(json!({"step": step, "pass": pass, "detail": detail}));
        }
    }

    /// A game verb of the fast smoke: the answer, or the failure with the game's reason (and near matches).
    pub fn game(&mut self, req: Value, timeout_s: f64, at: &str) -> Result<Value, Halt> {
        let cmd = req["cmd"].as_str().unwrap_or("?").to_string();
        let t = Instant::now();
        let a = self.b.ask(req, timeout_s);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if ok(&a) {
            say!("    {}", render(&cmd, &a, ms));
            return Ok(a);
        }
        let near = if a["near"].is_array() { format!("; near: {}", join_str(&a["near"], ", ")) } else { String::new() };
        let covered = if a["covered_by"].is_array() { format!("; covered by: {}", join_str(&a["covered_by"], ", ")) } else { String::new() };
        Err(Halt::Fail(format!("{cmd}: {}{near}{covered} ({at})", s(&a, "error"))))
    }

    pub fn exec(&mut self, step: &Step, depth: usize) -> Result<(), Halt> {
        let w: Vec<String> = step.words.iter().map(|x| self.subst(x)).collect();
        if let Some(row) = self.row.as_mut() {
            row.track.before(&w);
        }
        let r = self.exec_inner(step, depth);
        if r.is_ok() {
            if let Some(row) = self.row.as_mut() {
                row.track.after(&w);
            }
        }
        r
    }

    pub fn exec_inner(&mut self, step: &Step, depth: usize) -> Result<(), Halt> {
        if depth > 20 {
            return Err(Halt::Fail("call depth over 20".into()));
        }
        let w: Vec<String> = step.words.iter().map(|x| self.subst(x)).collect();
        note_status("step", &step.raw);
        let at = format!("{}:{}", step.file, step.line);
        let fail = |m: String| Halt::Fail(format!("{m} ({at})"));
        let numeric_tail = |w: &[String]| -> (String, Option<f64>) {
            match w.last().and_then(|x| parse_seconds(x)) {
                Some(n) if w.len() > 1 => (w[..w.len() - 1].join(" "), Some(n)),
                _ => (w.join(" "), None),
            }
        };
        let dev = |r: Result<Value, String>| r.map(|_| ()).map_err(|e| Halt::Fail(e));
        match w[0].as_str() {
            "tap" | "tap?" => {
                // tap "A" ["B" ...] [WAIT]: the first label that can be tapped; WAIT default 3 s (tap? 0 s, never fails)
                let optional = w[0] == "tap?";
                let (_, n) = numeric_tail(&w[1..]);
                let labels: Vec<&String> = if n.is_some() { w[1..w.len() - 1].iter().collect() } else { w[1..].iter().collect() };
                let wait_s = n.unwrap_or(if optional { 0.0 } else { 3.0 });
                let mut last = Value::Null;
                for label in &labels {
                    last = self.b.tap(label, wait_s);
                    if ok(&last) {
                        return Ok(());
                    }
                }
                if optional {
                    return Ok(());
                }
                Err(fail(format!("tap {}: {}{}", labels.iter().map(|l| format!("\"{l}\"")).collect::<Vec<_>>().join(" / "), s(&last, "error"),
                    if last["near"].is_array() { format!("; near: {}", join_str(&last["near"], ", ")) } else { String::new() })))
            }
            "wait" => {
                let (cond, n) = numeric_tail(&w[1..]);
                if cond.trim_start().starts_with('!') {
                    return Err(fail("wait does not take !COND (device side); use expect !COND".into()));
                }
                let a = self.b.wait(&cond, n.unwrap_or(30.0));
                if ok(&a) {
                    if a["waited_s"].as_f64().unwrap_or(0.0) >= 1.0 {
                        say!("    {} after {} s", cond, a["waited_s"]);
                    }
                    self.assertion(&format!("wait {cond}"), true, format!("after {} s", a["waited_s"]));
                    return Ok(());
                }
                let st = &a["state"];
                let why = format!("'{cond}' not true in {} s: {}", n.unwrap_or(30.0), if st.is_object() { render_state(st) } else { s(&a, "error").into() });
                self.assertion(&format!("wait {cond}"), false, why.clone());
                Err(fail(why))
            }
            "expect" => {
                if w.get(1).map(String::as_str) == Some("errors") {
                    let max: i64 = w.get(2).and_then(|x| x.parse().ok()).unwrap_or(0);
                    let mark = self.row.as_ref().map_or(0, |r| r.mark);
                    let allowed = self.row.as_ref().map(|r| r.allow_errors.clone()).unwrap_or_default();
                    let (n, lines) = self.gate(mark, &allowed).map_err(|e| fail(e))?;
                    self.assertion(&format!("expect errors {max}"), n <= max, format!("{n} errors"));
                    return if n <= max { Ok(()) } else { Err(fail(format!("{n} errors since the row began: {}", lines.first().cloned().unwrap_or_default()))) };
                }
                let cond = w[1..].join(" ");
                split_negation(&cond).map_err(|e| fail(e))?;
                if self.b.holds(&cond) {
                    self.assertion(&format!("expect {cond}"), true, String::new());
                    Ok(())
                } else {
                    let st = self.b.ask(json!({"cmd": "state"}), 10.0);
                    let why = format!("expected '{cond}': {}", render_state(&st));
                    self.assertion(&format!("expect {cond}"), false, why.clone());
                    Err(fail(why))
                }
            }
            "if" | "unless" => {
                // if COND then STEP...   (COND words up to `then`)
                let then = w.iter().position(|x| x == "then").ok_or_else(|| fail("if without then".into()))?;
                let cond = w[1..then].join(" ");
                split_negation(&cond).map_err(|e| fail(e))?;
                if self.b.holds(&cond) == (w[0] == "if") {
                    let inner = Step { file: step.file.clone(), line: step.line, words: step.words[then + 1..].to_vec(), raw: step.raw.clone() };
                    return self.exec(&inner, depth + 1);
                }
                Ok(())
            }
            "repeat" => {
                let n: usize = w.get(1).and_then(|x| x.parse().ok()).unwrap_or(1);
                let inner = Step { file: step.file.clone(), line: step.line, words: step.words[2..].to_vec(), raw: step.raw.clone() };
                for _ in 0..n {
                    self.exec(&inner, depth + 1)?;
                }
                Ok(())
            }
            "call" => {
                let body = self.defs.get(&w[1]).cloned().ok_or_else(|| fail(format!("no def {}", w[1])))?;
                for s in &body {
                    self.exec(s, depth + 1)?;
                }
                Ok(())
            }
            "needs" => {
                if w.get(1).map(String::as_str) == Some("adb") && !self.b.adb {
                    return Err(Halt::NotRun("written, not run here: needs a device (adb)".into()));
                }
                Ok(())
            }
            "require" => {
                // require ROWS...: PASS if every listed row that ran passed, NOT RUN if none ran.
                let ran: Vec<_> = self.results.iter().filter(|r| w[1..].contains(&r.id) && r.status != "NOT RUN").collect();
                if ran.is_empty() {
                    return Err(Halt::NotRun(format!("none of {} ran", w[1..].join(","))));
                }
                let failed: Vec<_> = ran.iter().filter(|r| r.status == "FAIL").map(|r| r.id.clone()).collect();
                if failed.is_empty() {
                    self.note(format!("checked at the end of {}", ran.iter().map(|r| r.id.clone()).collect::<Vec<_>>().join(", ")));
                    Ok(())
                } else {
                    Err(fail(format!("failed in {}", failed.join(", "))))
                }
            }
            "sleep" => {
                // Only where real time is the thing under test (an outage of N s, the server stop wait).
                let n: f64 = w.get(1).and_then(|x| x.parse().ok()).unwrap_or(1.0);
                std::thread::sleep(Duration::from_secs_f64(n));
                Ok(())
            }
            "mark" => {
                let m = self.b.ask(json!({"cmd": "log_mark"}), 10.0)["mark"].as_i64().unwrap_or(0);
                if let Some(row) = self.row.as_mut() {
                    row.mark = m;
                }
                Ok(())
            }
            "shot" => self.shot(&w[1], w.get(2).cloned()),
            "shots3" => {
                // three shots one second apart (what the player sees in the first 3 s)
                for k in 0..3 {
                    let t = Instant::now();
                    self.shot(&format!("{}_{k}", w[1]), if k == 0 { w.get(2).cloned() } else { None })?;
                    if k < 2 {
                        std::thread::sleep(Duration::from_secs_f64((1.0 - t.elapsed().as_secs_f64()).max(0.0)));
                    }
                }
                Ok(())
            }
            "note" => {
                let st = self.b.ask(json!({"cmd": "state"}), 10.0);
                let text = w[1..].join(" ").replace("{state}", &render_state(&st));
                self.note(text);
                Ok(())
            }
            "allow_error" => {
                let pat = w[1..].join(" ");
                if !pat.is_empty() {
                    if let Some(row) = self.row.as_mut() {
                        row.allow_errors.push(pat);
                    }
                }
                Ok(())
            }
            "fail" => Err(fail(w[1..].join(" "))),
            // skip TEXT: the row cannot be checked this run (e.g. the random offer never had the artifact): NOT RUN, not PASS
            "skip" => Err(Halt::Skip(format!("not verified: {}", w[1..].join(" ")))),
            "sounds" => {
                let clear = w.get(1).map(String::as_str) == Some("clear");
                let a = self.b.ask(json!({"cmd": "sounds", "clear": clear}), 10.0);
                if !ok(&a) {
                    return Err(fail(s(&a, "error").into()));
                }
                if !clear {
                    say!("{}", render("sounds", &a, 0.0));
                }
                Ok(())
            }
            "fault" => {
                let a = self.b.ask(json!({"cmd": "fault", "spec": w[1..].join(" ")}), 10.0);
                if ok(&a) { Ok(()) } else { Err(fail(s(&a, "error").into())) }
            }
            "state" | "texts" | "clickables" | "ping" | "log" => {
                let t = Instant::now();
                let a = self.b.ask(json!({"cmd": w[0], "warnings": true}), 10.0);
                say!("{}", render(&w[0], &a, t.elapsed().as_secs_f64() * 1000.0));
                Ok(())
            }
            "kill" => dev(self.b.kill(w.get(1).map(String::as_str) == Some("soft"))),
            "launch" => {
                let r = self.b.launch(w.get(1).and_then(|x| x.parse().ok()).unwrap_or(90.0));
                // the log mark belongs to the killed process: start a new one in the new process
                if r.is_ok() {
                    if let Some(row) = self.row.as_mut() {
                        row.mark = 0;
                    }
                }
                dev(r)
            }
            "home" => dev(self.b.key("home", "KEYCODE_HOME")),
            "back" => dev(self.b.key("back", "KEYCODE_BACK")),
            "resume" => dev(self.b.resume()),
            "net" => dev(self.b.net_mode(w.get(1).map(String::as_str).unwrap_or("off"))),
            "install" => dev(self.b.install(&w[1])),
            // ---- fast smoke verbs (game side: DeviceBridgeSmoke) -----------------------------------------------------------
            "cheat" => self.game(json!({"cmd": "cheat", "name": w[1..].join(" ")}), 10.0, &at).map(|_| ()),
            "devmatch" => {
                let v: f64 = w.get(2).and_then(|x| x.parse().ok()).unwrap_or(1.0);
                self.game(json!({"cmd": "devmatch", "op": w.get(1).cloned().unwrap_or_default(), "value": v}), 10.0, &at).map(|_| ())
            }
            "gacha" => self.game(json!({"cmd": "gacha", "command": w[1..].join(" ")}), 70.0, &at).map(|_| ()),
            "single" => self.game(json!({"cmd": "single"}), 10.0, &at).map(|_| ()),
            "lang" => self.game(json!({"cmd": "lang", "code": w.get(1).cloned().unwrap_or_default()}), 25.0, &at).map(|_| ()),
            "inventory" => self.game(json!({"cmd": "inventory", "what": w.get(1).cloned().unwrap_or_else(|| "open".into())}), 10.0, &at).map(|_| ()),
            "hero" => self.game(json!({"cmd": "hero", "which": w.get(1).cloned().unwrap_or_default()}), 10.0, &at).map(|_| ()),
            "style" => self.game(json!({"cmd": "style", "which": w.get(1).cloned().unwrap_or_default()}), 10.0, &at).map(|_| ()),
            "pick" => self.game(json!({"cmd": "pick", "kind": w.get(1).cloned().unwrap_or_default(), "which": w.get(2).cloned().unwrap_or_else(|| "first".into())}), 10.0, &at).map(|_| ()),
            "reset" => self.game(json!({"cmd": "reset"}), 10.0, &at).map(|_| ()),
            "ui" => self.game(json!({"cmd": "ui", "target": w[1..].join(" ")}), 10.0, &at).map(|_| ()),
            "dump" => {
                let a = self.game(json!({"cmd": "dump"}), 10.0, &at)?;
                if let Some(row) = self.row.as_mut() {
                    row.dumps.push(a["dump"].clone());
                }
                Ok(())
            }
            "check" => {
                // check NAME: a named proxy check (check:NAME), failing with what it compared
                let name = w[1..].join(" ");
                let a = self.game(json!({"cmd": "check", "name": name}), 10.0, &at)?;
                let pass = a["pass"].as_bool().unwrap_or(false);
                let detail = s(&a, "detail").to_string();
                self.assertion(&format!("check {name}"), pass, detail.clone());
                if pass {
                    Ok(())
                } else {
                    Err(fail(format!("check {name}: {detail}")))
                }
            }
            "let" => {
                // let NAME KEY [OP NUMBER]: a dump value (optionally * / + - a number) into $NAME for later steps
                let name = w.get(1).cloned().ok_or_else(|| fail("let NAME KEY [OP NUMBER]".into()))?;
                let key = w.get(2).cloned().ok_or_else(|| fail("let NAME KEY [OP NUMBER]".into()))?;
                let a = self.game(json!({"cmd": "dump"}), 10.0, &at)?;
                let v = &a["dump"][&key];
                if v.is_null() {
                    return Err(fail(format!("let {name}: no '{key}' in the dump now")));
                }
                // then pairs of OP NUMBER, left to right: let HALF hp / 2 + 0.5
                let value = match v.as_f64() {
                    Some(mut x) => {
                        let mut k = 3;
                        while k < w.len() {
                            let n: f64 = w.get(k + 1).and_then(|t| t.parse().ok()).ok_or_else(|| fail(format!("let {name}: '{}' needs a number after it", w[k])))?;
                            x = match w[k].as_str() {
                                "*" => x * n,
                                "/" => x / n,
                                "+" => x + n,
                                "-" => x - n,
                                op => return Err(fail(format!("let: operator '{op}' (one of * / + -)"))),
                            };
                            k += 2;
                        }
                        format!("{}", (x * 1000.0).round() / 1000.0)
                    }
                    None => v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()),
                };
                say!("    let {name} = {value}");
                self.vars.insert(name, value);
                Ok(())
            }
            "events" => {
                // events [NAME]: the analytics events since the row's marker, printed (expect/wait event:... assert them)
                let a = self.b.events(None, w.get(1).map(String::as_str), 50, false);
                if !ok(&a) {
                    return Err(fail(s(&a, "error").into()));
                }
                for e in a["events"].as_array().cloned().unwrap_or_default() {
                    say!("    event #{} {} {}", e["seq"], s(&e, "name"), e["props"]);
                }
                Ok(())
            }
            "account" => {
                // account state|reset_first_launch|wipe_session; wipe_session waits for the restarted app
                let action = w.get(1).cloned().unwrap_or_else(|| "state".into());
                let a = self.b.account(&action, 120.0);
                let tag = format!("{}_account_state.json", action);
                if let Some(row) = self.row.as_ref() {
                    let _ = fs::write(self.out.join(&row.id).join(&tag), serde_json::to_string_pretty(&a).unwrap_or_default());
                }
                if action == "wipe_session" {
                    if let Some(row) = self.row.as_mut() {
                        row.mark = 0; // a new process: its log starts again
                    }
                }
                if ok(&a) { Ok(()) } else { Err(fail(format!("account {action}: {}", s(&a, "error")))) }
            }
            "type" => dev(self.b.type_text(&w[1..].join(" "))),
            "key" => {
                let k = w.get(1).cloned().unwrap_or_default();
                let k = if k.starts_with("KEYCODE_") || k.parse::<u32>().is_ok() { k } else { format!("KEYCODE_{}", k.to_uppercase()) };
                dev(self.b.key("key", &k))
            }
            "screencap" => {
                let Some(row) = self.row.as_ref() else { return Ok(()) };
                let rel = format!("{}/{}.png", row.id, w.get(1).cloned().unwrap_or_else(|| "screen".into()));
                let r = self.b.screencap(&self.out.join(&rel));
                if r.is_ok() {
                    if let Some(row) = self.row.as_mut() {
                        row.shots.push(rel);
                    }
                }
                dev(r)
            }
            "finally" => Err(fail("finally is only valid directly in a row".into())),
            "echo" => {
                say!("    {}", w[1..].join(" "));
                Ok(())
            }
            other => Err(fail(format!("unknown step '{other}'"))),
        }
    }

    pub fn write_report(&self, total_s: f64) {
        let mut md = String::from("# devbridge run\n\n| Row | What | Result | Seconds | Log errors | Note | Screenshots |\n|---|---|---|---|---|---|---|\n");
        for r in &self.results {
            md.push_str(&format!("| {} | {} | {} | {:.0} | {} | {} | {} |\n", r.id, r.title, r.status, r.secs, r.errors, r.note.replace('|', "/"), r.shots.join(", ")));
        }
        md.push_str(&format!("\nTotal: {:.1} min. Per-row error lists: <ROW>/log.txt.\n", total_s / 60.0));
        let path = self.out.join("RESULTS.md");
        let _ = fs::write(&path, md);
        say!("report: {} (total {:.1} min)", path.display(), total_s / 60.0);
    }

    /// The machine-readable result: one object per row (id, status, wall_s, shots, errors, assertions, log excerpt).
    pub fn json_doc(&self, total_s: f64) -> Value {
        let rows: Vec<Value> = self
            .results
            .iter()
            .map(|r| {
                json!({
                    "id": r.id, "title": r.title, "status": r.status, "wall_s": round1(r.secs), "errors": r.errors,
                    "note": r.note, "shots": r.shots.iter().map(|x| self.out.join(x).to_string_lossy().to_string()).collect::<Vec<_>>(),
                    "vision": r.vision, "assertions": r.assertions, "dumps": r.dumps, "log_excerpt": r.log,
                })
            })
            .collect();
        let count = |st: &str| self.results.iter().filter(|r| r.status == st).count();
        json!({
            "tool": "unity-bridge device run", "file": self.file, "serial": self.serial, "out": self.out.to_string_lossy(),
            "total_s": round1(total_s), "pass": count("PASS"), "fail": count("FAIL"), "not_run": count("NOT RUN"), "rows": rows,
        })
    }

    /// A failed row: everything needed to see why without a rerun (fail_bundle.json next to fail.png): the state,
    /// what can be tapped, the visible texts, the game log since the row's mark and the last lines of the lane's logcat.
    fn failure_bundle(&mut self, why: &str) {
        let Some(row) = self.row.as_ref() else { return };
        let dir = self.out.join(&row.id);
        let mark = row.mark;
        let state = self.b.ask(json!({"cmd": "state"}), 5.0);
        let clickables = self.b.ask(json!({"cmd": "clickables"}), 5.0);
        let texts = self.b.ask(json!({"cmd": "texts"}), 5.0);
        let log = self.b.ask(json!({"cmd": "log", "since": mark, "warnings": true, "max": 25}), 5.0);
        let from_file: Vec<String> = self.logcat.as_ref().and_then(|p| fs::read(p).ok())
            .map(|bytes| {
                let text = String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(64 * 1024)..]).to_string();
                let lines: Vec<String> = text.lines().map(str::to_string).collect();
                lines[lines.len().saturating_sub(25)..].to_vec()
            })
            .unwrap_or_default();
        // no --logcat file (standalone `device run`), or it is empty: ask the device for the last lines
        let logcat_tail = if from_file.is_empty() { self.b.logcat_tail(25) } else { from_file };
        let doc = json!({"failed": why, "state": state, "clickables": clickables["clickables"], "texts": texts["texts"],
            "game_log": log["entries"], "logcat_tail": logcat_tail});
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("fail_bundle.json"), serde_json::to_string_pretty(&doc).unwrap_or_default());
        if ok(&state) {
            say!("    state: {}", render_state(&state));
        }
        let names: Vec<String> = clickables["clickables"].as_array().map(|a| a.iter().take(12)
            .map(|c| { let l = s(c, "label"); let n = s(c, "path").rsplit('/').next().unwrap_or("").to_string(); if l.is_empty() { n } else { format!("{n} \"{l}\"") } })
            .collect()).unwrap_or_default();
        if !names.is_empty() {
            say!("    tappable: {}", names.join(", "));
        }
        say!("    bundle: {}/fail_bundle.json", dir.display());
    }

    /// JUnit XML: one testcase per row (FAIL = failure, NOT RUN = skipped).
    pub fn write_junit(&self, path: &Path, total_s: f64) {
        let esc = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
        let fails = self.results.iter().filter(|r| r.status == "FAIL").count();
        let skips = self.results.iter().filter(|r| r.status == "NOT RUN").count();
        let mut x = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuite name=\"{}\" tests=\"{}\" failures=\"{fails}\" skipped=\"{skips}\" time=\"{total_s:.1}\">\n",
            esc(&self.file), self.results.len()
        );
        for r in &self.results {
            x.push_str(&format!("  <testcase classname=\"smoke\" name=\"{} {}\" time=\"{:.1}\">", esc(&r.id), esc(&r.title), r.secs));
            match r.status.as_str() {
                "FAIL" => x.push_str(&format!("<failure message=\"{}\"/>", esc(&r.note))),
                "NOT RUN" => x.push_str(&format!("<skipped message=\"{}\"/>", esc(&r.note))),
                _ => {}
            }
            x.push_str("</testcase>\n");
        }
        x.push_str("</testsuite>\n");
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let _ = fs::write(path, x);
        say!("junit: {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn w(s: &str) -> Vec<String> {
        tokenize(s)
    }

    /// Run a row's steps through the tracker; a failure at `fail_at` (index) ends the row there.
    pub fn row(steps: &[&str], fail_at: Option<usize>) -> Tracker {
        let mut t = Tracker::default();
        for (i, s) in steps.iter().enumerate() {
            let words = w(s);
            t.before(&words);
            if Some(i) == fail_at {
                break;
            }
            t.after(&words);
        }
        t
    }

    #[test]
    pub fn failure_after_net_off_cleans_up_net_on() {
        let t = row(&["net off", "wait tier:3 45", "expect phase:Shopping", "net on"], Some(2));
        assert_eq!(t.cleanup(), vec!["net on"]);
    }

    #[test]
    pub fn nothing_to_clean_when_restored() {
        let t = row(&["net off", "net on", "home", "resume", "fault offline-for:35", "fault off"], None);
        assert!(t.cleanup().is_empty());
    }

    #[test]
    pub fn home_and_fault_are_cleaned() {
        let t = row(&["fault drop-silent", "home", "sleep 20"], Some(2));
        assert_eq!(t.cleanup(), vec!["resume", "fault off"]);
    }

    #[test]
    pub fn kill_drops_faults_and_home_but_not_net() {
        let t = row(&["net off", "fault drop-silent", "home", "kill"], None);
        assert_eq!(t.cleanup(), vec!["net on"]);
    }

    #[test]
    pub fn failed_net_on_still_needs_cleanup() {
        let t = row(&["net off", "net on"], Some(1));
        assert_eq!(t.cleanup(), vec!["net on"]);
    }

    #[test]
    pub fn negation() {
        assert_eq!(split_negation("!phase:Battle"), Ok((true, "phase:Battle")));
        assert_eq!(split_negation("phase:Battle"), Ok((false, "phase:Battle")));
        assert!(split_negation("!phase:Battle & tier:3").is_err());
    }

    #[test]
    pub fn leave_only_on_menu_with_block() {
        let st = |menu: bool, block: bool| json!({"ok": true, "menu": menu, "menu_block": block});
        assert!(leave_needed(&st(true, true)));
        assert!(!leave_needed(&st(true, false)));
        assert!(!leave_needed(&st(false, true))); // in a match: the next row's ensure_match / start_match handles it
        assert!(!leave_needed(&json!({"ok": false, "error": "unreachable"})));
    }

    #[test]
    pub fn longest_variable_first() {
        let mut b = Bridge { port: 1, device_port: 1, adb: false, serial: None, package: String::new(), activity: String::new(), forwarded: false, conn: None };
        let mut vars = HashMap::new();
        vars.insert("HP".to_string(), "10".to_string());
        vars.insert("HP0".to_string(), "20".to_string());
        let r = Runner { b: &mut b, out: PathBuf::new(), defs: HashMap::new(), vars, rows_wanted: None, results: vec![], row: None, file: String::new(), serial: None, logcat: None };
        assert_eq!(r.subst("v:hp<=$HP0"), "v:hp<=20");
        assert_eq!(r.subst("v:hp<=$HP"), "v:hp<=10");
    }

    #[test]
    pub fn seconds_with_suffix() {
        assert_eq!(parse_seconds("3s"), Some(3.0));
        assert_eq!(parse_seconds("2.5"), Some(2.5));
        assert_eq!(parse_seconds("sound"), None);
        assert_eq!(parse_seconds("s"), None);
    }
}

#[cfg(test)]
mod lint_tests {
    use super::*;

    fn file(d: &crate::testutil::TempDir, name: &str, body: &str) -> PathBuf {
        let p = d.path().join(name);
        fs::write(&p, body).unwrap();
        p
    }

    #[test]
    fn tokenizer_keeps_quoted_words() {
        assert_eq!(tokenize("tap \"Leave game\" Confirm 5"), vec!["tap", "Leave game", "Confirm", "5"]);
        assert_eq!(tokenize("note \"\""), vec!["note", ""]);
    }

    #[test]
    fn lint_finds_each_kind_of_problem() {
        let d = crate::testutil::TempDir::new("lint");
        file(&d, "lib.steps", "def ok\n  tap \"A\"\nend\n");
        let p = file(&d, "bad.steps", "include lib.steps\nrow A1 \"t\"\n  call ok\n  call missing\n  fly away\n  if phase:menu tap X\n  unless popup:on then\nrow B1 \"u\"\nrow end\nrow end\nrow A1 \"again\"\n  events\n  account state\n  type \"QA L1\"\n  key ENTER\n  screencap s\n");
        let l = lint(&p).unwrap();
        let all = l.problems.join("\n");
        for want in ["undefined def 'missing'", "unknown step 'fly'", "if/unless without then", "unknown step '(nothing after then)'",
            "row A1 not closed before the next row", "row end without a row", "row A1 defined twice", "row A1 not closed at the end"] {
            assert!(all.contains(want), "missing '{want}' in:\n{all}");
        }
        assert_eq!(l.rows, vec!["A1", "B1", "A1"]);
        assert_eq!(l.defs, 1);
        // the new verbs are known
        assert!(!all.contains("'events'") && !all.contains("'account'") && !all.contains("'type'") && !all.contains("'key'") && !all.contains("'screencap'"));
    }

    #[test]
    fn clean_file_and_overrides() {
        let d = crate::testutil::TempDir::new("lint");
        let p = file(&d, "good.steps", "set HERO KNIGHT\nrow R1 \"x\"\n  hero $HERO\n  finally net on\nrow end\n");
        let l = lint(&p).unwrap();
        assert!(l.problems.is_empty(), "{:?}", l.problems);
        let (mut defs, mut vars) = (HashMap::new(), HashMap::new());
        let mut o = HashMap::new();
        o.insert("HERO".to_string(), "WIZARD".to_string());
        load(&p, &mut defs, &mut vars, &o).unwrap();
        assert_eq!(vars["HERO"], "WIZARD");
        load(&p, &mut defs, &mut vars, &HashMap::new()).unwrap();
        assert_eq!(vars["HERO"], std::env::var("HERO").unwrap_or_else(|_| "KNIGHT".into()));
    }

    #[test]
    fn release_suite_lints_clean() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../suites/release-104");
        let mut n = 0;
        for e in fs::read_dir(&dir).unwrap().flatten() {
            if e.path().extension().map_or(false, |x| x == "steps") {
                let l = lint(&e.path()).unwrap();
                assert!(l.problems.is_empty(), "{}: {:?}", e.path().display(), l.problems);
                n += l.rows.len();
            }
        }
        assert_eq!(n, 63); // 3 + 11 + 3 + 20 + 14 + 2 + 2 + 8
    }

    #[test]
    fn nickname_screen_detection() {
        assert!(nickname_showing(&json!({"ok": true, "popups": ["Nickname Enter View(Clone)"]})));
        assert!(nickname_showing(&json!({"ok": true, "open": ["Nickname Enter View"]})));
        assert!(!nickname_showing(&json!({"ok": true, "popups": ["Shop View"]})));
        assert!(!nickname_showing(&json!({"ok": false})));
    }
}
