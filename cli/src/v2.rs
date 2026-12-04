//! v2: snippets compiled outside the editor, the kit commands, editor health and restart.

use crate::{editor_processes, heartbeat_age, read_json, send, str_of, truthy, Args, Paths};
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
    let scripting = Path::new(&p.unity_app).join("Contents/Resources/Scripting");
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
    let scripting = Path::new(&p.unity_app).join("Contents/Resources/Scripting");
    let dotnet = scripting.join("NetCoreRuntime/dotnet");
    let csc = scripting.join("DotNetSdkRoslyn/csc.dll");
    if !dotnet.exists() || !csc.exists() {
        return Err(format!("Unity's C# compiler was not found under {} (set UNITY_BRIDGE_APP to the Unity.app of this project)", scripting.display()));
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

pub fn kit_fields(args: &Args) -> Map<String, Value> {
    let mut f = Map::new();
    f.insert("op".into(), json!(args.command));
    f.insert("arg".into(), args.positional.first().map(|a| json!(a)).unwrap_or(Value::Null));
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
