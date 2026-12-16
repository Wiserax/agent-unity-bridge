//! unity-bridge: the command line of Agent-Unity Bridge. Agents drive one open, visible Unity editor with it.
//!
//! The client writes a command file into <project>/AgentBridge/inbox, the editor side (the package in unity/)
//! runs it inside the open editor and writes <project>/AgentBridge/outbox/<id>.json. Files survive domain
//! reloads and editor restarts, so nothing is lost while Unity is busy. See README.md and docs/COMMANDS.md.

mod device;
#[cfg(test)]
mod testutil;
mod project;
mod steps;
mod suite;
mod v2;
mod validate;
mod view;

use serde_json::{json, Map, Value};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const EXIT_NOT_RUNNING: i32 = 3;
const EXIT_TIMEOUT: i32 = 4;
/// How often the client looks for the result file. The editor ticks every 100 ms, so 10 ms adds nothing visible.
const POLL: Duration = Duration::from_millis(10);

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(sig: i32, handler: usize) -> usize;
}

extern "C" fn on_sigint(_sig: i32) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

struct Paths {
    project: String,
    unity_app: String,
    hold_if_running: Vec<String>,
    remind_in: Vec<String>,
    inbox: PathBuf,
    outbox: PathBuf,
    current: PathBuf,
    heartbeat: PathBuf,
}

impl Paths {
    /// A first guess without refusals (for logging a usage error): the environment, the folder, the config default.
    fn new() -> Paths {
        let env = |key: &str| std::env::var(key).ok().filter(|s| !s.is_empty());
        let project = env("UNITY_BRIDGE_PROJECT").or_else(project_around_cwd).or_else(|| config_value("project")).unwrap_or_default();
        Paths::for_project(project)
    }

    fn for_project(project: String) -> Paths {
        let env = |key: &str| std::env::var(key).ok().filter(|s| !s.is_empty());
        let config = config_json();
        let from_config = |key: &str| config.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        let unity_app = env("UNITY_BRIDGE_APP").or_else(|| from_config("unityApp")).unwrap_or_else(|| {
            let version = fs::read_to_string(Path::new(&project).join("ProjectSettings/ProjectVersion.txt"))
                .ok()
                .and_then(|text| text.lines().find_map(|l| l.strip_prefix("m_EditorVersion:").map(|v| v.trim().to_string())))
                .unwrap_or_default();
            if cfg!(target_os = "macos") {
                format!("/Applications/Unity/Hub/Editor/{version}/Unity.app")
            } else {
                // Linux (Unity Hub layout): the folder that holds the `Unity` binary and `Data`.
                format!("{}/Unity/Hub/Editor/{version}/Editor", env("HOME").unwrap_or_default())
            }
        });
        let hold_if_running = env("UNITY_BRIDGE_HOLD_IF_RUNNING")
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .or_else(|| config.get("holdIfRunning").and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()))
            .unwrap_or_default();
        let remind_in = config.get("remindIn").and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        let bridge = Path::new(&project).join("AgentBridge");
        Paths {
            remind_in,
            hold_if_running,
            inbox: bridge.join("inbox"),
            outbox: bridge.join("outbox"),
            current: bridge.join("state").join("current.json"),
            heartbeat: bridge.join("heartbeat.json"),
            project,
            unity_app,
        }
    }
}

fn config_json() -> Value {
    std::env::var("HOME").ok()
        .and_then(|home| read_json(&Path::new(&home).join(".config/unity-bridge/config.json")))
        .unwrap_or(Value::Null)
}

fn config_value(key: &str) -> Option<String> {
    config_json().get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// The projects of the visible editors running now (from their -projectPath).
fn running_projects() -> Vec<String> {
    let out = Command::new("ps").args(["-axww", "-o", "pid=,command="]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let mut v: Vec<String> = text.lines().map(str::trim).filter(|l| is_editor_line(l))
        .filter_map(|l| l.split_once(' ').map(|x| x.1))
        .filter(|c| !c.to_lowercase().contains("-batchmode") && !c.to_lowercase().contains("assetimportworker"))
        .filter_map(project::project_arg).collect();
    v.sort();
    v.dedup();
    v
}

/// The Unity project (a folder with Assets and ProjectSettings) that contains the current folder.
fn project_around_cwd() -> Option<String> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        if dir.join("Assets").is_dir() && dir.join("ProjectSettings").is_dir() {
            return Some(dir.to_string_lossy().into_owned());
        }
        if !dir.pop() {
            return None;
        }
    }
}

// =====================================================================================================================
// Small helpers
// =====================================================================================================================

fn read_json(path: &Path) -> Option<Value> {
    let mut text = String::new();
    fs::File::open(path).ok()?.read_to_string(&mut text).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// Days since 1970-01-01 to (year, month, day).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// (compact stamp for ids, ISO 8601 UTC) for now.
fn utc_now() -> (String, String) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as i64;
    let micros = now.subsec_micros();
    let (y, mo, d) = civil(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    (
        format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}{micros:06}"),
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{micros:06}+00:00"),
    )
}

fn random_hex6() -> String {
    let mut bytes = [0u8; 3];
    let ok = fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes)).is_ok();
    if !ok {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos();
        let mixed = nanos ^ std::process::id().wrapping_mul(2_654_435_761);
        bytes = [mixed as u8, (mixed >> 8) as u8, (mixed >> 16) as u8];
    }
    format!("{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2])
}

fn heartbeat_age(p: &Paths) -> Option<f64> {
    let modified = fs::metadata(&p.heartbeat).ok()?.modified().ok()?;
    Some(SystemTime::now().duration_since(modified).map(|d| d.as_secs_f64()).unwrap_or(0.0))
}

/// Where Unity keeps its managed DLLs and C# compiler: inside Unity.app on macOS, in `Data` next to the binary on Linux.
pub fn scripting_dir(unity_app: &str) -> PathBuf {
    let mac = Path::new(unity_app).join("Contents/Resources/Scripting");
    if mac.exists() || cfg!(target_os = "macos") { mac } else { Path::new(unity_app).join("Data") }
}

/// True when a `ps` line (pid, then the command) is a Unity editor process.
fn is_editor_line(line: &str) -> bool {
    if line.contains("Unity.app/Contents/MacOS/Unity") {
        return true;
    }
    // Linux: the program itself is .../Editor/Unity (not a helper such as UnityShaderCompiler or UnityPackageManager).
    line.split_whitespace().nth(1).map(|program| program.ends_with("/Editor/Unity")).unwrap_or(false)
}

/// (visible editors, batch-mode Unitys) on this project, as pids.
fn editor_processes(p: &Paths) -> (Vec<i64>, Vec<i64>) {
    let out = Command::new("ps").args(["-axww", "-o", "pid=,command="]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let project = fs::canonicalize(&p.project)
        .map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|_| p.project.clone());
    let project = project.trim_end_matches('/').to_lowercase();
    let (mut visible, mut batch) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let line = line.trim();
        if !is_editor_line(line) {
            continue;
        }
        let (pid, command) = line.split_once(' ').unwrap_or((line, ""));
        let low = command.to_lowercase();
        // the exact -projectPath, not a substring: an editor on AutoGladiators_rp is not one on AutoGladiators
        let same = project::project_arg(command).map(|a| project::canon(&a).to_lowercase() == project).unwrap_or(false);
        if !same || low.contains("assetimportworker") {
            continue;
        }
        let pid = pid.parse::<i64>().unwrap_or(0);
        if low.contains("-batchmode") {
            batch.push(pid);
        } else {
            visible.push(pid);
        }
    }
    (visible, batch)
}

