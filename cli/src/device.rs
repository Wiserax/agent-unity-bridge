use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const DEFAULT_PORT: u16 = 47800;
pub const DEFAULT_PACKAGE: &str = "com.dreamcore.autoknights";
pub const DEFAULT_ACTIVITY: &str = "com.unity3d.player.UnityPlayerActivity";
pub const GATE_WARNING: &str = "Cannot complete operation as server";
/// Every adb call ends in this time (install: ADB_INSTALL_S): a hung or offline device fails the step, it never hangs the run.
pub const ADB_S: f64 = 60.0;
pub const ADB_INSTALL_S: f64 = 600.0;

// =====================================================================================================================
// adb: one resolver for the whole CLI
// =====================================================================================================================

static ADB_OVERRIDE: OnceLock<String> = OnceLock::new();
static ADB_RESOLVED: OnceLock<Result<String, String>> = OnceLock::new();

/// `--adb-path PATH`: the first choice of the resolver (call before the first adb use).
pub fn set_adb_override(path: &str) {
    let _ = ADB_OVERRIDE.set(path.to_string());
}

/// Where adb is, in this order: --adb-path, $ADB, $ANDROID_HOME|$ANDROID_SDK_ROOT /platform-tools/adb,
/// ~/Library/Android/sdk/platform-tools/adb (macOS), ~/Android/Sdk/platform-tools/adb, then PATH.
/// A flag or $ADB that points at no file is an error (not silently skipped); the rest is first found.
/// Err names everything that was tried.
pub fn resolve_adb(flag: Option<&str>, env: &dyn Fn(&str) -> Option<String>, path_var: &str, is_file: &dyn Fn(&Path) -> bool) -> Result<String, String> {
    let mut tried: Vec<String> = vec![];
    let explicit = [("--adb-path", flag.map(str::to_string)), ("$ADB", env("ADB"))];
    for (what, v) in explicit {
        if let Some(v) = v.filter(|v| !v.is_empty()) {
            if is_file(Path::new(&v)) {
                return Ok(v);
            }
            return Err(format!("adb: {what} is {v}, which is not a file (tried: {what} {v})"));
        }
        tried.push(format!("{what} (not set)"));
    }
    for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        match env(k).filter(|v| !v.is_empty()) {
            Some(v) => {
                let p = Path::new(&v).join("platform-tools/adb");
                if is_file(&p) {
                    return Ok(p.to_string_lossy().to_string());
                }
                tried.push(p.to_string_lossy().to_string());
            }
            None => tried.push(format!("${k} (not set)")),
        }
    }
    if let Some(h) = env("HOME").filter(|v| !v.is_empty()) {
        for rel in ["Library/Android/sdk/platform-tools/adb", "Android/Sdk/platform-tools/adb"] {
            let p = Path::new(&h).join(rel);
            if is_file(&p) {
                return Ok(p.to_string_lossy().to_string());
            }
            tried.push(p.to_string_lossy().to_string());
        }
    }
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let p = Path::new(dir).join("adb");
        if is_file(&p) {
            return Ok(p.to_string_lossy().to_string());
        }
    }
    tried.push("adb on PATH".to_string());
    Err(format!("adb not found. Tried, in order: {}. Install the Android SDK platform-tools, or give --adb-path PATH / set ADB=PATH", tried.join("; ")))
}

/// The adb binary for this process (resolved once).
pub fn adb_binary() -> Result<String, String> {
    ADB_RESOLVED.get_or_init(|| {
        resolve_adb(ADB_OVERRIDE.get().map(String::as_str), &|k| std::env::var(k).ok(), &std::env::var("PATH").unwrap_or_default(), &|p| p.is_file())
    }).clone()
}

/// A `Command` for adb, or the resolver's error.
pub fn adb_command() -> Result<Command, String> {
    adb_binary().map(Command::new)
}

/// Does `adb forward --list` (lines `SERIAL tcp:LOCAL tcp:REMOTE`) already give host port `port` to another serial?
/// Returns that serial.
pub fn forward_conflict(list: &str, port: u16, serial: &str) -> Option<String> {
    let want = format!("tcp:{port}");
    list.lines().filter_map(|l| {
        let mut f = l.split_whitespace();
        let (s, local) = (f.next()?, f.next()?);
        (local == want && s != serial).then(|| s.to_string())
    }).next()
}

/// Refuses to take a host port another device already owns (never steals a forward).
pub fn check_forward_free(serial: Option<&str>, port: u16) -> Result<(), String> {
    let list = adb(None, &["forward", "--list"], 15.0)?;
    let me = match serial {
        Some(s) => s.to_string(),
        None => adb(None, &["get-serialno"], 15.0).unwrap_or_default(),
    };
    match forward_conflict(&list, port, &me) {
        Some(other) => Err(format!(
            "host port {port} is already forwarded to {other}; not taking it for {}. Pick another port: --port N (device), --port-base N (suite run); \
             or free it if it is stale: adb -s {other} forward --remove tcp:{port}", if me.is_empty() { "this device" } else { &me })),
        None => Ok(()),
    }
}

// =====================================================================================================================
// Connection
// =====================================================================================================================

pub struct Bridge {
    /// Host port (127.0.0.1); with adb it is forwarded to `device_port` on the device, so several emulators
    /// can run at once with --port 47800, 47801, ... while each game listens on 47800 inside its device.
    pub port: u16,
    pub device_port: u16,
    pub adb: bool,
    pub serial: Option<String>,
    pub package: String,
    pub activity: String,
    pub forwarded: bool,
    pub conn: Option<(TcpStream, BufReader<TcpStream>)>,
}

impl Bridge {
    pub fn connect(&mut self) -> Result<(), String> {
        if self.conn.is_some() {
            return Ok(());
        }
        if self.adb && !self.forwarded {
            check_forward_free(self.serial.as_deref(), self.port)?;
            let local = format!("tcp:{}", self.port);
            let remote = format!("tcp:{}", self.device_port);
            self.adb_run(&["forward", &local, &remote])?;
            self.forwarded = true;
        }
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
            .map_err(|e| format!("cannot connect to 127.0.0.1:{} ({e}); is a dev build or Play mode running?", self.port))?;
        let _ = stream.set_nodelay(true);
        let reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
        self.conn = Some((stream, reader));
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some((s, _)) = self.conn.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }

