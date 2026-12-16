//! v2: snippets compiled outside the editor, the kit commands, editor health and restart.

use crate::{editor_processes, heartbeat_age, read_json, scripting_dir, send, str_of, truthy, Args, Paths};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

const DEFAULT_USINGS: &str = "using System;\nusing System.Linq;\nusing System.Collections;\nusing System.Collections.Generic;\n\
using UnityEngine;\nusing UnityEditor;\nusing AgentBridge;\nusing Object = UnityEngine.Object;\nusing Random = UnityEngine.Random;\n";

// =====================================================================================================================
// run: wrap, compile, send
// =====================================================================================================================

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Expression,
    Statements,
}

/// Turns what the agent wrote into a compilation unit with `AebSnippet.Run(string arg)`.
/// A full class is taken as is; leading `using` lines are hoisted; a body with `yield` becomes a routine.
fn wrap(code: &str, shape: Shape) -> String {
    if code.contains("class AebSnippet") {
        return code.to_string();
    }
    let mut usings = String::new();
    let mut body_lines: Vec<&str> = Vec::new();
    let mut in_header = true;
    let mut skipped = 0;
    for line in code.lines() {
        let trimmed = line.trim();
        if in_header && (trimmed.is_empty() || (trimmed.starts_with("using ") && trimmed.ends_with(';') && !trimmed.contains('('))) {
            if !trimmed.is_empty() {
                usings.push_str(trimmed);
                usings.push('\n');
            }
            skipped += 1;
            continue;
        }
        in_header = false;
        body_lines.push(line);
    }
    let body = body_lines.join("\n");
    let line_directive = format!("#line {} \"snippet\"", skipped + 1);
    let is_routine = body.contains("yield return") || body.contains("yield break");
    let method = if is_routine {
        format!("    public static IEnumerator Run(string arg)\n    {{\n{line_directive}\n{body}\n#line hidden\n    }}\n")
    } else if shape == Shape::Expression {
        format!("    public static object Run(string arg)\n    {{\n        return (\n{line_directive}\n{body}\n#line hidden\n        );\n    }}\n")
    } else {
        format!("    public static object Run(string arg)\n    {{\n{line_directive}\n{body}\n#line hidden\n        ;\n#pragma warning disable 0162\n        return null;\n    }}\n")
    };
    format!("{DEFAULT_USINGS}{usings}public static class AebSnippet\n{{\n{method}}}\n")
}

fn fnv(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn dlls_in(dir: &Path) -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).filter(|p| p.extension().map(|x| x == "dll").unwrap_or(false)).collect())
        .unwrap_or_default();
    list.sort();
    list
}

/// Everything a snippet may reference: the .NET reference set, Unity's managed DLLs, the project's compiled
/// scripts, and the plugin DLLs the editor reports as loaded from the project folder.
fn references(p: &Paths) -> Vec<PathBuf> {
    let scripting = scripting_dir(&p.unity_app);
    let mut list = vec![scripting.join("NetStandard/ref/2.1.0/netstandard.dll")];
    list.extend(dlls_in(&scripting.join("NetStandard/compat/2.1.0/shims/netfx")));
    list.extend(dlls_in(&scripting.join("Managed/UnityEngine")));
    let script_assemblies = Path::new(&p.project).join("Library/ScriptAssemblies");
    list.extend(dlls_in(&script_assemblies));

    let mut names: std::collections::HashSet<String> =
        list.iter().filter_map(|x| x.file_name().map(|n| n.to_string_lossy().to_lowercase())).collect();
    let project = fs::canonicalize(&p.project).unwrap_or_else(|_| PathBuf::from(&p.project));
    if let Ok(text) = fs::read_to_string(Path::new(&p.project).join("AgentBridge/state/references.txt")) {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let path = PathBuf::from(line);
            let inside = path.starts_with(&project) || path.starts_with(&p.project);
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if inside && path.exists() && names.insert(name) {
                list.push(path);
            }
        }
    }
    list
}

struct Compiled {
    dll: PathBuf,
    seconds: f64,
    cached: bool,
}

