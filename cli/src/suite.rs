//! `unity-bridge suite`: a release suite over N emulators ("lanes"), natively in the CLI.
//!
//! Port of the 1.0.4 suite's run_lanes.py (suites/release-104/legacy/) with the same scenarios.json, the same
//! results.json schema and the same retry and stop rules, plus:
//! - `--schedule steal`: lanes take the next ready chain of scenarios instead of a fixed list (static stays the
//!   default until the Mac acceptance run compares both against the Python runner);
//! - the step files run in-process over one persistent connection per lane (no CLI process per row);
//! - AVD boot per lane, optionally from a snapshot (`--avds`, `--snapshot`);
//! - a failure bundle per failed row (steps.rs), a live status file for `lanes view`.
//! The two-player harness (two_players.py, scenario kind `external`) is still called as a program: see ITERATION_2.md.

use crate::device::{self, ok, Bridge, BootSpec};
use crate::steps;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const GROUP_KINDS: &[&str] = &["sync_queue", "pair", "external"];
pub const KINDS: &[&str] = &["steps", "hybrid", "sync_queue", "pair", "external", "driver", "vision", "manual"];
pub const STATUSES: &[&str] = &["PASS", "FAIL", "BLOCKED", "NOT_RUN"];
/// Rows that can meet the fresh-account nickname screen (run_lanes.py `_watch_nick`).
pub const NICKNAME_ROWS: &[&str] = &["UPG", "BOOT", "NEWP", "A1", "A6", "A8"];

// =====================================================================================================================
// Small helpers: time, sha256, shell words, log patterns
// =====================================================================================================================

/// Days since 1970-01-01 to (year, month, day).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// ISO 8601 UTC, seconds: 2026-12-16T21:53:50Z (as run_lanes.py `now()`).
pub fn iso(secs: i64) -> String {
    let (y, m, d) = civil(secs.div_euclid(86400));
    let t = secs.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn now() -> String {
    iso(now_secs())
}

/// 20261216-215350 (run_lanes.py run_id, local time there; UTC here, said so in the docs).
fn run_id() -> String {
    let t = now_secs();
    let (y, m, d) = civil(t.div_euclid(86400));
    let r = t.rem_euclid(86400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", r / 3600, r / 60 % 60, r % 60)
}

/// Parses ISO 8601 with Z or +00:00 (what the runners write) to seconds.
pub fn parse_iso(text: &str) -> Option<i64> {
    let t = text.trim();
    if t.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| t.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if &t[4..5] != "-" || &t[7..8] != "-" || !matches!(&t[10..11], "T" | " ") || &t[13..14] != ":" || &t[16..17] != ":" {
        return None;
    }
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut rest = &t[19..];
    if let Some(r) = rest.strip_prefix('.') {
        let n = r.chars().take_while(|c| c.is_ascii_digit()).count();
        rest = &r[n..];
    }
    let offset = match rest {
        "" | "Z" => 0, // Python's fromisoformat accepts a naive time; compared as UTC
        o if (o.starts_with('+') || o.starts_with('-')) && o.len() == 6 && &o[3..4] == ":" => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            sign * (o[1..3].parse::<i64>().ok()? * 3600 + o[4..6].parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    // days from civil
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - offset)
}

/// SHA-256 of a file, hex (no dependency: the bridge stays one small binary).
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.hex())
}

pub struct Sha256 {
    h: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
    0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
    0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: Vec::with_capacity(64), len: 0 }
    }

    fn block(&mut self, b: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = self.h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for i in 0..8 {
            self.h[i] = self.h[i].wrapping_add(v[i]);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let take = (64 - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let b = std::mem::take(&mut self.buf);
                self.block(&b);
            }
        }
        while data.len() >= 64 {
            self.block(&data[..64]);
            data = &data[64..];
        }
        self.buf.extend_from_slice(data);
    }

    pub fn hex(mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        let mut pad = vec![0x80u8];
        while (self.buf.len() + pad.len()) % 64 != 56 {
            pad.push(0);
        }
        pad.extend_from_slice(&bits.to_be_bytes());
        let len = self.len;
        self.update(&pad);
        self.len = len;
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

/// Shell-like words: spaces split, single and double quotes group (Python shlex.split for the plan's adb lines).
pub fn shell_words(line: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut had = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                had = true;
            }
            (None, '\\') => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            (None, c) if c.is_whitespace() => {
                if had || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    had = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if had || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The last `[AuthenticationProcessor] ... Player ID: X` in a log text (run_lanes.py RE_PLAYER), per line.
pub fn last_player_id(text: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let Some(a) = line.find("[AuthenticationProcessor]") else { continue };
        let rest = &line[a..];
        let mut from = 0;
        while let Some(p) = rest[from..].find("Player ID:") {
            let after = rest[from + p + "Player ID:".len()..].trim_start();
            let id: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
            if !id.is_empty() {
                found = Some(id);
            }
            from += p + 1;
        }
    }
    found
}

/// The last `Edgegap assignment resolved endpoint: HOST:PORT` (run_lanes.py RE_ENDPOINT).
pub fn last_endpoint(text: &str) -> Option<String> {
    let key = "Edgegap assignment resolved endpoint:";
    let mut found = None;
    let mut from = 0;
    while let Some(p) = text[from..].find(key) {
        let after = text[from + p + key.len()..].trim_start_matches([' ', '\t']);
        let host: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).collect();
        let tail = &after[host.len()..];
        if let Some(port_part) = tail.strip_prefix(':') {
            let port: String = port_part.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !host.is_empty() && !port.is_empty() {
                found = Some(format!("{host}:{port}"));
            }
        }
        from += p + key.len();
    }
    found
}

/// A note that means the infrastructure failed, not the game (one infra retry; run_lanes.py INFRA).
pub fn is_infra(note: &str) -> bool {
    let low = note.to_lowercase();
    if ["request timeout", "groupup", "device offline", "no answer for", "cannot connect to 127"].iter().any(|k| low.contains(k)) {
        return true;
    }
    // did not finish in N s
    let key = "did not finish in ";
    let mut from = 0;
    while let Some(p) = low[from..].find(key) {
        let after = &low[from + p + key.len()..];
        let digits = after.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && after[digits..].starts_with(" s") {
            return true;
        }
        from += p + key.len();
    }
    false
}

/// Player ids kept as 4 characters plus a short hash: enough to prove two lanes differ.
pub fn mask(pid: Option<&str>) -> Value {
    match pid {
        None | Some("") => Value::Null,
        Some(p) => {
            let mut h = Sha256::new();
            h.update(p.as_bytes());
            json!(format!("{}~{}", p.chars().take(4).collect::<String>(), &h.hex()[..8]))
        }
    }
}

// =====================================================================================================================
// The plan (scenarios.json)
// =====================================================================================================================

#[derive(Clone, Debug)]
pub struct LaneCfg {
    pub name: String,
    pub serial: String,
    pub port: u16,
    pub build: String,
    pub sequence: Vec<String>,
}

pub struct Plan {
    pub doc: Value,
    pub dir: PathBuf,
    pub lanes: BTreeMap<String, LaneCfg>,
    pub scen: BTreeMap<String, Value>,
    pub order: Vec<String>,
}

/// The one resolver for where a plan's .steps files live (used by plan, run, lint and the lanes view):
/// the `--steps-dir` flag when given, else the folder of the plan file.
pub fn resolve_steps_dir(plan_path: &Path, flag: Option<&Path>) -> PathBuf {
    match flag {
        Some(d) => d.to_path_buf(),
        None => plan_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf(),
    }
}

pub fn sv<'a>(s: &'a Value, k: &str) -> &'a str {
    s[k].as_str().unwrap_or("")
}