    /// Sends one request and reads its answer. A broken connection (game restarted) is reopened once.
    pub fn raw(&mut self, request: &Value, timeout_s: f64) -> Result<Value, String> {
        let mut line = request.to_string();
        line.push('\n');
        let mut last = String::new();
        for _attempt in 0..2 {
            if let Err(e) = self.connect() {
                last = e;
                continue;
            }
            let (stream, reader) = self.conn.as_mut().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs_f64(timeout_s + 10.0)));
            let mut answer = String::new();
            let sent = stream.write_all(line.as_bytes());
            let read = sent.and_then(|_| reader.read_line(&mut answer));
            match read {
                Ok(n) if n > 0 => return serde_json::from_str(&answer).map_err(|e| format!("bad answer: {e}")),
                Ok(_) => last = "connection closed by the game".into(),
                Err(e) => last = e.to_string(),
            }
            self.close();
        }
        Err(format!("no answer for {}: {last}", request["cmd"].as_str().unwrap_or("?")))
    }

    /// raw(), with a bridge failure turned into an answer {"ok":false,"error":...}.
    pub fn ask(&mut self, request: Value, timeout_s: f64) -> Value {
        self.raw(&request, timeout_s).unwrap_or_else(|e| json!({"ok": false, "error": e}))
    }

    pub fn wait(&mut self, cond: &str, timeout_s: f64) -> Value {
        self.ask(json!({"cmd": "wait", "cond": cond, "timeout": timeout_s}), timeout_s)
    }

    pub fn tap(&mut self, target: &str, wait_s: f64) -> Value {
        self.ask(json!({"cmd": "tap", "target": target, "timeout": wait_s}), wait_s)
    }

    /// Does COND hold now. A leading `!` negates it on the host side (single condition only), from the same
    /// zero-timeout device wait, so the device needs no negation support.
    pub fn holds(&mut self, cond: &str) -> bool {
        match crate::steps::split_negation(cond) {
            Ok((neg, c)) => ok(&self.wait(c, 0.0)) != neg,
            Err(_) => false,
        }
    }

    /// Screenshot on the game side, then copied (editor) or pulled (device) to `out`.
    pub fn shot(&mut self, out: &Path) -> Value {
        let mut answer = self.ask(json!({"cmd": "shot"}), 15.0);
        if !ok(&answer) {
            return answer;
        }
        let src = answer["path"].as_str().unwrap_or_default().to_string();
        if let Some(dir) = out.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let out_s = out.to_string_lossy().to_string();
        let copied = if self.adb { self.adb_run(&["pull", &src, &out_s]).map(|_| ()) } else { fs::copy(&src, out).map(|_| ()).map_err(|e| e.to_string()) };
        match copied {
            Ok(()) => answer["local"] = json!(out_s),
            Err(e) => answer = json!({"ok": false, "error": format!("copy {src}: {e}")}),
        }
        answer
    }

    // ---- adb --------------------------------------------------------------------------------------------------------
    pub fn adb_run(&self, args: &[&str]) -> Result<String, String> {
        self.adb_run_t(args, ADB_S)
    }

    /// adb with a deadline: killed and failed (naming the command) when it has not finished in `timeout_s`.
    pub fn adb_run_t(&self, args: &[&str], timeout_s: f64) -> Result<String, String> {
        let mut cmd = adb_command()?;
        if let Some(s) = &self.serial {
            cmd.args(["-s", s]);
        }
        let mut child = cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("adb: {e}"))?;
        let mut out_pipe = child.stdout.take().unwrap();
        let mut err_pipe = child.stderr.take().unwrap();
        let out_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out_pipe.read_to_end(&mut b);
            b
        });
        let err_t = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err_pipe.read_to_end(&mut b);
            b
        });
        let t0 = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {}
                Err(e) => return Err(format!("adb {}: {e}", args.join(" "))),
            }
            if t0.elapsed().as_secs_f64() > timeout_s {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("adb {} did not finish in {timeout_s:.0} s (device offline, emulator hung, or adb server stuck)", args.join(" ")));
            }
            std::thread::sleep(Duration::from_millis(30)); // waiting on a child process: no event to wait on in std
        };
        let out = out_t.join().unwrap_or_default();
        let err = err_t.join().unwrap_or_default();
        if !status.success() {
            return Err(format!("adb {} failed: {}", args.join(" "), String::from_utf8_lossy(&err).trim()));
        }
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// `am start` can exit 0 and still print "Error: ..." (a wrong component); that is a failed step too.
    pub fn adb_start(&self) -> Result<String, String> {
        let component = format!("{}/{}", self.package, self.activity);
        let out = self.adb_run(&["shell", "am", "start", "-n", &component])?;
        if out.contains("Error") {
            return Err(format!("adb shell am start -n {component} failed: {out}"));
        }
        Ok(out)
    }

    pub fn need_adb(&self, verb: &str) -> Result<(), String> {
        if self.adb {
            Ok(())
        } else {
            Err(format!("'{verb}' needs --adb (it acts on the device, not on the game)"))
        }
    }

    /// force-stop (default): the process dies at once, like swiping the task away (also stops services and alarms).
    /// soft: home, then `am kill`, which only kills a background process (like a low memory kill).
    pub fn kill(&mut self, soft: bool) -> Result<Value, String> {
        self.need_adb("kill")?;
        self.close();
        if soft {
            self.adb_run(&["shell", "input", "keyevent", "KEYCODE_HOME"])?;
            std::thread::sleep(Duration::from_millis(800));
            self.adb_run(&["shell", "am", "kill", &self.package.clone()])?;
        } else {
            self.adb_run(&["shell", "am", "force-stop", &self.package.clone()])?;
        }
        Ok(json!({"ok": true, "killed": self.package, "how": if soft {"am kill"} else {"am force-stop"}}))
    }

    /// Starts the activity and waits until the bridge answers (the game's first frames).
    /// `wait_s <= 0` (`--no-wait`, `--timeout 0`): no bridge ping, for release builds without DeviceBridge; success means
    /// the app process is confirmed running (`pidof`).
    pub fn launch(&mut self, wait_s: f64) -> Result<Value, String> {
        self.need_adb("launch")?;
        self.close();
        self.adb_start()?;
        let t0 = Instant::now();
        if wait_s <= 0.0 {
            // the process appears a moment after `am start`: poll pidof, never ping the bridge
            while t0.elapsed().as_secs_f64() < 10.0 {
                if self.alive() {
                    return Ok(json!({"ok": true, "launched": self.package, "running": true, "bridge": "not checked",
                        "message": format!("{} is running (pidof); the bridge was not checked (--no-wait)", self.package)}));
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            return Err(format!("started {}, but the app process is not running after 10 s (pidof is empty; crash on start? see `logcat --crash`)", self.package));
        }
        while t0.elapsed().as_secs_f64() < wait_s {
            // adb forward accepts a connection even before the game listens: only an answer counts.
            if let Ok(a) = self.raw(&json!({"cmd": "ping"}), 2.0) {
                if ok(&a) {
                    return Ok(json!({"ok": true, "launched": self.package, "bridge_after_s": round1(t0.elapsed().as_secs_f64())}));
                }
            }
            self.close();
            std::thread::sleep(Duration::from_millis(200)); // the process is starting: nothing to wait on but time
        }
        Err(format!("launched, but the bridge did not answer in {wait_s:.0} s (a release build has no bridge: use --no-wait to only check that the app runs)"))
    }

    pub fn set_airplane(&self, on: bool) {
        // Android 11+: cmd connectivity; older: the setting plus its broadcast.
        if self.adb_run(&["shell", "cmd", "connectivity", "airplane-mode", if on { "enable" } else { "disable" }]).is_err() {
            let _ = self.adb_run(&["shell", "settings", "put", "global", "airplane_mode_on", if on { "1" } else { "0" }]);
            let _ = self.adb_run(&["shell", "am", "broadcast", "-a", "android.intent.action.AIRPLANE_MODE"]);
        }
    }

    pub fn net(&mut self, on: bool) -> Result<Value, String> {
        self.net_mode(if on { "on" } else { "off" })
    }

    pub fn net_mode(&mut self, mode: &str) -> Result<Value, String> {
        self.need_adb("net")?;
        let m = mode.trim();
        match m {
            "on" => {
                self.set_airplane(false);
                let _ = self.adb_run(&["shell", "svc", "wifi", "enable"]);
                let _ = self.adb_run(&["shell", "svc", "data", "enable"]);
            }
            "off" => {
                let _ = self.adb_run(&["shell", "svc", "wifi", "disable"]);
                let _ = self.adb_run(&["shell", "svc", "data", "disable"]);
                self.set_airplane(true);
            }
            "data-on" => {
                self.set_airplane(false);
                let _ = self.adb_run(&["shell", "svc", "wifi", "disable"]);
                let _ = self.adb_run(&["shell", "svc", "data", "enable"]);
            }
            "wifi-on" => {
                self.set_airplane(false);
                let _ = self.adb_run(&["shell", "svc", "wifi", "enable"]);
            }
            "wifi-off" => {
                let _ = self.adb_run(&["shell", "svc", "wifi", "disable"]);
            }
            "data-off" => {
                let _ = self.adb_run(&["shell", "svc", "data", "disable"]);
            }
            _ => return Err(format!("unknown net mode '{m}' (use on, off, data-on, wifi-on, wifi-off, data-off)")),
        }
        Ok(json!({"ok": true, "net": m}))
    }

    pub fn key(&mut self, verb: &str, key: &str) -> Result<Value, String> {
        self.need_adb(verb)?;
        self.adb_run(&["shell", "input", "keyevent", key])?;
        Ok(json!({"ok": true, verb: true}))
    }

    /// Back to the running task: `am start -n` of the main activity brings the existing task to the front
    /// (monkey fails on an Android 14 emulator).
    pub fn resume(&mut self) -> Result<Value, String> {
        self.need_adb("resume")?;
        self.adb_start()?;
        Ok(json!({"ok": true, "resumed": self.package}))
    }

    pub fn install(&mut self, apk: &str) -> Result<Value, String> {
        self.need_adb("install")?;
        self.close();
        if !Path::new(apk).is_file() {
            return Err(format!("install: no APK at {apk}"));
        }
        let out = self.adb_run_t(&["install", "-r", "-d", apk], ADB_INSTALL_S)?;
        Ok(json!({"ok": true, "install": out.lines().last().unwrap_or_default()}))
    }
}

pub fn ok(v: &Value) -> bool {
    v["ok"].as_bool().unwrap_or(false)
}

pub fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

// =====================================================================================================================
// Compact text output (same style as unity-bridge: "cmd: ok in N ms: ...")
// =====================================================================================================================

pub fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

pub fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn rect(v: &Value) -> String {
    match v.as_array() {
        Some(r) if r.len() == 4 => format!("[{},{} {}x{}]", r[0], r[1], r[2], r[3]),
        _ => String::new(),
    }
}

pub fn join_str(v: &Value, sep: &str) -> String {
    v.as_array().map(|a| a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(sep)).unwrap_or_default()
}

pub fn render_state(st: &Value) -> String {
    let mut p = vec![format!("scenes {}", join_str(&st["scenes"], ","))];
    if st["menu"].as_bool() == Some(true) {
        p.push("MENU".into());
    }
    if st["loading"].as_bool() == Some(true) {
        p.push("loading".into());
    }
    p.push(format!("block {}", if st["menu_block"].as_bool() == Some(true) { "on" } else { "off" }));
    if s(st, "phase") != "None" && !s(st, "phase").is_empty() {
        let t = st["timer"].as_f64().map(|t| format!(" {t}s left")).unwrap_or_default();
        p.push(format!("phase {} r{}{t}", s(st, "phase"), st["round"]));
    }
    if st["seat"].as_i64().unwrap_or(-1) >= 0 {
        p.push(format!("seat {}{}", st["seat"], if st["rejoin"].as_bool() == Some(true) { " (rejoin)" } else { "" }));
    }
    let off = st["offline_s"].as_f64().unwrap_or(0.0);
    p.push(format!("tier {}{}", st["tier"], if off > 0.0 { format!(" offline {off}s") } else { String::new() }));
    if st["fight_note"].as_bool() == Some(true) {
        p.push("fight note".into());
    }
    if !s(st, "reconnect").is_empty() {
        p.push(format!("reconnect [{}]", s(st, "reconnect")));
    }
    if !s(st, "popup").is_empty() {
        p.push(format!("popup [{}]", s(st, "popup")));
    }
    if st["popups"].as_array().map_or(false, |a| !a.is_empty()) {
        p.push(format!("open [{}]", join_str(&st["popups"], ", ")));
    }
    if st["result"].as_bool() == Some(true) {
        p.push("result screen".into());
    }
    p.push(format!("client {} server {}", st["client"], st["server"]));
    if !s(st, "faults").is_empty() {
        p.push(format!("faults '{}'", s(st, "faults")));
    }
    p.push(format!("ts {} {} fps", st["timescale"], st["fps"]));
    p.join(", ")
}

pub fn render(cmd: &str, a: &Value, ms: f64) -> String {
    if !ok(a) {
        let mut lines = vec![format!("{cmd}: FAIL in {ms:.0} ms: {}", s(a, "error"))];
        if a["near"].is_array() {
            lines.push(format!("  near: {}", join_str(&a["near"], ", ")));
        }
        if a["covered_by"].is_array() {
            lines.push(format!("  covered by: {}", join_str(&a["covered_by"], ", ")));
        }
        if a["state"].is_object() {
            lines.push(format!("  state: {}", render_state(&a["state"])));
        }
        return lines.join("\n");
    }
    let head = format!("{cmd}: ok in {ms:.0} ms");
    match cmd {
        "ping" => format!(
            "{head}: v{} {}{}{}, scene {}, {} fps, up {} s, port {}, build {}",
            s(a, "version"), s(a, "platform"),
            if a["dev"].as_bool() == Some(true) { " dev" } else { "" },
            if a["editor"].as_bool() == Some(true) { " editor" } else { "" },
            s(a, "scene"), a["fps"], a["uptime"], a["port"], s(a, "build")
        ),
        "state" => format!("{head}: {}", render_state(a)),
        "texts" => {
            let items = a["texts"].as_array().cloned().unwrap_or_default();
            let mut out = vec![format!("{head}: {} texts", items.len())];
            for t in &items {
                out.push(format!("  {} \"{}\"  {}", rect(&t["rect"]), s(t, "text"), last_part(s(t, "path"))));
            }
            out.join("\n")
        }
        "clickables" => {
            let items = a["clickables"].as_array().cloned().unwrap_or_default();
            let mut out = vec![format!("{head}: {} clickables", items.len())];
            for c in &items {
                let label = if s(c, "label").is_empty() { String::new() } else { format!(" \"{}\"", s(c, "label")) };
                let dis = if c["interactable"].as_bool() == Some(false) { " (disabled)" } else { "" };
                out.push(format!("  {} {}{label}{dis}", rect(&c["rect"]), last_part(s(c, "path"))));
            }
            out.join("\n")
        }
        "tap" => {
            let waited = a["waited_s"].as_f64().map(|w| format!(" after {w} s")).unwrap_or_default();
            format!("{head}: tapped {} \"{}\" (by {}) at {}, hit {}{waited}", last_part(s(a, "tapped")), s(a, "label"), s(a, "by"), a["at"], last_part(s(a, "hit")))
        }
        "wait" => format!("{head}: '{}' after {} s", s(a, "cond"), a["waited_s"]),
        "log" => {
            let mut out = vec![format!(
                "{head}: since mark {}: {} errors, {} exceptions{}, {} distinct",
                a["since"], a["errors"], a["exceptions"],
                a["warnings"].as_i64().map(|w| format!(", {w} warnings")).unwrap_or_default(),
                a["distinct"]
            )];
            for e in a["entries"].as_array().cloned().unwrap_or_default() {
                out.push(format!("  {}x {} @{}s: {}", e["count"], s(&e, "type"), e["t"], s(&e, "msg")));
                if !s(&e, "stack").is_empty() {
                    out.push(format!("      at {}", s(&e, "stack")));
                }
            }
            out.join("\n")
        }
        "sounds" => {
            if a["cleared"].as_bool() == Some(true) {
                return format!("{head}: cleared (seq {})", a["seq"]);
            }
            let mut out = vec![format!("{head}: {} requests, last seq {}", a["count"], a["seq"])];
            for e in a["entries"].as_array().cloned().unwrap_or_default() {
                out.push(format!(
                    "  #{} {}s {} {} {}{}",
                    e["seq"], e["t"], s(&e, "id"), s(&e, "type"),
                    if e["played"].as_bool() == Some(true) { "played" } else { "SKIPPED (type off)" },
                    if e["oneshot"].as_bool() == Some(true) { " oneshot" } else { "" }
                ));
            }
            out.join("\n")
        }
        "log_mark" => format!("{head}: mark {}", a["mark"]),
        "check" => format!("{head}: {} {}: {}", s(a, "name"), if a["pass"].as_bool() == Some(true) { "PASS" } else { "FAIL" }, s(a, "detail")),
        "dump" => format!("{head}: {}", a["dump"]),
        "fault" => format!("{head}: faults '{}'", s(a, "faults")),
        "shot" => format!("{head}: {} {}x{}", a["local"].as_str().unwrap_or(s(a, "path")), a["size"][0], a["size"][1]),
        _ => {
            let mut m = a.clone();
            if let Some(o) = m.as_object_mut() {
                o.remove("ok");
                o.remove("cmd");
                o.remove("ms");
            }
            format!("{head}: {m}")
        }
    }
}

// =====================================================================================================================
// Command line
// =====================================================================================================================


impl Bridge {
    /// A bridge to one device (adb mode when a serial is given) or to the editor in Play mode (no serial).
    /// Package and activity: --package/--activity, else DEVBRIDGE_PACKAGE/DEVBRIDGE_ACTIVITY, else the defaults.
    pub fn new(serial: Option<String>, port: Option<u16>) -> Bridge {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Bridge {
            port: port.or_else(|| env("DEVBRIDGE_PORT").and_then(|p| p.parse().ok())).unwrap_or(DEFAULT_PORT),
            device_port: env("DEVBRIDGE_DEVICE_PORT").and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT),
            adb: serial.is_some(),
            serial,
            package: env("DEVBRIDGE_PACKAGE").unwrap_or_else(|| DEFAULT_PACKAGE.into()),
            activity: env("DEVBRIDGE_ACTIVITY").unwrap_or_else(|| DEFAULT_ACTIVITY.into()),
            forwarded: false,
            conn: None,
        }
    }

    /// `events`: the game's analytics ring (DeviceBridgeEvents): since a seq (default: the row's marker), one name, at most max.
    pub fn events(&mut self, since: Option<i64>, name: Option<&str>, max: i64, clear: bool) -> Value {
        let mut req = json!({"cmd": "events", "max": max});
        if let Some(s) = since {
            req["since"] = json!(s);
        }
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            req["name"] = json!(n);
        }
        if clear {
            req["clear"] = json!(true);
        }
        self.ask(req, 15.0)
    }

    /// `account ACTION` (DeviceBridgeAccount): state, reset_first_launch, wipe_session. wipe_session restarts the app
    /// about 0.5 s after its answer: then this waits until the bridge answers again (up to `restart_wait_s`).
    pub fn account(&mut self, action: &str, restart_wait_s: f64) -> Value {
        let mut a = self.ask(json!({"cmd": "account", "action": action}), 30.0);
        if action == "wipe_session" && ok(&a) {
            self.close();
            std::thread::sleep(Duration::from_secs(2)); // the app restarts on its own; nothing to wait on but time
            let back = self.wait_ping(restart_wait_s);
            a["bridge_back_s"] = back.map(|s| json!(round1(s))).unwrap_or(Value::Null);
            if back.is_none() {
                a["ok"] = json!(false);
                a["error"] = json!(format!("wipe_session: the app did not answer again within {restart_wait_s:.0} s"));
            }
        }
        a
    }

    /// Seconds until `ping` answers, or None after `seconds`.
    pub fn wait_ping(&mut self, seconds: f64) -> Option<f64> {
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < seconds {
            if let Ok(a) = self.raw(&json!({"cmd": "ping"}), 3.0) {
                if ok(&a) {
                    return Some(t0.elapsed().as_secs_f64());
                }
            }
            self.close();
            std::thread::sleep(Duration::from_millis(500)); // the app is starting: nothing to wait on but time
        }
        None
    }

    /// `type TEXT`: types into the focused field through adb (spaces as %s, shell characters escaped).
    pub fn type_text(&mut self, text: &str) -> Result<Value, String> {
        self.need_adb("type")?;
        let arg = adb_input_text(text);
        self.adb_run(&["shell", "input", "text", &arg])?;
        Ok(json!({"ok": true, "typed": text.chars().count()}))
    }

    /// Screenshot by adb (works on any build, also release builds without the bridge).
    pub fn screencap(&self, out: &Path) -> Result<Value, String> {
        self.need_adb("screencap")?;
        if let Some(dir) = out.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut cmd = adb_command()?;
        if let Some(s) = &self.serial {
            cmd.args(["-s", s]);
        }
        let file = fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
        let status = run_with_deadline(cmd.args(["exec-out", "screencap", "-p"]).stdout(file).stderr(Stdio::null()), 30.0)?;
        let size = fs::metadata(out).map(|m| m.len()).unwrap_or(0);
        if !status || size == 0 {
            return Err(format!("adb screencap gave no image ({} bytes)", size));
        }
        Ok(json!({"ok": true, "local": out.to_string_lossy(), "bytes": size}))
    }

    /// The device log (logcat -d), all of it or the crash buffer, optionally cleared after reading.
    pub fn logcat_dump(&self, crash: bool, clear: bool) -> Result<String, String> {
        self.need_adb("logcat")?;
        let mut a = vec!["logcat", "-d", "-v", "threadtime"];
        if crash {
            a.extend(["-b", "crash"]);
        }
        let out = self.adb_run_t(&a, 60.0)?;
        if clear {
            let _ = self.adb_run(&["logcat", "-c"]);
        }
        Ok(out)
    }

    /// The last `n` device log lines, for a fail bundle when no --logcat file is wired: filtered to the app's pid when it
    /// runs (`--pid`), else (process gone, old Android) the unfiltered tail. Empty without adb.
    pub fn logcat_tail(&self, n: usize) -> Vec<String> {
        if !self.adb {
            return vec![];
        }
        let count = n.to_string();
        let pid = self.adb_run(&["shell", "pidof", "-s", &self.package]).ok().map(|o| o.trim().to_string()).filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
        let tail = |extra: Option<String>| -> Vec<String> {
            let mut a: Vec<&str> = vec!["logcat", "-d", "-t", &count, "-v", "threadtime"];
            if let Some(e) = extra.as_deref() {
                a.push(e);
            }
            self.adb_run_t(&a, 20.0).map(|t| t.lines().filter(|l| !l.starts_with("--------- ")).map(str::to_string).collect()).unwrap_or_default()
        };
        if let Some(p) = pid {
            let v = tail(Some(format!("--pid={p}")));
            if !v.is_empty() {
                return v;
            }
        }
        tail(None)
    }

    /// Is the game process alive (pidof).
    pub fn alive(&self) -> bool {
        self.adb_run(&["shell", "pidof", &self.package]).map(|o| !o.trim().is_empty()).unwrap_or(false)
    }
}