/// Text of a macOS permission dialog about Unity (read only, never clicked), or None.
fn system_dialog_text() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mut child = Command::new("osascript")
        .args(["-e", "tell application \"System Events\" to get value of static texts of windows of process \"UserNotificationCenter\""])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() > Duration::from_secs(5) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    let out = out.trim().to_string();
    if out.contains("Unity") { Some(out) } else { None }
}

fn bridge_hint(p: &Paths) {
    if let Some(dialog) = system_dialog_text() {
        eprintln!("a macOS dialog blocks Unity: {dialog:?}. Only a person may answer it.");
    }
    match heartbeat_age(p) {
        None => eprintln!("no heartbeat file: the bridge is not loaded in the editor (Assets/Editor/AgentBridge missing or not compiled)"),
        Some(age) if age > 15.0 => eprintln!("bridge heartbeat is {age:.0} s old: the editor main thread is busy (import, compile, modal dialog)"),
        _ => {}
    }
}

fn running_id(p: &Paths) -> Option<String> {
    read_json(&p.current)?.get("request")?.get("id")?.as_str().map(str::to_string)
}

fn cancel_if_queued(inbox_file: &Path) -> bool {
    fs::remove_file(inbox_file).is_ok()
}

/// A JSON value printed the way the Python client printed it (True / False / None).
fn py(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".to_string(),
        Some(Value::Bool(true)) => "True".to_string(),
        Some(Value::Bool(false)) => "False".to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn list_of<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
}

fn clip(line: &str, max: usize) -> &str {
    match line.char_indices().nth(max) {
        Some((i, _)) => &line[..i],
        None => line,
    }
}

fn exit_code(status: &str) -> i32 {
    match status {
        "ok" => 0,
        "failed" => 1,
        "error" | "interrupted" => 2,
        "blocked" => 5,
        _ => 2,
    }
}

fn abspath(path: &str) -> String {
    let joined = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(path)
    };
    let mut out = PathBuf::new();
    for part in joined.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

// =====================================================================================================================
// Sending
// =====================================================================================================================

fn send_with_deadline(p: &Paths, command: &str, fields: Map<String, Value>, timeout: f64, wait: f64) -> Option<Value> {
    send_full(p, command, fields, timeout, wait, false)
}

/// Queue one command and wait for its result. Returns the result, or None on timeout.
fn send(p: &Paths, command: &str, fields: Map<String, Value>, timeout: f64, quiet: bool) -> Option<Value> {
    send_full(p, command, fields, timeout, timeout, quiet)
}