fn compile_once(p: &Paths, source: &str, dir: &Path) -> Result<Compiled, String> {
    let stamp = fs::metadata(Path::new(&p.project).join("Library/ScriptAssemblies/Assembly-CSharp.dll"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let hash = fnv(&format!("{source}\n{stamp}"));
    let dll = dir.join(format!("aeb_{hash:016x}.dll"));
    if dll.exists() {
        return Ok(Compiled { dll, seconds: 0.0, cached: true });
    }
    let scripting = scripting_dir(&p.unity_app);
    let dotnet = scripting.join("NetCoreRuntime/dotnet");
    let csc = scripting.join("DotNetSdkRoslyn/csc.dll");
    if !dotnet.exists() || !csc.exists() {
        return Err(format!("Unity's C# compiler was not found under {} (set UNITY_BRIDGE_APP to the Unity.app of this project; on Linux, the Editor folder that holds Unity and Data)", scripting.display()));
    }
    let source_file = dir.join(format!("aeb_{hash:016x}.cs"));
    let rsp_file = dir.join(format!("aeb_{hash:016x}.rsp"));
    let tmp = dir.join(format!("aeb_{hash:016x}.tmp.dll"));
    fs::write(&source_file, source).map_err(|e| e.to_string())?;
    let mut rsp = format!("-target:library\n-nologo\n-nostdlib\n-optimize+\n-debug-\n-nowarn:1701,1702,0162,0168,0219\n-out:\"{}\"\n", tmp.display());
    for r in references(p) {
        rsp.push_str(&format!("-r:\"{}\"\n", r.display()));
    }
    rsp.push_str(&format!("\"{}\"\n", source_file.display()));
    fs::write(&rsp_file, rsp).map_err(|e| e.to_string())?;

    let started = Instant::now();
    let output = Command::new(&dotnet)
        .arg(&csc)
        .arg(format!("@{}", rsp_file.display()))
        .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .output()
        .map_err(|e| format!("could not run the compiler: {e}"))?;
    let _ = fs::remove_file(&rsp_file);
    let _ = fs::remove_file(&source_file);
    if !output.status.success() || !tmp.exists() {
        let _ = fs::remove_file(&tmp);
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        return Err(text.trim().to_string());
    }
    fs::rename(&tmp, &dll).map_err(|e| e.to_string())?;
    Ok(Compiled { dll, seconds: started.elapsed().as_secs_f64(), cached: false })
}

fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|age| age > Duration::from_secs(86_400))
            .unwrap_or(false);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Compiles the snippet. A one-liner is tried as an expression first (so `Kit.State()` returns its value),
/// then as statements.
fn compile(p: &Paths, code: &str) -> Result<Compiled, String> {
    let dir = Path::new(&p.project).join("AgentBridge/snippets");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    prune(&dir);
    let single = !code.contains("class AebSnippet") && !code.contains("yield ") && !code.trim().trim_end_matches(';').contains(';')
        && !code.trim_start().starts_with("return ") && !code.contains('{');
    if single {
        let expression = code.trim().trim_end_matches(';');
        if let Ok(done) = compile_once(p, &wrap(expression, Shape::Expression), &dir) {
            return Ok(done);
        }
    }
    compile_once(p, &wrap(code, Shape::Statements), &dir)
}

pub fn run_fields(p: &Paths, args: &Args) -> Result<Map<String, Value>, i32> {
    let (code, label, arg) = match &args.code {
        Some(code) => (code.clone(), "inline".to_string(), args.positional.first().cloned()),
        None => {
            let Some(file) = args.positional.first() else {
                eprintln!("run needs a snippet file (use - for stdin) or --code '...'");
                return Err(2);
            };
            let text = if file == "-" {
                let mut text = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).map(|_| text)
            } else {
                fs::read_to_string(file)
            };
            match text {
                Ok(text) => (text, file.clone(), args.positional.get(1).cloned()),
                Err(e) => {
                    eprintln!("could not read the snippet {file}: {e}");
                    return Err(2);
                }
            }
        }
    };
    match compile(p, &code) {
        Err(errors) => {
            println!("run: failed before the editor: the snippet does not compile");
            let first = errors.lines().find(|l| l.contains("error")).unwrap_or("").rsplit_once("/snippets/").map(|(_, r)| r.to_string()).unwrap_or_default();
            log_miss(p, "snippet", &format!("{} => {first}", code.trim()));
            for line in errors.lines().filter(|l| l.contains("error") || l.contains("warning CS")).take(40) {
                let line = line.trim();
                println!("  {}", line.rsplit_once("/snippets/").map(|(_, rest)| rest).unwrap_or(line));
            }
            if !errors.contains("error") {
                println!("  {errors}");
            }
            Err(1)
        }
        Ok(done) => {
            if !args.json {
                if done.cached {
                    println!("snippet: compiled before, reused");
                } else {
                    println!("snippet: compiled outside the editor in {:.2} s", done.seconds);
                }
            }
            let mut f = Map::new();
            f.insert("path".into(), json!(done.dll.to_string_lossy()));
            f.insert("label".into(), json!(label));
            f.insert("arg".into(), arg.map(|a| json!(a)).unwrap_or(Value::Null));
            f.insert("force".into(), json!(args.force));
            Ok(f)
        }
    }
}