/// `adb shell input text` takes one shell word: spaces become %s, every other non-alphanumeric character is escaped.
pub fn adb_input_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            ' ' => out.push_str("%s"),
            c if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' || c == '@' => out.push(c),
            c => {
                out.push('\\');
                out.push(c);
            }
        }
    }
    out
}

/// Runs a prepared command with a deadline; true when it exited 0.
pub fn run_with_deadline(cmd: &mut Command, timeout_s: f64) -> Result<bool, String> {
    let mut child = cmd.stdin(Stdio::null()).spawn().map_err(|e| format!("{e}"))?;
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st.success()),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if t0.elapsed().as_secs_f64() > timeout_s {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("did not finish in {timeout_s:.0} s"));
        }
        std::thread::sleep(Duration::from_millis(30)); // waiting on a child process: no event to wait on in std
    }
}

/// adb without a device bridge object: (exit ok, stdout+stderr), killed after `timeout_s`.
pub fn adb(serial: Option<&str>, args: &[&str], timeout_s: f64) -> Result<String, String> {
    let b = Bridge::new(serial.map(str::to_string), None);
    if serial.is_none() {
        let mut b = b;
        b.adb = true;
        return b.adb_run_t(args, timeout_s);
    }
    b.adb_run_t(args, timeout_s)
}