pub fn list(s: &Value, k: &str) -> Vec<String> {
    s[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

impl Plan {
    pub fn load(path: &Path) -> Result<Plan, String> {
        Plan::load_with(path, None)
    }

    /// Loads the plan; `steps_dir` (the `--steps-dir` flag) says where its .steps files live.
    pub fn load_with(path: &Path, steps_dir: Option<&Path>) -> Result<Plan, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Plan::from_value(doc, resolve_steps_dir(path, steps_dir))
    }

    pub fn from_value(doc: Value, dir: PathBuf) -> Result<Plan, String> {
        let mut lanes = BTreeMap::new();
        for (name, c) in doc["lanes"].as_object().ok_or("scenarios.json: no lanes object")? {
            lanes.insert(name.clone(), LaneCfg {
                name: name.clone(),
                serial: sv(c, "serial").to_string(),
                port: c["port"].as_u64().unwrap_or(47800) as u16,
                build: sv(c, "build").to_string(),
                sequence: list(c, "sequence"),
            });
        }
        let mut scen = BTreeMap::new();
        let mut order = vec![];
        for s in doc["scenarios"].as_array().ok_or("scenarios.json: no scenarios list")? {
            let id = sv(s, "id").to_string();
            order.push(id.clone());
            scen.insert(id, s.clone());
        }
        Ok(Plan { doc, dir, lanes, scen, order })
    }

    pub fn duration(&self, id: &str) -> f64 {
        self.scen.get(id).and_then(|s| s["duration_s"].as_f64()).unwrap_or(0.0)
    }

    /// The lanes that take part in a group scenario, among `active`.
    pub fn participants(&self, id: &str, active: &[String]) -> Vec<String> {
        let Some(s) = self.scen.get(id) else { return vec![] };
        let mut v: Vec<String> = match sv(s, "kind") {
            "sync_queue" => {
                let named = list(s, "lanes");
                let named = if named.is_empty() { sv(s, "lane").split('+').map(str::to_string).collect() } else { named };
                named.into_iter().filter(|l| active.contains(l)).collect()
            }
            "pair" | "external" => {
                let host = if sv(s, "host").is_empty() { "L3" } else { sv(s, "host") };
                let guest = if sv(s, "guest").is_empty() { "L4" } else { sv(s, "guest") };
                vec![host.to_string(), guest.to_string()]
            }
            _ => vec![],
        };
        v.dedup();
        v
    }
}

/// What `suite plan` (the dry run) found: problems make the plan unusable (exit 1); notes are facts to know.
#[derive(Default, Debug)]
pub struct PlanCheck {
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    pub files: Vec<(String, usize, usize)>,
}

/// Lints every step file the plan uses and checks the plan against them: kinds, rows, ids, lanes, evidence kinds.
pub fn check_plan(plan: &Plan) -> PlanCheck {
    let mut c = PlanCheck::default();
    let mut rows: HashMap<String, Vec<String>> = HashMap::new();
    let mut scripts: Vec<String> = vec![];
    for s in plan.scen.values() {
        for k in ["script", "host_script", "guest_script"] {
            let f = sv(s, k);
            if !f.is_empty() && !scripts.contains(&f.to_string()) {
                scripts.push(f.to_string());
            }
        }
    }
    // pair scenarios without explicit scripts use t2_host / t2_guest like run_lanes.py's plan
    scripts.sort();
    for f in &scripts {
        match steps::lint(&plan.dir.join(f)) {
            Ok(l) => {
                for p in &l.problems {
                    c.problems.push(format!("{f}: {p}"));
                }
                c.files.push((f.clone(), l.rows.len(), l.problems.len()));
                rows.insert(f.clone(), l.rows.iter().map(|r| r.to_uppercase()).collect());
            }
            Err(e) => c.problems.push(format!("{f}: {e}")),
        }
    }
    let kinds: Map<String, Value> = plan.doc["evidence_kinds"].as_object().cloned().unwrap_or_default();
    let mut seen = HashSet::new();
    for id in &plan.order {
        if !seen.insert(id.clone()) {
            c.problems.push(format!("{id}: listed twice in scenarios"));
        }
        let s = &plan.scen[id];
        let kind = sv(s, "kind");
        if !KINDS.contains(&kind) {
            c.problems.push(format!("{id}: unknown kind '{kind}'"));
        }
        if !["tier", "title", "pass", "lane"].iter().all(|k| s[*k].is_string()) {
            c.problems.push(format!("{id}: needs tier, title, pass and lane"));
        }
        let has_row = |file: &str, row: &str| rows.get(file).map_or(false, |r| r.contains(&row.to_uppercase()));
        match kind {
            "steps" | "hybrid" | "sync_queue" => {
                let (f, r) = (sv(s, "script"), sv(s, "row"));
                if f.is_empty() || r.is_empty() {
                    c.problems.push(format!("{id}: {kind} needs script and row"));
                } else if !has_row(f, r) {
                    c.problems.push(format!("{id}: no row {r} in {f}"));
                }
            }
            "pair" => {
                for role in ["host_script", "guest_script"] {
                    let f = sv(s, role);
                    if f.is_empty() {
                        c.problems.push(format!("{id}: pair needs {role}"));
                    } else if !has_row(f, sv(s, "row")) {
                        c.problems.push(format!("{id}: no row {} in {f}", sv(s, "row")));
                    }
                }
            }
            "external" if s["derived_from"].is_null() && sv(s, "tool").is_empty() => c.problems.push(format!("{id}: external needs a tool")),
            "driver" | "vision" if id != "T0-01" && sv(s, "fn").is_empty() => c.problems.push(format!("{id}: {kind} needs fn")),
            _ => {}
        }
        for dep in list(s, "after") {
            if !plan.scen.contains_key(&dep) {
                c.problems.push(format!("{id}: after {dep}, which is not a scenario"));
            }
        }
        let d = sv(s, "derived_from");
        if !d.is_empty() && !plan.scen.contains_key(d) {
            c.problems.push(format!("{id}: derived_from {d}, which is not a scenario"));
        }
        for k in list(s, "evidence") {
            if !k.starts_with("file:") && !kinds.contains_key(&k) {
                c.problems.push(format!("{id}: unknown evidence kind '{k}'"));
            }
        }
        if !s["duration_s"].is_number() {
            c.problems.push(format!("{id}: no duration_s"));
        }
    }
    for lane in plan.lanes.values() {
        for id in &lane.sequence {
            if !plan.scen.contains_key(id) {
                c.problems.push(format!("lane {}: {id} is not a scenario", lane.name));
            }
        }
    }
    let in_some: HashSet<&String> = plan.lanes.values().flat_map(|l| l.sequence.iter()).collect();
    let orphans: Vec<&String> = plan.order.iter()
        .filter(|id| !in_some.contains(id) && plan.scen[*id]["derived_from"].is_null() && *id != "T0-01").collect();
    if !orphans.is_empty() {
        c.notes.push(format!("in no lane sequence (stay NOT_RUN 'not reached' in static mode): {}",
            orphans.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
    }
    c
}

// =====================================================================================================================
// The scheduler: static (each lane its sequence, as run_lanes.py) or steal (lanes take the next ready chain)
// =====================================================================================================================

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Static,
    Steal,
}

#[derive(Debug, PartialEq, Clone)]
pub enum Next {
    Run(String),
    Wait,
    Done,
}

/// A chain: scenarios that must run in this order on one device (consecutive rows of one step file in a lane's
/// sequence). In steal mode chains float between lanes of the same build.
#[derive(Clone, Debug)]
pub struct Chain {
    pub items: Vec<String>,
    pub build: String,
    pub secs: f64,
    /// It makes a fresh account (account wipe_session): taken last on a lane, after every clean chain.
    pub dirty: bool,
}

pub struct Scheduler {
    pub mode: Mode,
    pub queues: BTreeMap<String, VecDeque<String>>,
    pub pool: Vec<Chain>,
    pub build: HashMap<String, String>,
    pub after: HashMap<String, Vec<String>>,
    pub pending: HashSet<String>,
    pub running: HashSet<String>,
    pub stopped: HashSet<String>,
    pub aborted: bool,
}

fn pinned(plan: &Plan, id: &str, lane: &LaneCfg) -> bool {
    let s = &plan.scen[id];
    lane.build != "dev"
        || sv(s, "tier") == "T0"
        || id.ends_with(&format!(".{}", lane.name))
        || GROUP_KINDS.contains(&sv(s, "kind"))
        || sv(s, "kind") == "manual"
        || !s["derived_from"].is_null()
}

fn makes_fresh_account(s: &Value) -> bool {
    list(s, "pre_account").iter().any(|a| a == "wipe_session")
}

impl Scheduler {
    pub fn new(plan: &Plan, active: &[String], mode: Mode) -> Scheduler {
        let mut sch = Scheduler {
            mode,
            queues: BTreeMap::new(),
            pool: vec![],
            build: HashMap::new(),
            after: plan.scen.iter().map(|(k, v)| (k.clone(), list(v, "after"))).collect(),
            pending: HashSet::new(),
            running: HashSet::new(),
            stopped: HashSet::new(),
            aborted: false,
        };
        for l in active {
            if let Some(c) = plan.lanes.get(l) {
                sch.build.insert(l.clone(), c.build.clone());
            }
        }
        match mode {
            Mode::Static => {
                for l in active {
                    let seq: VecDeque<String> = plan.lanes.get(l).map(|c| c.sequence.iter().cloned().collect()).unwrap_or_default();
                    sch.pending.extend(seq.iter().cloned());
                    sch.queues.insert(l.clone(), seq);
                }
            }
            Mode::Steal => {
                let mut taken: HashSet<String> = HashSet::new();
                for l in active {
                    let Some(c) = plan.lanes.get(l) else { continue };
                    let mut q = VecDeque::new();
                    for id in &c.sequence {
                        if !plan.scen.contains_key(id) || !pinned(plan, id, c) {
                            continue;
                        }
                        // a group only on its participants
                        if GROUP_KINDS.contains(&sv(&plan.scen[id], "kind")) && !plan.participants(id, active).contains(l) {
                            continue;
                        }
                        q.push_back(id.clone());
                        sch.pending.insert(id.clone());
                    }
                    sch.queues.insert(l.clone(), q);
                }
                // floating chains, from every dev lane's sequence (also lanes not running now), each scenario once
                for c in plan.lanes.values() {
                    let mut cur: Option<Chain> = None;
                    let mut cur_script = String::new();
                    for id in &c.sequence {
                        if !plan.scen.contains_key(id) || pinned(plan, id, c) || taken.contains(id) {
                            if let Some(ch) = cur.take() {
                                sch.pool.push(ch);
                            }
                            continue;
                        }
                        let s = &plan.scen[id];
                        let script = sv(s, "script").to_string();
                        // a new chain at a new step file, and at a row that begins with a fresh account (it needs
                        // nothing from the rows before it, so the rows after it can move to another lane)
                        if cur.is_some() && (script != cur_script || makes_fresh_account(s)) {
                            sch.pool.push(cur.take().unwrap());
                        }
                        let ch = cur.get_or_insert_with(|| Chain { items: vec![], build: c.build.clone(), secs: 0.0, dirty: false });
                        ch.items.push(id.clone());
                        ch.secs += plan.duration(id);
                        ch.dirty |= makes_fresh_account(s);
                        cur_script = script;
                        taken.insert(id.clone());
                        sch.pending.insert(id.clone());
                    }
                    if let Some(ch) = cur.take() {
                        sch.pool.push(ch);
                    }
                }
            }
        }
        sch
    }

    fn deps_clear(&self, items: &[String]) -> bool {
        items.iter().all(|id| {
            self.after.get(id).map_or(true, |deps| deps.iter().all(|d| items.contains(d) || (!self.pending.contains(d) && !self.running.contains(d))))
        })
    }

    /// What `lane` does next.
    pub fn next(&mut self, lane: &str) -> Next {
        if self.aborted || self.stopped.contains(lane) {
            // the runner skips what is left (NOT_RUN with the reason)
            return match self.queues.get_mut(lane).and_then(|q| q.pop_front()) {
                Some(id) => {
                    self.pending.remove(&id);
                    Next::Run(id)
                }
                None => Next::Done,
            };
        }
        if let Some(id) = self.queues.get_mut(lane).and_then(|q| q.pop_front()) {
            self.pending.remove(&id);
            self.running.insert(id.clone());
            return Next::Run(id);
        }
        if self.mode == Mode::Static {
            return Next::Done;
        }
        let build = self.build.get(lane).cloned().unwrap_or_default();
        let eligible: Vec<usize> = (0..self.pool.len()).filter(|&i| self.pool[i].build == build).collect();
        if eligible.is_empty() {
            return Next::Done;
        }
        let ready: Vec<usize> = eligible.iter().copied().filter(|&i| self.deps_clear(&self.pool[i].items)).collect();
        // clean chains first, then the longest (largest processing time first balances the lanes)
        let pick = ready.iter().copied().max_by(|&a, &b| {
            let (x, y) = (&self.pool[a], &self.pool[b]);
            (!x.dirty).cmp(&!y.dirty).then(x.secs.partial_cmp(&y.secs).unwrap_or(std::cmp::Ordering::Equal)).then(b.cmp(&a))
        });
        match pick {
            Some(i) => {
                let ch = self.pool.remove(i);
                let mut q: VecDeque<String> = ch.items.into_iter().collect();
                let first = q.pop_front().unwrap();
                self.queues.insert(lane.to_string(), q);
                self.pending.remove(&first);
                self.running.insert(first.clone());
                Next::Run(first)
            }
            None => Next::Wait,
        }
    }

    pub fn finished(&mut self, id: &str) {
        self.running.remove(id);
    }

    /// The stop rule: a T0 failure stops its lane (what is left there is NOT_RUN); `run` stops everything.
    pub fn stop_lane(&mut self, lane: &str) {
        self.stopped.insert(lane.to_string());
    }
}

/// The schedule on paper: each scenario's estimated start and end (duration_s), per lane, and the wall time.
pub fn simulate(plan: &Plan, active: &[String], mode: Mode) -> (f64, BTreeMap<String, Vec<(String, f64, f64)>>) {
    let mut sch = Scheduler::new(plan, active, mode);
    let mut clock: BTreeMap<String, f64> = active.iter().map(|l| (l.clone(), 0.0)).collect();
    let mut idle: BTreeMap<String, bool> = active.iter().map(|l| (l.clone(), false)).collect();
    let mut done: HashSet<String> = HashSet::new();
    let mut out: BTreeMap<String, Vec<(String, f64, f64)>> = active.iter().map(|l| (l.clone(), vec![])).collect();
    let mut group_arrivals: HashMap<String, Vec<(String, f64)>> = HashMap::new();
    let mut ends: Vec<(f64, String)> = vec![];
    let mut guard = 0;
    loop {
        guard += 1;
        if guard > 100000 {
            break;
        }
        // the lane with the earliest clock that is not finished and not waiting in a group
        let lane = clock.iter().filter(|(l, _)| !done.contains(*l) && !idle[*l]).min_by(|a, b| a.1.partial_cmp(b.1).unwrap()).map(|(l, _)| l.clone());
        let Some(lane) = lane else { break };
        let t = clock[&lane];
        // items that ended by now release their dependants
        for (_, id) in ends.iter().filter(|(e, _)| *e <= t) {
            sch.finished(id);
        }
        ends.retain(|(e, _)| *e > t);
        match sch.next(&lane) {
            Next::Done => {
                done.insert(lane);
            }
            Next::Wait => {
                // jump to the next end, if any; else nothing can ever become ready
                let next_end = ends.iter().map(|(e, _)| *e).filter(|e| *e > t).fold(f64::INFINITY, f64::min);
                if next_end.is_finite() {
                    clock.insert(lane, next_end);
                } else {
                    done.insert(lane);
                }
            }
            Next::Run(id) => {
                let kind = sv(&plan.scen[&id], "kind").to_string();
                let dur = plan.duration(&id);
                if GROUP_KINDS.contains(&kind.as_str()) {
                    let parts: Vec<String> = plan.participants(&id, active).into_iter().filter(|p| active.contains(p)).collect();
                    if !parts.contains(&lane) {
                        continue;
                    }
                    let arr = group_arrivals.entry(id.clone()).or_default();
                    arr.push((lane.clone(), t));
                    if arr.len() < parts.len() {
                        idle.insert(lane, true);
                        continue;
                    }
                    let start = arr.iter().map(|x| x.1).fold(0.0, f64::max);
                    let arr = arr.clone();
                    for (l, _) in &arr {
                        out.get_mut(l).unwrap().push((id.clone(), start, start + dur));
                        clock.insert(l.clone(), start + dur);
                        idle.insert(l.clone(), false);
                    }
                    ends.push((start + dur, id.clone()));
                } else {
                    out.get_mut(&lane).unwrap().push((id.clone(), t, t + dur));
                    clock.insert(lane.clone(), t + dur);
                    ends.push((t + dur, id.clone()));
                }
            }
        }
    }
    let wall = out.values().flat_map(|v| v.iter().map(|x| x.2)).fold(0.0, f64::max);
    (wall, out)
}

// =====================================================================================================================
// Runtime: results.json, lanes, rendezvous, the queue lock
// =====================================================================================================================

/// results.json, written after every scenario (same schema as run_lanes.py; validate_results.py and `suite validate` read it).
pub struct Results {
    pub path: PathBuf,
    pub doc: Value,
}

impl Results {
    pub fn open(plan: &Plan, out: &Path, builds: &Value) -> Results {
        let path = out.join("results.json");
        let doc = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or_else(|| {
            json!({"suite": plan.doc["suite"], "run_id": run_id(), "started": now(), "ended": null, "builds": builds, "lanes": {},
                "scenarios": plan.order.iter().map(|id| json!({"id": id, "status": "NOT_RUN", "note": "not reached", "attempts": [], "evidence": []})).collect::<Vec<_>>()})
        });
        Results { path, doc }
    }

    pub fn get(&self, id: &str) -> Value {
        self.doc["scenarios"].as_array().and_then(|a| a.iter().find(|e| sv(e, "id") == id).cloned()).unwrap_or(Value::Null)
    }

    pub fn update(&mut self, id: &str, fields: Map<String, Value>) {
        if let Some(a) = self.doc["scenarios"].as_array_mut() {
            if let Some(e) = a.iter_mut().find(|e| sv(e, "id") == id) {
                for (k, v) in fields {
                    e[k] = v;
                }
            }
        }
        self.save();
    }

    pub fn save(&mut self) {
        let mut counts = Map::new();
        for e in self.doc["scenarios"].as_array().cloned().unwrap_or_default() {
            let st = sv(&e, "status").to_string();
            let n = counts.get(&st).and_then(Value::as_i64).unwrap_or(0) + 1;
            counts.insert(st, json!(n));
        }
        self.doc["totals"] = Value::Object(counts);
        let tmp = self.path.with_extension("json.tmp");
        if fs::write(&tmp, serde_json::to_string_pretty(&self.doc).unwrap_or_default()).is_ok() {
            let _ = fs::rename(&tmp, &self.path);
        }
    }
}

/// A barrier for a group scenario that can be broken (a lane of the group skips it) and times out.
#[derive(Default)]
pub struct Rendezvous {
    state: Mutex<(usize, u64, bool)>, // arrived, generation, broken
    cv: Condvar,
}

impl Rendezvous {
    /// Ok(true) for exactly one lane per generation (the first to arrive), Err when broken or timed out.
    pub fn wait(&self, parties: usize, timeout: Duration) -> Result<bool, ()> {
        let mut g = self.state.lock().unwrap();
        if g.2 {
            return Err(());
        }
        let gen = g.1;
        let first = g.0 == 0;
        g.0 += 1;
        if g.0 >= parties {
            g.0 = 0;
            g.1 += 1;
            self.cv.notify_all();
            return Ok(first);
        }
        let deadline = Instant::now() + timeout;
        while g.1 == gen && !g.2 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                g.2 = true;
                self.cv.notify_all();
                return Err(());
            }
            g = self.cv.wait_timeout(g, left).unwrap().0;
        }
        if g.1 != gen { Ok(first) } else { Err(()) }
    }

    pub fn abort(&self) {
        let mut g = self.state.lock().unwrap();
        g.2 = true;
        self.cv.notify_all();
    }
}

