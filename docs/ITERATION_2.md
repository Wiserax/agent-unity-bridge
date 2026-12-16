# Iteration 2: one tool for the editor, devices and release suites

Branch `feat/device-and-runner`. Owner's order: one tool, one language, in this repo, faster and better.
Before: three tools in two repos (`unity-bridge` for the editor, `devbridge` in the game repo for devices, and
`run_lanes.py` + `validate_results.py` + `two_players.py` in Python for suites). Now: `unity-bridge` does all of it,
except the two-player harness, which still runs as Python under the native runner (port next, see Proposals).

## 1. What the feedback store contained

| source | what is there |
|---|---|
| studio-ee `~/.config/unity-bridge/feedback.log` | 1 line (7 Dec): Linux works; a full-class snippet gets no default usings; `restart` outside the keyring session |
| studio-ee `misses.log` (passive, per project) | AutoGladiators 104 lines, two scratch copies 24 and 17. Top: tap "Skip State" not found x14, `wait active:Ad/Button` timeouts x12, MpHardeningDriver.Step exceptions x10, "Blackout Background" x8, KeyNotFound hide-daily x7; typed but missing: `help`, `--version`, `console --errors`, `clickables --all` |
| Mac `feedback.log` | 23 lines to 14 Dec, many "nothing to report". Wishes: `list-tests`, a settle wait after scene-creating EditMode tests, the 31 s "editor has not ticked" warning during IL2CPP builds, a doc line that `run` snippets cannot have `using`, the polling tip firing on one method with five different arguments |
| Mac report 16 Dec (`bridge-feedback-mac/`) | measured numbers (section 4) and five speed wishes: work stealing, dev fast match, AVD snapshots, native events/account/text plus a failure bundle, one TCP connection per lane |
| this iteration, found while porting | see "Defects found" |

**Why explicit feedback was almost never written:** `feedback` refused to run outside a resolved project (exit 3);
`devbridge` had no feedback command at all; the hint showed only after a failure; no skill or AGENTS line mentioned it.
The passive `misses.log` worked: it is where the useful data came from.