// =====================================================================================================================
// Emulators: boot from an AVD (optionally from a snapshot), snapshots, shutdown
// =====================================================================================================================

/// The emulator binary: $ANDROID_HOME or $ANDROID_SDK_ROOT /emulator/emulator, the macOS SDK default, or PATH.
pub fn emulator_binary() -> String {
    let mut c = vec![];
    for k in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                c.push(Path::new(&v).join("emulator/emulator"));
            }
        }
    }
    if let Ok(h) = std::env::var("HOME") {
        c.push(Path::new(&h).join("Library/Android/sdk/emulator/emulator"));
        c.push(Path::new(&h).join("Android/Sdk/emulator/emulator"));
    }
    c.into_iter().find(|p| p.is_file()).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "emulator".into())
}

/// How an emulator is started. Without a snapshot it is a cold boot that neither loads nor saves one (what the 1.0.4
/// suite did); with one it loads that snapshot and does not save on exit, so every run starts from the same state.
#[derive(Clone, Debug, Default)]
pub struct BootSpec {
    pub avd: String,
    pub console_port: u16,
    pub snapshot: Option<String>,
    pub wipe: bool,
    pub window: bool,
}

impl BootSpec {
    pub fn serial(&self) -> String {
        format!("emulator-{}", self.console_port)
    }