/// The global matchmaking lock: one lane (or one group) queues at a time, so lanes land in the matches meant for them.
/// A semaphore, not a Mutex guard: run_lanes.py releases it from another thread (the two-player harness).
#[derive(Default)]
pub struct QueueLock {
    held: Mutex<bool>,
    cv: Condvar,
}

impl QueueLock {
    pub fn acquire(&self) {
        let mut h = self.held.lock().unwrap();
        while *h {
            h = self.cv.wait(h).unwrap();
        }
        *h = true;
    }

    pub fn release(&self) {
        *self.held.lock().unwrap() = false;
        self.cv.notify_one();
    }
}

pub struct Lane {
    pub name: String,
    pub serial: String,
    pub port: u16,
    pub build: String,
    pub logcat_path: PathBuf,
    pub logcat: Option<Child>,
    pub endpoint: Option<String>,
    pub player: Option<String>,
    /// One connection for the whole run (adb forward once, then the socket is reused; reopened when the game restarts).
    pub bridge: Bridge,
    pub status: Arc<Mutex<Value>>,
}

impl Lane {
    pub fn new(cfg: &LaneCfg, out: &Path) -> Lane {
        let dir = out.join(&cfg.name);
        let _ = fs::create_dir_all(&dir);
        let mut bridge = Bridge::new(Some(cfg.serial.clone()), Some(cfg.port));
        bridge.adb = true;
        Lane {
            name: cfg.name.clone(),
            serial: cfg.serial.clone(),
            port: cfg.port,
            build: cfg.build.clone(),
            logcat_path: dir.join("logcat.txt"),
            logcat: None,
            endpoint: None,
            player: None,
            bridge,
            status: Arc::new(Mutex::new(json!({"lane": cfg.name, "serial": cfg.serial, "scenario": "", "row": "", "step": "",
                "pass": 0, "fail": 0, "other": 0, "started": now_secs(), "state": "starting"}))),
        }
    }

    pub fn adb(&self, args: &[&str], timeout_s: f64) -> (bool, String) {
        match device::adb(Some(&self.serial), args, timeout_s) {
            Ok(o) => (true, o),
            Err(e) => (false, e),
        }
    }

    pub fn start_logcat(&mut self) {
        let _ = self.adb(&["logcat", "-c"], 15.0);
        if let Ok(f) = fs::OpenOptions::new().create(true).append(true).open(&self.logcat_path) {
            let f2 = f.try_clone().ok();
            self.logcat = device::adb_command().ok().and_then(|mut c| c.args(["-s", &self.serial, "logcat", "-v", "threadtime"]).stdin(Stdio::null())
                .stdout(f).stderr(f2.map(Stdio::from).unwrap_or_else(Stdio::null)).spawn().ok());
        }
    }

    pub fn stop_logcat(&mut self) {
        if let Some(mut c) = self.logcat.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    pub fn offset(&self) -> u64 {
        fs::metadata(&self.logcat_path).map(|m| m.len()).unwrap_or(0)
    }

    pub fn log_since(&self, off: u64) -> String {
        let Ok(mut f) = fs::File::open(&self.logcat_path) else { return String::new() };
        use std::io::Seek;
        let _ = f.seek(std::io::SeekFrom::Start(off));
        let mut b = vec![];
        let _ = f.read_to_end(&mut b);
        String::from_utf8_lossy(&b).to_string()
    }

    /// The logcat since `off` into `dest`; remembers the last match endpoint and player id seen.
    pub fn excerpt(&mut self, off: u64, dest: &Path) -> String {
        let text = self.log_since(off);
        if let Some(d) = dest.parent() {
            let _ = fs::create_dir_all(d);
        }
        let _ = fs::write(dest, &text);
        if let Some(e) = last_endpoint(&text) {
            self.endpoint = Some(e);
        }
        if let Some(p) = last_player_id(&text) {
            self.player = Some(p);
        }
        text
    }

    pub fn device(&self) -> String {
        let (_, model) = self.adb(&["shell", "getprop", "ro.product.model"], 10.0);
        let (_, size) = self.adb(&["shell", "wm", "size"], 10.0);
        format!("{} {} {}", self.serial, model.trim(), size.trim().rsplit(':').next().unwrap_or("").trim())
    }

    pub fn shot(&self, dest: &Path) -> bool {
        self.bridge.screencap(dest).is_ok()
    }

    pub fn tap_xy(&self, xy: (i64, i64)) -> bool {
        self.adb(&["shell", "input", "tap", &xy.0.to_string(), &xy.1.to_string()], 30.0).0
    }

    pub fn launch(&self) -> (bool, String) {
        let comp = format!("{}/{}", self.bridge.package, self.bridge.activity);
        self.adb(&["shell", "am", "start", "-n", &comp], 60.0)
    }

    pub fn set_status(&self, k: &str, v: Value) {
        if let Ok(mut s) = self.status.lock() {
            s[k] = v;
        }
    }
}

// =====================================================================================================================
// The run
// =====================================================================================================================

#[derive(Clone)]
pub struct RunArgs {
    pub plan: PathBuf,
    pub builds: PathBuf,
    pub out: PathBuf,
    pub steps_dir: PathBuf,
    pub lanes: Option<Vec<String>>,
    pub only: Option<HashSet<String>>,
    pub ok_pre: HashSet<String>,
    pub unblock: HashSet<String>,
    pub barrier_s: f64,
    pub tp_deadline: f64,
    pub prod_match_s: f64,
    pub two_players: PathBuf,
    pub python: String,
    pub mode: Mode,
    pub avds: BTreeMap<String, String>,
    pub snapshot: Option<String>,
    pub window: bool,
    pub shutdown: bool,
    /// `--port-base N`: the active lanes get host ports N, N+1, ... in lane order (instead of the plan's ports).
    pub port_base: Option<u16>,
}

/// Applies `--port-base`: lane i (position among the active lanes, in name order) gets base+i.
pub fn apply_port_base(plan: &mut Plan, active: &[String], base: u16) -> Result<(), String> {
    if (base as usize) + active.len() > 65535 {
        return Err(format!("--port-base {base} with {} lanes runs past port 65535", active.len()));
    }
    for (i, name) in active.iter().enumerate() {
        if let Some(l) = plan.lanes.get_mut(name) {
            l.port = base + i as u16;
        }
    }
    Ok(())
}

pub struct Shared {
    pub args: RunArgs,
    pub plan: Plan,
    pub results: Mutex<Results>,
    pub builds: Mutex<Value>,
    pub sched: Mutex<Scheduler>,
    pub sched_cv: Condvar,
    pub queue: QueueLock,
    pub groups: Mutex<HashMap<String, Arc<(Rendezvous, Mutex<Map<String, Value>>)>>>,
    pub kv: Mutex<Map<String, Value>>,
    pub coords: Mutex<Map<String, Value>>,
    pub active: Vec<String>,
    pub statuses: Mutex<BTreeMap<String, Arc<Mutex<Value>>>>,
}

fn obj(pairs: Vec<(&str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn collect(dir: &Path, root: &Path) -> Vec<String> {
    let mut v = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                v.push(rel.to_string_lossy().to_string());
            }
        }
    }
    v.sort();
    v
}

impl Shared {
    fn scen(&self, id: &str) -> &Value {
        &self.plan.scen[id]
    }

    fn sdir(&self, id: &str, n: Option<usize>) -> PathBuf {
        let d = match n {
            Some(n) => self.args.out.join(id).join(format!("attempt{n}")),
            None => self.args.out.join(id),
        };
        let _ = fs::create_dir_all(&d);
        d
    }

    fn group(&self, id: &str) -> Arc<(Rendezvous, Mutex<Map<String, Value>>)> {
        self.groups.lock().unwrap().entry(id.to_string()).or_insert_with(|| Arc::new((Rendezvous::default(), Mutex::new(Map::new())))).clone()
    }

    fn build_sha(&self, s: &Value, lane: Option<&Lane>) -> Value {
        let b = if sv(s, "build").is_empty() { lane.map(|l| l.build.clone()).unwrap_or_default() } else { sv(s, "build").to_string() };
        self.builds.lock().unwrap()[&b]["sha256"].clone()
    }

    fn server_version(&self, s: &Value, lane: Option<&Lane>) -> Value {
        let Some(lane) = lane else { return Value::Null };
        if s["needs_server"].as_bool() != Some(true) {
            return Value::Null;
        }
        let key = if lane.build == "prod" { "prod" } else { "dev" };
        let ver = sv(&self.plan.doc["builds"][key], "server");
        json!(format!("{ver} (matchmaker profile Ranked){}", lane.endpoint.as_ref().map(|e| format!(" @ {e}")).unwrap_or_else(|| " (endpoint not logged)".into())))
    }

    fn print(&self, lane: Option<&Lane>, id: &str, status: &str, note: &str) {
        println!("[{}] {:<10} {:<8} {}", lane.map(|l| l.name.as_str()).unwrap_or("ALL"), id, status, note.chars().take(110).collect::<String>());
        if let Some(l) = lane {
            let key = match status {
                "PASS" => "pass",
                "FAIL" => "fail",
                _ => "other",
            };
            if let Ok(mut st) = l.status.lock() {
                let n = st[key].as_i64().unwrap_or(0) + 1;
                st[key] = json!(n);
                st["last"] = json!(format!("{id} {status}"));
            }
        }
    }

    pub fn finish(&self, id: &str, lane: Option<&Lane>, status: &str, attempts: Vec<Value>, evidence: Vec<String>, note: &str, blocked: Option<&str>, extra: Option<Map<String, Value>>) {
        let s = self.scen(id).clone();
        let mut ev = evidence;
        ev.sort();
        ev.dedup();
        let started = attempts.first().map(|a| a["started"].clone()).unwrap_or_else(|| json!(now()));
        let mut f = obj(vec![
            ("status", json!(status)), ("attempts", json!(attempts)), ("evidence", json!(ev)), ("note", json!(note)),
            ("started", started), ("ended", json!(now())), ("build_sha256", self.build_sha(&s, lane)),
            ("device", json!(lane.map(|l| l.device()).unwrap_or_else(|| "all lanes".into()))), ("server_version", self.server_version(&s, lane)),
        ]);
        if let Some(b) = blocked {
            f.insert("blocked_reason".into(), json!(b));
        }
        if let Some(x) = extra {
            f.extend(x);
        }
        self.results.lock().unwrap().update(id, f);
        self.print(lane, id, status, note);
        if status == "FAIL" && sv(&s, "tier") == "T0" {
            let mut sch = self.sched.lock().unwrap();
            if sv(&s, "stop") == "run" {
                sch.aborted = true;
            } else if let Some(l) = lane {
                sch.stop_lane(&l.name);
            }
            self.sched_cv.notify_all();
        }
    }

    pub fn skip(&self, id: &str, lane: Option<&Lane>, status: &str, reason: &str) {
        let s = self.scen(id);
        if GROUP_KINDS.contains(&sv(s, "kind")) {
            self.group(id).0.abort(); // the other lanes of the group must not wait for this one
        }
        let f = obj(vec![("status", json!(status)), ("note", json!(reason)),
            ("blocked_reason", if status == "BLOCKED" { json!(reason) } else { Value::Null })]);
        self.results.lock().unwrap().update(id, f);
        self.print(lane, id, status, reason);
    }

    fn expand(&self, v: &str) -> String {
        let key = match v {
            "$DEV_APK" => "dev",
            "$PROD_APK" => "prod",
            "$RC1_APK" => "rc1",
            "$PREV_DEV_APK" => "prev_dev",
            _ => return v.to_string(),
        };
        self.builds.lock().unwrap()[key]["path"].as_str().map(str::to_string).unwrap_or_else(|| v.to_string())
    }