fn send_full(p: &Paths, command: &str, fields: Map<String, Value>, request_timeout: f64, timeout: f64, quiet: bool) -> Option<Value> {
    let (stamp, iso) = utc_now();
    let id = format!("{stamp}-{command}-{}", random_hex6());
    let mut request = Map::new();
    request.insert("id".into(), json!(id));
    request.insert("command".into(), json!(command));
    request.insert("createdUtc".into(), json!(iso));
    request.insert("client".into(), json!(v2::client_label()));
    request.insert("timeoutSeconds".into(), json!(request_timeout as i64));
    for (k, v) in fields {
        if !v.is_null() {
            request.insert(k, v);
        }
    }

    let _ = fs::create_dir_all(&p.inbox);
    let inbox_file = p.inbox.join(format!("{id}.json"));
    let tmp = p.inbox.join(format!("{id}.json.tmp"));
    if let Err(e) = fs::write(&tmp, Value::Object(request).to_string()).and_then(|_| fs::rename(&tmp, &inbox_file)) {
        eprintln!("could not write the command file {}: {e}", inbox_file.display());
        return Some(json!({"status": "error", "message": "could not write the command file", "command": command, "id": id}));
    }

    let result_file = p.outbox.join(format!("{id}.json"));
    let notice_file = p.outbox.join(format!("{id}.notice.json"));
    let mut noticed = false;
    let mut warned_stale = false;
    let started = Instant::now();
    let deadline = Duration::from_secs_f64(timeout.max(0.0));
    let mut last_alive_check = Instant::now();
    let mut last_notice_check = Instant::now();

    while started.elapsed() < deadline {
        if INTERRUPTED.load(Ordering::SeqCst) {
            if cancel_if_queued(&inbox_file) {
                println!("\ninterrupted: {command} was still queued and has been removed");
            } else {
                println!("\ninterrupted: {command} keeps running in the editor; later: unity-bridge result {id}");
            }
            std::process::exit(130);
        }
        if result_file.exists() {
            // The editor writes a temp file and renames it, so the file is complete; retry once in case of a race.
            for _ in 0..20 {
                if let Some(result) = read_json(&result_file) {
                    return Some(result);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            return read_json(&result_file);
        }
        if !noticed && last_notice_check.elapsed() > Duration::from_millis(200) {
            last_notice_check = Instant::now();
            if notice_file.exists() {
                noticed = true;
                if let Some(notice) = read_json(&notice_file) {
                    println!("{command}: {}: {}", py(notice.get("status")), py(notice.get("message")));
                }
            }
        }
        if last_alive_check.elapsed() > Duration::from_secs(10) {
            last_alive_check = Instant::now();
            if let Some(age) = heartbeat_age(p) {
                // builds (IL2CPP: 2-7 min) and long test runs block the main thread on purpose: warn later for them
                let stale_after = stale_after_s(command);
                if age > stale_after && !warned_stale {
                    warned_stale = true;
                    eprintln!("note: the editor has not ticked for {age:.0} s (busy, or blocked by a dialog)");
                    if let Some(dialog) = system_dialog_text() {
                        eprintln!("a macOS dialog blocks Unity: {dialog:?}. Only a person may answer it.");
                    }
                }
            }
            if editor_processes(p).0.is_empty() {
                eprintln!("the Unity editor is gone (it quit or crashed) while waiting");
                cancel_if_queued(&inbox_file);
                return Some(json!({"status": "error", "message": "editor not running", "command": command, "id": id}));
            }
        }
        std::thread::sleep(POLL);
    }

    if cancel_if_queued(&inbox_file) {
        eprintln!("{command}: timeout after {timeout:.0} s before the editor started it (editor busy, or a person kept playing); removed from the queue, nothing was run");
    } else if running_id(p).as_deref() == Some(id.as_str()) {
        eprintln!("{command}: timeout after {timeout:.0} s, still running in the editor; the result will be at {} (unity-bridge result {id})", result_file.display());
    } else {
        eprintln!("{command}: timeout after {timeout:.0} s with no answer from the bridge (modal dialog in the editor, or a long import)");
    }
    if !quiet {
        bridge_hint(p);
    }
    None
}

// =====================================================================================================================
// Printing
// =====================================================================================================================

fn compile_line(kind: &str, m: &Value) -> String {
    let mut text = str_of(m, "message").to_string();
    let location = format!("{}({},{})", py(m.get("file")), py(m.get("line")), py(m.get("column")));
    if text.starts_with(&location) {
        text = text[location.len()..].trim_start_matches([':', ' ']).to_string();
    }
    format!("  {kind} {location}: {text}")
}

fn print_status(e: &Value) {
    let playing = if truthy(e.get("isPlaying")) {
        if truthy(e.get("bridgeStartedPlay")) {
            let owner = str_of(e, "playOwner");
            if owner.is_empty() {
                "yes, started by the bridge".to_string()
            } else {
                let mine = if owner == v2::client_label() { " = YOU" } else { "" };
                format!("yes, started by {owner}{mine}{}", v2::ago(str_of(e, "playStartedUtc")))
            }
        } else {
            "yes, by a human".to_string()
        }
    } else {
        "no".to_string()
    };
    println!("  bridge: {} (v{}), editor pid {}, Unity {}", py(e.get("bridgeLabel")), py(e.get("bridgeVersion")), py(e.get("pid")), py(e.get("unityVersion")));
    println!("  compiling: {}, importing: {}, compile failed: {}", py(e.get("isCompiling")), py(e.get("isUpdating")), py(e.get("compileFailed")));
    println!("  playing: {playing}, paused: {}, Unity in front: {}, muted: {}", py(e.get("isPaused")), py(e.get("focused")), py(e.get("muted")));
    let running = if truthy(e.get("runningCommand")) { py(e.get("runningCommand")) } else { "-".to_string() };
    let last = if str_of(e, "lastClient").is_empty() { String::new() } else {
        format!(", last: {} by {}{}", str_of(e, "lastCommand"), str_of(e, "lastClient"), v2::ago(str_of(e, "lastCommandUtc")))
    };
    println!("  queue: {}, running: {running}{last}", py(e.get("queueLength")));
    let join = |key: &str| list_of(e, key).iter().map(|v| py(Some(v))).collect::<Vec<_>>().join(", ");
    let open = join("openScenes");
    let dirty = join("dirtyScenes");
    println!("  open scenes: {}{}", if open.is_empty() { "-" } else { &open }, if dirty.is_empty() { String::new() } else { format!("; UNSAVED: {dirty}") });
    println!("  Game view: {}x{}, domain reloads this session: {}", py(e.get("gameViewWidth")), py(e.get("gameViewHeight")), py(e.get("domainReloads")));
    if let Some(line) = v2::health_line(e) {
        println!("{line}");
    }
    let console_errors = e.get("consoleErrors").and_then(Value::as_i64).unwrap_or(0);
    let console_warnings = e.get("consoleWarnings").and_then(Value::as_i64).unwrap_or(0);
    if console_errors > 0 || console_warnings > 0 {
        println!("  console: {console_errors} error(s), {console_warnings} warning(s) since the last clear (unity-bridge console)");
    }
    for m in list_of(e, "compileErrors") {
        println!("{}", compile_line("error", m));
    }
}

fn print_result(result: &Value, verbose: bool) {
    let command = str_of(result, "command");
    let seconds = result.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
    let queued = result.get("queuedSeconds").and_then(Value::as_f64).unwrap_or(0.0);
    let queued_text = if queued >= 1.0 { format!(" (queued {queued:.1} s)") } else { String::new() };
    println!("{}: {} in {seconds:.1} s{queued_text}: {}", py(result.get("command")), py(result.get("status")), str_of(result, "message"));

    if command == "status" {
        print_status(result.get("editor").unwrap_or(&Value::Null));
    }

    if command == "refresh" || command == "execute" {
        let messages = list_of(result, "compileMessages");
        let errors: Vec<&Value> = messages.iter().filter(|m| str_of(m, "type") == "error").collect();
        if command == "refresh" || !errors.is_empty() {
            let count = |key: &str| result.get(key).filter(|v| !v.is_null()).map(|v| py(Some(v))).unwrap_or_else(|| "0".to_string());
            println!("  compiled: {}, errors: {}, warnings in this compile: {}", py(result.get("compiled")), count("compileErrorCount"), count("compileWarningCount"));
        }
        for m in &errors {
            println!("{}", compile_line("error", m));
        }
        if verbose {
            for m in messages.iter().filter(|m| str_of(m, "type") == "warning") {
                println!("{}", compile_line("warning", m));
            }
        }
    }

    if command == "run-tests" {
        if let Some(t) = result.get("tests").filter(|t| truthy(t.get("mode"))) {
            println!("  {}: total {}, passed {}, failed {}, skipped {}, inconclusive {}, {} s", py(t.get("mode")), py(t.get("total")), py(t.get("passed")),
                py(t.get("failed")), py(t.get("skipped")), py(t.get("inconclusive")), py(t.get("seconds")));
            for f in list_of(t, "failures") {
                println!("  FAILED {}", py(f.get("name")));
                for line in str_of(f, "message").trim().lines().take(if verbose { 40 } else { 4 }) {
                    println!("      {line}");
                }
            }
            if truthy(t.get("error")) {
                println!("  run error: {}", py(t.get("error")));
            }
            if truthy(t.get("resultsFile")) {
                println!("  results: {}", py(t.get("resultsFile")));
                println!("  NUnit xml: {}", py(t.get("xmlFile")));
            }
        }
    }

    if command == "execute" {
        if truthy(result.get("returnValue")) {
            println!("  returned: {}", py(result.get("returnValue")));
        }
        if truthy(result.get("exception")) {
            println!("  exception:");
            for line in str_of(result, "exception").lines().take(if verbose { 60 } else { 12 }) {
                println!("      {line}");
            }
        }
        let logs = list_of(result, "logs");
        if !logs.is_empty() {
            let note = if verbose || logs.len() <= 25 { "" } else { " (last 25; --verbose for all)" };
            println!("  log lines: {}{note}", logs.len());
        }
        let shown = if verbose { logs } else { &logs[logs.len().saturating_sub(25)..] };
        for line in shown {
            println!("    {}", clip(&py(Some(line)), 400));
        }
    }

    if TEXT_COMMANDS.contains(&command) {
        if truthy(result.get("returnValue")) {
            for line in str_of(result, "returnValue").lines() {
                println!("  {line}");
            }
        }
        if truthy(result.get("exception")) {
            println!("  exception:");
            for line in str_of(result, "exception").lines().take(if verbose { 60 } else { 12 }) {
                println!("      {line}");
            }
        }
        // A kit command that worked needs no game log: the answer is the value. Logs come with a failure or -v.
        let all = list_of(result, "logs");
        let quiet = (command != "run" && str_of(result, "status") == "ok" && !verbose) || command == "console";
        let logs = if quiet { &all[..0] } else { all };
        if !logs.is_empty() {
            let note = if verbose || logs.len() <= 25 { "" } else { " (last 25; --verbose for all)" };
            println!("  log lines: {}{note}", logs.len());
        }
        let shown = if verbose { logs } else { &logs[logs.len().saturating_sub(25)..] };
        for line in shown {
            println!("    {}", clip(&py(Some(line)), 400));
        }
    }

    if command == "run-tests" && verbose {
        for line in list_of(result, "logs") {
            println!("    {}", clip(&py(Some(line)), 400));
        }
    }

    for note in list_of(result, "notes") {
        println!("  note: {}", py(Some(note)));
    }
}

// =====================================================================================================================
// Arguments
// =====================================================================================================================

#[derive(Default)]
struct Args {
    command: String,
    project: Option<String>,
    positional: Vec<String>,
    timeout: Option<f64>,
    json: bool,
    verbose: bool,
    force: bool,
    visible: bool,
    hide_debug_console: bool,
    filter: Option<String>,
    test: Option<String>,
    assembly: Option<String>,
    category: Option<String>,
    scene: Option<String>,
    settle: Option<f64>,
    env: Vec<String>,
    code: Option<String>,
    depth: Option<i64>,
    if_slow: bool,
    no_restart: bool,
    fast: bool,
    all: bool,
    // console
    types: Option<String>,
    tail: Option<i64>,
    since: Option<String>,
    grep: Option<String>,
    full: bool,
    clear: bool,
    mark: Option<String>,
    // screenshot from a camera, the Scene view or angles
    camera: Option<String>,
    scene_view: bool,
    angles: Option<String>,
    target: Option<String>,
    size: Option<String>,
    sheet: bool,
    isolate: bool,
    simulate: Option<f64>,
    // set, add-component, remove-component
    save: bool,
}

const KIT: &[&str] = &["state", "dump", "texts", "clickables", "tap", "active", "timescale", "wait"];

const COMMANDS: &[&str] = &["open", "status", "refresh", "run-tests", "execute", "play", "stop", "screenshot", "game-view-size", "open-scene", "result",
    "run", "state", "dump", "texts", "clickables", "tap", "active", "timescale", "wait", "restart", "feedback", "report", "hook",
    "console", "get", "set", "add-component", "remove-component"];

/// Command groups dispatched before the editor commands (no Unity project needed); `version` also as --version / -V.
const GROUPS: &[&str] = &["device", "suite", "lanes", "version"];

/// One line: name, semver, git short sha, build date (embedded by build.rs).
fn version_line() -> String {
    format!("unity-bridge {} (git {}, built {})", env!("CARGO_PKG_VERSION"), env!("UB_GIT_SHA"), env!("UB_BUILD_DATE"))
}

/// Every command a person can type first, for the usage line and the invalid-choice hint.
fn all_commands() -> Vec<&'static str> {
    COMMANDS.iter().chain(GROUPS.iter()).copied().collect()
}

/// The command tree, one path per line (`unity-bridge --list-commands`, used by the --help walk test).
fn command_paths() -> Vec<String> {
    let mut v: Vec<String> = all_commands().iter().map(|s| s.to_string()).collect();
    v.extend(device::VERBS.iter().map(|x| format!("device {x}")));
    v.extend(suite::SUBCOMMANDS.iter().map(|x| format!("suite {x}")));
    v.push("lanes view".into());
    v
}

/// Commands whose answer is text in returnValue, printed line by line.
const TEXT_COMMANDS: &[&str] = &["run", "kit", "console", "get", "set", "add-component", "remove-component", "screenshot"];

/// (flag, takes a value) allowed for each command; --timeout, --json, --verbose are common to all.
fn options_for(command: &str) -> Vec<(&'static str, bool)> {
    let mut list = vec![("--timeout", true), ("--json", false), ("--verbose", false), ("--help", false), ("--no-restart", false), ("--project", true)];
    if !matches!(command, "status" | "result") {
        list.push(("--force", false));
    }
    match command {
        "run-tests" => list.extend([("--filter", true), ("--test", true), ("--assembly", true), ("--category", true), ("--env", true),
            ("--visible", false), ("--hide-debug-console", false)]),
        "execute" => list.push(("--settle", true)),
        "play" => list.extend([("--scene", true), ("--hide-debug-console", false), ("--fast", false)]),
        "run" => list.push(("--code", true)),
        "dump" => list.push(("--depth", true)),
        "state" => list.push(("--all", false)),
        "restart" => list.push(("--if-slow", false)),
        "report" => list.push(("--days", true)),
        "console" => list.extend([("--type", true), ("--tail", true), ("--count", true), ("--since", true), ("--grep", true),
            ("--full", false), ("--clear", false), ("--mark", true)]),
        "screenshot" => list.extend([("--camera", true), ("--scene-view", false), ("--angles", true), ("--target", true), ("--size", true),
            ("--sheet", false), ("--isolate", false), ("--simulate", true)]),
        "get" => list.push(("--depth", true)),
        "set" | "add-component" | "remove-component" => list.push(("--save", false)),
        _ => {}
    }
    list
}

/// Seconds without an editor tick before the "has not ticked" note: builds (IL2CPP, 2-7 min, also through `run`) and long test
/// runs block the main thread on purpose.
fn stale_after_s(command: &str) -> f64 {
    if matches!(command, "execute" | "run-tests" | "refresh" | "run") { 240.0 } else { 30.0 }
}

fn usage_error(message: &str) -> ! {
    let typed: Vec<String> = std::env::args().skip(1).collect();
    v2::log_miss(&Paths::new(), "usage", &format!("{} => {message}", typed.join(" ")));
    eprintln!("usage: unity-bridge [-h] [-V] {{{}}} ...", all_commands().join(","));
    eprintln!("unity-bridge: error: {message}");
    std::process::exit(2);
}

fn print_help() {
    println!("usage: unity-bridge <command> [options]   (manual: UNITY-BRIDGE.md next to this tool)");
    println!("       unity-bridge --version | -V | version      name, version, git sha, build date");
    println!("command groups: editor commands (below), device, suite, lanes, feedback, report, version; every one takes --help / -h");
    println!("Anything slow, missing, wrong or confusing in this tool: say it in one line, it is how the tool gets better:");
    println!("  unity-bridge feedback [--area editor|device|suite|view] \"what happened\"   (any folder; --list shows them)\n");
    println!("  open [--force]                     start the editor if it is not running, wait for the bridge");
    println!("  status                             editor state");
    println!("  refresh                            import changed files, wait for the compiler, list errors");
    println!("  run-tests EditMode|PlayMode        [--filter R] [--test NAME] [--assembly A] [--category C] [--env K=V] [--visible] [--hide-debug-console]");
    println!("  execute Namespace.Type.Method [arg] [--settle S]   call a public static editor method");
    println!("  play [--scene S] [--hide-debug-console]            enter Play mode (muted, runs in the background)");
    println!("  stop                               leave Play mode");
    println!("  screenshot PATH                    Game view to a PNG");
    println!("  screenshot PATH --camera NAME | --scene-view       render a camera or the Scene view, no Play mode needed [--size WxH]");
    println!("  screenshot PATH --angles front,side,top,iso|all [--target OBJECT|Assets/X.prefab] [--isolate] [--sheet] [--simulate S]");
    println!("                                     around an object or the scene: PATH_front.png ...; --sheet adds one labelled contact sheet");
    println!("  game-view-size WxH                 Game view rendering resolution, e.g. 1080x2316");
    println!("  open-scene SCENE                   open a scene in the editor");
    println!("  result ID                          print the result of an earlier command by id");
    println!("\nno script in the project needed (works in Play mode, no compile, no domain reload):");
    println!("  run FILE.cs [arg] | run -e 'code'  compile a C# snippet outside the editor and run it inside; yield to wait");
    println!("  state [--all]                      play state, scenes, canvases on screen, what can be clicked (first 20; --all for every one)");
    println!("  dump [OBJECT] [--depth N]          the active hierarchy with components and texts");
    println!("  texts | clickables                 every visible text / everything that can be tapped");
    println!("  tap TARGET                         click a UI element by name, path end or the text on it");
    println!("  active NAME                        true or false");
    println!("  wait CONDITION [--timeout S]       block until active:X, inactive:X, text:X, notext:X, scene:X, playing, stopped (join with ' & ')");
    println!("  timescale X                        Time.timeScale");
    println!("  console [--type error,warning,log|all] [--tail N] [--since MARK|HH:MM|5m] [--grep TEXT] [--full] [--clear]");
    println!("                                     the editor Console, repeats counted once, one stack frame each (default: errors and warnings, last 30)");
    println!("  console --mark NAME                put a marker in the Console; later: console --since NAME");
    println!("  restart [--if-slow] [--force]      close the editor and start a fresh one (cures slow domain reloads)");
    println!("  play --fast                        enter Play mode without a domain reload (not for final verification)");
    println!("\nedit what the Inspector shows (Undo, prefab overrides; prefab and asset edits are saved, a scene only with --save):");
    println!("  get OBJECT [Component[.field]]     an object's components, a component's fields, or one field (--depth N)");
    println!("  set OBJECT Component.field VALUE   e.g. set Hero Rigidbody.mass 5; set Assets/Data/X.asset hp 10 [--save]");
    println!("  add-component OBJECT TYPE | remove-component OBJECT TYPE   [--save]");
    println!("                                     OBJECT: scene name or path end, Assets/X.prefab[:Child/Path], or an asset path");
    println!("\ndevices, suites and the lanes window (no Unity project needed):");
    println!("  device [--serial S] [--port P] CMD  a dev build on an emulator/phone through its DeviceBridge: state, tap, wait, events,");
    println!("                                     account, type, screencap, logcat, boot AVD [--snapshot N], snapshot save|load, run/lint .steps");
    println!("  suite plan|run|verdict|validate    a release suite over N emulator lanes (unity-bridge suite --help)");
    println!("  lanes view                         one window with the live screens and status of up to four lanes");
    println!("  version | --version | -V           name, version, git sha, build date");
    println!("  adb is found by: --adb-path PATH (device, suite, lanes view), $ADB, $ANDROID_HOME|$ANDROID_SDK_ROOT/platform-tools/adb,");
    println!("                   ~/Library/Android/sdk/platform-tools/adb, ~/Android/Sdk/platform-tools/adb, then PATH");
    println!("\nmake the bridge better:");
    println!("  feedback [--area A] \"text\"         one line on what was slow, missing, wrong or confusing (works in any folder)");
    println!("  report [--days N]                  where the editor time went, cheap-command share, habits caught, feedback");
    println!("  hook remind | hook guard           for agent harness hooks: print the rules at session start; block direct Unity commands");
    println!("\ncommon: --timeout S, --json, --verbose / -v, --force (run even while a human is in Play mode or a scene is unsaved)");
    println!("project: --project PATH, else UNITY_BRIDGE_PROJECT, else the Unity project around the current folder, else the config");
    println!("         default (~/.config/unity-bridge/config.json), refused when editors run on other projects, never used by open/restart");
}

fn parse_args() -> Args {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut args = Args::default();
    let mut i;
    // The command is the first token that is not a flag (argparse wants it first; so do we).
    match raw.first().map(String::as_str) {
        None => usage_error("the following arguments are required: command"),
        Some("-h") | Some("--help") => {
            print_help();
            std::process::exit(0);
        }
        Some(c) if COMMANDS.contains(&c) => {
            args.command = c.to_string();
            i = 1;
        }
        Some(c) => usage_error(&format!("argument command: invalid choice: '{c}' (choose from {})", all_commands().join(", "))),
    }

    let options = options_for(&args.command);
    let mut only_positional = false;
    while i < raw.len() {
        let token = raw[i].clone();
        i += 1;
        let looks_negative_number = token.starts_with('-') && token[1..].parse::<f64>().is_ok();
        if only_positional || !token.starts_with('-') || token == "-" || looks_negative_number {
            args.positional.push(token);
            continue;
        }
        if token == "--" {
            only_positional = true;
            continue;
        }
        if token == "-h" {
            print_help();
            std::process::exit(0);
        }
        let (name, inline) = match token.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (token.clone(), None),
        };
        let name = match name.as_str() {
            "-v" => "--verbose".to_string(),
            "-e" => "--code".to_string(),
            _ => name,
        };
        // argparse accepts unique prefixes of long options.
        let exact = options.iter().find(|(flag, _)| *flag == name);
        let matched: Vec<&(&str, bool)> = match exact {
            Some(found) => vec![found],
            None => options.iter().filter(|(flag, _)| name.starts_with("--") && name.len() > 2 && flag.starts_with(&name)).collect(),
        };
        if matched.is_empty() {
            usage_error(&format!("unrecognized arguments: {token}"));
        }
        if matched.len() > 1 {
            usage_error(&format!("ambiguous option: {name}"));
        }
        let (flag, takes_value) = *matched[0];
        let value = if takes_value {
            match inline {
                Some(v) => v,
                None if i < raw.len() => {
                    i += 1;
                    raw[i - 1].clone()
                }
                None => usage_error(&format!("argument {flag}: expected one argument")),
            }
        } else {
            String::new()
        };
        let number = |v: &str| v.parse::<f64>().unwrap_or_else(|_| usage_error(&format!("argument {flag}: invalid float value: '{v}'")));
        match flag {
            "--timeout" => args.timeout = Some(number(&value)),
            "--project" => args.project = Some(value),
            "--settle" => args.settle = Some(number(&value)),
            "--json" => args.json = true,
            "--verbose" => args.verbose = true,
            "--force" => args.force = true,
            "--visible" => args.visible = true,
            "--hide-debug-console" => args.hide_debug_console = true,
            "--filter" => args.filter = Some(value),
            "--test" => args.test = Some(value),
            "--assembly" => args.assembly = Some(value),
            "--category" => args.category = Some(value),
            "--scene" => args.scene = Some(value),
            "--env" => args.env.push(value),
            "--code" => args.code = Some(value),
            "--depth" | "--days" => args.depth = Some(number(&value) as i64),
            "--if-slow" => args.if_slow = true,
            "--no-restart" => args.no_restart = true,
            "--fast" => args.fast = true,
            "--all" => args.all = true,
            "--type" => args.types = Some(value),
            "--tail" | "--count" => args.tail = Some(number(&value) as i64),
            "--since" => args.since = Some(value),
            "--grep" => args.grep = Some(value),
            "--full" => args.full = true,
            "--clear" => args.clear = true,
            "--mark" => args.mark = Some(value),
            "--camera" => args.camera = Some(value),
            "--scene-view" => args.scene_view = true,
            "--angles" => args.angles = Some(value),
            "--target" => args.target = Some(value),
            "--size" => args.size = Some(value),
            "--sheet" => args.sheet = true,
            "--isolate" => args.isolate = true,
            "--simulate" => args.simulate = Some(number(&value)),
            "--save" => args.save = true,
            "--help" => {
                print_help();
                std::process::exit(0);
            }
            _ => {}
        }
    }

    let (min, max, names) = match args.command.as_str() {
        "run-tests" => (1, 1, "mode"),
        "execute" => (1, 2, "method"),
        "screenshot" => (1, 1, "path"),
        "game-view-size" => (1, 1, "size"),
        "open-scene" => (1, 1, "scene"),
        "result" => (1, 1, "id"),
        "run" => (0, 2, "file"),
        "dump" => (0, 1, "object"),
        "feedback" => (0, 200, "text"),
        "hook" => (1, 1, "remind|guard"),
        "tap" | "active" | "timescale" | "wait" => (1, 1, "target"),
        "get" => (1, 2, "object"),
        "set" => (3, 3, "object field value"),
        "add-component" | "remove-component" => (2, 2, "object type"),
        _ => (0, 0, ""),
    };
    if args.positional.len() < min {
        usage_error(&format!("the following arguments are required: {names}"));
    }
    if args.positional.len() > max {
        usage_error(&format!("unrecognized arguments: {}", args.positional[max..].join(" ")));
    }
    if args.command == "run-tests" && !matches!(args.positional[0].as_str(), "EditMode" | "PlayMode") {
        usage_error(&format!("argument mode: invalid choice: '{}' (choose from EditMode, PlayMode)", args.positional[0]));
    }
    args
}

