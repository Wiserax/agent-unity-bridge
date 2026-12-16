# Proposal: dev-only fast match on the dedicated server (game repo, after 1.0.4)

Status: a patch, not applied, not compiled (no Unity editor was started for it). Base: `release/1.0.4` (866c2d59 when written;
re-checked on 17 Dec at 6c7e1eee, `git apply --check` passes there).
Patch: [`dev-fast-match.patch`](dev-fast-match.patch). Revised 17 Dec after the Mac's review (math of `maximumDeltaTime`, see below).

## Why

Real-time matches on the `0.5.0-dev` server take 50-60 % of a suite run (Mac, suite 104 on 3 lanes, 16 Dec: T1-S13 7.1 min,
two_players 9.7 min, 10-15 min per Ranked match in the analytics checklists). Single Player already runs at x8 plus
`Skip State`, because its match server is in the phone. A dedicated-server match cannot be sped up from the client today.

## What it adds

| file | change |
|---|---|
| `Assets/Scripts/Gameplay/Battle/BattleState/DevMatchControl.cs` (new; Unity makes the `.meta`) | the gate `Allowed`, the ops `TimeScale` and `SkipState`, the clamp 0.25-20, `maximumDeltaTime` for scales above about x7 |
| `Assets/Scripts/Gameplay/Battle/BattleState/BattleStateHolder.cs` | `[ServerRpc(RequireOwnership = false)] DevMatchControlRpc(byte op, float value)`: returns at once unless `DevMatchControl.Allowed`; sets the `MatchTimeScale` SyncVar (MatchTimeScaleService already applies it on both sides) or zeroes `StateTimer` (what the `Skip State` cheat does in Single Player) |
| `Assets/Scripts/Dev/DeviceBridge/DeviceBridgeSmoke.cs` | bridge command `devmatch` (`op` scale or skip, `value`): finds the `BattleStateHolder` and calls the RPC |

The bridge side is already in `unity-bridge`: `device devmatch scale 20`, `device devmatch skip`, and the step verb
`devmatch scale N` / `devmatch skip`. On a build without the patch it answers "unknown command" (a FAIL, never a silent
pass). The answer only says "sent"; a step checks the effect: `wait v:timescale>=19 5` or `wait phase:Shopping 10`.

## Why it cannot reach production

Three independent locks, each enough on its own:

1. **Sender**: the only code that calls the RPC is in `Dev/DeviceBridge`, inside `#if UNITY_EDITOR || DEVELOPMENT_BUILD`.
   `DeviceBridgeReleaseExclusionTests` already fails the build if any file there loses the guard or a release player
   contains a bridge type.
2. **Server environment**: `Allowed` is true only when `ApiKeys.TryGetEnvironment` says `development`. Production servers
   run with `UGS_ENVIRONMENT=production`. In a client build the check is compiled out (`#else return false`).
3. **Deployment flag**: the server must also have `DEV_MATCH_CONTROL=1`. It is set on the `0.5.0-dev` Edgegap app version
   only (a console change by studio-ee), never on a production version.

A modded production client that sends the RPC by hand reaches a production server, which fails locks 2 and 3 and ignores
it. The RPC itself exists in every build on purpose: FishNet numbers RPCs per class, and a method present only in some
builds would shift the numbers between a client and a server built with different defines.

## Rows that may use it, rows that must not

- May: T2-TP1..TP8 (two_players flow, the match result is what is checked, not its timing), T2-P2/P4 lobby fill and
  match start after the lobby, every analytics checklist match, T1 server rows that check UI after a match ends.
- Must stay x1 (TEST_PLAN.md, Speed): every reconnect, background and network row (S02-S09, S11-S14, P2, TP4-TP6),
  rewards (S10, S13), the production match P05. Client timeouts and reconnect windows count real time, so a scaled match
  would move them to other game moments.
- Scenarios mark it in `scenarios.json`: `"fast_match": 20` (the runner sends `devmatch scale 20` after the match starts).
  Not wired yet: lands with the patch, so a run never claims a speed-up it did not get.

## The `maximumDeltaTime` math (reviewed 17 Dec)

The Mac's review found that the first version, `Max(0.3333333, scale / 60)`, returns 0.3333333 for every allowed scale
(20 / 60 = 0.3333), which is Unity's default: a no-op. The reviewer is right. It assumed a 60 fps server. What the game
code sets (read on `origin/release/1.0.4`):

- Match time is `Time.timeScale` (`MatchTimeScaleService.ApplyTimeScale`: match x battle multiplier).
- FishNet `TickRate` is 30 (`TimeManager._tickRate` default; no override found in the game prefabs or scenes), and on a
  `UNITY_SERVER` build `NetworkManager.UpdateFramerate` turns a frame rate of "maximum" into `TickRate + 1`, so the server
  frames at 31 fps (about 32 ms). Not verified on a running server: `GeneralSettingsInitializer` also sets
  `Application.targetFrameRate` from a settings asset; read `Application.targetFrameRate` in the server log first.