/// Who is calling, in words another agent can recognise: UNITY_BRIDGE_CLIENT, or the Orca terminal, or the folder,
/// plus the parent process id. Stable across the calls of one agent session.
pub fn client_label() -> String {
    extern "C" {
        fn getppid() -> i32;
    }
    let ppid = unsafe { getppid() };
    let name = std::env::var("UNITY_BRIDGE_CLIENT").ok().filter(|v| !v.is_empty())
        .or_else(|| std::env::var("ORCA_TERMINAL_HANDLE").ok().filter(|v| !v.is_empty()).map(|h| h.chars().take(13).collect()))
        .or_else(|| std::env::current_dir().ok().and_then(|d| d.file_name().map(|n| n.to_string_lossy().to_string())))
        .unwrap_or_default();
    format!("{name} pid {ppid}").trim().to_string()
}

/// ", 12 min ago" for a UTC stamp the editor wrote (yyyy-MM-ddTHH:mm:ss...); empty when it cannot be read.
pub fn ago(utc: &str) -> String {
    let n = |a: usize, b: usize| utc.get(a..b).and_then(|s| s.parse::<i64>().ok());
    let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) = (n(0, 4), n(5, 7), n(8, 10), n(11, 13), n(14, 16), n(17, 19)) else {
        return String::new();
    };
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let then = days * 86400 + h * 3600 + mi * 60 + s;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_secs() as i64).unwrap_or(then);
    let age = (now - then).max(0);
    if age < 90 { format!(", {age} s ago") } else if age < 5400 { format!(", {} min ago", age / 60) } else { format!(", {:.1} h ago", age as f64 / 3600.0) }
}

pub fn kit_fields(args: &Args) -> Map<String, Value> {
    let mut f = Map::new();
    f.insert("op".into(), json!(args.command));
    f.insert("arg".into(), args.positional.first().map(|a| json!(a)).unwrap_or(Value::Null));
    if args.command == "state" && args.all {
        f.insert("arg".into(), json!("all"));
    }
    if let Some(depth) = args.depth {
        f.insert("depth".into(), json!(depth));
    }
    f.insert("force".into(), json!(args.force));
    f
}

// =====================================================================================================================
// health and restart
// =====================================================================================================================

/// The latest status the editor wrote by itself (every 2 s); no command needed.
pub fn heartbeat(p: &Paths) -> Option<Value> {
    if heartbeat_age(p)? > 10.0 {
        return None;
    }
    read_json(&p.heartbeat)
}

pub fn health_line(e: &Value) -> Option<String> {
    let health = e.get("health").and_then(Value::as_str).filter(|h| !h.is_empty())?;
    let last = e.get("lastReloadSeconds").and_then(Value::as_f64).unwrap_or(0.0);
    let median = e.get("reloadMedianSeconds").and_then(Value::as_f64).unwrap_or(0.0);
    Some(if health == "slow" {
        format!("  health: SLOW, {}. Fix: unity-bridge restart", str_of(e, "healthReason"))
    } else if last > 0.0 {
        format!("  health: ok (last domain reload {last:.1} s, median {median:.1} s)")
    } else {
        "  health: ok (no domain reload measured yet)".to_string()
    })
}

fn idle_problem(e: &Value) -> Option<String> {
    if truthy(e.get("runningCommand")) {
        return Some(format!("a command is running ({})", str_of(e, "runningCommand")));
    }
    if e.get("queueLength").and_then(Value::as_i64).unwrap_or(0) > 0 {
        return Some("commands are queued".to_string());
    }
    if truthy(e.get("isPlaying")) {
        return Some("the editor is in Play mode".to_string());
    }
    if truthy(e.get("dirtyScenes")) {
        return Some("a scene has unsaved changes".to_string());
    }
    None
}

pub fn held_by(p: &Paths) -> Option<String> {
    for name in &p.hold_if_running {
        let out = Command::new("pgrep").args(["-x", name]).output().ok()?;
        if !String::from_utf8_lossy(&out.stdout).trim().is_empty() {
            return Some(name.clone());
        }
    }
    None
}

