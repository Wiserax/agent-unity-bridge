//! `unity-bridge suite validate scenarios.json RUN/results.json`: checks a suite run against its canonical scenario list.
//! Port of suites/release-104/legacy/validate_results.py with the same rules, the same one-screen summary and the same
//! exit codes: 0 = results valid and every gate scenario PASS; 1 = valid but the release gate is not met; 2 = invalid.
//!
//! Rules (TEST_PLAN.md, "Anti-skip rules"):
//!  - one result object per scenario, no unknown ids, totals add up to the scenario count;
//!  - status is PASS, FAIL, BLOCKED or NOT_RUN; BLOCKED needs blocked_reason, NOT_RUN needs a note;
//!  - PASS and FAIL need started/ended (ISO 8601, ended >= started), every attempt listed (n = 1, 2, ...; the last
//!    attempt's status is the final status), build_sha256 equal to the run header's hash of the lane's build, a device,
//!    and every evidence kind the scenario requires as an existing, non-empty file (relative to the results folder);
//!  - a PASS that lacks its evidence is counted as NOT_RUN; a vision PASS needs a verdict file saying "pass": true;
//!  - server scenarios (needs_server) need server_version.

use crate::suite::{list, parse_iso, sv, STATUSES};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

/// fnmatch for basenames: `*` and `?`, case-sensitive (Python's fnmatch on macOS and Linux).
pub fn glob(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    let (mut pi, mut ni, mut star, mut mark) = (0, 0, None::<usize>, 0);
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ni;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ni = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn base(f: &str) -> &str {
    f.rsplit('/').next().unwrap_or(f)
}

/// The existing, non-empty evidence files of one kind (None: the kind is unknown, a problem of the plan).
fn kind_files(kind: &str, files: &[String], patterns: &Value, root: &Path) -> Option<Vec<String>> {
    let matches: Vec<&String> = if let Some(wanted) = kind.strip_prefix("file:") {
        files.iter().filter(|f| base(f) == wanted).collect()
    } else {
        let pattern = patterns[kind].as_str()?;
        files.iter().filter(|f| glob(pattern, base(f))).collect()
    };
    Some(matches.into_iter().filter(|f| fs::metadata(root.join(f)).map(|m| m.is_file() && m.len() > 0).unwrap_or(false)).cloned().collect())
}

pub struct Verdict {
    pub code: i32,
    pub lines: Vec<String>,
}

pub fn validate(plan: &Value, res: &Value, root: &Path) -> Verdict {
    let mut out = vec![];
    let patterns = &plan["evidence_kinds"];
    let scen_list: Vec<Value> = plan["scenarios"].as_array().cloned().unwrap_or_default();
    let order: Vec<String> = scen_list.iter().map(|s| sv(s, "id").to_string()).collect();
    let scen: HashMap<String, Value> = scen_list.iter().map(|s| (sv(s, "id").to_string(), s.clone())).collect();
    let header_builds = res["builds"].clone();
    let mut problems: Vec<String> = vec![];
    let mut demoted: Vec<String> = vec![];
    let Some(entries) = res["scenarios"].as_array() else {
        return Verdict { code: 2, lines: vec!["INVALID: results.json has no 'scenarios' list".into()] };
    };
    let mut seen: Vec<(String, Value)> = vec![];
    for e in entries {
        let sid = e["id"].as_str().map(str::to_string);
        let Some(sid) = sid.filter(|x| scen.contains_key(x)) else {
            problems.push(format!("unknown scenario id in results: {}", e["id"].as_str().map(str::to_string).unwrap_or_else(|| "None".into())));
            continue;
        };
        if let Some(pos) = seen.iter().position(|(k, _)| *k == sid) {
            problems.push(format!("{sid}: listed twice"));
            seen[pos].1 = e.clone(); // Python's dict keeps the first position with the last value
        } else {
            seen.push((sid, e.clone()));
        }
    }
    for sid in &order {
        if !seen.iter().any(|(k, _)| k == sid) {
            problems.push(format!("{sid}: missing from results (every scenario must be listed, NOT_RUN at least)"));
        }
    }
    let mut fin: HashMap<String, String> = HashMap::new();
    for (sid, e) in &seen {
        let s = &scen[sid];
        let mut st = e["status"].as_str().unwrap_or("").to_string();
        if !STATUSES.contains(&st.as_str()) {
            problems.push(format!("{sid}: status '{}' is not one of {}", if e["status"].is_null() { "None".to_string() } else { st.clone() }, STATUSES.join(", ")));
            continue;
        }
        let blank = |k: &str| e[k].as_str().map_or(true, |x| x.trim().is_empty());
        if st == "BLOCKED" && blank("blocked_reason") {
            problems.push(format!("{sid}: BLOCKED without blocked_reason"));
        }
        if st == "NOT_RUN" && blank("note") && blank("blocked_reason") {
            problems.push(format!("{sid}: NOT_RUN without a note saying why"));
        }
        if st == "PASS" || st == "FAIL" {
            let t0 = e["started"].as_str().and_then(parse_iso);
            let t1 = e["ended"].as_str().and_then(parse_iso);
            match (t0, t1) {
                (Some(a), Some(b)) if b < a => problems.push(format!("{sid}: ended before it started")),
                (Some(_), Some(_)) => {}
                _ => problems.push(format!("{sid}: {st} needs ISO started and ended timestamps")),
            }
            let attempts = e["attempts"].as_array().cloned().unwrap_or_default();
            if attempts.is_empty() {
                problems.push(format!("{sid}: {st} without attempts (every attempt must be recorded)"));
            } else {
                for (i, a) in attempts.iter().enumerate() {
                    let i = i + 1;
                    if a["n"].as_i64() != Some(i as i64) {
                        problems.push(format!("{sid}: attempt numbers must run 1..{} (found {} at {i})", attempts.len(), if a["n"].is_null() { "None".into() } else { a["n"].to_string() }));
                        break;
                    }
                    if a["started"].as_str().and_then(parse_iso).is_none() || a["ended"].as_str().and_then(parse_iso).is_none() {
                        problems.push(format!("{sid}: attempt {i} lacks timestamps"));
                    }
                }
                let last = attempts.last().unwrap()["status"].as_str().unwrap_or("None");
                if last != st {
                    problems.push(format!("{sid}: last attempt says {last} but the scenario says {st}"));
                }
            }
            let lane = sv(s, "lane");
            let build = if lane == "ALL" { None } else if !sv(s, "build").is_empty() { Some(sv(s, "build").to_string()) } else if lane == "L5" { Some("prod".into()) } else { Some("dev".into()) };
            if let Some(b) = build {
                match header_builds[&b]["sha256"].as_str().filter(|x| !x.is_empty()) {
                    None => problems.push(format!("{sid}: results header has no sha256 for build '{b}'")),
                    Some(want) if e["build_sha256"].as_str() != Some(want) => {
                        let got = e["build_sha256"].as_str().map(str::to_string).unwrap_or_else(|| "None".into());
                        problems.push(format!("{sid}: build_sha256 {} != header {b} {}", &got.chars().take(12).collect::<String>(), &want.chars().take(12).collect::<String>()));
                    }
                    _ => {}
                }
            }
            if blank("device") {
                problems.push(format!("{sid}: no device recorded"));
            }
            if s["needs_server"].as_bool() == Some(true) && blank("server_version") {
                problems.push(format!("{sid}: server scenario without server_version"));
            }
            let files: Vec<String> = list(e, "evidence");
            let mut missing = vec![];
            for kind in list(s, "evidence") {
                match kind_files(&kind, &files, patterns, root) {
                    None => {
                        problems.push(format!("{sid}: scenarios.json names an unknown evidence kind '{kind}'"));
                        missing.push(kind);
                    }
                    Some(good) if good.is_empty() => missing.push(kind),
                    Some(good) => {
                        if kind == "verdict" && st == "PASS" {
                            match fs::read_to_string(root.join(&good[0])).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
                                Some(v) => {
                                    if v["pass"].as_bool() != Some(true) {
                                        problems.push(format!("{sid}: PASS but the vision verdict does not say pass"));
                                    }
                                }
                                None => problems.push(format!("{sid}: unreadable verdict file {}", good[0])),
                            }
                        }
                    }
                }
            }
            if !missing.is_empty() {
                if st == "PASS" {
                    demoted.push(format!("{sid}: PASS without evidence {} -> counted NOT_RUN", missing.join(", ")));
                    st = "NOT_RUN".into();
                } else {
                    problems.push(format!("{sid}: FAIL without evidence {}", missing.join(", ")));
                }
            }
        }
        fin.insert(sid.clone(), st);
    }
    let count = |k: &str| fin.values().filter(|v| *v == k).count();
    let total: usize = STATUSES.iter().map(|k| count(k)).sum();
    if total != scen.len() && !problems.iter().any(|p| p.contains("missing from results")) {
        problems.push(format!("totals {total} != scenario count {}", scen.len()));
    }
    if let Some(claimed) = res["totals"].as_object() {
        for k in STATUSES {
            if let Some(c) = claimed.get(*k) {
                let actual = seen.iter().filter(|(_, e)| e["status"].as_str() == Some(k)).count();
                if c.as_i64() != Some(actual as i64) {
                    problems.push(format!("header totals.{k}={c} does not match the entries"));
                }
            }
        }
    }

    // ---- one-screen summary (validate_results.py)
    let mut tiers: Vec<String> = scen.values().map(|s| sv(s, "tier").to_string()).collect();
    tiers.sort();
    tiers.dedup();
    out.push(format!("Auto Gladiators 1.0.4 suite: {} scenarios, run {}", scen.len(), res["run_id"].as_str().unwrap_or("?")));
    let hb: BTreeMap<String, Value> = header_builds.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    for (b, v) in &hb {
        let sha = v["sha256"].as_str().map(str::to_string).unwrap_or_else(|| "None".into());
        out.push(format!("  build {b:8} sha256 {}  {}", sha.chars().take(16).collect::<String>(), v["file"].as_str().unwrap_or("")));
    }
    out.push(format!("  {:5} {:>5} {:>5} {:>6} {:>7}", "tier", "PASS", "FAIL", "BLOCK", "NOTRUN"));
    for t in &tiers {
        let ids: Vec<&String> = order.iter().filter(|i| sv(&scen[*i], "tier") == t).collect();
        let c: Vec<usize> = STATUSES.iter().map(|k| ids.iter().filter(|i| fin.get(**i).map(String::as_str) == Some(k)).count()).collect();
        out.push(format!("  {t:5} {:5} {:5} {:6} {:7}", c[0], c[1], c[2], c[3]));
    }
    out.push(format!("  {:5} {:5} {:5} {:6} {:7}", "all", count("PASS"), count("FAIL"), count("BLOCKED"), count("NOT_RUN")));
    let gate: Vec<&String> = order.iter().filter(|i| scen[*i]["gate"].as_bool() == Some(true)).collect();
    let gate_bad: Vec<&String> = gate.iter().copied().filter(|i| fin.get(*i).map(String::as_str) != Some("PASS")).collect();
    let fails: Vec<&String> = order.iter().filter(|i| fin.get(*i).map(String::as_str) == Some("FAIL")).collect();
    let join = |v: &[&String], n: usize| v.iter().take(n).map(|x| x.as_str()).collect::<Vec<_>>().join(", ");
    if !fails.is_empty() {
        out.push(format!("  FAIL: {}{}", join(&fails, 20), if fails.len() > 20 { " ..." } else { "" }));
    }
    let retried: Vec<String> = seen.iter().filter(|(_, e)| e["attempts"].as_array().map_or(0, |a| a.len()) > 1)
        .map(|(i, e)| format!("{i}x{}", e["attempts"].as_array().unwrap().len())).collect();
    if !retried.is_empty() {
        out.push(format!("  more than one attempt: {}", retried.iter().take(15).cloned().collect::<Vec<_>>().join(", ")));
    }
    out.push(format!("  release gate: {}/{} PASS{}", gate.len() - gate_bad.len(), gate.len(),
        if gate_bad.is_empty() { String::new() } else { format!("; not PASS: {}{}", join(&gate_bad, 15), if gate_bad.len() > 15 { " ..." } else { "" }) }));
    for d in demoted.iter().take(10) {
        out.push(format!("  DEMOTED {d}"));
    }
    if !problems.is_empty() {
        out.push(format!("INVALID results: {} problem(s)", problems.len()));
        for p in problems.iter().take(20) {
            out.push(format!("  - {p}"));
        }
        if problems.len() > 20 {
            out.push(format!("  ... {} more", problems.len() - 20));
        }
        return Verdict { code: 2, lines: out };
    }
    out.push(format!("results valid{}", if gate_bad.is_empty() { "; release gate MET" } else { "; release gate NOT met" }));
    Verdict { code: if gate_bad.is_empty() { 0 } else { 1 }, lines: out }
}

