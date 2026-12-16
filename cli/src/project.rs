//! Which Unity project a command acts on. Order: `--project`, UNITY_BRIDGE_PROJECT, the project around the current
//! folder, and only then the default in ~/.config/unity-bridge/config.json, which is refused when it is ambiguous:
//! - a command that starts an editor (`open`, `restart`) never starts one on the config default alone;
//! - when editors run on other projects and none on the default, the command names them and stops.
//! (2026-12-16: the config default made an agent open the wrong project from a folder outside every project.)

use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Flag,
    Env,
    Cwd,
    Config,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Flag => "--project",
            Source::Env => "UNITY_BRIDGE_PROJECT",
            Source::Cwd => "the current folder",
            Source::Config => "the config default (~/.config/unity-bridge/config.json)",
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Resolved {
    pub path: String,
    pub source: Source,
}

pub fn is_project(dir: &str) -> bool {
    let d = Path::new(dir);
    d.join("Assets").is_dir() && d.join("ProjectSettings").is_dir()
}

/// One spelling per folder (symlinks, a trailing slash), so equal projects compare equal.
pub fn canon(p: &str) -> String {
    fs::canonicalize(p).map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|_| p.trim_end_matches('/').to_string())
}

/// The value of -projectPath in an editor command line (exact, not a substring: AutoGladiators is not AutoGladiators_rp).
pub fn project_arg(command: &str) -> Option<String> {
    let low = command.to_lowercase();
    let at = low.find("-projectpath")?;
    let rest = command[at + "-projectpath".len()..].trim_start_matches(['=', ' ']);
    let value = if let Some(q) = rest.strip_prefix('"') {
        q.split('"').next().unwrap_or("").to_string()
    } else {
        // up to the next " -flag" (paths with spaces are allowed before it)
        match rest.find(" -") {
            Some(i) => rest[..i].to_string(),
            None => rest.to_string(),
        }
    };
    let v = value.trim().trim_end_matches('/').to_string();
    if v.is_empty() { None } else { Some(v) }
}

pub fn resolve(flag: Option<&str>, env: Option<&str>, cwd_project: Option<&str>, config: Option<&str>, running: &[String], starts_editor: bool) -> Result<Resolved, String> {
    let checked = |p: &str, source: Source| -> Result<Resolved, String> {
        if is_project(p) {
            Ok(Resolved { path: p.to_string(), source })
        } else {
            Err(format!("{} names {p}, which is not a Unity project (no Assets and ProjectSettings)", source.name()))
        }
    };
    if let Some(p) = flag.filter(|p| !p.is_empty()) {
        return checked(p, Source::Flag);
    }
    if let Some(p) = env.filter(|p| !p.is_empty()) {
        return checked(p, Source::Env);
    }
    if let Some(p) = cwd_project {
        return Ok(Resolved { path: p.to_string(), source: Source::Cwd });
    }
    let Some(p) = config.filter(|p| !p.is_empty()) else {
        return Err("no Unity project: run inside one, pass --project PATH or set UNITY_BRIDGE_PROJECT".into());
    };
    if starts_editor {
        return Err(format!("not starting an editor on the config default {p} alone: say which project (--project PATH, \
            UNITY_BRIDGE_PROJECT, or run inside it){}", running_note(running)));
    }
    let c = canon(p);
    if !running.is_empty() && !running.iter().any(|r| canon(r) == c) {
        return Err(format!("ambiguous project: the config default is {p}, but the editors running are on {}. \
            Pass --project PATH (or run inside the project)", running.join(", ")));
    }
    checked(p, Source::Config)
}

fn running_note(running: &[String]) -> String {
    if running.is_empty() { String::new() } else { format!("; editors running now: {}", running.join(", ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project folder in its own temp dir (removed on drop); derefs to its path string.
    struct Proj(crate::testutil::TempDir, String);
    impl std::ops::Deref for Proj {
        type Target = String;
        fn deref(&self) -> &String {
            &self.1
        }
    }
    fn proj(name: &str) -> Proj {
        let t = crate::testutil::TempDir::new(&format!("proj-{name}"));
        fs::create_dir_all(t.path().join("Assets")).unwrap();
        fs::create_dir_all(t.path().join("ProjectSettings")).unwrap();
        let s = t.path().to_string_lossy().into_owned();
        Proj(t, s)
    }

    #[test]
    fn order_flag_env_cwd_config() {
        let (a, b, c, d) = (proj("a"), proj("b"), proj("c"), proj("d"));
        let (a, b, c, d) = (&*a, &*b, &*c, &*d);
        assert_eq!(resolve(Some(a), Some(b), Some(c), Some(d), &[], false).unwrap().source, Source::Flag);
        assert_eq!(resolve(None, Some(b), Some(c), Some(d), &[], false).unwrap().source, Source::Env);
        // the folder beats the config default (it was the other way round before)
        assert_eq!(resolve(None, None, Some(c), Some(d), &[], false).unwrap().path, *c);
        assert_eq!(resolve(None, None, None, Some(d), &[], false).unwrap().source, Source::Config);
    }

    #[test]
    fn config_default_never_starts_an_editor() {
        let d = proj("e");
        let d = &*d;
        assert!(resolve(None, None, None, Some(d), &[], true).is_err());
        let c = proj("f");
        let c = &*c;
        assert!(resolve(None, None, Some(c), Some(d), &[], true).is_ok());
    }

    #[test]
    fn config_default_refused_when_editors_run_elsewhere() {
        let (d, other) = (proj("g"), proj("h"));
        let (d, other) = (d.clone(), other.clone());
        let e = resolve(None, None, None, Some(&d), &[other.clone()], false).unwrap_err();
        assert!(e.contains("ambiguous") && e.contains(&other));
        assert!(resolve(None, None, None, Some(&d), &[d.clone(), other], false).is_ok());
    }

    #[test]
    fn flag_must_be_a_project() {
        assert!(resolve(Some("/nonexistent/x"), None, None, None, &[], false).is_err());
        assert!(resolve(None, None, None, None, &[], false).is_err());
    }

    #[test]
    fn project_arg_is_exact() {
        let cmd = "/home/u/Unity/Hub/Editor/6000.3.13f1/Editor/Unity -projectPath /home/u/work/AutoGladiators_rp -logFile x";
        assert_eq!(project_arg(cmd).as_deref(), Some("/home/u/work/AutoGladiators_rp"));
        assert_ne!(project_arg(cmd).as_deref(), Some("/home/u/work/AutoGladiators"));
        assert_eq!(project_arg("Unity -projectpath \"/a b/P\" -batchmode").as_deref(), Some("/a b/P"));
        assert_eq!(project_arg("Unity -projectPath /p/Q/").as_deref(), Some("/p/Q"));
        assert_eq!(project_arg("Unity -batchmode"), None);
    }
}