/// Closes the editor and starts a fresh one. Returns an exit code.
pub fn restart(p: &Paths, args: &Args, open: &dyn Fn(&Paths, &Args) -> i32) -> i32 {
    let Some(status) = send(p, "status", Map::new(), 30.0, false) else { return crate::EXIT_TIMEOUT };
    let editor = status.get("editor").cloned().unwrap_or(Value::Null);
    if args.if_slow && editor.get("health").and_then(Value::as_str) != Some("slow") {
        println!("restart: not needed, {}", health_line(&editor).unwrap_or_else(|| "the editor reports no health data".to_string()).trim());
        return 0;
    }
    if !args.force {
        if let Some(problem) = idle_problem(&editor) {
            println!("restart: blocked, {problem} (pass --force to restart anyway)");
            return 5;
        }
        if let Some(name) = held_by(p) {
            println!("restart: blocked, {name} is running and the editor would not be started again (pass --force)");
            return 5;
        }
    }
    let mut fields = Map::new();
    fields.insert("force".into(), json!(args.force));
    match send(p, "quit", fields, 60.0, false) {
        None => return crate::EXIT_TIMEOUT,
        Some(result) if str_of(&result, "status") != "ok" => {
            println!("restart: {}: {}", str_of(&result, "status"), str_of(&result, "message"));
            return crate::exit_code(str_of(&result, "status"));
        }
        Some(_) => println!("restart: the editor is closing"),
    }
    let started = Instant::now();
    while !editor_processes(p).0.is_empty() {
        if started.elapsed() > Duration::from_secs(180) {
            eprintln!("restart: the editor did not close within 180 s (a dialog may be open)");
            return crate::EXIT_TIMEOUT;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("restart: closed after {:.0} s, starting a fresh editor", started.elapsed().as_secs_f64());
    std::thread::sleep(Duration::from_secs(2));
    let code = open(p, args);
    if code == 0 {
        println!("restart: done in {:.0} s", started.elapsed().as_secs_f64());
    }
    code
}

/// Before play, refresh and test runs: a slow editor is restarted first, when nothing else is using it.
pub fn restart_if_slow(p: &Paths, args: &Args, open: &dyn Fn(&Paths, &Args) -> i32) {
    if args.no_restart || std::env::var("UNITY_BRIDGE_AUTO_RESTART").map(|v| v == "0").unwrap_or(false) {
        return;
    }
    let Some(editor) = heartbeat(p) else { return };
    if editor.get("health").and_then(Value::as_str) != Some("slow") || idle_problem(&editor).is_some() || held_by(p).is_some() {
        return;
    }
    println!("the editor is slow ({}): restarting it first", str_of(&editor, "healthReason"));
    let mut restart_args = Args::default();
    restart_args.command = "restart".to_string();
    let code = restart(p, &restart_args, open);
    if code != 0 {
        println!("the restart did not finish (exit {code}); sending the command anyway");
    }
}

// =====================================================================================================================
// Teaching: the tool corrects the habit on the call where it shows, so an agent that has read nothing still learns
// =====================================================================================================================

fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Scripts added to the project and not known to git, changed in the last half hour: (path, class names in it).
fn new_scripts(p: &Paths) -> Vec<(String, Vec<String>)> {
    let out = Command::new("git")
        .args(["-C", &p.project, "ls-files", "--others", "--exclude-standard", "--", "Assets"])
        .output();
    let Ok(out) = out else { return Vec::new() };
    let mut list = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.ends_with(".cs")) {
        let full = Path::new(&p.project).join(line);
        let recent = fs::metadata(&full).and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .map(|age| age < Duration::from_secs(1800))
            .unwrap_or(false);
        if !recent {
            continue;
        }
        let text = fs::read_to_string(&full).unwrap_or_default();
        let classes = text.split("class ").skip(1)
            .filter_map(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_').next())
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        list.push((line.to_string(), classes));
    }
    list
}

/// How many times this key was sent in the last `window` seconds, this call included.
fn repeats(p: &Paths, key: &str, window: u64) -> usize {
    let file = Path::new(&p.project).join("AgentBridge/state/recent-calls.txt");
    let now = now_secs();
    let mut lines: Vec<String> = fs::read_to_string(&file).unwrap_or_default().lines()
        .filter(|l| l.split_once(' ').and_then(|(t, _)| t.parse::<u64>().ok()).map(|t| now.saturating_sub(t) <= 300).unwrap_or(false))
        .map(str::to_string)
        .collect();
    lines.push(format!("{now} {key}"));
    let start = lines.len().saturating_sub(60);
    let _ = fs::write(&file, lines[start..].join("\n") + "\n");
    lines.iter().filter(|l| l.split_once(' ').map(|(t, k)| k == key && now.saturating_sub(t.parse::<u64>().unwrap_or(0)) <= window).unwrap_or(false)).count()
}

/// Tips printed after a result. Each one names the cheaper command for what the agent just did.
pub fn teach(p: &Paths, args: &Args, result: &Value) -> Vec<String> {
    let mut tips = Vec::new();
    let command = args.command.as_str();
    let scripts_file = Path::new(&p.project).join("AgentBridge/state/new-scripts.txt");
    const RUN_HINT: &str = "A probe or driver needs no script in the project: `unity-bridge run FILE.cs [arg]` compiles it outside the editor in 0.5 s \
and runs it inside the game, also in Play mode, with no compile and no domain reload (`unity-bridge --help`).";

    if command == "refresh" && result.get("compiled").and_then(Value::as_bool) == Some(true) {
        let scripts = new_scripts(p);
        let listing: String = scripts.iter().map(|(path, classes)| format!("{path}\t{}\n", classes.join(","))).collect();
        let _ = fs::write(&scripts_file, listing);
        if !scripts.is_empty() {
            let names: Vec<&str> = scripts.iter().take(3).map(|(path, _)| path.rsplit('/').next().unwrap_or(path)).collect();
            let seconds = result.get("seconds").and_then(Value::as_f64).unwrap_or(0.0);
            tips.push(format!("this {seconds:.0} s compile included {} new script(s) not in git ({}). {RUN_HINT}", scripts.len(), names.join(", ")));
        }
    }

    if command == "execute" {
        let method = args.positional.first().cloned().unwrap_or_default();
        let class = method.rsplit('.').nth(1).unwrap_or("").to_string();
        let known = fs::read_to_string(&scripts_file).unwrap_or_default();
        let temporary = !class.is_empty() && known.lines().any(|l| l.split_once('\t').map(|(_, c)| c.split(',').any(|x| x == class)).unwrap_or(false));
        if temporary && repeats(p, &format!("tip-execute:{class}"), 600) == 1 {
            tips.push(format!("{class} is a new script that is not in git. {RUN_HINT}"));
        }
        // the same method with different arguments is a sequence of steps, not polling (Mac feedback 2026-12-14)
        let arg = args.positional.get(1).cloned().unwrap_or_default();
        if repeats(p, &format!("execute:{method}:{arg}"), 60) == 5 {
            tips.push("the same execute 5 times in a minute looks like polling. Wait inside the editor in ONE call: `unity-bridge wait \"active:NAME\" --timeout S`, \
or a `unity-bridge run` snippet with `yield return Kit.Until(() => condition, S, \"what\");`.".to_string());
        }
    }

    let game_view_shot = args.camera.is_none() && !args.scene_view && args.angles.is_none() && args.target.is_none();
    if command == "screenshot" && game_view_shot && repeats(p, "screenshot", 90) == 3 {
        tips.push("3 screenshots in 90 s. To find out where the game is use `unity-bridge state` (text, 0.2 s) or `unity-bridge dump NAME`; \
to wait for a moment use `unity-bridge wait ...`. A screenshot is proof, taken once when the state is already known.".to_string());
    }

    if matches!(command, "state" | "active" | "dump" | "texts" | "clickables") && repeats(p, &format!("kit:{command}:{}", args.positional.first().cloned().unwrap_or_default()), 60) == 5 {
        tips.push("the same check 5 times in a minute looks like polling. `unity-bridge wait \"active:NAME\" --timeout S` blocks inside the editor and returns once \
(conditions: active:, inactive:, text:, notext:, scene:, playing, stopped).".to_string());
    }

    if command == "run" {
        let key = format!("run:{}:{}", args.positional.first().cloned().unwrap_or_default(), fnv(args.code.as_deref().unwrap_or("")));
        if repeats(p, &key, 60) == 5 {
            tips.push("the same snippet 5 times in a minute looks like polling. Put the wait inside it: `yield return Kit.Until(() => condition, S, \"what\");` \
and the whole check is one call.".to_string());
        }
    }
    tips
}

// =====================================================================================================================
// The feedback loop: agents say what slowed them, the logs say where the time went, report puts both on one page
// =====================================================================================================================

fn append(path: &Path, line: &str) {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

fn day_of(secs: u64) -> String {
    let (y, m, d) = crate::civil((secs / 86_400) as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn log_tip(p: &Paths, command: &str, tip: &str) {
    let kind = if tip.contains("new script") { "driver-script" } else if tip.contains("screenshots") { "screenshot-polling" } else { "polling" };
    append(&Path::new(&p.project).join("AgentBridge/tips.log"), &format!("{} {kind} {command}", day_of(now_secs())));
}

pub const FEEDBACK_AREAS: &[&str] = &["editor", "device", "suite", "view", "docs", "other"];

/// The one feedback store per machine (the Mac agent's is on the Mac): ~/.config/unity-bridge/feedback.log.
pub fn feedback_store() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(|h| Path::new(&h).join(".config/unity-bridge/feedback.log"))
}

/// One store line: `PROJECT | DAY pid N | [AREA] text` (PROJECT is `-` outside a project; old lines have no [AREA]).
pub fn feedback_line(project: &str, day: &str, pid: u32, area: &str, text: &str) -> String {
    let flat: String = text.replace(['\n', '\r'], " ").split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{} | {day} pid {pid} | [{area}] {flat}", if project.is_empty() { "-" } else { project })
}

/// `unity-bridge feedback [--area A] "text"` and `unity-bridge feedback --list [--days N] [--area A]`.
/// Works in any folder: no project needed. Inside a project the line also goes to its AgentBridge/feedback.log,
/// which `report` reads.
pub fn feedback_cli(raw: &[String]) -> i32 {
    let usage = "usage: unity-bridge feedback [--area editor|device|suite|view|docs|other] \"what was slow, missing, wrong or confusing\"\n       unity-bridge feedback --list [--days N] [--area A]";
    let (mut area, mut list, mut days, mut words) = (None::<String>, false, 3650u64, vec![]);
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--area" if i + 1 < raw.len() => {
                area = Some(raw[i + 1].clone());
                i += 1;
            }
            "--list" => list = true,
            "--days" if i + 1 < raw.len() => {
                days = raw[i + 1].parse().unwrap_or(7);
                i += 1;
            }
            "-h" | "--help" => {
                println!("{usage}");
                return 0;
            }
            w => words.push(w.to_string()),
        }
        i += 1;
    }
    if let Some(a) = &area {
        if !FEEDBACK_AREAS.contains(&a.as_str()) {
            eprintln!("feedback: area '{a}' is not one of {}\n{usage}", FEEDBACK_AREAS.join(", "));
            return 2;
        }
    }
    let Some(store) = feedback_store() else {
        eprintln!("feedback: no HOME");
        return 2;
    };
    if list {
        let since = day_of(now_secs().saturating_sub(days * 86_400));
        let text = fs::read_to_string(&store).unwrap_or_default();
        let mut n = 0;
        for line in text.lines() {
            let parts: Vec<&str> = line.splitn(3, " | ").collect();
            let day = parts.get(1).map(|d| d.chars().take(10).collect::<String>()).unwrap_or_default();
            if day < since {
                continue;
            }
            if let Some(a) = &area {
                if !parts.get(2).map_or(false, |x| x.starts_with(&format!("[{a}]"))) {
                    continue;
                }
            }
            println!("{line}");
            n += 1;
        }
        println!("feedback: {n} line(s) in {}", store.display());
        return 0;
    }
    let text = words.join(" ");
    if text.trim().is_empty() {
        eprintln!("feedback needs a sentence: what was slow, missing, wrong or confusing\n{usage}");
        return 2;
    }
    let project = std::env::var("UNITY_BRIDGE_PROJECT").ok().filter(|p| !p.is_empty()).or_else(crate::project_around_cwd).unwrap_or_default();
    let area = area.unwrap_or_else(|| if project.is_empty() { "other".into() } else { "editor".into() });
    let day = day_of(now_secs());
    let line = feedback_line(&project, &day, std::process::id(), &area, &text);
    append(&store, &line);
    if !project.is_empty() {
        let local = line.splitn(2, " | ").nth(1).unwrap_or(&line).to_string();
        append(&Path::new(&project).join("AgentBridge/feedback.log"), &local);
    }
    println!("feedback: saved to {} ({area}). It is read in the next bridge review: unity-bridge feedback --list", store.display());
    0
}

#[derive(Default)]
struct Day {
    commands: u32,
    editor_seconds: f64,
    queued_seconds: f64,
    compiles: u32,
    compile_seconds: f64,
    plays: Vec<f64>,
    execute: u32,
    direct: u32,
    screenshots: u32,
    failed: u32,
}

/// `unity-bridge report [--days N]`: where the editor time went, how much of the work used the cheap commands,
/// which habits the tips caught, and what agents wrote. The page to read before improving the bridge.
pub fn report(p: &Paths, args: &Args) -> i32 {
    let days = args.depth.unwrap_or(7).max(1) as u64;
    let first_day = day_of(now_secs().saturating_sub((days - 1) * 86_400));
    let root = Path::new(&p.project).join("AgentBridge");
    let text = fs::read(root.join("bridge.log")).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mut by_day: std::collections::BTreeMap<String, Day> = std::collections::BTreeMap::new();
    let mut slow: Vec<(f64, String)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}');
        let dated = line.len() >= 24 && line.is_char_boundary(10) && line.as_bytes()[0].is_ascii_digit() && line.as_bytes()[4] == b'-' && line.as_bytes()[7] == b'-';
        if !dated || &line[..10] < first_day.as_str() {
            continue;
        }
        let Some((head, message)) = line.split_once(" -> ") else { continue };
        let Some(command) = head.rsplit(' ').next() else { continue };
        let number_after = |marker: &str| message.split_once(marker).and_then(|(_, rest)| rest.split(' ').next()).and_then(|n| n.parse::<f64>().ok());
        let seconds = number_after(" in ").unwrap_or(0.0);
        let queued = number_after("(queued ").unwrap_or(0.0);
        let day = by_day.entry(line[..10].to_string()).or_default();
        day.commands += 1;
        day.editor_seconds += seconds;
        day.queued_seconds += queued;
        if !message.starts_with("ok") {
            day.failed += 1;
        }
        match command {
            "refresh" if message.contains("scripts compiled") => {
                day.compiles += 1;
                day.compile_seconds += seconds;
            }
            "play" if message.contains("in Play mode") && !message.contains("already") => day.plays.push(seconds),
            "execute" => day.execute += 1,
            "run" | "kit" => day.direct += 1,
            "screenshot" => day.screenshots += 1,
            _ => {}
        }
        if seconds >= 60.0 {
            slow.push((seconds, format!("{} {command}: {}", &line[..16], crate::clip(message, 90))));
        }
    }

    println!("bridge report, last {days} day(s), {}", p.project);
    println!("{:10} {:>6} {:>9} {:>9} {:>9} {:>10} {:>9} {:>8} {:>7}", "day", "cmds", "editor h", "queued h", "compiles", "compile s", "play s", "direct %", "shots");
    let mut total = Day::default();
    for (name, d) in &by_day {
        let mut plays = d.plays.clone();
        plays.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let play = plays.get(plays.len() / 2).copied().unwrap_or(0.0);
        let direct = if d.execute + d.direct > 0 { 100.0 * d.direct as f64 / (d.execute + d.direct) as f64 } else { 0.0 };
        let compile = if d.compiles > 0 { d.compile_seconds / d.compiles as f64 } else { 0.0 };
        println!("{name:10} {:6} {:9.2} {:9.2} {:9} {compile:10.1} {play:9.1} {direct:8.0} {:7}", d.commands, d.editor_seconds / 3600.0, d.queued_seconds / 3600.0, d.compiles, d.screenshots);
        total.commands += d.commands;
        total.editor_seconds += d.editor_seconds;
        total.queued_seconds += d.queued_seconds;
        total.compiles += d.compiles;
        total.compile_seconds += d.compile_seconds;
        total.execute += d.execute;
        total.direct += d.direct;
        total.screenshots += d.screenshots;
        total.failed += d.failed;
    }
    println!("columns: compile s = average refresh with a compile; play s = median Play entry; direct % = share of run and kit commands among run + kit + execute (higher is better)");
    println!("\ntotals: {} commands, {:.1} h editor time, {:.1} h queued, {} compiles ({:.1} h), {} not ok",
        total.commands, total.editor_seconds / 3600.0, total.queued_seconds / 3600.0, total.compiles, total.compile_seconds / 3600.0, total.failed);

    let tips = fs::read_to_string(root.join("tips.log")).unwrap_or_default();
    let mut kinds: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
    for line in tips.lines().filter(|l| l.len() > 10 && &l[..10] >= first_day.as_str()) {
        *kinds.entry(line.split(' ').nth(1).unwrap_or("?").to_string()).or_default() += 1;
    }
    println!("\nhabits the tips caught: {}", if kinds.is_empty() { "none".to_string() } else { kinds.iter().map(|(k, n)| format!("{k} x{n}")).collect::<Vec<_>>().join(", ") });

    slow.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    println!("\nslowest commands:");
    for (seconds, what) in slow.iter().take(8) {
        println!("  {seconds:7.0} s  {what}");
    }
    if slow.is_empty() {
        println!("  none over 60 s");
    }

    report_misses(p, &first_day);

    let feedback = fs::read_to_string(root.join("feedback.log")).unwrap_or_default();
    let notes: Vec<&str> = feedback.lines().filter(|l| l.len() > 10 && &l[..10] >= first_day.as_str()).collect();
    println!("\nfeedback from agents ({}):", notes.len());
    for note in notes.iter().rev().take(30) {
        println!("  {note}");
    }
    0
}