    /// One row of a step file on this lane, in-process over the lane's connection: (PASS|FAIL|NOT_RUN, note, report row).
    fn run_row(&self, lane: &mut Lane, script: &str, row: &str, d: &Path, env: &Value) -> (String, String, Value) {
        let _ = fs::create_dir_all(d);
        let env: Vec<(String, String)> = env.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), self.expand(v.as_str().unwrap_or_default()))).collect()).unwrap_or_default();
        let report = d.join("report.json");
        let opts = steps::RunOpts {
            out: Some(d.to_string_lossy().to_string()),
            rows: Some(row.to_string()),
            report: Some(report.to_string_lossy().to_string()),
            junit: None,
            logcat: Some(lane.logcat_path.to_string_lossy().to_string()),
            env,
            watch_nickname: if NICKNAME_ROWS.contains(&row) { Some(format!("QA{}Play", lane.name)) } else { None },
        };
        steps::set_sink(fs::File::create(d.join("runner_stdout.txt")).ok());
        lane.set_status("row", json!(row));
        let r = steps::run(&mut lane.bridge, &self.args.steps_dir.join(script).to_string_lossy(), &opts);
        steps::set_sink(None);
        let doc = match r {
            Ok(doc) => doc,
            Err(e) => return ("FAIL".into(), format!("no report from the step runner: {e}"), Value::Null),
        };
        let r = doc["rows"].get(0).cloned().unwrap_or(Value::Null);
        if r.is_null() {
            return ("FAIL".into(), "no row in the step runner's report".into(), Value::Null);
        }
        let _ = fs::write(d.join("dumps.json"), serde_json::to_string_pretty(&r["dumps"]).unwrap_or_default());
        let _ = fs::write(d.join("assertions.json"), serde_json::to_string_pretty(&r["assertions"]).unwrap_or_default());
        let st = match sv(&r, "status") {
            "PASS" => "PASS",
            "FAIL" => "FAIL",
            _ => "NOT_RUN",
        };
        (st.into(), sv(&r, "note").to_string(), r)
    }

    fn queue_solo(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        self.queue.acquire();
        let off = lane.offset();
        let (st, note, _) = self.run_row(lane, "t1_server.steps", "Q", d, &Value::Null);
        lane.excerpt(off, &d.join("queue_logcat.txt"));
        self.queue.release();
        (st == "PASS", note)
    }

    fn account(&self, lane: &mut Lane, action: &str, d: &Path, tag: &str) -> Value {
        let a = lane.bridge.account(action, 120.0);
        let _ = fs::write(d.join(format!("{tag}_state.json")), serde_json::to_string_pretty(&a).unwrap_or_default());
        a
    }

    fn do_steps(&self, id: &str, lane: &mut Lane, s: &Value) {
        let prior: Vec<Value> = self.results.lock().unwrap().get(id)["attempts"].as_array().cloned().unwrap_or_default();
        let mut attempts = prior.clone();
        let mut n = prior.len();
        let (mut need_match_done, mut infra_done) = (false, false);
        let (mut st, mut note): (String, String);
        loop {
            n += 1;
            let d = self.sdir(id, Some(n));
            let mut a = json!({"n": n, "started": now()});
            let mut pre_fail = String::new();
            let mut off = lane.offset();
            for cmd in list(s, "pre_adb") {
                let w = shell_words(&cmd);
                let _ = lane.adb(&w.iter().map(String::as_str).collect::<Vec<_>>(), 60.0);
            }
            if sv(s, "fn_post") == "same_player" && n == 1 {
                let _ = lane.bridge.launch(150.0);
                let t_end = Instant::now() + Duration::from_secs(90);
                while Instant::now() < t_end && last_player_id(&lane.log_since(off)).is_none() {
                    std::thread::sleep(Duration::from_secs(2)); // the old build signs in; its player id appears in the logcat
                }
                lane.excerpt(off, &d.join("before_logcat.txt"));
                let p = lane.player.clone();
                let mut kv = self.kv.lock().unwrap();
                if !kv.contains_key("players_before") {
                    kv.insert("players_before".into(), json!({}));
                }
                kv["players_before"][&lane.name] = json!(p);
                off = lane.offset();
            }
            if !sv(s, "install").is_empty() {
                let apk = self.expand(sv(s, "install"));
                if let Err(e) = lane.bridge.install(&apk) {
                    a["ended"] = json!(now());
                    a["status"] = json!("FAIL");
                    a["note"] = json!(format!("install: {}", e.chars().rev().take(200).collect::<String>().chars().rev().collect::<String>()));
                    let msg = sv(&a, "note").to_string();
                    attempts.push(a);
                    return self.finish(id, Some(lane), "FAIL", attempts, collect(&self.sdir(id, None), &self.args.out), &msg, None, None);
                }
            }
            if !sv(s, "pre_steps_lang").is_empty() {
                lane.bridge.ask(json!({"cmd": "lang", "code": sv(s, "pre_steps_lang")}), 25.0);
            }
            for action in list(s, "pre_account") {
                let ans = self.account(lane, &action, &d, &format!("pre_{action}"));
                if !ok(&ans) {
                    pre_fail = format!("account {action} failed: {}", s_or(&ans, "error"));
                    break; // the later actions would act on an account in an unknown state
                }
            }
            if pre_fail.is_empty() {
                let (st0, note0, _) = self.run_row(lane, sv(s, "script"), sv(s, "row"), &d, &s["env"]);
                st = st0;
                note = note0;
            } else {
                // run_lanes.py lost this note (the row's note replaced it) and could pass a fresh-account row on an old
                // account; here a failed account precondition fails the attempt at once, without running the row
                // (the infra retry, if the note says infrastructure, starts the next attempt)
                st = "FAIL".into();
                note = pre_fail;
            }
            for cmd in list(s, "post_adb") {
                let w = shell_words(&cmd);
                let _ = lane.adb(&w.iter().map(String::as_str).collect::<Vec<_>>(), 60.0);
            }
            lane.excerpt(off, &d.join("logcat.txt"));
            if st == "PASS" && (s["post_account"].is_object() || list(s, "evidence").iter().any(|e| e == "state")) {
                let ans = self.account(lane, "state", &d, "post");
                let bad: Vec<String> = s["post_account"].as_object().map(|m| m.iter().filter(|(k, v)| &ans[k.as_str()] != *v)
                    .map(|(k, v)| format!("{k}={} (want {v})", ans[k.as_str()])).collect()).unwrap_or_default();
                if !bad.is_empty() {
                    st = "FAIL".into();
                    note = format!("account state: {}", bad.join("; "));
                }
            }
            if st == "PASS" && !sv(s, "fn_post").is_empty() {
                let (good, why) = match sv(s, "fn_post") {
                    "same_player" => self.post_same_player(lane, &d),
                    "distinct_player" => self.post_distinct_player(lane, &d),
                    other => (false, format!("unknown fn_post {other}")),
                };
                if !good {
                    st = "FAIL".into();
                    note = why;
                }
            }
            if st == "PASS" && !sv(s, "harvest").is_empty() {
                self.harvest(lane, sv(s, "harvest"));
            }
            a["ended"] = json!(now());
            a["status"] = json!(st);
            a["note"] = json!(note);
            attempts.push(a);
            if st != "PASS" && note.contains("NEED_MATCH") && !need_match_done {
                need_match_done = true;
                match sv(s, "on_need_match") {
                    "solo_queue" => {
                        attempts.last_mut().unwrap()["status"] = json!("RETRY_NEED_MATCH");
                        let qd = PathBuf::from(format!("{}_queue", self.sdir(id, Some(n)).display()));
                        let (good, qnote) = self.queue_solo(lane, &qd);
                        if good {
                            continue;
                        }
                        note = format!("NEED_MATCH and the solo queue failed: {qnote}");
                    }
                    "blocked" => {
                        attempts.last_mut().unwrap()["status"] = json!("BLOCKED");
                        return self.finish(id, Some(lane), "BLOCKED", attempts, collect(&self.sdir(id, None), &self.args.out), &note,
                            Some("the pair lost its shared match (eliminated or ended): rerun T2-01 first"), None);
                    }
                    _ => {}
                }
            }
            if st == "FAIL" && is_infra(&note) && !infra_done {
                infra_done = true;
                attempts.last_mut().unwrap()["status"] = json!("RETRY_INFRA");
                continue;
            }
            break;
        }
        attempts.last_mut().unwrap()["status"] = json!(st);
        self.finish(id, Some(lane), &st, attempts, collect(&self.sdir(id, None), &self.args.out), &note, None, None);
    }

    fn post_same_player(&self, lane: &Lane, d: &Path) -> (bool, String) {
        let before = self.kv.lock().unwrap()["players_before"][&lane.name].as_str().map(str::to_string);
        let after = lane.player.clone();
        let _ = fs::write(d.join("player_ids.json"), json!({"before": mask(before.as_deref()), "after": mask(after.as_deref())}).to_string());
        match (&before, &after) {
            (_, None) => (false, "no player id in the logcat after the update install".into()),
            (Some(b), Some(a)) if b != a => (false, "player changed by the update install".into()),
            _ => (true, String::new()),
        }
    }

    fn post_distinct_player(&self, lane: &Lane, d: &Path) -> (bool, String) {
        let seen = {
            let mut kv = self.kv.lock().unwrap();
            if !kv.contains_key("players") {
                kv.insert("players".into(), json!({}));
            }
            kv["players"][&lane.name] = json!(lane.player);
            kv["players"].clone()
        };
        let masked: Map<String, Value> = seen.as_object().cloned().unwrap_or_default().into_iter().map(|(k, v)| (k, mask(v.as_str()))).collect();
        let _ = fs::write(d.join("player_ids.json"), Value::Object(masked).to_string());
        let Some(me) = lane.player.clone() else { return (false, "no new player id logged after wipe_session".into()) };
        let dup: Vec<String> = seen.as_object().cloned().unwrap_or_default().into_iter().filter(|(k, v)| *k != lane.name && v.as_str() == Some(me.as_str())).map(|(k, _)| k).collect();
        if dup.is_empty() { (true, String::new()) } else { (false, format!("same UGS player as {}: lanes would take over each other's seats (RC-04)", dup.join(","))) }
    }

    /// Screen centres of the visible clickables (rects are top-left pixels, as `adb shell input tap`): the production
    /// lane (same AVD profile, no bridge) taps there.
    fn harvest(&self, lane: &mut Lane, what: &str) {
        let a = lane.bridge.ask(json!({"cmd": "clickables"}), 15.0);
        let mut coords = self.coords.lock().unwrap();
        for it in a["clickables"].as_array().cloned().unwrap_or_default() {
            let r: Vec<i64> = it["rect"].as_array().map(|r| r.iter().map(|x| x.as_f64().unwrap_or(0.0) as i64).collect()).unwrap_or_default();
            if r.len() != 4 {
                continue;
            }
            let centre = json!([r[0] + r[2] / 2, r[1] + r[3] / 2]);
            for key in [sv(&it, "label").to_string(), sv(&it, "path").rsplit('/').next().unwrap_or("").to_string()] {
                if !key.is_empty() {
                    if !coords.contains_key(what) {
                        coords.insert(what.into(), json!({}));
                    }
                    coords[what][&key] = centre.clone();
                }
            }
        }
        let _ = fs::write(self.args.out.join("coords.json"), serde_json::to_string_pretty(&Value::Object(coords.clone())).unwrap_or_default());
    }

    fn do_sync_queue(&self, id: &str, lane: &mut Lane, s: &Value) {
        let group: Vec<String> = self.plan.participants(id, &self.active);
        let g = self.group(id);
        let (bar, shared) = (&g.0, &g.1);
        let d = self.sdir(id, None);
        let mut a = json!({"n": 1, "started": now()});
        let timeout = Duration::from_secs_f64(self.args.barrier_s);
        let parties = group.len();
        let mut leader_locked = false;
        let last;
        match bar.wait(parties, timeout) {
            Ok(first) => {
                if first {
                    self.queue.acquire();
                    leader_locked = true;
                }
                if bar.wait(parties, timeout).is_err() {
                    shared.lock().unwrap().insert(lane.name.clone(), json!({"status": "FAIL", "note": "barrier broken (a lane of the group did not arrive)"}));
                    last = true;
                } else {
                    let off = lane.offset();
                    let ld = d.join(&lane.name);
                    let (st, note, row) = self.run_row(lane, sv(s, "script"), sv(s, "row"), &ld, &Value::Null);
                    lane.excerpt(off, &ld.join("logcat.txt"));
                    let seat = row["dumps"].as_array().and_then(|x| x.last()).map(|x| x["seat"].clone()).unwrap_or(Value::Null);
                    shared.lock().unwrap().insert(lane.name.clone(), json!({"status": st, "note": note, "endpoint": lane.endpoint, "seat": seat}));
                    last = bar.wait(parties, timeout).map(|f| f).unwrap_or(true);
                }
            }
            Err(()) => {
                shared.lock().unwrap().insert(lane.name.clone(), json!({"status": "FAIL", "note": "barrier broken (a lane of the group did not arrive)"}));
                last = true;
            }
        }
        if leader_locked {
            self.queue.release();
        }
        if last {
            let lanes: Map<String, Value> = shared.lock().unwrap().iter().filter(|(k, _)| group.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
            let eps: HashSet<String> = lanes.values().map(|v| v["endpoint"].to_string()).collect();
            let seats: Vec<String> = lanes.values().map(|v| v["seat"].to_string()).collect();
            let distinct: HashSet<&String> = seats.iter().collect();
            let good = lanes.values().all(|v| sv(v, "status") == "PASS") && lanes.len() == group.len() && eps.len() == 1
                && !eps.contains("null") && distinct.len() == seats.len();
            let _ = fs::write(d.join("lobby.json"), serde_json::to_string_pretty(&Value::Object(lanes.clone())).unwrap_or_default());
            let prior: Vec<Value> = self.results.lock().unwrap().get(id)["attempts"].as_array().cloned().unwrap_or_default();
            a["n"] = json!(prior.len() + 1);
            a["ended"] = json!(now());
            a["status"] = json!(if good { "PASS" } else { "FAIL" });
            let note = if good { String::new() } else { format!("lanes {}", Value::Object(lanes).to_string().chars().take(300).collect::<String>()) };
            let mut att = prior;
            att.push(a.clone());
            self.finish(id, Some(lane), sv(&a, "status"), att, collect(&d, &self.args.out), &note, None, None);
        }
        let _ = bar.wait(parties, timeout); // the others wait until results.json has this scenario (run_lanes.py race fix)
    }

    fn do_pair(&self, id: &str, lane: &mut Lane, s: &Value) {
        let role = if lane.name == sv(s, "host") { "host" } else { "guest" };
        let g = self.group(id);
        let (bar, shared) = (&g.0, &g.1);
        let d = self.sdir(id, None);
        let mut a = json!({"n": 1, "started": now()});
        let timeout = Duration::from_secs_f64(self.args.barrier_s);
        let last = match bar.wait(2, timeout) {
            Ok(_) => {
                let off = lane.offset();
                let rd = d.join(role);
                let (st, note, _) = self.run_row(lane, sv(s, &format!("{role}_script")), sv(s, "row"), &rd, &Value::Null);
                lane.excerpt(off, &rd.join("logcat.txt"));
                shared.lock().unwrap().insert(role.into(), json!({"status": st, "note": note, "endpoint": lane.endpoint}));
                bar.wait(2, timeout).unwrap_or(true)
            }
            Err(()) => {
                shared.lock().unwrap().insert(role.into(), json!({"status": "FAIL", "note": "pair barrier broken"}));
                true
            }
        };
        if last {
            let (h, gst) = {
                let m = shared.lock().unwrap();
                (m.get("host").cloned().unwrap_or(json!({})), m.get("guest").cloned().unwrap_or(json!({})))
            };
            a["ended"] = json!(now());
            if format!("{}{}", sv(&h, "note"), sv(&gst, "note")).contains("NEED_MATCH") {
                a["status"] = json!("BLOCKED");
                self.finish(id, Some(lane), "BLOCKED", vec![a], collect(&d, &self.args.out), "NEED_MATCH", Some("the pair is no longer in one match (eliminated or ended)"), None);
            } else {
                let good = sv(&h, "status") == "PASS" && sv(&gst, "status") == "PASS" && h["endpoint"].is_string() && h["endpoint"] == gst["endpoint"];
                a["status"] = json!(if good { "PASS" } else { "FAIL" });
                let note = if good { String::new() } else { format!("host: {h} | guest: {gst}") };
                self.finish(id, Some(lane), if good { "PASS" } else { "FAIL" }, vec![a], collect(&d, &self.args.out), &note, None, None);
            }
        }
        let _ = bar.wait(2, timeout);
    }

    /// two_players.py on the pair (host = A, guest = B); fills every scenario derived from it. It calls the device CLI
    /// as `devbridge`: a link named devbridge to this binary is made in OUT/.bin (argv[0] picks the device CLI).
    fn do_external(&self, id: &str, lane: &mut Lane, s: &Value, partner: Option<(String, u16, PathBuf)>) {
        let g = self.group(id);
        let bar = &g.0;
        let timeout = Duration::from_secs_f64(self.args.barrier_s);
        let leader = bar.wait(2, timeout).unwrap_or(true);
        if leader {
            let d = self.sdir(id, None);
            let mut a = json!({"n": 1, "started": now()});
            let Some((pserial, pport, plog)) = partner else {
                self.skip(id, Some(lane), "NOT_RUN", "two-player harness: the partner lane is not running");
                let _ = bar.wait(2, timeout);
                return;
            };
            let host_is_me = lane.name == if sv(s, "host").is_empty() { "L3" } else { sv(s, "host") };
            let (sa, pa, la, sb, pb, lb) = if host_is_me {
                (lane.serial.clone(), lane.port, lane.logcat_path.clone(), pserial, pport, plog)
            } else {
                (pserial, pport, plog, lane.serial.clone(), lane.port, lane.logcat_path.clone())
            };
            let size = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
            let offs = (size(&la), size(&lb));
            let shim = devbridge_shim(&self.args.out);
            let mut cmd = Command::new(&self.args.python);
            cmd.arg(&self.args.two_players).args(["--serial-a", &sa, "--serial-b", &sb, "--port-a", &pa.to_string(), "--port-b", &pb.to_string()])
                .arg("--out").arg(&d).arg("--devbridge").arg(&shim).arg("--skip-launch")
                .arg("--external-logcat-a").arg(&la).arg("--external-logcat-b").arg(&lb);
            self.queue.acquire();
            let mut locked = true;
            let stdout = fs::File::create(d.join("two_players_stdout.txt")).ok();
            let child = cmd.stdin(Stdio::null()).stdout(stdout.as_ref().and_then(|f| f.try_clone().ok()).map(Stdio::from).unwrap_or_else(Stdio::null))
                .stderr(stdout.map(Stdio::from).unwrap_or_else(Stdio::null)).spawn();
            let read_from = |p: &Path, off: u64| {
                let mut f = match fs::File::open(p) { Ok(f) => f, Err(_) => return String::new() };
                use std::io::Seek;
                let _ = f.seek(std::io::SeekFrom::Start(off));
                let mut b = vec![];
                let _ = f.read_to_end(&mut b);
                String::from_utf8_lossy(&b).to_string()
            };
            if let Ok(mut child) = child {
                let t0 = Instant::now();
                while child.try_wait().ok().flatten().is_none() && t0.elapsed().as_secs_f64() < self.args.tp_deadline {
                    if locked && (t0.elapsed().as_secs_f64() > 240.0
                        || (last_endpoint(&read_from(&la, offs.0)).is_some() && last_endpoint(&read_from(&lb, offs.1)).is_some())) {
                        self.queue.release();
                        locked = false;
                    }
                    std::thread::sleep(Duration::from_secs(2)); // polling a child process and two log files
                }
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            if locked {
                self.queue.release();
            }
            let _ = fs::write(d.join("emuA_logcat.txt"), read_from(&la, offs.0));
            let _ = fs::write(d.join("emuB_logcat.txt"), read_from(&lb, offs.1));
            let parts: HashMap<String, Value> = fs::read_to_string(d.join("result.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["items"].as_array().cloned()).unwrap_or_default().into_iter().map(|r| (sv(&r, "id").to_string(), r)).collect();
            let files = collect(&d, &self.args.out);
            let derived: Vec<String> = self.plan.order.iter().filter(|x| sv(&self.plan.scen[*x], "tool") == "two_players.py").cloned().collect();
            for sid in derived {
                let sc = &self.plan.scen[&sid];
                let p = parts.get(sv(sc, "part"));
                let st = match p.map(|p| sv(p, "status")) {
                    Some("PASS") => "PASS",
                    Some("FAIL") => "FAIL",
                    _ => "NOT_RUN",
                };
                if st == "NOT_RUN" {
                    let reason = format!("two_players.py gave no result for {}", sv(sc, "part"));
                    let f = obj(vec![("status", json!("NOT_RUN")), ("note", json!(reason)), ("blocked_reason", Value::Null)]);
                    self.results.lock().unwrap().update(&sid, f);
                    self.print(Some(lane), &sid, "NOT_RUN", &reason);
                } else {
                    let mut att = a.clone();
                    att["ended"] = json!(now());
                    att["status"] = json!(st);
                    self.finish(&sid, Some(lane), st, vec![att], files.clone(), p.map(|p| sv(p, "note")).unwrap_or(""), None, None);
                }
            }
            a["ended"] = json!(now());
        }
        let _ = bar.wait(2, timeout);
    }

    // ---- production lane (no bridge) --------------------------------------------------------------------------------
    fn do_prod(&self, id: &str, lane: &mut Lane, s: &Value) {
        let d = self.sdir(id, None);
        let mut a = json!({"n": 1, "started": now()});
        let off = lane.offset();
        let fname = sv(s, "fn").trim_start_matches("prod_").to_string();
        let (good, note) = match fname.as_str() {
            "boot" => self.prod_boot(lane, &d),
            "upgrade" => self.prod_upgrade(lane, &d),
            "indicators" => self.prod_indicators(lane, &d),
            "menu_tour" => scroll_shots(lane, &d, "menu", 4),
            "shop" => scroll_shots(lane, &d, "shop", 5),
            "match" => self.prod_match(lane, &d),
            "rewards" => scroll_shots(lane, &d, "after_match", 4),
            "relaunch" => self.prod_relaunch(lane, &d),
            "crashscan" => self.prod_crashscan(lane, &d),
            other => (false, format!("unknown production function prod_{other}")),
        };
        lane.excerpt(off, &d.join("logcat.txt"));
        a["ended"] = json!(now());
        if !good {
            a["status"] = json!("FAIL");
            return self.finish(id, Some(lane), "FAIL", vec![a], collect(&d, &self.args.out), &note, None, None);
        }
        if sv(s, "kind") == "vision" {
            a["status"] = json!("NOT_RUN");
            let _ = fs::write(d.join("VISION_TODO.txt"), format!("Look at the shots in this folder and judge: {}\nThen: unity-bridge suite verdict --out {} {id} pass|fail \"what you saw\"\n",
                sv(s, "pass"), self.args.out.display()));
            let f = obj(vec![("status", json!("NOT_RUN")), ("note", json!("machine checks passed; awaiting the vision verdict (VISION_TODO.txt)")),
                ("attempts", json!([a.clone()])), ("evidence", json!(collect(&d, &self.args.out))), ("started", a["started"].clone()), ("ended", a["ended"].clone()),
                ("build_sha256", self.build_sha(s, Some(lane))), ("device", json!(lane.device())), ("server_version", self.server_version(s, Some(lane)))]);
            self.results.lock().unwrap().update(id, f);
            println!("[{}] {:<10} {:<8} see {}/VISION_TODO.txt", lane.name, id, "VISION?", id);
            return;
        }
        a["status"] = json!("PASS");
        self.finish(id, Some(lane), "PASS", vec![a], collect(&d, &self.args.out), &note, None, None);
    }

    fn no_crash(&self, lane: &Lane) -> (bool, String) {
        let (_, out) = lane.adb(&["logcat", "-b", "crash", "-d"], 20.0);
        (!out.contains(&lane.bridge.package), out)
    }

    fn prod_boot(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let _ = lane.launch();
        for t in [30, 60, 90] {
            std::thread::sleep(Duration::from_secs(30)); // no bridge in a release build: the screen is sampled on a clock
            lane.shot(&d.join(format!("boot_{t}s.png")));
        }
        let (good, crash) = self.no_crash(lane);
        if !lane.bridge.alive() {
            return (false, "process not alive 90 s after launch".into());
        }
        (good, if good { String::new() } else { format!("crash buffer: {}", tail(&crash, 300)) })
    }

    fn package_info(&self, lane: &Lane, path: &Path) -> HashMap<String, Option<String>> {
        let (_, out) = lane.adb(&["shell", "dumpsys", "package", &lane.bridge.package], 30.0);
        let keep: Vec<&str> = out.lines().map(str::trim).filter(|l| ["versionName", "versionCode", "firstInstallTime", "lastUpdateTime", "pkgFlags"].iter().any(|k| l.contains(k))).collect();
        let _ = fs::write(path, keep.join("\n") + "\n");
        ["versionName", "firstInstallTime", "lastUpdateTime"].iter().map(|k| (k.to_string(), dumpsys_value(&out, k))).collect()
    }

    fn prod_upgrade(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let _ = lane.launch();
        std::thread::sleep(Duration::from_secs(60));
        lane.shot(&d.join("before_rc1_menu.png"));
        let before = self.package_info(lane, &d.join("package_before.txt"));
        let prod = self.builds.lock().unwrap()["prod"]["path"].as_str().unwrap_or_default().to_string();
        let (code, out) = lane.adb(&["install", "-r", "-d", &prod], 900.0);
        let _ = fs::write(d.join("install_output.txt"), &out);
        let after = self.package_info(lane, &d.join("package_after.txt"));
        let _ = lane.launch();
        std::thread::sleep(Duration::from_secs(75));
        lane.shot(&d.join("after_rc2_menu.png"));
        let mut problems = vec![];
        if !code || !out.contains("Success") {
            problems.push(format!("install -r failed: {}", tail(out.trim(), 200)));
        }
        if before["firstInstallTime"] != after["firstInstallTime"] {
            problems.push("firstInstallTime changed: a reinstall, not an update".into());
        }
        if before["lastUpdateTime"] == after["lastUpdateTime"] {
            problems.push("lastUpdateTime unchanged".into());
        }
        let vn = after["versionName"].clone().unwrap_or_default();
        if !vn.starts_with("1.0.4") {
            problems.push(format!("versionName {}", if vn.is_empty() { "None".into() } else { vn }));
        }
        (problems.is_empty(), problems.join("; "))
    }

    fn prod_indicators(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let mut problems = vec![];
        let (_, out) = lane.adb(&["shell", "run-as", &lane.bridge.package, "id"], 15.0);
        let _ = fs::write(d.join("run_as.txt"), &out);
        if !out.contains("not debuggable") {
            problems.push("run-as did not refuse: the build is debuggable".to_string());
        }
        let a = lane.bridge.ask(json!({"cmd": "ping"}), 3.0);
        lane.bridge.close();
        let _ = fs::write(d.join("bridge_probe.json"), a.to_string());
        if ok(&a) {
            problems.push("a DeviceBridge answered on the production build".into());
        }
        if lane.log_since(0).contains("[DeviceBridge] listening") {
            problems.push("logcat shows the DeviceBridge listening".into());
        }
        lane.shot(&d.join("menu.png"));
        (problems.is_empty(), problems.join("; "))
    }

    fn prod_match(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let xy = |what: &str, key: &str| -> Option<(i64, i64)> {
            let c = self.coords.lock().unwrap();
            let v = &c.get(what)?[key];
            Some((v[0].as_i64()?, v[1].as_i64()?))
        };
        let Some(fight) = xy("menu", "Fight") else {
            return (false, "no harvested coordinates for Fight (T0-03.L1 harvest): cannot tap on a release build".into());
        };
        let menu_btn = xy("result", "Menu Button");
        lane.shot(&d.join("before_match_menu.png"));
        lane.tap_xy(fight);
        let t0 = Instant::now();
        let stop = d.join("STOP");
        let mut i = 0;
        while t0.elapsed().as_secs_f64() < self.args.prod_match_s && !stop.exists() {
            std::thread::sleep(Duration::from_secs(20)); // frames for the vision check; the release build has no probe
            i += 1;
            lane.shot(&d.join(format!("frame_{i:03}.png")));
            lane.shot(&d.join("latest.png"));
            if !lane.bridge.alive() {
                return (false, format!("the game process died during the match (frame {i})"));
            }
        }
        let _ = fs::write(d.join("duration.txt"), format!("{:.0} s, {i} frames, stopped by {}\n", t0.elapsed().as_secs_f64(), if stop.exists() { "the STOP file" } else { "the time limit" }));
        lane.shot(&d.join("result.png"));
        if let Some(m) = menu_btn {
            lane.tap_xy(m);
            std::thread::sleep(Duration::from_secs(10));
            lane.shot(&d.join("after_menu.png"));
        }
        (true, String::new())
    }

    fn prod_relaunch(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let pkg = lane.bridge.package.clone();
        let _ = lane.adb(&["shell", "am", "force-stop", &pkg], 30.0);
        let _ = lane.launch();
        std::thread::sleep(Duration::from_secs(75));
        lane.shot(&d.join("relaunch.png"));
        let alive = lane.bridge.alive();
        (alive, if alive { String::new() } else { "not alive after relaunch".into() })
    }

    fn prod_crashscan(&self, lane: &mut Lane, d: &Path) -> (bool, String) {
        let (good, crash) = self.no_crash(lane);
        let _ = fs::write(d.join("crash_buffer_logcat.txt"), &crash);
        let needle = format!("ANR in {}", lane.bridge.package);
        let anr: Vec<String> = lane.log_since(0).lines().filter(|l| l.contains(&needle)).map(str::to_string).collect();
        lane.shot(&d.join("final.png"));
        let mut note = String::new();
        if !good {
            note.push_str("crash buffer names the game; ");
        }
        if let Some(x) = anr.first() {
            note.push_str(&format!("ANR: {}", x.chars().take(200).collect::<String>()));
        }
        (good && anr.is_empty(), note)
    }

    fn do_driver_hashes(&self, id: &str) {
        let d = self.sdir(id, None);
        let mut a = json!({"n": 1, "started": now()});
        let mut problems = vec![];
        let mut table = Map::new();
        let keys: Vec<String> = self.builds.lock().unwrap().as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        for key in keys {
            let b = self.builds.lock().unwrap()[&key].clone();
            let path = sv(&b, "path").to_string();
            if path.is_empty() || !Path::new(&path).is_file() {
                problems.push(format!("{key}: no file {}", if path.is_empty() { "None" } else { &path }));
                continue;
            }
            println!("[ALL] hashing {key} ...");
            let got = match sha256_file(Path::new(&path)) {
                Ok(h) => h,
                Err(e) => {
                    problems.push(format!("{key}: {e}"));
                    continue;
                }
            };
            let published = sv(&b, "published_sha256").to_string();
            table.insert(key.clone(), json!({"file": Path::new(&path).file_name().map(|f| f.to_string_lossy().to_string()), "sha256": got, "published": b["published_sha256"]}));
            if published.is_empty() {
                problems.push(format!("{key}: no published sha256 to compare"));
            } else if got != published {
                problems.push(format!("{key}: sha256 {} != published {}", &got[..12], &published[..published.len().min(12)]));
            }
            self.builds.lock().unwrap()[&key]["sha256"] = json!(got);
        }
        let _ = fs::write(d.join("hashes.json"), serde_json::to_string_pretty(&Value::Object(table.clone())).unwrap_or_default());
        {
            let mut r = self.results.lock().unwrap();
            r.doc["builds"] = Value::Object(table.iter().map(|(k, v)| (k.clone(), json!({"file": v["file"], "sha256": v["sha256"]}))).collect());
        }
        a["ended"] = json!(now());
        let st = if problems.is_empty() { "PASS" } else { "FAIL" };
        a["status"] = json!(st);
        self.finish(id, None, st, vec![a], collect(&d, &self.args.out), &problems.join("; "), None, None);
    }

    /// One scenario on one lane, with the gates of run_lanes.py `execute`.
    fn execute(&self, id: &str, lane: &mut Lane, partners: &HashMap<String, (String, u16, PathBuf)>) {
        let s = self.scen(id).clone();
        if let Some(only) = &self.args.only {
            if !only.contains(id) {
                return;
            }
        }
        if !s["derived_from"].is_null() {
            return;
        }
        let kind = sv(&s, "kind");
        if GROUP_KINDS.contains(&kind) {
            let parts = self.plan.participants(id, &self.active);
            if !parts.contains(&lane.name) {
                return; // in this lane's sequence but not one of its lanes (a lane of the 5-lane plan)
            }
            if (kind == "pair" || kind == "external") && parts.iter().any(|p| !self.active.contains(p)) {
                return self.skip(id, Some(lane), "NOT_RUN", &format!("the pair needs lanes {}; not all are running", parts.join("+")));
            }
        }
        for dep in list(&s, "after") {
            let st = sv(&self.results.lock().unwrap().get(&dep), "status").to_string();
            if st != "PASS" {
                return self.skip(id, Some(lane), "BLOCKED", &format!("prerequisite {dep} is {st}"));
            }
        }
        if !sv(&s, "blocked_until").is_empty() && !self.args.unblock.contains(id) && !self.args.unblock.contains(sv(&s, "tier")) {
            return self.skip(id, Some(lane), "BLOCKED", &format!("blocked until: {}", sv(&s, "blocked_until")));
        }
        if !sv(&s, "precondition").is_empty() && !self.args.ok_pre.contains(id) {
            return self.skip(id, Some(lane), "BLOCKED", &format!("precondition not confirmed (--ok-pre {id}): {}", sv(&s, "precondition")));
        }
        lane.set_status("scenario", json!(id));
        lane.set_status("since", json!(now_secs()));
        match kind {
            "steps" | "hybrid" => self.do_steps(id, lane, &s),
            "sync_queue" => self.do_sync_queue(id, lane, &s),
            "pair" => self.do_pair(id, lane, &s),
            "external" => {
                let parts = self.plan.participants(id, &self.active);
                let other = parts.iter().find(|p| **p != lane.name).and_then(|p| partners.get(p)).cloned();
                self.do_external(id, lane, &s, other)
            }
            "driver" | "vision" => self.do_prod(id, lane, &s),
            "manual" => self.skip(id, Some(lane), "NOT_RUN", "manual scenario: drive it by hand per TEST_PLAN.md and record it with `verdict`"),
            _ => self.skip(id, Some(lane), "NOT_RUN", &format!("unknown kind {kind}")),
        }
    }

    fn lane_main(&self, mut lane: Lane, partners: HashMap<String, (String, u16, PathBuf)>) {
        lane.start_logcat();
        steps::set_status(Some(lane.status.clone()));
        loop {
            let next = {
                let mut sch = self.sched.lock().unwrap();
                loop {
                    match sch.next(&lane.name) {
                        Next::Wait => {
                            lane.set_status("state", json!("waiting for a ready chain"));
                            sch = self.sched_cv.wait_timeout(sch, Duration::from_secs(5)).unwrap().0;
                        }
                        n => break n,
                    }
                }
            };
            let id = match next {
                Next::Done => break,
                Next::Run(id) => id,
                Next::Wait => continue,
            };
            lane.set_status("state", json!("running"));
            let (aborted, stopped) = {
                let sch = self.sched.lock().unwrap();
                (sch.aborted, sch.stopped.contains(&lane.name))
            };
            if aborted {
                self.skip(&id, Some(&lane), "NOT_RUN", "run aborted: T0-01 failed");
            } else if stopped {
                self.skip(&id, Some(&lane), "NOT_RUN", &format!("lane stopped by the stop rule (a T0 scenario failed on {})", lane.name));
            } else {
                // a driver bug must not hide the remaining scenarios
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.execute(&id, &mut lane, &partners)));
                if let Err(e) = r {
                    let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                    self.skip(&id, Some(&lane), "NOT_RUN", &format!("driver error: {msg}"));
                }
            }
            let mut sch = self.sched.lock().unwrap();
            sch.finished(&id);
            self.sched_cv.notify_all();
        }
        lane.set_status("state", json!("done"));
        lane.stop_logcat();
        steps::set_status(None);
    }
}

fn s_or(v: &Value, k: &str) -> String {
    v[k].as_str().map(str::to_string).unwrap_or_else(|| v[k].to_string())
}

fn tail(t: &str, n: usize) -> String {
    let c: Vec<char> = t.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

/// `key=value` from dumpsys output (run_lanes.py: `key=([^\s]+(?: [^\s]+)?)`: one or two words).
pub fn dumpsys_value(out: &str, key: &str) -> Option<String> {
    let p = out.find(&format!("{key}="))?;
    let rest = &out[p + key.len() + 1..];
    let mut words = rest.split(' ');
    let first = words.next()?.split(['\n', '\t', '\r']).next()?.to_string();
    if first.is_empty() {
        return None;
    }
    // a second word only when the first is followed by exactly one space and a non-space on the same line
    let line_rest = rest[first.len()..].split('\n').next().unwrap_or("");
    if let Some(r) = line_rest.strip_prefix(' ') {
        let second: String = r.chars().take_while(|c| !c.is_whitespace()).collect();
        if !second.is_empty() {
            return Some(format!("{first} {second}"));
        }
    }
    Some(first)
}

fn scroll_shots(lane: &mut Lane, d: &Path, prefix: &str, n: usize) -> (bool, String) {
    lane.shot(&d.join(format!("{prefix}_0.png")));
    for i in 1..n {
        let _ = lane.adb(&["shell", "input", "swipe", "540", "1800", "540", "700", "400"], 30.0);
        std::thread::sleep(Duration::from_millis(1500)); // the scroll settles (no probe on a release build)
        lane.shot(&d.join(format!("{prefix}_{i}.png")));
    }
    for _ in 0..n {
        let _ = lane.adb(&["shell", "input", "swipe", "540", "700", "540", "1800", "300"], 30.0);
    }
    (true, String::new())
}

/// OUT/.bin/devbridge -> this binary: the legacy harness calls `devbridge --adb --serial S ...`.
fn devbridge_shim(out: &Path) -> PathBuf {
    let dir = out.join(".bin");
    let _ = fs::create_dir_all(&dir);
    let link = dir.join("devbridge");
    if !link.exists() {
        if let Ok(me) = std::env::current_exe() {
            let _ = std::os::unix::fs::symlink(me, &link);
        }
    }
    link
}

/// The whole run: lanes online (booted from AVDs when asked), T0-01, one thread per lane, results.json.
pub fn run(args: RunArgs) -> i32 {
    let mut plan = match Plan::load_with(&args.plan, Some(&args.steps_dir)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("suite run: {e}");
            return 2;
        }
    };
    let check = check_plan(&plan);
    if !check.problems.is_empty() {
        eprintln!("suite run: the plan has {} problem(s); `unity-bridge suite plan` lists them", check.problems.len());
        return 2;
    }
    let mut builds: Value = match fs::read_to_string(&args.builds).ok().and_then(|t| serde_json::from_str(&t).ok()) {
        Some(b) => b,
        None => {
            eprintln!("suite run: cannot read builds file {}", args.builds.display());
            return 2;
        }
    };
    if let Some(m) = builds.as_object_mut() {
        for b in m.values_mut() {
            if b["published_sha256"].is_null() {
                b["published_sha256"] = b["sha256"].clone();
            }
            if b["sha256"].is_null() {
                b["sha256"] = b["published_sha256"].clone();
            }
        }
    }
    let _ = fs::create_dir_all(&args.out);
    let out = fs::canonicalize(&args.out).unwrap_or(args.out.clone());
    let mut args = args;
    args.out = out.clone();
    let active: Vec<String> = plan.lanes.keys().filter(|n| args.lanes.as_ref().map_or(true, |w| w.contains(n))).cloned().collect();
    if let Some(base) = args.port_base {
        if let Err(e) = apply_port_base(&mut plan, &active, base) {
            eprintln!("suite run: {e}");
            return 2;
        }
    }
    let mut seen_ports: HashMap<u16, String> = HashMap::new();
    for n in &active {
        if let Some(other) = seen_ports.insert(plan.lanes[n].port, n.clone()) {
            eprintln!("suite run: lanes {other} and {n} both use host port {}; give each lane its own port or use --port-base N", plan.lanes[n].port);
            return 2;
        }
    }
    // AVDs: boot the lanes asked for, from a snapshot when given
    let mut boot_s: HashMap<String, f64> = HashMap::new();
    if !args.avds.is_empty() {
        let handles: Vec<_> = args.avds.iter().filter(|(l, _)| active.contains(l)).map(|(l, avd)| {
            let serial = plan.lanes[l].serial.clone();
            let port: u16 = serial.trim_start_matches("emulator-").parse().unwrap_or(5554);
            let spec = BootSpec { avd: avd.clone(), console_port: port, snapshot: args.snapshot.clone(), wipe: false, window: args.window };
            let dir = out.join(l);
            let l = l.clone();
            std::thread::spawn(move || (l, device::boot(&spec, &dir, 300.0)))
        }).collect();
        for h in handles {
            if let Ok((l, r)) = h.join() {
                match r {
                    Ok(s) => {
                        println!("lane {l}: booted in {s:.1} s");
                        boot_s.insert(l, s);
                    }
                    Err(e) => {
                        eprintln!("lane {l}: {e}");
                        return 2;
                    }
                }
            }
        }
    }
    let results = Results::open(&plan, &out, &builds);
    let mut lanes = vec![];
    let mut header = Map::new();
    for name in &active {
        let cfg = &plan.lanes[name];
        let (good, state) = match device::adb(Some(&cfg.serial), &["get-state"], 15.0) {
            Ok(s) => (s.contains("device"), s),
            Err(e) => (false, e),
        };
        if !good {
            eprintln!("lane {name}: {} is not online ({})", cfg.serial, state.trim());
            return 2;
        }
        if let Err(e) = device::check_forward_free(Some(&cfg.serial), cfg.port) {
            eprintln!("lane {name}: {e}");
            return 2;
        }
        let lane = Lane::new(cfg, &out);
        let mut h = json!({"serial": lane.serial, "port": lane.port, "device": lane.device()});
        if let Some(s) = boot_s.get(name) {
            h["boot_s"] = json!((s * 10.0).round() / 10.0);
            h["snapshot"] = json!(args.snapshot);
        }
        header.insert(name.clone(), h);
        lanes.push(lane);
    }
    let mode = args.mode;
    let shared = Arc::new(Shared {
        sched: Mutex::new(Scheduler::new(&plan, &active, mode)),
        plan,
        results: Mutex::new(results),
        builds: Mutex::new(builds),
        sched_cv: Condvar::new(),
        queue: QueueLock::default(),
        groups: Mutex::new(HashMap::new()),
        kv: Mutex::new(Map::new()),
        coords: Mutex::new(Map::new()),
        active: active.clone(),
        statuses: Mutex::new(lanes.iter().map(|l| (l.name.clone(), l.status.clone())).collect()),
        args: args.clone(),
    });
    {
        let mut r = shared.results.lock().unwrap();
        for (k, v) in header {
            r.doc["lanes"][&k] = v;
        }
        r.doc["schedule"] = json!(if mode == Mode::Steal { "steal" } else { "static" });
        r.save();
    }
    if shared.args.only.as_ref().map_or(true, |o| o.contains("T0-01")) && shared.plan.scen.contains_key("T0-01") {
        shared.do_driver_hashes("T0-01");
    }
    let status_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let status_thread = {
        let sh = shared.clone();
        let stop = status_stop.clone();
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                write_status(&sh);
                std::thread::sleep(Duration::from_secs(1)); // the status file for `lanes view`, once a second
            }
            write_status(&sh);
        })
    };
    let partners: HashMap<String, (String, u16, PathBuf)> = lanes.iter().map(|l| (l.name.clone(), (l.serial.clone(), l.port, l.logcat_path.clone()))).collect();
    let t0 = Instant::now();
    let threads: Vec<_> = lanes.into_iter().map(|lane| {
        let sh = shared.clone();
        let p = partners.clone();
        std::thread::Builder::new().name(lane.name.clone()).spawn(move || sh.lane_main(lane, p)).unwrap()
    }).collect();
    for t in threads {
        let _ = t.join();
    }
    status_stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = status_thread.join();
    {
        let mut r = shared.results.lock().unwrap();
        r.doc["ended"] = json!(now());
        r.doc["wall_s"] = json!((t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
        r.save();
        println!("results: {}\nvalidate: unity-bridge suite validate {} {}", r.path.display(), shared.args.plan.display(), r.path.display());
    }
    if shared.args.shutdown {
        for name in shared.args.avds.keys().filter(|l| active.contains(l)) {
            let _ = device::adb(Some(&shared.plan.lanes[name].serial), &["emu", "kill"], 30.0);
        }
    }
    0
}

/// OUT/status.json: one object per lane (scenario, row, step, counters, elapsed), read by `lanes view`.
fn write_status(sh: &Shared) {
    let st = sh.statuses.lock().unwrap();
    let lanes: Vec<Value> = st.values().map(|v| v.lock().map(|x| x.clone()).unwrap_or(Value::Null)).collect();
    let doc = json!({"updated": now_secs(), "schedule": if sh.args.mode == Mode::Steal { "steal" } else { "static" }, "lanes": lanes});
    let tmp = sh.args.out.join("status.json.tmp");
    if fs::write(&tmp, doc.to_string()).is_ok() {
        let _ = fs::rename(&tmp, sh.args.out.join("status.json"));
    }
}

/// `suite verdict --out DIR ID pass|fail "what you saw"` (run_lanes.py cmd_verdict).
pub fn verdict(out: &Path, id: &str, pass: bool, observed: &str) -> i32 {
    let path = out.join("results.json");
    let Some(mut doc) = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        eprintln!("verdict: cannot read {}", path.display());
        return 2;
    };
    let d = out.join(id);
    let _ = fs::create_dir_all(&d);
    let v = json!({"pass": pass, "observed": observed, "at": now()});
    let _ = fs::write(d.join("verdict.json"), serde_json::to_string_pretty(&v).unwrap_or_default());
    let Some(e) = doc["scenarios"].as_array_mut().and_then(|a| a.iter_mut().find(|e| sv(e, "id") == id)) else {
        eprintln!("verdict: no scenario {id} in {}", path.display());
        return 2;
    };
    if sv(e, "status") == "FAIL" && pass {
        println!("machine checks already FAILED {id}; a vision pass does not change that");
        return 1;
    }
    if e["attempts"].as_array().map_or(true, |a| a.is_empty()) {
        println!("no attempt recorded for {id}: run it first");
        return 1;
    }
    if !e["evidence"].is_array() {
        e["evidence"] = json!([]);
    }
    e["evidence"].as_array_mut().unwrap().push(json!(format!("{id}/verdict.json")));
    let st = if pass { "PASS" } else { "FAIL" };
    e["status"] = json!(st);
    if let Some(last) = e["attempts"].as_array_mut().and_then(|a| a.last_mut()) {
        last["status"] = json!(st);
    }
    e["note"] = json!(format!("vision: {observed}").chars().take(400).collect::<String>());
    let tmp = path.with_extension("json.tmp");
    let _ = fs::write(&tmp, serde_json::to_string_pretty(&doc).unwrap_or_default());
    let _ = fs::rename(&tmp, &path);
    println!("{id} -> {st}");
    0
}