- Physics runs on Unity's FixedUpdate (`PhysicsMode.Unity`, the FishNet default), with the project's Fixed Timestep
  0.0166 (60 Hz), not 1/30; the network tick runs on `unscaledDeltaTime`, so it stays real time at any scale.
- The project's Maximum Allowed Timestep is 0.33333334 (ProjectSettings/TimeManager.asset).

A frame of 1/31 s advances `scale / 31` s of game time. Unity limits the game time a frame may advance (and the FixedUpdate
catch-up) to `maximumDeltaTime`. So the default 0.333 s allows at most `0.333 * 31` = about x10 on the server; at x20 a frame
wants 0.645 s, the cap cuts it, and state timers and physics stop agreeing with the label (and with each other, if only some
of the loops are capped). At x4 the default is enough: the value is needed only above about x7 with headroom.
The patch now computes `Max(0.3333333, scale * 1.5 / frameRate)` with `frameRate = Application.targetFrameRate` (31 when unset):
x20 gives 0.97 s, x4 gives the default. Calling it for every scale op also restores the default when the scale goes back down
to 1. Cost: at x20 up to about 58 FixedUpdate steps per frame (0.97 / 0.0166), the CPU risk below; start at x4, where nothing
changes.

Whether the cap acts on the real or on the scaled frame time is Unity engine behaviour that was not tested here (no Unity
was started for this). Under either reading the new formula is safe (it only raises the cap, never lowers it below the
default). The first x8 or x20 run on the dev server must log `Time.deltaTime`, the number of FixedUpdates per frame and
the tick count per game second, and compare them with x1.

## Review points added 17 Dec

1. **Per-match taint flag `devmatch_used`.** The RPC is `RequireOwnership = false`: any dev client in a match can scale or skip
   it for every player in that match. Rows that test real timings (reconnect, background, network, rewards, production match;
   the "must stay x1" list above) must never share a match a `devmatch` touched. Add to the patch before landing: a
   server-synced `SyncVar<bool> DevMatchUsed` on `BattleStateHolder`, set to true by the first accepted op (with the sender's
   connection id in the server log). `DeviceBridgeProbe`/`state` reports it as `devmatch_used`, and the runner fails or retries
   (INFRA) any x1-timing row that sees `devmatch_used=true`, and any row that did not ask for `fast_match` but finds the flag
   set. Not in the patch yet: it needs a new SyncVar, and that must be added in all builds (FishNet numbers sync types per class
   as it does RPCs).
2. **Snapshots with the app closed.** `ag_ready_<build>` (ACCEPTANCE_MAC.md, part C) captures RAM. Saved with the game open it
   freezes live UGS and FishNet session tokens, which are stale or revoked by the time the snapshot is loaded, and the bridge's
   socket state with them. Save it with the app closed: finish NEWP and the tutorial, `device kill` (force-stop), then
   `snapshot save ag_ready_<build>`; after loading it `device launch` starts a clean process that signs in again with the saved
   guest account. T0-04 (distinct player ids per lane) is the check that the snapshots did not share a session.
3. **StateTimer = 0** is the same as the existing `Skip State` cheat (`SkipGameStateCheat`, which also refuses in Shopping when
   there is no timer); the patch guards on `HasStateTimer`. Not yet checked per state that every state with a timer survives an
   immediate zero on its first frame (spawn setup, bots placed): try `skip` in each phase once on the dev server.
4. **`devmatch` answers "sent" only**, even when the server ignores it: a step must assert the effect (`wait v:timescale>=...`
   or the phase), never rely on exit 0.
5. **Doc comment placement**: fixed in the patch (`DevMatch` no longer sits between `Single()` and its summary).

## Risks

Physics at x20 runs about 20 FixedUpdates per frame on the server (tunnelling, CPU spikes on a small instance); animation
events can be skipped; EmptyMatchMonitor uses real time. Start at x4 (the Mac's wish was 2-4x), measure CPU on the dev
deployment, then raise. Character selection, queue and lobby stay real time (`IsMatchTimeScaleActive`).

## How to land it (after the release)

1. `git apply docs/proposals/dev-fast-match.patch` in AutoGladiators on a branch from main, let Unity make the `.meta`.
2. EditMode tests: `DeviceBridgeReleaseExclusionTests` (both), plus a new test that `DevMatchControl.Allowed` is false
   without the env var and with `UGS_ENVIRONMENT=production`.
3. Dev server build to `0.5.0-dev`, set `DEV_MATCH_CONTROL=1` on that app version.
4. On the Mac: one T2-TP pair at `devmatch scale 4`, compare the match log and result with an x1 run.