// =====================================================================================================================
// Hooks for agent harnesses (Claude Code): `unity-bridge hook remind` and `unity-bridge hook guard`
// =====================================================================================================================

pub const REMINDER: &str = "Unity work here goes through `unity-bridge` (Agent-Unity Bridge; `unity-bridge --help` lists every command).\n\
- Never start a second Unity, never batch mode, never kill the editor: `unity-bridge open`, `restart`, `status`.\n\
- To look inside the running game do NOT add a driver script to the project. Use `unity-bridge state`, `dump`, `tap`, `wait \"active:NAME\"`, \
or `unity-bridge run FILE.cs [arg]`: C# compiled outside the editor in 0.5 s, run inside the game, also in Play mode, no compile, no domain reload. \
One `run` with `yield return Kit.Until(() => condition, seconds, \"what\");` does a whole check in one call.\n\
- A screenshot is proof, taken once when the state is known; never a way to find out where the game is.\n\
- What went wrong (compile errors, exceptions, warnings): `unity-bridge console`, not the Editor.log.\n\
- Do not change scripts in a project whose editor is in Play mode (`unity-bridge status` first).\n\
- Emulators and phones (dev builds): `unity-bridge device ...`; release suites: `unity-bridge suite plan|run|validate`.\n\
- Every time the bridge cost you time (slow, wrong, missing, confusing): one line, any folder, \
`unity-bridge feedback --area editor|device|suite \"what happened\"`.";