/// The command: prints the summary, returns the exit code.
pub fn cli(plan_path: &Path, results_path: &Path) -> i32 {
    let plan: Value = match fs::read_to_string(plan_path).ok().and_then(|t| serde_json::from_str(&t).ok()) {
        Some(p) => p,
        None => {
            println!("INVALID: cannot read {}", plan_path.display());
            return 2;
        }
    };
    let res: Value = match fs::read_to_string(results_path).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string())) {
        Ok(r) => r,
        Err(e) => {
            println!("INVALID: cannot read {}: {e}", results_path.display());
            return 2;
        }
    };
    let root = fs::canonicalize(results_path).ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| Path::new(".").to_path_buf());
    let v = validate(&plan, &res, &root);
    for l in &v.lines {
        println!("{l}");
    }
    v.code
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn glob_like_fnmatch() {
        assert!(glob("*.png", "fail.png"));
        assert!(glob("*report*.json", "report.json"));
        assert!(glob("log*.txt", "log.txt"));
        assert!(!glob("log*.txt", "logcat.TXT"));
        assert!(glob("*logcat*.txt", "emuA_logcat.txt"));
        assert!(!glob("*.png", "png"));
        assert!(glob("a?c", "abc"));
    }

    fn plan() -> serde_json::Value {
        json!({"evidence_kinds": {"shot": "*.png", "verdict": "*verdict*.json"},
            "scenarios": [
                {"id": "A", "tier": "T1", "lane": "L1", "evidence": ["shot"], "gate": true},
                {"id": "V", "tier": "T4", "lane": "L5", "evidence": ["verdict"], "gate": true, "needs_server": true},
                {"id": "H", "tier": "T0", "lane": "ALL", "evidence": [], "gate": false}
            ]})
    }

    fn entry(id: &str, st: &str, ev: Vec<&str>) -> serde_json::Value {
        json!({"id": id, "status": st, "started": "2026-12-16T10:00:00Z", "ended": "2026-12-16T10:01:00Z", "device": "emulator-5554 x",
            "attempts": [{"n": 1, "started": "2026-12-16T10:00:00Z", "ended": "2026-12-16T10:01:00Z", "status": st}],
            "build_sha256": if id == "V" { "pp" } else { "dd" }, "evidence": ev, "server_version": "0.5.0-dev", "note": "n"})
    }

    fn root() -> crate::testutil::TempDir {
        let t = crate::testutil::TempDir::new("val");
        let d = t.path().to_path_buf();
        fs::create_dir_all(d.join("A")).unwrap();
        fs::create_dir_all(d.join("V")).unwrap();
        fs::write(d.join("A/fail.png"), b"png").unwrap();
        fs::write(d.join("V/verdict.json"), br#"{"pass": true}"#).unwrap();
        fs::write(d.join("A/empty.png"), b"").unwrap();
        t
    }

    #[test]
    fn valid_run_meets_the_gate() {
        let r = json!({"builds": {"dev": {"sha256": "dd"}, "prod": {"sha256": "pp"}}, "scenarios": [
            entry("A", "PASS", vec!["A/fail.png"]), entry("V", "PASS", vec!["V/verdict.json"]), entry("H", "PASS", vec![])]});
        let v = validate(&plan(), &r, root().path());
        assert_eq!(v.code, 0, "{:?}", v.lines);
        assert!(v.lines.last().unwrap().contains("release gate MET"));
    }

    #[test]
    fn pass_without_evidence_is_demoted_and_gate_fails() {
        let r = json!({"builds": {"dev": {"sha256": "dd"}, "prod": {"sha256": "pp"}}, "scenarios": [
            entry("A", "PASS", vec!["A/empty.png"]), entry("V", "PASS", vec!["V/verdict.json"]), entry("H", "NOT_RUN", vec![])]});
        let v = validate(&plan(), &r, root().path());
        assert_eq!(v.code, 1, "{:?}", v.lines);
        assert!(v.lines.iter().any(|l| l.contains("DEMOTED A: PASS without evidence shot")));
    }

    #[test]
    fn invalid_results_exit_2() {
        let mut bad = entry("A", "PASS", vec!["A/fail.png"]);
        bad["attempts"][0]["n"] = json!(2);
        bad["build_sha256"] = json!("zz");
        let r = json!({"builds": {"dev": {"sha256": "dd"}}, "scenarios": [bad, entry("Q", "PASS", vec![]), {"id": "H", "status": "BLOCKED"}]});
        let v = validate(&plan(), &r, root().path());
        assert_eq!(v.code, 2);
        let all = v.lines.join("\n");
        for want in ["unknown scenario id in results: Q", "V: missing from results", "attempt numbers must run 1..1 (found 2 at 1)",
            "build_sha256 zz != header dev dd", "H: BLOCKED without blocked_reason"] {
            assert!(all.contains(want), "missing {want} in {all}");
        }
    }
}
