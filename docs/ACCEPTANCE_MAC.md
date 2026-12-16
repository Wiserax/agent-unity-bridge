# Mac acceptance: the native device CLI, suite runner and lanes view

Branch `feat/device-and-runner`. Toyota rule: a seen defect stops the checklist; report it (`unity-bridge feedback
--area suite "..."` plus the bus), do not work around it silently. Do not replace the installed `unity-bridge` until
part B passes: run the branch build by its path.

## A. Build and dry run (5 min)

1. `git fetch && git checkout feat/device-and-runner && cd cli && cargo build --release && cargo test --release`
   Expect: build without warnings, `45 passed`.
2. `B=$PWD/target/release/unity-bridge; ln -sf $B ~/bin/devbridge-next` (a separate name; the old devbridge stays).
3. `cd ../suites/release-104 && $B suite plan --lanes L1,L2,L3`
   Expect: `lint ... 0 problems` for every step file, both schedules printed, `0 problems`.
4. `$B device lint *.steps` Expect: 0 problems each.

## B. Same build, old runner versus new runner (static order)

Same APK, same AVDs, fresh emulators for each run.
1. Old: `python3 legacy/run_lanes.py run --builds builds.json --out ~/runs/old --lanes L1,L2,L3 --plan scenarios.json --steps-dir . --devbridge <the devbridge used on 16 Dec> --two-players legacy/two_players.py`
   (`legacy/run_lanes.py` looks for the .steps files next to itself unless `--plan scenarios.json --steps-dir .` says where they are.)
   (optional extra: the same with `--devbridge ~/bin/devbridge-next`, the new binary under the old name).
2. New: `$B suite run --builds builds.json --out ~/runs/new --lanes L1,L2,L3 --schedule static --two-players legacy/two_players.py`
3. Both validators on both results:
   ```
   python3 -I legacy/validate_results.py scenarios.json ~/runs/old/results.json
   $B suite validate scenarios.json ~/runs/old/results.json      # must print exactly the same and exit the same
   $B suite validate scenarios.json ~/runs/new/results.json
   ```
4. Compare statuses: `python3 -I -c "import json,sys;a,b=[{e['id']:e['status'] for e in json.load(open(p))['scenarios']} for p in sys.argv[1:]];print([k for k in a if a[k]!=b.get(k)])" ~/runs/old/results.json ~/runs/new/results.json`
   Expect: no difference, or every difference explained by a known flaky row (re-run that row alone with `--only ID`
   on both runners). One known intended difference: a failed `pre_account` is a FAIL in the new runner (the old one
   ran the row anyway).
5. Record both wall times (`wall_s` in results.json) and per-lane busy time.

## C. Speed features

1. Steal: `$B suite run ... --schedule steal --out ~/runs/steal`. Expect: same statuses as B; wall shorter; no
   accidental matchmaking merges (`server_version` endpoints in results, T2 rows still pair as planned).
2. Four lanes: add L4, `--lanes L1,L2,L3,L4 --schedule steal`.
3. Snapshots:
   - `$B device boot ag_arm64_s1 --console-port 5554` then time it (expect 20-35 s cold).
   - `$B device --serial emulator-5554 snapshot save ag_boot` ; `$B device --serial emulator-5554 shutdown`
   - `$B device boot ag_arm64_s1 --snapshot ag_boot` (expect 3-5 s); `snapshot list` shows it.
   - Ready accounts: after NEWP and the tutorial on a lane, close the app (`device kill`), then `snapshot save ag_ready_<build>`
     (saved with the app open it freezes stale UGS and FishNet session tokens); run with
     `--avds L1=...,L2=...,L3=... --snapshot ag_ready_<build>`; T0-04 must still see distinct player ids per lane.
4. Skip tutorial: on a fresh account in the tutorial battle, `$B device --serial S cheat "Complete Tutor"`; expect the
   menu with the tutorial done. If the cheat is not reachable from the bridge, say so (it decides the lib def).

## D. New device verbs (one dev emulator, dev build)

- `$B device --serial S events --max 5`, again with `--since <seq>`, with `--clear`.
- `$B device --serial S account state`; `account wipe_session` (expect the app to restart and the command to return after
  the next ping, under 15 s); `account state` shows a new guest.
- On the nickname screen: `$B device --serial S type "QA L1"`, `key ENTER`; the field shows the text with the space.
- `screencap /tmp/x.png`, `logcat --out /tmp/l.txt --clear`, `logcat --crash`.
- Make a row fail on purpose (`$B device --serial S run t1_core.steps --rows C01 --out /tmp/f` with the app on the wrong
  screen): `C01/fail_bundle.json` holds state, clickables, texts, game log and 25 logcat lines.
- Release build (L5): `kill`, `screencap`, `logcat` work; `ping` fails cleanly (no bridge). `launch` waits for the bridge, which
  a release build does not have, so use `$B device --serial S launch --no-wait` (or `--timeout 0`): no ping, exit 0 when the app
  process is running (`pidof`), exit 1 when it is not. Plain `launch` on a release build exits 1 ("the bridge did not answer").

## E. Lanes view (one window)

1. Start emulators headless: `$B device boot AVD --console-port 5554` (no `--window`), same for 5556, 5558.
2. `$B lanes view --plan scenarios.json --out ~/runs/steal --open` during a `suite run`.
   Expect: one browser window, not brought to the front; 3 panels with live screens (about 2 frames a second) and a
   status line each (scenario, row, step, PASS/FAIL counts, elapsed); no sound from any emulator; no emulator window.
3. Stop one emulator: its panel says the lane is off; the others keep updating.
4. `--lanes L1=emulator-5554,L2=emulator-5556,L3=emulator-5558,L4=emulator-5560`: four panels in one row (4x1, tall and
   narrow panels suit portrait phones); `--grid 2x2` gives a 2x2 grid instead.
5. CPU: note host CPU with the view open versus closed (it runs adb screencap per lane every 0.5 s).

## F. Editor quick wins (an editor on the Mac, any project)

- An IL2CPP build through `unity-bridge execute` or `run build-android.cs`: no "has not ticked" note before 240 s.
- `execute Driver.Step a`, `... b`, `... c`, `... d`, `... e` within a minute: no polling tip.
- `unity-bridge --version` (also `-V` and `version`: name, version, git sha, build date; report it: the "using is forbidden" feedback line may be from an older install).

## Report back

Per part: pass or the first defect, wall times of B and C, boot times of C3, and any feedback lines written.