fn relevant(p: &Paths, cwd: &str) -> bool {
    let markers: Vec<String> = std::env::var("UNITY_BRIDGE_REMIND_IN").ok()
        .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();
    let in_project = !p.project.is_empty() && cwd.starts_with(&p.project);
    in_project || markers.iter().any(|m| cwd.contains(m.as_str())) || p.remind_in.iter().any(|m| cwd.contains(m.as_str()))
        || Path::new(cwd).join("ProjectSettings/ProjectVersion.txt").exists()
}

/// Reads the hook's JSON from stdin. `remind` prints the rules at session start and after a compaction;
/// `guard` refuses a shell command that would start, script or kill Unity behind the bridge's back (exit 2).
pub fn hook(p: &Paths, mode: &str) -> i32 {
    let mut text = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut text);
    let input: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let cwd = input.get("cwd").and_then(Value::as_str).map(str::to_string)
        .or_else(|| std::env::current_dir().ok().map(|d| d.to_string_lossy().into_owned()))
        .unwrap_or_default();
    match mode {
        "remind" => {
            if relevant(p, &cwd) {
                println!("{REMINDER}");
            }
            0
        }
        "guard" => {
            let command = input.get("tool_input").and_then(|t| t.get("command")).and_then(Value::as_str).unwrap_or("");
            let low = command.to_lowercase();
            let unity_binary = low.contains("unity.app/contents/macos/unity") || low.contains("unity.exe") || low.contains("/editor/unity ");
            let batch = unity_binary && ["-batchmode", "-executemethod", "-runtests", "-quit", "-projectpath"].iter().any(|f| low.contains(f));
            let opens = low.contains("open ") && low.contains("unity") && low.contains("-projectpath");
            let kills = ["pkill", "killall"].iter().any(|k| low.contains(k)) && low.contains("unity") && !low.contains("unity-bridge");
            if batch || opens || kills {
                eprintln!("Blocked by Agent-Unity Bridge: this command would start, script or kill Unity directly.\n{REMINDER}");
                return 2;
            }
            0
        }
        _ => {
            eprintln!("usage: unity-bridge hook remind|guard   (reads the hook JSON from stdin)");
            2
        }
    }
}