/// "960x540" to (960, 540); None when it does not look like a size.
fn parse_size(text: &str) -> Option<(i64, i64)> {
    let size = text.trim().to_lowercase();
    let (w, h) = size.split_once('x')?;
    let (w, h) = (w.trim().parse::<i64>().ok()?, h.trim().parse::<i64>().ok()?);
    if w > 0 && h > 0 { Some((w, h)) } else { None }
}

fn opt(v: &Option<String>) -> Value {
    v.as_ref().map(|s| json!(s)).unwrap_or(Value::Null)
}

fn build_fields(args: &Args) -> Map<String, Value> {
    let mut f = Map::new();
    match args.command.as_str() {
        "run-tests" => {
            let mut env = args.env.clone();
            if args.visible {
                env.push("QA_VISIBLE=1".to_string());
            }
            f.insert("mode".into(), json!(args.positional[0]));
            f.insert("filter".into(), opt(&args.filter));
            f.insert("test".into(), opt(&args.test));
            f.insert("assembly".into(), opt(&args.assembly));
            f.insert("category".into(), opt(&args.category));
            f.insert("env".into(), if env.is_empty() { Value::Null } else { json!(env) });
            f.insert("force".into(), json!(args.force));
            f.insert("hideDebugConsole".into(), json!(args.hide_debug_console));
        }
        "execute" => {
            f.insert("method".into(), json!(args.positional[0]));
            f.insert("arg".into(), args.positional.get(1).map(|s| json!(s)).unwrap_or(Value::Null));
            f.insert("settle".into(), args.settle.map(|s| json!(s)).unwrap_or(Value::Null));
            f.insert("force".into(), json!(args.force));
        }
        "play" => {
            f.insert("scene".into(), opt(&args.scene));
            f.insert("force".into(), json!(args.force));
            f.insert("hideDebugConsole".into(), json!(args.hide_debug_console));
            if args.fast {
                f.insert("fast".into(), json!(true));
            }
        }
        "stop" | "refresh" => {
            f.insert("force".into(), json!(args.force));
        }
        "screenshot" => {
            f.insert("path".into(), json!(abspath(&args.positional[0])));
            f.insert("force".into(), json!(args.force));
            f.insert("camera".into(), opt(&args.camera));
            f.insert("angles".into(), opt(&args.angles));
            f.insert("target".into(), opt(&args.target));
            if args.scene_view {
                f.insert("sceneView".into(), json!(true));
            }
            if args.sheet {
                f.insert("sheet".into(), json!(true));
            }
            if args.isolate {
                f.insert("isolate".into(), json!(true));
            }
            if let Some(seconds) = args.simulate {
                f.insert("simulate".into(), json!(seconds));
            }
            if let Some(size) = &args.size {
                let (w, h) = parse_size(size).unwrap_or_else(|| usage_error("argument --size: size must look like 960x540"));
                f.insert("width".into(), json!(w));
                f.insert("height".into(), json!(h));
            }
        }
        "game-view-size" => {
            let (w, h) = parse_size(&args.positional[0]).unwrap_or_else(|| usage_error("argument size: size must look like 1080x2316"));
            f.insert("width".into(), json!(w));
            f.insert("height".into(), json!(h));
            f.insert("force".into(), json!(args.force));
        }
        "console" => {
            f.insert("types".into(), opt(&args.types));
            f.insert("since".into(), opt(&args.since));
            f.insert("grep".into(), opt(&args.grep));
            f.insert("mark".into(), opt(&args.mark));
            if let Some(tail) = args.tail {
                f.insert("tail".into(), json!(tail));
            }
            if args.full {
                f.insert("full".into(), json!(true));
            }
            if args.clear {
                f.insert("clear".into(), json!(true));
            }
        }
        "get" | "set" | "add-component" | "remove-component" => {
            f.insert("arg".into(), json!(args.positional[0]));
            f.insert("field".into(), args.positional.get(1).map(|s| json!(s)).unwrap_or(Value::Null));
            f.insert("value".into(), args.positional.get(2).map(|s| json!(s)).unwrap_or(Value::Null));
            if let Some(depth) = args.depth {
                f.insert("depth".into(), json!(depth));
            }
            f.insert("save".into(), json!(args.save));
            f.insert("force".into(), json!(args.force));
        }
        "open-scene" => {
            f.insert("scene".into(), json!(args.positional[0]));
            f.insert("force".into(), json!(args.force));
        }
        _ => {}
    }
    f
}