    pub fn args(&self) -> Vec<String> {
        let mut a: Vec<String> = vec!["-avd".into(), self.avd.clone(), "-port".into(), self.console_port.to_string(),
            "-feature".into(), "-Vulkan".into(), "-gpu".into(), "host".into(), "-no-audio".into(), "-no-boot-anim".into()];
        match (&self.snapshot, self.wipe) {
            (_, true) => a.extend(["-wipe-data".into(), "-no-snapshot-load".into(), "-no-snapshot-save".into()]),
            (Some(s), false) => a.extend(["-snapshot".into(), s.clone(), "-no-snapshot-save".into()]),
            (None, false) => a.extend(["-no-snapshot-load".into(), "-no-snapshot-save".into()]),
        }
        if !self.window {
            a.push("-no-window".into());
        }
        a
    }
}

/// Starts the emulator detached (own process group, log next to `log_dir`) and waits for sys.boot_completed.
/// Returns the boot seconds.
pub fn boot(spec: &BootSpec, log_dir: &Path, timeout_s: f64) -> Result<f64, String> {
    use std::os::unix::process::CommandExt;
    let serial = spec.serial();
    if adb(Some(&serial), &["get-state"], 5.0).map(|s| s.contains("device")).unwrap_or(false) {
        return Err(format!("{serial} is already running: shut it down first or use it as it is"));
    }
    let _ = fs::create_dir_all(log_dir);
    let log = fs::File::create(log_dir.join(format!("emulator-{}.log", spec.console_port))).map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    Command::new(emulator_binary()).args(spec.args()).stdin(Stdio::null()).stdout(log).stderr(log2).process_group(0)
        .spawn().map_err(|e| format!("cannot start the emulator ({}): {e}", emulator_binary()))?;
    while t0.elapsed().as_secs_f64() < timeout_s {
        if let Ok(v) = adb(Some(&serial), &["shell", "getprop", "sys.boot_completed"], 5.0) {
            if v.trim() == "1" {
                return Ok(t0.elapsed().as_secs_f64());
            }
        }
        std::thread::sleep(Duration::from_millis(500)); // the emulator boots: nothing to wait on but time
    }
    Err(format!("{serial} did not finish booting in {timeout_s:.0} s (see {}/emulator-{}.log)", log_dir.display(), spec.console_port))
}

/// `adb emu avd snapshot save|load|list|delete [NAME]` on a running emulator.
pub fn snapshot(serial: &str, action: &str, name: Option<&str>) -> Result<String, String> {
    let mut a = vec!["emu", "avd", "snapshot", action];
    if let Some(n) = name {
        a.push(n);
    }
    let out = adb(Some(serial), &a, 180.0)?;
    if out.contains("KO") {
        return Err(format!("snapshot {action}: {out}"));
    }
    Ok(out)
}

// =====================================================================================================================
// Command line: unity-bridge device ...
// =====================================================================================================================

pub const HELP: &str = "unity-bridge device: drive a development build on an emulator or phone (or the editor in Play mode) through its DeviceBridge

usage: unity-bridge device [--serial S] [--port P] [--package ID] [--activity CLASS] [--json] COMMAND [ARGS]
       (--serial or ANDROID_SERIAL: a device over adb; neither: the editor in Play mode on 127.0.0.1:47800)
       --port P: the host port (default 47800). With adb it is forwarded to the device's 47800; if another device already owns that
       host port the command fails and never steals it (several emulators at once: --port 47801, ...).
       --adb-path PATH: the adb binary; else $ADB, $ANDROID_HOME|$ANDROID_SDK_ROOT/platform-tools/adb, ~/Library/Android/sdk/...,
       ~/Android/Sdk/..., then PATH (the error lists what was tried). --adb alone means adb mode on the only device.