// =====================================================================================================================
// Command line: unity-bridge suite ...
// =====================================================================================================================

pub const HELP: &str = "unity-bridge suite: a release suite over N emulators (lanes)

  suite plan [--plan scenarios.json] [--steps-dir DIR] [--lanes L1,L2,L3] [--schedule static|steal|both]
        the dry run: lints every step file and the plan, prints each lane's schedule and the estimated wall time;
        touches no device. Exit 0 = no problems.
  suite run --builds builds.json --out DIR [--plan scenarios.json] [--lanes L1,L2] [--only IDS] [--ok-pre IDS]
        [--unblock IDS|TIERS] [--schedule static|steal] [--avds L1=AVD,L2=AVD] [--snapshot NAME] [--window] [--shutdown]
        [--steps-dir DIR] [--two-players two_players.py] [--python python3] [--barrier-s 1500] [--tp-deadline 1500]
        [--prod-match-s 1500] [--port-base N] [--adb-path PATH]
        --port-base N: lane i (in lane order) uses host port N+i instead of the plan's port (the plan has L1=47800, L2=47801, ...;
        use it when another emulator, agent or Play-mode editor holds those ports). A host port already forwarded to another
        device is never taken: the run stops before any row with a message naming the owner.
  suite verdict --out DIR ID pass|fail \"what you saw\"     a vision verdict into results.json
  --steps-dir DIR (plan, run): where the .steps files are; default: the folder of the plan file. One rule for every command.
  suite validate scenarios.json DIR/results.json          the gate (exit 0 met, 1 not met, 2 invalid results)
  lanes view [--plan scenarios.json | --lanes L1=emulator-5554,...] [--out DIR] [--port 8765] [--open]
        one window: the live screens of up to four lanes and a status line each (scenario, step, PASS/FAIL, time)