// =====================================================================================================================
// Silent feedback: what agents tried and what went wrong, recorded without asking them
// =====================================================================================================================

/// One line in AgentBridge/misses.log: kind, then what happened. Kinds: usage (a command or flag that does not
/// exist), snippet (code that did not compile), failed (a command the editor could not do).
pub fn log_miss(p: &Paths, kind: &str, what: &str) {
    if p.project.is_empty() {
        return;
    }
    let flat: String = what.replace(['\n', '\r'], " ").chars().take(300).collect();
    append(&Path::new(&p.project).join("AgentBridge/misses.log"), &format!("{} {kind} | {flat}", day_of(now_secs())));
}

/// The part of a miss that repeats, so that equal problems count together.
fn miss_key(kind: &str, text: &str) -> String {
    match kind {
        "snippet" => text.split("error ").nth(1).unwrap_or(text).chars().take(110).collect(),
        "usage" => text.chars().take(110).collect(),
        _ => {
            // Drop the numbers and quoted names that differ between two cases of the same failure.
            let mut key = String::new();
            let mut in_quote = false;
            for c in text.chars() {
                if c == '\'' {
                    in_quote = !in_quote;
                    key.push(c);
                } else if !in_quote && !c.is_ascii_digit() {
                    key.push(c);
                }
            }
            key.chars().take(90).collect()
        }
    }
}