**Changed:** `unity-bridge feedback [--area editor|device|suite|view|docs|other] "text"` works in any folder (global
store, plus the project's log when inside one); `feedback --list [--days N] [--area A]` reads it back; the first line of
`--help` and the last line of every `device`/`suite` failure say how to use it. The friction found in this iteration
was merged into the store with the new command (12 lines, area-tagged).

**Defects found (all fixed on this branch):**
1. Editor detection matched `-projectPath` by substring: `~/work/AutoGladiators` also matched `~/work/AutoGladiators_rp`,
   so a command could go to another agent's editor. Now the exact canonical path.
2. The config default project won over the current directory, and `open` could start an editor on it: a wrong project
   opened. Now the order is `--project`, `UNITY_BRIDGE_PROJECT`, the cwd, then the config default; the default is never
   used to start an editor and is refused when editors on other projects run.
3. `run_lanes.py` dropped a failed `pre_account` (the row ran on the old account and could pass). The Rust runner fails
   the attempt with the reason.
4. `devbridge` had no `events` and no `account` (the suite sent them over raw sockets).
5. The lanes view accepted any adb output over 100 bytes as a frame; an error text could be served as an image. Now it
   must start with the PNG signature.

## 2. The design: one CLI

```
unity-bridge <editor command>           as before (open, play, run, state, wait, screenshot, console, ...)
unity-bridge device <command>           a dev build on an emulator/phone, or Play mode, over the DeviceBridge TCP port
unity-bridge suite plan|run|verdict|validate
unity-bridge lanes view
unity-bridge feedback ...
devbridge <command>                     a link to unity-bridge: the old device CLI, same arguments (legacy harnesses)
```

**device** (`cli/src/device.rs`): one JSON line per request to 127.0.0.1:47800+ (`adb forward` per lane, host ports
47800-47803). Everything the game-repo devbridge did, plus `events [--since N] [--name X] [--max N] [--clear]`,
`account state|reset_first_launch|wipe_session` (waits for the restart and the next ping), `raw`, `type "TEXT"` (adb
input, escaped for one shell word), `key`, `screencap`, `logcat [--crash] [--clear]`, `devices`,
`boot AVD [--snapshot NAME] [--wipe] [--window]`, `snapshot save|load|list|delete`, `shutdown`, `devmatch` (needs the
game patch, section 5). adb verbs work on release builds too (no DeviceBridge there).

**steps** (`cli/src/steps.rs`): the `.steps` language unchanged (row/def/include/set, tap/wait/expect/if/unless/repeat/
call/finally, cleanup tracker, log gate) plus the verbs `events`, `account`, `type`, `key`, `screencap`, `devmatch`.
The linter also reports duplicate rows. A failed row writes `ROW/fail_bundle.json`: state, clickables, texts, the game
log and the last 25 logcat lines (Mac: triage from 3 min to a file read). `set` values can be overridden per run.
A nickname watcher types a nick when "Nickname Enter View" shows up on a fresh account (it was a Python thread).

**suite** (`cli/src/suite.rs`): `run_lanes.py` ported on the same `scenarios.json` and `results.json`: kinds steps,
hybrid (pre/post account), sync_queue (barrier plus queue lock), pair, external (two_players.py through the `devbridge`
link), driver (hashes, prod lane by adb), manual and vision (NOT_RUN until `suite verdict`); NEED_MATCH and INFRA retries,
the T0 stop rules, `--only/--ok-pre/--unblock`, logcat per attempt, server version from the log. Rows run in-process on
one persistent connection per lane (no process start, no re-forward per row). `OUT/status.json` is written every second.
- `--schedule static`: the plan's lane order, as the Python runner (the default until acceptance).
- `--schedule steal`: pinned items stay on their lane (T0 per lane, `.Lx` scenarios, group kinds, manual, prod lanes);
  the rest is cut into chains (consecutive rows of one step file; a row that starts with `wipe_session` starts a new
  chain because it needs nothing before it). A free lane takes the longest ready chain; chains with account wipes go
  last; `after` dependencies are respected across lanes.
- `--avds L1=AVD,... [--snapshot NAME] [--window] [--shutdown]`: boots the lanes' emulators headless and muted, from a
  snapshot when given, and records boot seconds in results.json.
- `suite plan`: the dry run. Lints every step file and the plan, prints both schedules with estimates, touches no device.

**validate** (`cli/src/validate.rs`): `validate_results.py` ported. Same rules, messages and exit codes (0 gate met,
1 not met, 2 invalid). Checked: identical output and exit code on the Mac's 16dec-9 run (with its evidence) and on 300
randomly mutated copies of it.

**lanes view** (`cli/src/view.rs`): one page on 127.0.0.1 (no third-party anything): a grid of up to four live lane
screens (adb screencap, about two frames a second, cached per lane) and a status line each from `status.json`
(scenario, row, step, PASS/FAIL counts, elapsed, online). Emulators run `-no-window -no-audio`, so the page is the only
window; `--open` opens it once in the background (macOS `open -g`). Lanes may be off: the panel says so.

**project resolution** (`cli/src/project.rs`): see defect 2. Prints where the project came from when it is the
config default.

## 3. What moves from the game repo, and how

| what | when | how |
|---|---|---|
| `Tools/devbridge` (Rust CLI) | done on this branch | `unity-bridge device`; `devbridge` link for old callers |
| `Tools/test_suite_104` (scenarios, steps, Python runner, validator) | done | `suites/release-104/` with the Mac's 16dec-9 fixes; Python kept in `legacy/` for the acceptance run |
| `two_players.py` | next | still called by the native runner (kind external); port to Rust as a two-lane driver |
| DeviceBridge C# (`Assets/Scripts/Dev/DeviceBridge`) | after 1.0.4 | [proposals/devicebridge-into-package.md](proposals/devicebridge-into-package.md): generic server in the package under an asmdef define constraint, game verbs register through an API |
| dev fast match | after 1.0.4 | [proposals/dev-fast-match.md](proposals/dev-fast-match.md) + ready patch |

Nothing in the game repo was changed or pushed.

## 4. Speed: numbers, targets, priorities

Measured on the Mac (M1 Max, 64 GB, 16 Dec, build ag-16dec-9, suite 104 on 3 lanes):
- wall 57.1 min, of it 13.6 min first-run script debugging; clean estimate 40-44 min;
- lane busy time L1 27.3, L2 12.1 (28 min idle), L3 40.6 min;
- time split: real-time dev-server matches 50-60 %, lane imbalance about 20 %, boots/reinstalls/launches about 15 %,
  triage and glue 10-15 %;
- cold boot 20-35 s, `-wipe-data` boot 60-70 s, install plus first launch 35-45 s.

Estimates from `duration_s` (`suite plan`): static 58 min on 3 lanes; steal 48 min on 3 lanes, 40 min on 4 lanes.
These are plan numbers, not measurements; the plan's durations underestimate T2-TP and S13 (the Mac measured more).

Priorities by measured time saved (of a clean 40-44 min run on 3 lanes):

| # | change | saves (estimate) | status |
|---|---|---|---|
| 1 | dev fast match x4-x20 for rows that do not test timing | 8-15 min (matches are 50-60 %; about half the match rows may be scaled) | patch ready, game repo after release |
| 2 | work stealing | about 10 min on 3 lanes (L2 idled 28 min); with a 4th lane about 18 min | built, `--schedule steal`, untested on devices |
| 3 | AVD snapshots plus prepared accounts | 3-6 min (4 boots of 20-35 s to 3-5 s; wipe boots 60-70 s to a snapshot load; NEWP and tutorial skipped where not tested) | boot/snapshot built; account snapshots designed (below) |
| 4 | failure bundle, native events/account/type, one connection per lane | most of the 13.6 min triage of a first run; about 1 s per row of process and forward setup | built |

Target after acceptance: suite 104 under 30 min on 3 lanes with steal and snapshots; under 20 min on 4 lanes once the
fast match lands.

### Account and state shortcuts

- **Ready snapshot per AVD**: boot, install, play NEWP and the tutorial once, then
  `unity-bridge device --serial S snapshot save ag_ready_<build>`. Runs boot with `suite run --avds ... --snapshot
  ag_ready_<build>`. Each AVD keeps its own snapshot, so each lane keeps its own UGS player (T0-04 checks lanes have
  distinct players; cloned data would fail it, which is the intent).
- **Pool of prepared accounts**: the snapshots are the pool, one account per AVD; a row that needs a fresh account still
  says `pre_account: wipe_session`, and the steal scheduler starts a new chain there, so the wipe never costs the rows
  after it their prepared account.
- **Skip the tutorial with a dev cheat**: `cheat "Complete Tutor"` (TutorialCompletionCheat, battle cheat panel) during
  the tutorial battle, for rows that do not test the tutorial. A lib def `skip_tutorial` lands after a device check;
  BOOT, NEWP and A1 keep the real path.
- Snapshots must be remade per build (`ag_ready_<build>`); a stale snapshot is caught by T0-01 (installed hash).

## 5. Lanes view (one window on the Mac)

`unity-bridge lanes view --plan scenarios.json --out RUN_DIR [--open]` while `suite run` writes `RUN_DIR/status.json`.
Tested here with a fake adb: page, status, frames, a lane that is off, an unknown lane. Not tested: real emulators,
the Mac browser, focus behaviour. Checklist: [ACCEPTANCE_MAC.md](ACCEPTANCE_MAC.md), part E.

## 6. Tested here, and not

Tested on studio-ee (no emulator, no Unity editor started):
- `cargo test`: 45 unit tests (step tokenizer and linter, `set` overrides, the release suite lints clean (63 rows),
  validator valid/demoted/invalid cases and glob, scheduler static/steal/pinning/dependencies/stop, plan checks,
  the 94-scenario dry run, sha256 vectors, ISO times, shell words, log patterns, rendezvous, results file and verdict,
  project resolution, lanes view page and HTTP, emulator boot arguments, adb text escaping).
- `suite plan` on suites/release-104: 0 problems, all 94 scenarios planned (the Python linter's baseline: 0 problems).
- `suite validate` against `validate_results.py`: identical on the real 16dec-9 run and 300 mutated copies.
- an end-to-end `suite run` (static and steal) on a fake adb and a fake game server: kinds steps, hybrid, sync_queue,
  driver, manual, a dependency BLOCKED after a FAIL, failure bundle, results.json valid.
- `devbridge` link: lint works under the old name.

Not tested (needs the Mac): everything on real adb, emulators and the DeviceBridge port: `device` verbs, `account
wipe_session` restart timing, `type` on the nickname field, the nickname watcher, logcat capture, `boot`/`snapshot`,
the external kind with two_players.py, the prod lane, pair rows, real schedules and timings, the lanes view with real
screens, the editor quick wins (tick warning threshold, polling tip) on a real editor, the fast-match patch (not
compiled).

## 7. Risks

- The native runner replaces a runner that produced a release decision. Keep the Python runner as the reference until
  one static run gives the same statuses on the same build (checklist part B).
- Steal changes the order rows meet each other in the matchmaker. The queue lock still serialises solo queues; group rows
  stay pinned. Watch for accidental merges in the first steal runs.
- Plan durations are low for T2-TP and S13; the steal estimate is optimistic until `duration_s` is updated from a run.
- `wipe_session` timing (0.5 s restart in DeviceBridgeAccount) is waited for by ping; a slow device may need a longer
  wait (`--account-wait` not added yet).
- Fast match: physics at high scales on the dev server; start at x4.

## 8. Editor quick wins (Mac feedback)

- Done: the "not ticked" note waits 240 s for `execute`, `run-tests`, `refresh` and `run` (IL2CPP builds take 2-7 min; the Mac builds APKs with `run build-android.cs`), 30 s
  for the rest; the polling tip for `execute` keys on the method and its argument.
- Already documented since 5 Dec (COMMANDS.md, run): leading `using` lines are allowed, a full `AebSnippet` class needs its
  own. The Mac's "using is forbidden" line likely came from an older install; to check on the Mac with `unity-bridge --version`.
- Designed: `list-tests [EditMode|PlayMode]` (TestRunnerApi.RetrieveTestList in the package, one JSON list) and a 1-2 s
  settle after scene-creating EditMode fixtures in the package's test runner. Both need the C# package and an editor
  to test; not done tonight because no editor may be started here.

## 8b. Fixes after the Mac's acceptance (17 Dec)

- `--version`, `-V`, `version`: `unity-bridge 2.1.0 (git SHA, built DATE)`; the invalid-choice hint and `--help` list `device`, `suite`, `lanes`, `version`.
- Every command at every level takes `--help` / `-h` (exit 0), including `lanes view` and `suite -h`; `cli/tests/help_tree.rs`
  walks the tree (`unity-bridge --list-commands` prints it) and fails on any exception.
- adb is found by one resolver for the whole CLI: `--adb-path PATH` (device, suite run, lanes view; `--adb` on `device` already
  means "adb mode"), `$ADB`, `$ANDROID_HOME|$ANDROID_SDK_ROOT/platform-tools/adb`, `~/Library/Android/sdk/platform-tools/adb`,
  `~/Android/Sdk/platform-tools/adb`, then PATH. A flag or `$ADB` pointing at no file is an error; when nothing is found the
  error lists everything tried.
- Host ports: before `adb forward`, `adb forward --list` is read; a port already forwarded to another serial fails with the
  owner named, it is never taken over (`suite run` checks every lane before the first row, and refuses two lanes on one port).
  `suite run --port-base N`: lane i (in lane order among the lanes of the run) uses host port N+i, whatever the plan says;
  the device side stays 47800. Port 47800 held by something that is not an adb forward (a Play-mode editor) is still reported
  by adb's own bind error, not by the pre-check.
- `lanes view`: four lanes are one row (4x1, as the Mac prefers for portrait phones); `--grid 2x2` for a 2x2 grid.
- `dev-fast-match`: the `maximumDeltaTime` formula was a no-op and is corrected, with the reviewer's other points (see the proposal).

## 9. Competitors

Left out: no facts checked this iteration.