The plan defaults to ./scenarios.json. builds.json: {\"dev\": {\"path\": \"...apk\", \"sha256\": \"<published>\"}, \"prod\": ...}.
Static is the order of the plan (as run_lanes.py); steal: lanes take the next ready chain of rows (faster, see docs/ITERATION_2.md).
Something slow, missing or wrong? unity-bridge feedback --area suite \"what happened\"";

fn usage(msg: &str) -> ! {
    eprintln!("unity-bridge suite: {msg}\n\n{HELP}");
    std::process::exit(2);
}

fn set_of(v: Option<&String>) -> HashSet<String> {
    v.map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default()
}

/// `suite ...`
/// The suite subcommands (for the `--help` walk test and `--list-commands`).
pub const SUBCOMMANDS: &[&str] = &["plan", "run", "verdict", "validate"];

pub fn cli(args: &[String]) -> i32 {
    let Some(sub) = args.first().cloned() else { usage("plan, run, verdict or validate") };
    let mut flags: HashMap<String, String> = HashMap::new();
    let mut pos: Vec<String> = vec![];
    let switches = ["--window", "--shutdown", "--open", "--help", "-h"];
    let mut i = 1;
    while i < args.len() {
        let a = &args[i];
        if switches.contains(&a.as_str()) {
            flags.insert(a.clone(), String::new());
        } else if a.starts_with("--") {
            let (k, v) = match a.split_once('=') {
                Some((k, v)) => (k.to_string(), v.to_string()),
                None => {
                    i += 1;
                    (a.clone(), args.get(i).cloned().unwrap_or_else(|| usage(&format!("{a} needs a value"))))
                }
            };
            flags.insert(k, v);
        } else {
            pos.push(a.clone());
        }
        i += 1;
    }
    if flags.contains_key("--help") || flags.contains_key("-h") || matches!(sub.as_str(), "help" | "--help" | "-h") {
        println!("{HELP}");
        return 0;
    }
    let known: &[&str] = match sub.as_str() {
        "plan" => &["--plan", "--lanes", "--schedule", "--steps-dir"],
        "run" => &["--plan", "--builds", "--out", "--lanes", "--only", "--ok-pre", "--unblock", "--schedule", "--avds", "--snapshot", "--window",
            "--shutdown", "--steps-dir", "--two-players", "--python", "--barrier-s", "--tp-deadline", "--prod-match-s", "--port-base", "--adb-path"],
        "verdict" => &["--out"],
        "validate" => &["--steps-dir"],
        _ => usage(&format!("unknown suite command '{sub}'")),
    };
    if let Some(a) = flags.get("--adb-path") {
        device::set_adb_override(a);
    }
    for k in flags.keys() {
        if !known.contains(&k.as_str()) {
            usage(&format!("{sub}: unknown option {k}"));
        }
    }
    let plan_path = PathBuf::from(flags.get("--plan").cloned().unwrap_or_else(|| "scenarios.json".into()));
    let mode = |v: Option<&String>| match v.map(String::as_str) {
        None | Some("static") => Mode::Static,
        Some("steal") => Mode::Steal,
        Some(o) => usage(&format!("--schedule {o}: static or steal")),
    };
    let steps_dir = resolve_steps_dir(&plan_path, flags.get("--steps-dir").map(Path::new));
    match sub.as_str() {
        "plan" => cmd_plan(&plan_path, &steps_dir, flags.get("--lanes"), flags.get("--schedule").map(String::as_str).unwrap_or("both")),
        "validate" => {
            if pos.len() != 2 {
                usage("validate scenarios.json RUN/results.json");
            }
            crate::validate::cli(Path::new(&pos[0]), Path::new(&pos[1]))
        }
        "verdict" => {
            let out = flags.get("--out").cloned().unwrap_or_else(|| usage("verdict needs --out DIR"));
            if pos.len() != 3 || !matches!(pos[1].as_str(), "pass" | "fail") {
                usage("verdict --out DIR ID pass|fail \"what you saw\"");
            }
            verdict(Path::new(&out), &pos[0], pos[1] == "pass", &pos[2])
        }
        _ => {
            let builds = flags.get("--builds").cloned().unwrap_or_else(|| usage("run needs --builds builds.json"));
            let out = flags.get("--out").cloned().unwrap_or_else(|| usage("run needs --out DIR"));
            let num = |k: &str, d: f64| flags.get(k).map(|v| v.parse::<f64>().unwrap_or_else(|_| usage(&format!("{k} needs a number")))).unwrap_or(d);
            let steps_dir = steps_dir.clone();
            let avds: BTreeMap<String, String> = flags.get("--avds").map(|s| s.split(',').filter_map(|p| p.split_once('=')).map(|(a, b)| (a.trim().to_string(), b.trim().to_string())).collect()).unwrap_or_default();
            if flags.contains_key("--snapshot") && avds.is_empty() {
                usage("--snapshot needs --avds (the lanes to boot from it)");
            }
            let two_players = flags.get("--two-players").map(PathBuf::from).unwrap_or_else(|| steps_dir.join("legacy/two_players.py"));
            run(RunArgs {
                plan: plan_path.clone(),
                builds: PathBuf::from(builds),
                out: PathBuf::from(out),
                steps_dir,
                lanes: flags.get("--lanes").map(|s| s.split(',').map(|x| x.trim().to_string()).collect()),
                only: flags.get("--only").map(|s| set_of(Some(s))),
                ok_pre: set_of(flags.get("--ok-pre")),
                unblock: set_of(flags.get("--unblock")),
                barrier_s: num("--barrier-s", 1500.0),
                tp_deadline: num("--tp-deadline", 1500.0),
                prod_match_s: num("--prod-match-s", 1500.0),
                two_players,
                python: flags.get("--python").cloned().unwrap_or_else(|| "python3".into()),
                mode: mode(flags.get("--schedule")),
                avds,
                snapshot: flags.get("--snapshot").cloned(),
                window: flags.contains_key("--window"),
                shutdown: flags.contains_key("--shutdown"),
                port_base: flags.get("--port-base").map(|v| v.parse::<u16>().unwrap_or_else(|_| usage("--port-base needs a port number (1-65535)"))),
            })
        }
    }
}

/// The dry run: plan check, then the schedule of each mode with estimated times.
pub fn cmd_plan(path: &Path, steps_dir: &Path, lanes: Option<&String>, which: &str) -> i32 {
    let plan = match Plan::load_with(path, Some(steps_dir)) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("suite plan: {e}");
            return 2;
        }
    };
    let c = check_plan(&plan);
    for (f, rows, probs) in &c.files {
        println!("lint {f}: {rows} rows, {probs} problems");
    }
    let active: Vec<String> = plan.lanes.keys().filter(|n| lanes.map_or(true, |w| w.split(',').any(|x| x.trim() == n.as_str()))).cloned().collect();
    println!("plan {}: {} scenarios, {} lanes ({} in this run: {})", path.display(), plan.order.len(), plan.lanes.len(), active.len(), active.join(","));
    for n in &c.notes {
        println!("note: {n}");
    }
    let modes: Vec<Mode> = match which {
        "static" => vec![Mode::Static],
        "steal" => vec![Mode::Steal],
        _ => vec![Mode::Static, Mode::Steal],
    };
    for m in modes {
        let (wall, sched) = simulate(&plan, &active, m);
        println!("\nschedule {} (estimates from duration_s): wall about {:.0} min", if m == Mode::Steal { "steal" } else { "static" }, wall / 60.0);
        for (lane, items) in &sched {
            let cfg = &plan.lanes[lane];
            let busy: f64 = items.iter().map(|x| x.2 - x.1).sum();
            println!("{lane} {} ({}, port {}): {} scenarios, busy about {:.0} min, ends at {:.0} min", cfg.serial, cfg.build, cfg.port, items.len(), busy / 60.0,
                items.iter().map(|x| x.2).fold(0.0, f64::max) / 60.0);
            println!("   {}", items.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(" "));
        }
    }
    println!("\n{} problems", c.problems.len());
    for p in &c.problems {
        println!("  - {p}");
    }
    if c.problems.is_empty() { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_dir_flag_is_honoured_by_plan_check() {
        let plan_dir = crate::testutil::TempDir::new("plan");
        let steps_dir = crate::testutil::TempDir::new("steps");
        fs::write(steps_dir.path().join("a.steps"), "row A1 \"t\"\n  tap \"X\"\nrow end\n").unwrap();
        let doc = json!({"lanes": {"L1": {"serial": "a", "port": 47800, "build": "dev", "sequence": ["A1"]}},
            "scenarios": [{"id": "A1", "tier": "T0", "title": "t", "pass": "p", "lane": "L1", "kind": "steps", "script": "a.steps", "row": "A1"}]});
        let pp = plan_dir.path().join("scenarios.json");
        fs::write(&pp, doc.to_string()).unwrap();
        // default: next to the plan, where the file is not
        let p = Plan::load_with(&pp, None).unwrap();
        assert!(check_plan(&p).problems.iter().any(|x| x.starts_with("a.steps:")));
        // with the flag the same resolver finds it
        let p = Plan::load_with(&pp, Some(steps_dir.path())).unwrap();
        let c = check_plan(&p);
        assert!(c.problems.iter().all(|x| !x.starts_with("a.steps:")), "{:?}", c.problems);
        assert_eq!(c.files.len(), 1);
        assert_eq!(resolve_steps_dir(Path::new("x/scenarios.json"), None), PathBuf::from("x"));
        assert_eq!(resolve_steps_dir(Path::new("scenarios.json"), None), PathBuf::from("."));
        assert_eq!(resolve_steps_dir(Path::new("x/scenarios.json"), Some(Path::new("/s"))), PathBuf::from("/s"));
    }

    #[test]
    fn port_base_gives_lane_i_base_plus_i() {
        let doc = json!({"lanes": {"L1": {"serial": "a", "port": 47800, "build": "dev"}, "L2": {"serial": "b", "port": 47801, "build": "dev"},
            "L3": {"serial": "c", "port": 47802, "build": "dev"}}, "scenarios": []});
        let mut plan = Plan::from_value(doc, PathBuf::from(".")).unwrap();
        let active = vec!["L1".to_string(), "L3".to_string()];
        apply_port_base(&mut plan, &active, 48100).unwrap();
        assert_eq!((plan.lanes["L1"].port, plan.lanes["L3"].port, plan.lanes["L2"].port), (48100, 48101, 47801));
        assert!(apply_port_base(&mut plan, &active, 65535).is_err());
    }

    fn release_plan() -> Plan {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../suites/release-104");
        Plan::load(&dir.join("scenarios.json")).unwrap()
    }

    fn lanes(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// A small plan: two dev lanes, one prod lane, a group, chains with a dependency and a fresh-account row.
    fn toy() -> Plan {
        let sc = |id: &str, lane: &str, kind: &str, script: &str, d: f64, extra: Value| {
            let mut v = json!({"id": id, "tier": "T1", "title": id, "pass": "x", "lane": lane, "kind": kind, "script": script, "row": "R",
                "duration_s": d, "evidence": [], "gate": false});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            v
        };
        let doc = json!({
            "suite": "toy", "evidence_kinds": {},
            "lanes": {
                "L1": {"serial": "emulator-5554", "port": 47800, "build": "dev", "sequence": ["T0-03.L1", "A1", "A2", "A3", "G"]},
                "L2": {"serial": "emulator-5556", "port": 47801, "build": "dev", "sequence": ["T0-03.L2", "G", "B1"]},
                "L5": {"serial": "emulator-5562", "port": 47804, "build": "prod", "sequence": ["P1"]}
            },
            "scenarios": [
                sc("T0-03.L1", "L1", "steps", "t0.steps", 10.0, json!({"tier": "T0"})),
                sc("T0-03.L2", "L2", "steps", "t0.steps", 10.0, json!({"tier": "T0"})),
                sc("A1", "L1", "steps", "a.steps", 100.0, json!({})),
                sc("A2", "L1", "steps", "a.steps", 100.0, json!({"after": ["A1"]})),
                sc("A3", "L1", "hybrid", "a.steps", 50.0, json!({"pre_account": ["wipe_session"]})),
                sc("G", "L1+L2", "sync_queue", "q.steps", 20.0, json!({"lanes": ["L1", "L2"]})),
                sc("B1", "L2", "steps", "b.steps", 30.0, json!({})),
                sc("P1", "L5", "driver", "", 40.0, json!({"fn": "prod_boot"}))
            ]
        });
        Plan::from_value(doc, PathBuf::from(".")).unwrap()
    }

    fn drain(sch: &mut Scheduler, lane: &str) -> Vec<String> {
        let mut v = vec![];
        loop {
            match sch.next(lane) {
                Next::Run(id) => {
                    sch.finished(&id);
                    v.push(id);
                }
                Next::Wait => panic!("unexpected wait"),
                Next::Done => return v,
            }
        }
    }

    #[test]
    fn static_mode_is_the_plan_order() {
        let p = toy();
        let mut s = Scheduler::new(&p, &lanes(&["L1", "L2"]), Mode::Static);
        assert_eq!(drain(&mut s, "L1"), vec!["T0-03.L1", "A1", "A2", "A3", "G"]);
        assert_eq!(drain(&mut s, "L2"), vec!["T0-03.L2", "G", "B1"]);
    }

    #[test]
    fn steal_pins_t0_and_groups_and_shares_chains() {
        let p = toy();
        let mut s = Scheduler::new(&p, &lanes(&["L1", "L2", "L5"]), Mode::Steal);
        // pinned first: T0 and the group
        assert_eq!(s.next("L1"), Next::Run("T0-03.L1".into()));
        assert_eq!(s.next("L1"), Next::Run("G".into()));
        // then the longest clean chain (A1,A2: 200 s) before B1 (30 s); the fresh-account row A3 is its own chain, last
        assert_eq!(s.next("L1"), Next::Run("A1".into()));
        assert_eq!(s.next("L1"), Next::Run("A2".into()));
        assert_eq!(s.next("L2"), Next::Run("T0-03.L2".into()));
        assert_eq!(s.next("L2"), Next::Run("G".into()));
        assert_eq!(s.next("L2"), Next::Run("B1".into()));
        assert_eq!(s.next("L2"), Next::Run("A3".into()));
        assert_eq!(s.next("L2"), Next::Done);
        // the prod lane never takes a dev chain
        assert_eq!(s.next("L5"), Next::Run("P1".into()));
        assert_eq!(s.next("L5"), Next::Done);
    }

    #[test]
    fn steal_waits_for_a_dependency_running_elsewhere() {
        let mut doc = toy().doc;
        // B1 now needs A2, which is in another chain
        for s in doc["scenarios"].as_array_mut().unwrap() {
            if s["id"] == "B1" {
                s["after"] = json!(["A2"]);
            }
        }
        let p = Plan::from_value(doc, PathBuf::from(".")).unwrap();
        let mut s = Scheduler::new(&p, &lanes(&["L1", "L2"]), Mode::Steal);
        for _ in 0..2 {
            s.next("L1");
            s.next("L2");
        }
        assert_eq!(s.next("L1"), Next::Run("A1".into()));
        // L2: B1 is not ready (A2 pending), A3 is (dirty but the only ready one)
        assert_eq!(s.next("L2"), Next::Run("A3".into()));
        s.finished("A3");
        assert_eq!(s.next("L2"), Next::Wait);
        s.finished("A1");
        assert_eq!(s.next("L1"), Next::Run("A2".into()));
        assert_eq!(s.next("L2"), Next::Wait);
        s.finished("A2");
        assert_eq!(s.next("L2"), Next::Run("B1".into()));
    }

    #[test]
    fn stopped_lane_hands_out_what_is_left_for_not_run() {
        let p = toy();
        let mut s = Scheduler::new(&p, &lanes(&["L1", "L2"]), Mode::Static);
        s.next("L1");
        s.stop_lane("L1");
        assert_eq!(drain(&mut s, "L1"), vec!["A1", "A2", "A3", "G"]);
    }

    #[test]
    fn release_plan_dry_run_is_clean_and_steal_is_faster() {
        let p = release_plan();
        let c = check_plan(&p);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(p.order.len(), 94);
        let active = lanes(&["L1", "L2", "L3"]);
        let (st, _) = simulate(&p, &active, Mode::Static);
        let (sl, sched) = simulate(&p, &active, Mode::Steal);
        assert!(sl < st, "steal {sl} static {st}");
        // every scenario of the static run also runs in the steal run, once per lane at most
        let (_, ssched) = simulate(&p, &active, Mode::Static);
        let set = |s: &BTreeMap<String, Vec<(String, f64, f64)>>| s.values().flatten().map(|x| x.0.clone()).collect::<HashSet<_>>();
        assert!(set(&ssched).is_subset(&set(&sched)));
        for v in sched.values() {
            let mut ids: Vec<&String> = v.iter().map(|x| &x.0).collect();
            let n = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), n);
        }
    }

    #[test]
    fn plan_check_finds_broken_plans() {
        let mut doc = toy().doc;
        doc["scenarios"][2]["kind"] = json!("teleport");
        doc["scenarios"][3]["after"] = json!(["NOPE"]);
        doc["scenarios"][4]["evidence"] = json!(["smell"]);
        doc["lanes"]["L1"]["sequence"].as_array_mut().unwrap().push(json!("GHOST"));
        let p = Plan::from_value(doc, PathBuf::from("/nonexistent")).unwrap();
        let c = check_plan(&p);
        let all = c.problems.join("\n");
        for want in ["unknown kind 'teleport'", "after NOPE", "unknown evidence kind 'smell'", "GHOST is not a scenario", "a.steps:"] {
            assert!(all.contains(want), "missing {want} in {all}");
        }
    }

    #[test]
    fn sha256_known_vectors() {
        let h = |b: &[u8]| {
            let mut s = Sha256::new();
            s.update(b);
            s.hex()
        };
        assert_eq!(h(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(h(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1_000_000];
        assert_eq!(h(&long), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        // split updates give the same hash
        let mut s = Sha256::new();
        for c in long.chunks(997) {
            s.update(c);
        }
        assert_eq!(s.hex(), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn iso_round_trip_and_offsets() {
        let t = 1797457430; // 2026-12-16T21:43:50Z
        assert_eq!(iso(t), "2026-12-16T21:43:50Z");
        assert_eq!(parse_iso(&iso(t)), Some(t));
        assert_eq!(parse_iso("2026-12-16T22:43:50+01:00"), Some(t));
        assert_eq!(parse_iso("2026-12-16T21:43:50.123Z"), Some(t));
        assert_eq!(parse_iso("yesterday"), None);
        assert_eq!(parse_iso("2026-13-16T21:43:50Z"), None);
    }

    #[test]
    fn shell_words_like_shlex() {
        assert_eq!(shell_words("shell settings put system 'a b' \"c d\""), vec!["shell", "settings", "put", "system", "a b", "c d"]);
        assert_eq!(shell_words("  x  "), vec!["x"]);
        assert_eq!(shell_words("a ''"), vec!["a", ""]);
    }

    #[test]
    fn log_patterns() {
        let log = "12-16 21:00 I Unity: [AuthenticationProcessor] signed in. Player ID: abCD_12-x9 ok\n\
                   12-16 21:01 I Unity: Edgegap assignment resolved endpoint: 1.2.3.4:31555\n\
                   12-16 21:02 I Unity: Edgegap assignment resolved endpoint: host-a.b:4000 (retry)\n";
        assert_eq!(last_player_id(log).as_deref(), Some("abCD_12-x9"));
        assert_eq!(last_endpoint(log).as_deref(), Some("host-a.b:4000"));
        assert_eq!(last_endpoint("endpoint: x"), None);
        assert!(is_infra("adb shell did not finish in 60 s (device offline)"));
        assert!(is_infra("Request Timeout from matchmaker"));
        assert!(!is_infra("expected 'phase:Shopping'"));
        assert_eq!(mask(Some("abCD_12-x9")).as_str().unwrap().len(), 4 + 1 + 8);
        assert_eq!(mask(None), Value::Null);
    }

    #[test]
    fn dumpsys_values() {
        let out = "    versionCode=30 minSdk=24\n    versionName=1.0.4\n    firstInstallTime=2026-12-16 21:00:01\n";
        assert_eq!(dumpsys_value(out, "versionName").as_deref(), Some("1.0.4"));
        assert_eq!(dumpsys_value(out, "firstInstallTime").as_deref(), Some("2026-12-16 21:00:01"));
        assert_eq!(dumpsys_value(out, "lastUpdateTime"), None);
    }

    #[test]
    fn rendezvous_leader_break_and_timeout() {
        let r = Arc::new(Rendezvous::default());
        let r2 = r.clone();
        let t = std::thread::spawn(move || r2.wait(2, Duration::from_secs(5)));
        let mine = r.wait(2, Duration::from_secs(5)).unwrap();
        let theirs = t.join().unwrap().unwrap();
        assert!(mine ^ theirs, "exactly one leader");
        // reusable: a second generation
        let r3 = r.clone();
        let t = std::thread::spawn(move || r3.wait(2, Duration::from_secs(5)));
        assert!(r.wait(2, Duration::from_secs(5)).is_ok());
        assert!(t.join().unwrap().is_ok());
        // a lane that does not come: timeout breaks it for everyone
        let lone = Rendezvous::default();
        assert!(lone.wait(2, Duration::from_millis(50)).is_err());
        assert!(lone.wait(2, Duration::from_secs(5)).is_err());
        let ab = Rendezvous::default();
        ab.abort();
        assert!(ab.wait(2, Duration::from_secs(5)).is_err());
    }

    #[test]
    fn results_file_counts_and_verdict() {
        let p = toy();
        let tmp = crate::testutil::TempDir::new("results");
        let dir = tmp.path().to_path_buf();
        let mut r = Results::open(&p, &dir, &json!({}));
        r.update("A1", obj(vec![("status", json!("PASS")), ("attempts", json!([{"n": 1, "started": now(), "ended": now(), "status": "PASS"}]))]));
        let doc: Value = serde_json::from_str(&fs::read_to_string(dir.join("results.json")).unwrap()).unwrap();
        assert_eq!(doc["totals"]["PASS"], 1);
        assert_eq!(doc["totals"]["NOT_RUN"], 7);
        assert_eq!(verdict(&dir, "A1", false, "the hero is missing"), 0);
        let doc: Value = serde_json::from_str(&fs::read_to_string(dir.join("results.json")).unwrap()).unwrap();
        let a1 = doc["scenarios"].as_array().unwrap().iter().find(|e| e["id"] == "A1").unwrap().clone();
        assert_eq!(a1["status"], "FAIL");
        assert_eq!(a1["attempts"][0]["status"], "FAIL");
        assert!(dir.join("A1/verdict.json").is_file());
        // a vision pass cannot overturn a machine FAIL
        assert_eq!(verdict(&dir, "A1", true, "looks fine"), 1);
        // no attempt: refused
        assert_eq!(verdict(&dir, "A2", true, "x"), 1);
    }
}