pub fn report_misses(p: &Paths, first_day: &str) {
    let text = fs::read_to_string(Path::new(&p.project).join("AgentBridge/misses.log")).unwrap_or_default();
    let titles = [("usage", "what agents typed that does not exist (wishes and confusing names)"),
        ("snippet", "snippets that did not compile (missing or confusing API)"),
        ("failed", "commands the editor could not do")];
    for (kind, title) in titles {
        let mut counts: std::collections::HashMap<String, (u32, String)> = std::collections::HashMap::new();
        for line in text.lines().filter(|l| l.len() > 12 && &l[..10] >= first_day) {
            let Some((head, what)) = line.split_once(" | ") else { continue };
            if head.split(' ').nth(1) != Some(kind) {
                continue;
            }
            let entry = counts.entry(miss_key(kind, what)).or_insert((0, what.to_string()));
            entry.0 += 1;
        }
        let mut rows: Vec<(u32, String)> = counts.into_values().collect();
        rows.sort_by(|a, b| b.0.cmp(&a.0));
        println!("\n{title}: {}", if rows.is_empty() { "none".to_string() } else { format!("{} kinds", rows.len()) });
        for (count, example) in rows.iter().take(8) {
            println!("  x{count:<3} {}", crate::clip(example, 150));
        }
    }
}