game:   ping | state | texts | clickables [--all] | tap \"X\" [--wait S] | wait COND [--timeout S]
        log [--warnings] [--since M] [--mark] | log-mark | fault [SPEC] | shot OUT.png
        sounds [--since N] | sounds clear | events [--since N] [--name X] [--max N] [--clear]
        account state|reset_first_launch|wipe_session | raw '{\"cmd\":...}'
device: kill [--soft] | launch [--timeout S | --no-wait] | home | resume | back | net off|on | install APK
        type \"TEXT\" | key KEYCODE | screencap OUT.png | logcat [--out FILE] [--crash] [--clear]   (adb; release builds too)
emulator: boot AVD [--console-port 5554] [--snapshot NAME] [--wipe] [--window] | snapshot save|load|list|delete [NAME]
        | shutdown | devices
smoke:  dump | check NAME | cheat [NAME] | devmatch scale N|skip (dev server fast test, needs the game patch) | gacha CMD | single | lang CODE | inventory [close] | hero WHICH
        style WHICH|action | pick artifact ID|first | pick card N | ui TARGET | reset   (DeviceBridgeSmoke)
steps:  run FILE.steps [--out DIR] [--rows A1,B2] [--report result.json] [--junit junit.xml] [--logcat FILE]
        lint FILE.steps...   (every verb known, every call has its def, every row closed; no device needed)
Conditions for wait (join with ' & '): text:X notext:X active:NAME inactive:NAME scene:NAME phase:NAME|menu
  menu_block:on|off tier:N tier>=N result:on|off popup:on|off sound:ID event:NAME[,k=v] noevent:NAME eventcount:NAME=N
  left<=S elapsed>=S offline>=S; or: A | B; smoke: v:KEY OP VALUE curtain:on|off logged:TEXT notlogged:TEXT fits:NAME
  nooverlap:A,B check:NAME
Env: DEVBRIDGE_PORT, DEVBRIDGE_DEVICE_PORT (47800), DEVBRIDGE_PACKAGE, DEVBRIDGE_ACTIVITY, ANDROID_SERIAL. Exit 0 ok, 1 failed, 2 usage.
Something slow, missing or wrong? unity-bridge feedback --area device \"what happened\"";

#[derive(Default)]
pub struct Opts {
    pub json: bool,
    pub no_wait: bool,
    pub timeout: Option<f64>,
    pub wait: Option<f64>,
    pub warnings: bool,
    pub since: Option<i64>,
    pub mark: bool,
    pub all: bool,
    pub soft: bool,
    pub clear: bool,
    pub crash: bool,
    pub wipe: bool,
    pub window: bool,
    pub max: Option<i64>,
    pub name: Option<String>,
    pub out: Option<String>,
    pub rows: Option<String>,
    pub report: Option<String>,
    pub junit: Option<String>,
    pub logcat: Option<String>,
    pub snapshot: Option<String>,
    pub console_port: Option<u16>,
    pub pos: Vec<String>,
}

/// The device verbs (for the `--help` walk test and `--list-commands`).
pub const VERBS: &[&str] = &["ping", "state", "texts", "clickables", "tap", "wait", "log", "log-mark", "fault", "sounds", "events", "account", "raw",
    "shot", "screencap", "type", "key", "dump", "single", "reset", "check", "cheat", "devmatch", "gacha", "lang", "inventory", "hero", "style", "pick",
    "ui", "kill", "launch", "home", "back", "resume", "net", "install", "lint", "run", "devices", "boot", "snapshot", "shutdown", "logcat"];

pub fn usage(msg: &str) -> ! {
    eprintln!("unity-bridge device: {msg}\n\n{HELP}");
    std::process::exit(2);
}