fn default_timeout(command: &str) -> f64 {
    match command {
        "status" => 30.0,
        "refresh" | "execute" | "run" => 900.0,
        "wait" => 60.0,
        "state" | "dump" | "texts" | "clickables" | "tap" | "active" | "timescale" => 30.0,
        "run-tests" => 3600.0,
        "play" | "stop" => 300.0,
        "screenshot" | "open-scene" | "get" | "set" | "add-component" | "remove-component" => 120.0,
        "console" => 30.0,
        "game-view-size" => 60.0,
        _ => 600.0,
    }
}

// =====================================================================================================================
// Commands
// =====================================================================================================================

/// Start the editor without waiting for it. macOS: `open` in the background. Linux: the binary itself, detached
/// from this process, with its output in <project>/AgentBridge/editor-stdout.log (Unity needs a display: on a
/// server run Xvfb and set DISPLAY).
fn start_editor(p: &Paths) -> bool {
    if cfg!(target_os = "macos") {
        return Command::new("open").args(["-g", "-na", &p.unity_app, "--args", "-projectPath", &p.project]).status()
            .map(|s| s.success()).unwrap_or(false);
    }
    let has_display = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|k| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false));
    if !has_display {
        eprintln!("no DISPLAY: the Unity editor needs one (on a server: start Xvfb, e.g. `Xvfb :99 -screen 0 1920x1080x24 &`, and set DISPLAY=:99)");
        return false;
    }
    let binary = Path::new(&p.unity_app).join("Unity");
    let log_dir = Path::new(&p.project).join("AgentBridge");
    let _ = fs::create_dir_all(&log_dir);
    let log = fs::File::create(log_dir.join("editor-stdout.log")).ok();
    let (out, err) = match log.and_then(|f| f.try_clone().ok().map(|g| (f, g))) {
        Some((a, b)) => (std::process::Stdio::from(a), std::process::Stdio::from(b)),
        None => (std::process::Stdio::null(), std::process::Stdio::null()),
    };
    // setsid: the editor must outlive this command and the terminal it ran in.
    Command::new("setsid").arg(&binary).args(["-projectPath", &p.project])
        .stdin(std::process::Stdio::null()).stdout(out).stderr(err)
        .spawn().is_ok()
}

