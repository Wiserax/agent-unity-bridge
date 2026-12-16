//! Walks the command tree of the built binary: every command and subcommand at every level accepts --help and -h (exit 0),
//! and the top-level help and the invalid-choice hint name every command group. Also --version / -V / version.
use std::process::Command;

fn bin(home: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_unity-bridge"));
    // misses.log and config go to a scratch HOME, never the real one
    c.env("HOME", home).env_remove("UNITY_BRIDGE_PROJECT").current_dir(home);
    c
}

/// A scratch HOME unique per test (pid + name), removed on drop.
struct Scratch(std::path::PathBuf);
impl std::ops::Deref for Scratch {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> Scratch {
    let d = std::env::temp_dir().join(format!("ub-help-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::create_dir_all(&d);
    Scratch(d)
}

fn paths(home: &std::path::Path) -> Vec<String> {
    let out = bin(home).arg("--list-commands").output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().lines().map(str::to_string).collect()
}

#[test]
fn every_command_at_every_level_accepts_help() {
    let home = scratch("walk");
    let all = paths(&home);
    for must in ["device", "suite", "lanes", "lanes view", "suite run", "device tap", "open", "run", "feedback", "version"] {
        assert!(all.iter().any(|p| p == must), "command tree lacks {must}: {all:?}");
    }
    let mut bad = vec![];
    for p in &all {
        for flag in ["--help", "-h"] {
            let args: Vec<&str> = p.split(' ').chain(std::iter::once(flag)).collect();
            let out = bin(&home).args(&args).output().unwrap();
            if out.status.code() != Some(0) || out.stdout.is_empty() {
                bad.push(format!("{} -> {:?}: {}", args.join(" "), out.status.code(), String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("")));
            }
        }
    }
    assert!(bad.is_empty(), "these do not accept --help/-h with exit 0 and output:\n{}", bad.join("\n"));
}

#[test]
fn version_in_three_spellings() {
    let home = scratch("ver");
    let mut first = None;
    for a in ["--version", "-V", "version"] {
        let out = bin(&home).arg(a).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{a}");
        let line = String::from_utf8(out.stdout).unwrap();
        assert!(line.starts_with(&format!("unity-bridge {} (git ", env!("CARGO_PKG_VERSION"))), "{line}");
        assert!(line.contains(", built 20"), "{line}");
        assert!(first.get_or_insert(line.clone()) == &line);
    }
}

#[test]
fn help_and_invalid_choice_list_every_group() {
    let home = scratch("hint");
    let help = String::from_utf8(bin(&home).arg("--help").output().unwrap().stdout).unwrap();
    let bad = bin(&home).arg("nonsense").output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    let err = String::from_utf8_lossy(&bad.stderr).to_string();
    for g in ["device", "suite", "lanes", "version", "feedback", "report"] {
        assert!(help.contains(g), "--help lacks {g}");
        assert!(err.contains(g), "invalid-choice hint lacks {g}: {err}");
    }
}