/// `unity-bridge device ARGS`: returns the exit code.
pub fn cli(args: &[String]) -> i32 {
    let mut serial: Option<String> = std::env::var("ANDROID_SERIAL").ok().filter(|v| !v.is_empty());
    let mut port: Option<u16> = None;
    let mut package: Option<String> = None;
    let mut activity: Option<String> = None;
    let mut o = Opts::default();
    let mut i = 0;
    let val = |i: usize| -> String { args.get(i).cloned().unwrap_or_else(|| usage(&format!("{} needs a value", args[i - 1]))) };
    let num = |i: usize| -> f64 { val(i).parse().unwrap_or_else(|_| usage(&format!("{} needs a number", args[i - 1]))) };
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--adb" => {
                if serial.is_none() {
                    serial = Some(String::new());
                }
            }
            "--adb-path" => {
                i += 1;
                set_adb_override(&val(i));
            }
            "--serial" | "-s" => {
                i += 1;
                serial = Some(val(i));
            }
            "--port" => {
                i += 1;
                port = Some(num(i) as u16);
            }
            "--package" => {
                i += 1;
                package = Some(val(i));
            }
            "--activity" => {
                i += 1;
                activity = Some(val(i));
            }
            "--json" => o.json = true,
            "--no-wait" => o.no_wait = true,
            "--timeout" => {
                i += 1;
                o.timeout = Some(num(i));
            }
            "--wait" => {
                i += 1;
                o.wait = Some(num(i));
            }
            "--since" => {
                i += 1;
                o.since = Some(num(i) as i64);
            }
            "--max" => {
                i += 1;
                o.max = Some(num(i) as i64);
            }
            "--name" => {
                i += 1;
                o.name = Some(val(i));
            }
            "--console-port" => {
                i += 1;
                o.console_port = Some(num(i) as u16);
            }
            "--snapshot" => {
                i += 1;
                o.snapshot = Some(val(i));
            }
            "--warnings" => o.warnings = true,
            "--mark" => o.mark = true,
            "--all" => o.all = true,
            "--soft" => o.soft = true,
            "--clear" => o.clear = true,
            "--crash" => o.crash = true,
            "--wipe" => o.wipe = true,
            "--window" => o.window = true,
            "--out" => {
                i += 1;
                o.out = Some(val(i));
            }
            "--rows" => {
                i += 1;
                o.rows = Some(val(i));
            }
            "--report" => {
                i += 1;
                o.report = Some(val(i));
            }
            "--junit" => {
                i += 1;
                o.junit = Some(val(i));
            }
            "--logcat" => {
                i += 1;
                o.logcat = Some(val(i));
            }
            "-h" | "--help" | "help" => {
                println!("{HELP}");
                return 0;
            }
            _ if a.starts_with("--") => usage(&format!("unknown option {a}")),
            _ => o.pos.push(a.to_string()),
        }
        i += 1;
    }
    if o.pos.is_empty() {
        usage("no command");
    }
    // `--adb` alone: the only device adb sees (adb picks it when -s is not given)
    let serial = serial.map(|s| if s.is_empty() { None } else { Some(s) });
    let adb_mode = serial.is_some();
    let mut b = Bridge::new(serial.flatten(), port);
    b.adb = adb_mode;
    if let Some(p) = package {
        b.package = p;
    }
    if let Some(a) = activity {
        b.activity = a;
    }
    let cmd = o.pos[0].clone();
    let rest = o.pos[1..].join(" ");
    let timeout = o.timeout.unwrap_or(30.0);
    match cmd.as_str() {
        "lint" => {
            if o.pos.len() < 2 {
                usage("lint needs at least one step file");
            }
            let mut worst = 0;
            for f in &o.pos[1..] {
                worst = worst.max(crate::steps::lint_file(f));
            }
            return worst;
        }
        "run" => {
            let file = o.pos.get(1).cloned().unwrap_or_else(|| usage("run needs a step file"));
            let opts = crate::steps::RunOpts { out: o.out.clone(), rows: o.rows.clone(), report: o.report.clone(), junit: o.junit.clone(),
                logcat: o.logcat.clone(), env: vec![], watch_nickname: None };
            return crate::steps::run_file(&mut b, &file, &opts);
        }
        "devices" => {
            return match adb(None, &["devices", "-l"], 15.0) {
                Ok(t) => {
                    println!("{t}");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            };
        }
        "boot" => {
            let avd = o.pos.get(1).cloned().unwrap_or_else(|| usage("boot needs an AVD name (emulator -list-avds)"));
            let spec = BootSpec { avd, console_port: o.console_port.unwrap_or(5554), snapshot: o.snapshot.clone(), wipe: o.wipe, window: o.window };
            let dir = PathBuf::from(o.out.clone().unwrap_or_else(|| std::env::temp_dir().to_string_lossy().to_string()));
            return match boot(&spec, &dir, o.timeout.unwrap_or(300.0)) {
                Ok(s) => {
                    println!("boot: ok: {} up in {:.1} s ({})", spec.serial(), s, spec.snapshot.as_deref().map(|n| format!("snapshot {n}")).unwrap_or_else(|| "cold boot".into()));
                    0
                }
                Err(e) => {
                    println!("boot: FAIL: {e}");
                    1
                }
            };
        }
        "snapshot" => {
            let action = o.pos.get(1).cloned().unwrap_or_else(|| usage("snapshot save|load|list|delete [NAME]"));
            if !matches!(action.as_str(), "save" | "load" | "list" | "delete") {
                usage("snapshot save|load|list|delete [NAME]");
            }
            let Some(s) = b.serial.clone() else { usage("snapshot needs --serial emulator-NNNN") };
            if action != "list" && o.pos.get(2).is_none() {
                usage(&format!("snapshot {action} needs a NAME"));
            }
            b.close();
            return match snapshot(&s, &action, o.pos.get(2).map(String::as_str)) {
                Ok(out) => {
                    println!("snapshot {action}: ok {}", out.trim());
                    0
                }
                Err(e) => {
                    println!("snapshot {action}: FAIL: {e}");
                    1
                }
            };
        }
        "shutdown" => {
            let Some(s) = b.serial.clone() else { usage("shutdown needs --serial emulator-NNNN") };
            return match adb(Some(&s), &["emu", "kill"], 30.0) {
                Ok(_) => {
                    println!("shutdown: ok {s}");
                    0
                }
                Err(e) => {
                    println!("shutdown: FAIL: {e}");
                    1
                }
            };
        }
        "logcat" => {
            return match b.logcat_dump(o.crash, o.clear) {
                Ok(text) => {
                    match &o.out {
                        Some(p) => match fs::write(p, &text) {
                            Ok(()) => println!("logcat: ok: {} lines to {p}", text.lines().count()),
                            Err(e) => {
                                eprintln!("logcat: cannot write {p}: {e}");
                                return 1;
                            }
                        },
                        None => println!("{text}"),
                    }
                    0
                }
                Err(e) => {
                    println!("logcat: FAIL: {e}");
                    1
                }
            };
        }
        _ => {}
    }
    let t0 = Instant::now();
    let device = |r: Result<Value, String>| r.unwrap_or_else(|e| json!({"ok": false, "error": e}));
    let (name, answer) = match cmd.as_str() {
        "ping" | "state" | "texts" => (cmd.clone(), b.ask(json!({"cmd": cmd}), timeout)),
        "clickables" => (cmd.clone(), b.ask(json!({"cmd": "clickables", "all": o.all}), timeout)),
        "tap" => (cmd.clone(), b.tap(&rest, o.wait.unwrap_or(0.0))),
        "wait" => (cmd.clone(), b.wait(&rest, timeout)),
        "log" => {
            let mut req = json!({"cmd": "log", "warnings": o.warnings});
            if let Some(m) = o.since {
                req["since"] = json!(m);
            }
            let a = b.ask(req, timeout);
            if o.mark && ok(&a) {
                b.ask(json!({"cmd": "log_mark"}), timeout);
            }
            (cmd.clone(), a)
        }
        "log-mark" | "log_mark" | "mark" => ("log_mark".into(), b.ask(json!({"cmd": "log_mark"}), timeout)),
        "fault" => ("fault".into(), if o.pos.len() > 1 { b.ask(json!({"cmd": "fault", "spec": rest}), timeout) } else { b.ask(json!({"cmd": "fault"}), timeout) }),
        "sounds" => {
            let clear = o.pos.get(1).map(String::as_str) == Some("clear");
            ("sounds".into(), b.ask(json!({"cmd": "sounds", "since": o.since.unwrap_or(0), "clear": clear}), timeout))
        }
        "events" => ("events".into(), b.events(o.since, o.name.as_deref(), o.max.unwrap_or(50), o.clear)),
        "account" => {
            let action = o.pos.get(1).cloned().unwrap_or_else(|| "state".into());
            if !matches!(action.as_str(), "state" | "reset_first_launch" | "wipe_session") {
                usage("account state|reset_first_launch|wipe_session");
            }
            ("account".into(), b.account(&action, o.timeout.unwrap_or(120.0)))
        }
        "raw" => {
            let req: Value = serde_json::from_str(&rest).unwrap_or_else(|e| usage(&format!("raw needs one JSON request: {e}")));
            if !req["cmd"].is_string() {
                usage("raw: the request needs a \"cmd\"");
            }
            ("raw".into(), b.ask(req, timeout))
        }
        "shot" => {
            let out = o.pos.get(1).cloned().unwrap_or_else(|| "shot.png".into());
            ("shot".into(), b.shot(Path::new(&out)))
        }
        "screencap" => {
            let out = o.pos.get(1).cloned().unwrap_or_else(|| "screen.png".into());
            ("screencap".into(), device(b.screencap(Path::new(&out))))
        }
        "type" => (cmd.clone(), device(b.type_text(&rest))),
        "key" => {
            let k = o.pos.get(1).cloned().unwrap_or_else(|| usage("key needs a key code, e.g. ENTER or KEYCODE_BACK"));
            let k = if k.starts_with("KEYCODE_") || k.parse::<u32>().is_ok() { k } else { format!("KEYCODE_{}", k.to_uppercase()) };
            (cmd.clone(), device(b.key("key", &k)))
        }
        "dump" | "single" | "reset" => (cmd.clone(), b.ask(json!({"cmd": cmd}), timeout)),
        "check" => (cmd.clone(), b.ask(json!({"cmd": "check", "name": rest}), timeout)),
        "cheat" => (cmd.clone(), b.ask(json!({"cmd": "cheat", "name": rest, "list": rest.trim().is_empty()}), timeout)),
        "devmatch" => {
            let op = o.pos.get(1).cloned().unwrap_or_else(|| usage("devmatch scale N | devmatch skip"));
            let v: f64 = o.pos.get(2).and_then(|x| x.parse().ok()).unwrap_or(1.0);
            (cmd.clone(), b.ask(json!({"cmd": "devmatch", "op": op, "value": v}), timeout))
        }
        "gacha" => (cmd.clone(), b.ask(json!({"cmd": "gacha", "command": rest}), timeout.max(70.0))),
        "lang" => (cmd.clone(), b.ask(json!({"cmd": "lang", "code": rest.trim()}), timeout)),
        "inventory" => (cmd.clone(), b.ask(json!({"cmd": "inventory", "what": if rest.trim().is_empty() { "open" } else { rest.trim() }}), timeout)),
        "hero" | "style" => (cmd.clone(), b.ask(json!({"cmd": cmd, "which": rest.trim()}), timeout)),
        "pick" => (cmd.clone(), b.ask(json!({"cmd": "pick", "kind": o.pos.get(1).cloned().unwrap_or_default(), "which": o.pos.get(2).cloned().unwrap_or_else(|| "first".into())}), timeout)),
        "ui" => (cmd.clone(), b.ask(json!({"cmd": "ui", "target": rest}), timeout)),
        "kill" => (cmd.clone(), device(b.kill(o.soft))),
        "launch" => (cmd.clone(), device(b.launch(if o.no_wait { 0.0 } else { o.timeout.unwrap_or(90.0) }))),
        "home" => (cmd.clone(), device(b.key("home", "KEYCODE_HOME"))),
        "back" => (cmd.clone(), device(b.key("back", "KEYCODE_BACK"))),
        "resume" => (cmd.clone(), device(b.resume())),
        "net" => (cmd.clone(), device(b.net_mode(rest.trim()))),
        "install" => (cmd.clone(), device(b.install(&rest))),
        _ => usage(&format!("unknown command '{cmd}'")),
    };
    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    if o.json {
        println!("{answer}");
    } else {
        println!("{}", render(&name, &answer, ms));
    }
    let passed = ok(&answer) && !(name == "check" && answer["pass"].as_bool() != Some(true));
    if !passed && !o.json {
        println!("  if the bridge itself was the problem here, say so in one line: unity-bridge feedback --area device \"...\"");
    }
    if passed { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(a, _)| *a == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn adb_resolution_order() {
        let has = |files: &'static [&'static str]| move |p: &Path| files.contains(&p.to_str().unwrap());
        let env = [("ADB", "/x/adb"), ("ANDROID_HOME", "/sdk"), ("HOME", "/home/u")];
        // flag wins over everything
        assert_eq!(resolve_adb(Some("/f/adb"), &env_of(&env), "/usr/bin", &has(&["/f/adb", "/x/adb"])).unwrap(), "/f/adb");
        // then $ADB
        assert_eq!(resolve_adb(None, &env_of(&env), "/usr/bin", &has(&["/x/adb", "/sdk/platform-tools/adb"])).unwrap(), "/x/adb");
        // then ANDROID_HOME
        let env2 = [("ANDROID_HOME", "/sdk"), ("HOME", "/home/u")];
        assert_eq!(resolve_adb(None, &env_of(&env2), "/usr/bin", &has(&["/sdk/platform-tools/adb", "/usr/bin/adb"])).unwrap(), "/sdk/platform-tools/adb");
        // then ANDROID_SDK_ROOT, the macOS default, the Linux default, PATH
        let env3 = [("ANDROID_SDK_ROOT", "/root"), ("HOME", "/home/u")];
        assert_eq!(resolve_adb(None, &env_of(&env3), "/usr/bin", &has(&["/root/platform-tools/adb"])).unwrap(), "/root/platform-tools/adb");
        let env4 = [("HOME", "/home/u")];
        assert_eq!(resolve_adb(None, &env_of(&env4), "/usr/bin", &has(&["/home/u/Library/Android/sdk/platform-tools/adb", "/home/u/Android/Sdk/platform-tools/adb"])).unwrap(),
            "/home/u/Library/Android/sdk/platform-tools/adb");
        assert_eq!(resolve_adb(None, &env_of(&env4), "/usr/bin", &has(&["/home/u/Android/Sdk/platform-tools/adb", "/usr/bin/adb"])).unwrap(), "/home/u/Android/Sdk/platform-tools/adb");
        assert_eq!(resolve_adb(None, &env_of(&env4), "/a:/usr/bin", &has(&["/usr/bin/adb"])).unwrap(), "/usr/bin/adb");
    }

    #[test]
    fn adb_not_found_lists_what_was_tried() {
        let env = [("ANDROID_HOME", "/sdk"), ("HOME", "/home/u")];
        let e = resolve_adb(None, &env_of(&env), "/usr/bin", &|_| false).unwrap_err();
        for want in ["--adb-path", "$ADB", "/sdk/platform-tools/adb", "$ANDROID_SDK_ROOT", "Library/Android/sdk/platform-tools/adb", "Android/Sdk/platform-tools/adb", "PATH"] {
            assert!(e.contains(want), "{e} lacks {want}");
        }
        // an explicit flag or $ADB that is no file is an error, not a silent fallback
        let e = resolve_adb(Some("/nope/adb"), &env_of(&env), "/usr/bin", &|p| p.to_str() == Some("/usr/bin/adb")).unwrap_err();
        assert!(e.contains("/nope/adb"));
    }

    #[test]
    fn forward_conflict_never_steals() {
        let list = "emulator-5560 tcp:47800 tcp:47800\nemulator-5554 tcp:47801 tcp:47800\n";
        assert_eq!(forward_conflict(list, 47800, "emulator-5554").as_deref(), Some("emulator-5560"));
        assert_eq!(forward_conflict(list, 47800, "emulator-5560"), None); // our own forward
        assert_eq!(forward_conflict(list, 47802, "emulator-5554"), None);
        assert_eq!(forward_conflict(list, 4780, "emulator-5554"), None); // no prefix match
        assert_eq!(forward_conflict("", 47800, "x"), None);
    }

    #[test]
    fn input_text_escapes_for_one_shell_word() {
        assert_eq!(adb_input_text("QA L1 Play"), "QA%sL1%sPlay");
        assert_eq!(adb_input_text("a&b;c"), "a\\&b\\;c");
        assert_eq!(adb_input_text("x'y"), "x\\'y");
    }

    #[test]
    fn boot_args_cold_snapshot_wipe() {
        let mut s = BootSpec { avd: "ag".into(), console_port: 5556, snapshot: None, wipe: false, window: false };
        let a = s.args().join(" ");
        assert!(a.contains("-port 5556") && a.contains("-no-snapshot-load -no-snapshot-save") && a.ends_with("-no-window"));
        s.snapshot = Some("menu".into());
        let a = s.args().join(" ");
        assert!(a.contains("-snapshot menu -no-snapshot-save") && !a.contains("-no-snapshot-load"));
        s.wipe = true;
        assert!(s.args().join(" ").contains("-wipe-data -no-snapshot-load"));
        assert_eq!(s.serial(), "emulator-5556");
    }
}