fn cmd_open(p: &Paths, args: &Args) -> i32 {
    let timeout = args.timeout.unwrap_or(900.0);
    let (visible, batch) = editor_processes(p);
    if let Some(pid) = batch.first() {
        eprintln!("a batch-mode Unity runs on this project (pid {pid}); it must end first (never use -batchmode here)");
        return 5;
    }
    if let Some(pid) = visible.first() {
        println!("the editor is already open (pid {pid}); waiting for the bridge");
    } else {
        if let Some(name) = v2::held_by(p).filter(|_| !args.force) {
            eprintln!("{name} is running: not starting Unity now; try again later or pass --force");
            return 5;
        }
        println!("starting the Unity editor on {} (visible, in the background)", p.project);
        if !start_editor(p) {
            eprintln!("could not start {}", p.unity_app);
            return 2;
        }
    }

    let started = Instant::now();
    while started.elapsed().as_secs_f64() < timeout {
        if !editor_processes(p).0.is_empty() && heartbeat_age(p).map(|a| a < 30.0).unwrap_or(false) {
            let left = timeout - started.elapsed().as_secs_f64();
            if let Some(result) = send(p, "status", Map::new(), left.clamp(5.0, 60.0), true) {
                print_result(&result, false);
                return 0;
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    eprintln!("the bridge did not answer within {timeout} s");
    bridge_hint(p);
    EXIT_TIMEOUT
}

fn cmd_result(p: &Paths, args: &Args) -> i32 {
    let id = &args.positional[0];
    let path = p.outbox.join(format!("{id}.json"));
    let Some(result) = read_json(&path) else {
        if running_id(p).as_deref() == Some(id.as_str()) {
            println!("{id} is still running");
        } else {
            println!("no result for {id} yet");
        }
        return 2;
    };
    show(&result, args);
    exit_code(str_of(&result, "status"))
}

fn show(result: &Value, args: &Args) {
    if args.json {
        println!("{}", serde_json::to_string_pretty(result).unwrap_or_default());
    } else {
        print_result(result, args.verbose);
    }
}

fn main() {
    unsafe {
        signal(2, on_sigint as *const () as usize);
        // A closed pipe (unity-bridge ... | head) ends the client quietly instead of a panic.
        signal(13, 0);
    }
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // Device and suite commands need no Unity project and no editor.
    // Called as `devbridge` (a link to this binary): the device CLI, so the legacy harnesses keep working.
    let argv0 = std::env::args().next().unwrap_or_default();
    if Path::new(&argv0).file_name().map_or(false, |n| n == "devbridge") {
        std::process::exit(device::cli(&raw));
    }
    match raw.first().map(String::as_str) {
        Some("--version") | Some("-V") | Some("version") => {
            println!("{}", version_line());
            std::process::exit(0);
        }
        Some("--list-commands") => {
            for p in command_paths() {
                println!("{p}");
            }
            std::process::exit(0);
        }
        Some("device") => std::process::exit(device::cli(&raw[1..])),
        Some("suite") => std::process::exit(suite::cli(&raw[1..])),
        Some("lanes") => std::process::exit(lanes_cli(&raw[1..])),
        _ => {}
    }
    if raw.first().map(String::as_str) == Some("feedback") {
        // feedback works anywhere: no project needed (device and suite work has none)
        std::process::exit(v2::feedback_cli(&raw[1..]));
    }
    let args = parse_args();
    if args.command == "hook" {
        std::process::exit(v2::hook(&Paths::new(), &args.positional[0]));
    }
    let env_project = std::env::var("UNITY_BRIDGE_PROJECT").ok();
    let cwd_project = project_around_cwd();
    let config_project = config_value("project");
    let starts_editor = matches!(args.command.as_str(), "open" | "restart");
    let running = if args.project.is_none() && env_project.as_deref().map_or(true, str::is_empty) && cwd_project.is_none() { running_projects() } else { vec![] };
    let p = match project::resolve(args.project.as_deref(), env_project.as_deref(), cwd_project.as_deref(), config_project.as_deref(), &running, starts_editor) {
        Ok(r) => {
            if r.source == project::Source::Config && !args.json {
                eprintln!("project: {} (from {})", r.path, r.source.name());
            }
            Paths::for_project(r.path)
        }
        Err(e) => {
            eprintln!("unity-bridge: {e}");
            std::process::exit(EXIT_NOT_RUNNING);
        }
    };
    let code = match args.command.as_str() {
        "open" => cmd_open(&p, &args),
        "result" => cmd_result(&p, &args),
        "restart" => v2::restart(&p, &args, &cmd_open),
        "report" => v2::report(&p, &args),
        _ => run(&p, &args),
    };
    std::process::exit(code);
}

/// `lanes view`: the live screens of up to four lanes in one window.
fn lanes_cli(raw: &[String]) -> i32 {
    let usage = "usage: unity-bridge lanes view [--plan scenarios.json | --lanes L1=emulator-5554,...] [--out RUN_DIR] [--port 8765] [--grid 4x1|2x2] [--adb-path PATH] [--open]";
    if matches!(raw.first().map(String::as_str), Some("-h") | Some("--help") | Some("help")) {
        println!("{usage}");
        return 0;
    }
    if raw.first().map(String::as_str) != Some("view") {
        eprintln!("{usage}");
        return 2;
    }
    if raw[1..].iter().any(|a| a == "-h" || a == "--help") {
        println!("{usage}\n  --grid 4x1 (default: one row of up to four) or 2x2; --adb-path: the adb binary (else $ADB, the SDK, PATH)");
        return 0;
    }
    let mut f: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut i = 1;
    while i < raw.len() {
        let a = raw[i].clone();
        if a == "--open" {
            f.insert(a, String::new());
        } else if matches!(a.as_str(), "--plan" | "--lanes" | "--out" | "--port" | "--grid" | "--adb-path") && i + 1 < raw.len() {
            f.insert(a, raw[i + 1].clone());
            i += 1;
        } else {
            eprintln!("lanes view: unknown or incomplete option {a}\n{usage}");
            return 2;
        }
        i += 1;
    }
    let lanes = if let Some(spec) = f.get("--lanes") {
        match view::parse_lanes(spec) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("lanes view: {e}");
                return 2;
            }
        }
    } else {
        let plan = f.get("--plan").cloned().unwrap_or_else(|| "scenarios.json".into());
        match suite::Plan::load(Path::new(&plan)) {
            Ok(p) => p.lanes.values().filter(|l| l.build == "dev").take(4).map(|l| (l.name.clone(), l.serial.clone())).collect(),
            Err(e) => {
                eprintln!("lanes view: {e} (or give --lanes L1=emulator-5554,...)");
                return 2;
            }
        }
    };
    let port = f.get("--port").and_then(|p| p.parse().ok()).unwrap_or(8765);
    let grid = match f.get("--grid").map(String::as_str) {
        None | Some("4x1") => view::Grid::Row,
        Some("2x2") => view::Grid::TwoByTwo,
        Some(o) => {
            eprintln!("lanes view: --grid {o}: use 4x1 or 2x2");
            return 2;
        }
    };
    if let Some(a) = f.get("--adb-path") {
        device::set_adb_override(a);
    }
    if let Err(e) = device::adb_binary() {
        eprintln!("lanes view: {e}");
        return 2;
    }
    view::serve(view::ViewCfg { port, lanes, out: f.get("--out").map(PathBuf::from), min_frame_ms: 400, grid }, f.contains_key("--open"))
}

fn run(p: &Paths, args: &Args) -> i32 {
    let is_kit = KIT.contains(&args.command.as_str());
    let (visible, batch) = editor_processes(p);
    if visible.is_empty() {
        if let Some(pid) = batch.first() {
            eprintln!("only a batch-mode Unity (pid {pid}) runs on this project; that is not allowed. Wait for it to end, then: unity-bridge open");
        } else {
            eprintln!("the Unity editor is not running on {}. Start it with: unity-bridge open", p.project);
        }
        return EXIT_NOT_RUNNING;
    }
    if heartbeat_age(p).is_none() {
        eprintln!("the editor runs but the bridge never started in it (Assets/Editor/AgentBridge not compiled yet?)");
        return EXIT_NOT_RUNNING;
    }

    if matches!(args.command.as_str(), "play" | "refresh" | "run-tests") {
        v2::restart_if_slow(p, args, &cmd_open);
    }
    let fields = if is_kit {
        v2::kit_fields(args)
    } else if args.command == "run" {
        match v2::run_fields(p, args) {
            Ok(fields) => fields,
            Err(code) => return code,
        }
    } else {
        build_fields(args)
    };
    let wire = if is_kit { "kit" } else { args.command.as_str() };
    let timeout = args.timeout.filter(|t| *t != 0.0).unwrap_or_else(|| default_timeout(&args.command));
    // The editor ends a wait or a routine itself a moment before the deadline, so the queue is never left blocked.
    let client_timeout = if is_kit || args.command == "run" { timeout + 5.0 } else { timeout };
    match send_with_deadline(p, wire, fields, timeout, client_timeout) {
        None => EXIT_TIMEOUT,
        Some(result) => {
            show(&result, args);
            if !args.json {
                let status = str_of(&result, "status");
                if status == "error" && str_of(&result, "message").starts_with("unknown command") {
                    println!("  the editor side of the bridge is older than this client: copy unity/Editor into Assets/Editor/AgentBridge again (not during Play mode)");
                }
                if status != "ok" && status != "blocked" && !matches!(args.command.as_str(), "refresh" | "run-tests") {
                    v2::log_miss(p, "failed", &format!("{} {} => {}", args.command, args.positional.join(" "), str_of(&result, "message")));
                    println!("  if the bridge itself was the problem here, say so in one line: unity-bridge feedback \"...\"");
                }
                for tip in v2::teach(p, args, &result) {
                    v2::log_tip(p, &args.command, &tip);
                    println!("  tip: {tip}");
                }
            }
            exit_code(str_of(&result, "status"))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stale_tick_threshold_covers_builds_through_run() {
        for c in ["execute", "run-tests", "refresh", "run"] {
            assert_eq!(stale_after_s(c), 240.0, "{c}");
        }
        assert_eq!(stale_after_s("state"), 30.0);
    }

    use super::*;

    #[test]
    fn sizes_parse() {
        assert_eq!(parse_size("960x540"), Some((960, 540)));
        assert_eq!(parse_size(" 1080X2316 "), Some((1080, 2316)));
        assert_eq!(parse_size("960"), None);
        assert_eq!(parse_size("0x10"), None);
        assert_eq!(parse_size("ax10"), None);
    }

    #[test]
    fn new_commands_are_known_and_take_their_flags() {
        for command in ["console", "get", "set", "add-component", "remove-component"] {
            assert!(COMMANDS.contains(&command), "{command} missing from COMMANDS");
        }
        let flags = |command: &str| options_for(command).into_iter().map(|(flag, _)| flag).collect::<Vec<_>>();
        for flag in ["--type", "--tail", "--count", "--since", "--grep", "--full", "--clear", "--mark"] {
            assert!(flags("console").contains(&flag), "console lacks {flag}");
        }
        for flag in ["--camera", "--scene-view", "--angles", "--target", "--size", "--sheet", "--isolate", "--simulate"] {
            assert!(flags("screenshot").contains(&flag), "screenshot lacks {flag}");
        }
        assert!(flags("set").contains(&"--save"));
        assert!(!flags("get").contains(&"--save"));
    }

    #[test]
    fn edit_fields_carry_object_field_value() {
        let mut args = Args::default();
        args.command = "set".to_string();
        args.positional = vec!["Hero".into(), "Rigidbody.mass".into(), "5".into()];
        args.save = true;
        let f = build_fields(&args);
        assert_eq!(f["arg"], json!("Hero"));
        assert_eq!(f["field"], json!("Rigidbody.mass"));
        assert_eq!(f["value"], json!("5"));
        assert_eq!(f["save"], json!(true));
    }

    #[test]
    fn screenshot_fields_only_name_what_was_asked() {
        let mut args = Args::default();
        args.command = "screenshot".to_string();
        args.positional = vec!["/tmp/x.png".into()];
        args.angles = Some("front,iso".into());
        args.size = Some("400x300".into());
        args.sheet = true;
        let f = build_fields(&args);
        assert_eq!(f["angles"], json!("front,iso"));
        assert_eq!((f["width"].clone(), f["height"].clone()), (json!(400), json!(300)));
        assert_eq!(f["sheet"], json!(true));
        assert!(f.get("sceneView").is_none());
    }
}
