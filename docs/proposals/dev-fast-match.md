# Proposal: dev-only fast match on the dedicated server (game repo, after 1.0.4)

Status: a patch, not applied, not compiled (no Unity editor was started for it). Base: `release/1.0.4` at 866c2d59.
Patch: [`dev-fast-match.patch`](dev-fast-match.patch), `git apply` checked against that base.

## Why

Real-time matches on the `0.5.0-dev` server take 50-60 % of a suite run (Mac, suite 104 on 3 lanes, 16 Dec: T1-S13 7.1 min,
two_players 9.7 min, 10-15 min per Ranked match in the analytics checklists). Single Player already runs at x8 plus
`Skip State`, because its match server is in the phone. A dedicated-server match cannot be sped up from the client today.

## What it adds

| file | change |
|---|---|
| `Assets/Scripts/Gameplay/Battle/BattleState/DevMatchControl.cs` (new; Unity makes the `.meta`) | the gate `Allowed`, the ops `TimeScale` and `SkipState`, the clamp 0.25-20, `maximumDeltaTime` for high scales |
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
