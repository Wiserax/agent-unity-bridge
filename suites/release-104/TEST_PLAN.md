# Auto Gladiators 1.0.4: release test suite

Builds: dev **16dec-7** (235d00ddf, DEVELOPMENT, bridge on; it still reports 1.0.3/29: ProjectSettings are not bumped on dev builds), prod **rc2** (54045e286, 1.0.4/30, Production, no bridge, no game logs), prod **rc1** (upgrade base), dev **15dec-6** (upgrade base).
Servers: dev matches on `0.5.0-dev`, prod on `1.0.4-prod`. Same package `com.dreamcore.autoknights` for dev and prod, so production gets its own emulator.
Canonical list: `scenarios.json` (94 scenarios, 48 in the release gate). Driver: `run_lanes.py`. Judge: `validate_results.py`.
Tool sources cited below: `Tools/devbridge/src/main.rs` (step verbs), `Assets/Scripts/Dev/DeviceBridge/*.cs` (commands, conditions, dump), `HeroGachaCommands.cs`.

## Tiers

| tier | what | where | budget | stop rule |
|---|---|---|---|---|
| T0 | hashes, install, boot, fresh guest per lane, prod lane boots | all lanes | 3-4 min | T0-01 fails: whole run stops. Other T0 fails: that lane stops |
| T1 | scripted functional suite on dev (SP x8, server reconnect, meta, loc) | L1, L2, L3, L4 | 20 min | none: every row runs, every row is reported |
| T2 | humans in one match: LOBBY4, kill and rejoin, elimination + spectating, two_players T1-T8 | L1-L4, then L3+L4 | 20 min | pair rows BLOCKED if the pair lost its match |
| T3 | Google sign-in on dev | L4 | 15 min | BLOCKED until the preconditions below hold |
| T4 | production gate on rc2, no bridge | L5 | 15 min (one real match) | none |
| T5 | upgrade path: rc1 to rc2 (prod), 15dec-6 to 16dec-7 (dev), store 1.0.3 to rc2 | L5, L1 | 4 min | none |

Minimum release gate = every scenario with `"gate": true` is PASS (`validate_results.py` exit 0).

## Scenario tables

Columns: id | proves | script row or driver fn | pass condition | evidence | time. Evidence kinds: shot (png), report (devbridge report.json), log (runner output + log gate), logcat, dumps (game dump JSON), state (account answer), verdict (vision verdict JSON), file:NAME.
The full pass text of each id is in `scenarios.json`; a step row passes only if every `wait`/`expect`/`check` holds and the runner's log gate sees 0 errors, 0 exceptions, 0 "Cannot complete operation as server".

**T0**
| id | proves | how | pass | evidence | s |
|---|---|---|---|---|---|
| T0-01 | the APKs are the published ones | driver `hashes` | sha256 = published (studio-ee) | file:hashes.json | 30 |
| T0-02 | dev over 15dec-6 keeps the player | t0_boot UPG | row PASS, same UGS player id before/after (logcat) | shot report log logcat file:player_ids.json | 120 |
| T0-03.Lx | bridge up, menu, English, 0 errors | t0_boot BOOT | `v:menu=true`, `active:Fight`, `v:lang=en` | shot report log | 90 |
| T0-04.Lx | fresh guest, no first-launch screen (flag absent), tutorial out, auto-enrolled, lanes distinct | account wipe_session + t0_boot NEWP | `v:gems>=0`; state `google_link_state=unavailable`; player id unique across lanes | shot report log state file:player_ids.json | 120 |
| T0-05 | prod lane boots to its account's menu | driver `prod_boot` | alive at 90 s, crash buffer clean, vision: menu | shot logcat verdict | 120 |

**T1 core (L1, Single Player, x8 + Skip State)**: t1_core.steps rows C01-C11
| id | proves | pass (key probes) | s |
|---|---|---|---|
| C01 | SP shop reached at x8 | `v:timescale>=7.9`, `phase:Shopping`, `notlogged:KeyNotFoundException` | 60 |
| C02 | T24 spheres | `v:spheres_expected>=1`, `check spheres` | 60 |
| C03 | T22 Blood Pact | `fault artifact-offer:BloodPact`; HP halves, gold +200, 2 legendary free cards, `check free_cards` | 60 |
| C04 | T18 + 273c59706 KO with the free choice open | `result:on`, `v:shown_hero=$SEAT`, `notlogged:ArgumentNullException` | 60 |
| C05 | T13 Observe | `logged:[Spectate] Observe`, `phase:Battle`, `v:shown_hero!=$SEAT` | 60 |
| C06 | T18 surrender, own arena | `v:shown_hero=$SEAT` behind the result | 60 |
| C07 | T15/T27 emoji size, tray | `check emoji_size` (size and tray) | 60 |
| C08 | T25 bot answers | `v:emoji_others>=1` within 15 s of a human emoji | 60 |
| C09 | RC-15 after a killed SP | kill, launch, `text:RC-15` | 90 |
| C10 | Russian | `lang ru`, `check texts_ru`, `check page_stats` | 90 |
| C11 | Google row hidden (flag absent) | `inactive:Google Account Button`, state unavailable | 60 |

**T1 server (dev server, x1)**: t1_server.steps; a row with no match says NEED_MATCH, the driver queues alone under the lock and reruns (recorded attempt 2)
| id | lane | proves | pass (key probes) | s |
|---|---|---|---|---|
| S01 (row Q) | L3 | T10 + fairness: FIGHT finds a match, lobby, first shop | `phase:Shopping`, `notlogged:KeyNotFoundException`, endpoint logged | 150 |
| S02 | L1 | 1.5 s background: no cover | `curtain:off` after resume | 40 |
| S03 | L1 | T23 10 s background in a fight | `curtain:on`, `check cover_opaque`, `logged:Resume cover down`, `logged:coherent with the server` | 60 |
| S04 | L1 | 10 s background in the shop keeps gold, cards | `v:timer>=20` before, `curtain` on/off, `v:gold>=$GOLD` | 90 |
| S05 | L1 | strip clear of FIGHT/gold/Random | `tier:2`, `active:Strip`, `nooverlap:Strip,` Fight Button / Random Button / Gold | 60 |
| S06 / S07 | L1 | 11 s offline in shop / fight | `wait offline>=10`; `tier:1`; back, `scene:Battle` | 90 each |
| S08 | L1 | T10 kill, Return to match, no ad over block | `menu_block:on`, Return, `phase:` live, `notext:Close Ad` | 150 |
| S10 | L1 | rewards: result rows, Last Game, coins | `active:Quests Result Row` or `Hero Mastery Result` or `text:Place`, `text:Last Game`, `v:coins>=$COINS` | 120 |
| S12 / S11 | L2 | dead record clears (RC-01) / kill + Leave (RC-09) | `menu_block:off` within 40 s / FIGHT usable | 90 each |
| S14 | L2 | 40 s offline: tier 3 modal only in the shop | `tier:3`, `offline>=29`, `!phase:Battle`, back to `tier:0` | 150 |
| S09 | L2 | 75 s background then T24 purchase + emoji | `curtain:on` or `tier>=1`, `logged:given back`, `check spheres`, buy, emoji | 240 |
| S13 | L3 | T20 background to match end | menu within 20 s of return, `allow_error` Lifeline (T26 known) | 480 |

**T1 meta (L2)**: t1_meta.steps; each `gacha` step is followed by `expect notlogged:refused:` (the step itself passes on a refusal)
M17 unknown-country paid chest = `$UNKNOWN_OPEN_STATUS` (RegionRestricted) · M00 setup KZ, gems, coins · M01 grid frames (`check grid_rarity`) · M02 page pill (`check page_rarity`) · M03-M06 T14 style chip, buy, equip, short of gems (`check style_preview`, `style_worn`, `v:style_*`) · M07 T19 inventory redraws (`check grid_sync`) · M08 T11/T12 upgrade all, `check page_stats` · M09 fast purchase (`fast_case short1`, level up, gems spent) · M10 shard shop · M11 offers show 2.99 / 4.99, nothing bought · M12 BP season 9 (`pass_info`, `text:SEASON 9`) · M13 quests · M15 mastery road (label unverified) · M14 daily ad chest · M19 daily rewards · M18 gem tiles · M16 BE = RegionRestricted. 45 s each.

**T1 localisation and layout (L4)**: t1_loc.steps
L02 Thai (`text:ภารกิจ`, `text:รางวัลรายวัน`), L03 Hindi (`text:क्वेस्ट`, `text:दैनिक इनाम`), L04 720x1280 / 320 dpi (`fits:`, `nooverlap:` on menu, hero page, settings). Each also needs a vision verdict (no tofu boxes, nothing cut). 120 s each.

**T2 (humans in one match, x1)**
| id | proves | how | pass | s |
|---|---|---|---|---|
| T2-01 LOBBY4 | 4 lanes land in one match | barrier, one lock, row Q on L1-L4 together | same endpoint in all 4 logcats, 4 distinct seats | 150 |
| T2-P2 | kill and rejoin from the menu; the other human undisturbed | t2_host/t2_guest P2 together | host back in `phase:` live; guest `round` advances, `curtain:off`, `tier:0` | 200 |
| T2-P4 | elimination + spectating with a human | t2_host/t2_guest P4 | host result + Observe live; guest plays on | 200 |
| T2-TP1..TP8 | two_players.py T1-T8 (leaderboard, paired fight, emoji, background, net 11 s, kill + relaunch, give up + observe, pairing + 0 KeyNotFound) | `two_players.py --skip-launch` on L3+L4 | its result.json item status | 780 total |

**T3 Google sign-in (L4, BLOCKED until)**: `account_google_link` enabled in development RC with webClientId; dev build with 3432fe6d7 (16dec-7 has it); L4 is a Google Play system image with a signed-in-able Google test account; network to Google. Scripted: A1 choice once + guest path (state `guest`), A2 not after relaunch, A3 settings row, A4 no row in a match, A5 grey with the block, A6 sheet cancelled with Back, A7 offline popup, A8 Thai 720x1280 fits.
Steps that need a real Google account (manual, the agent types the account on the emulator, never logs it): R1 new account at first launch (linked, toast FirstLaunch.Linked), R2 same account after wipe_session (WelcomeBack, tutorial skipped), R3 link from settings (LinkSuccess, same player), R4 conflict Cancel keeps guest, R5 conflict Load switches to the saved player, R6 second phone (L3) gets the same player and wallet, R7 lost session with GoogleLinked=1 opens the sheet once. Probes: `run_lanes.py raw ... '{"cmd":"account","action":"state"}'`, player id from logcat, `v:gems`/`v:coins`.

**T4 production gate (L5, rc2, no bridge, x1)**: driver functions in run_lanes.py
| id | proves | pass | s |
|---|---|---|---|
| P02 | release build | `run-as` says not debuggable; no bridge answer on 47800; no `[DeviceBridge]` in logcat | 60 |
| P03 | RC features visible | vision over scrolled menu shots: chests, daily ad chest, BP season 9, quests, offers, mastery | 60 |
| P04 | shop read-only | vision: gem tiles, no FIRST PURCHASE ribbon (flag off), prices or N/A, game not blocked by the store | 60 |
| P05 | one full Ranked match on 1.0.4-prod | FIGHT at harvested coordinates, a frame every 20 s, vision: lobby, fights, result with place; process alive | 600-900 |
| P06 | rewards arrive | vision: Last Game panel, numbers changed as the result said | 60 |
| P07 | relaunch keeps progress | force-stop, launch; vision: same numbers, no tutorial | 90 |
| P08 | no crash / ANR | `logcat -b crash` has no game line; no `ANR in` | 30 |

**T5 upgrade**: U01 rc1 to rc2 on production (`install -r`: Success; firstInstallTime same, lastUpdateTime changed, versionName 1.0.4; vision: same nickname, coins, gems, hero levels; no tutorial). T0-02 covers dev 15dec-6 to 16dec-7. U03 store 1.0.3 to rc2: BLOCKED (no store APK; a Play install is signed with the Play app-signing key, so `install -r` of rc2 fails with UPDATE_INCOMPATIBLE: only the internal testing track proves this path).

## Coverage matrix

| ticket / change | scenarios |
|---|---|
| T10 match start, KeyNotFound | S01, S08, T2-01, TP8 |
| T11 / T12 upgrade all, stats | M08 |
| T13 Observe | C05, P4, TP7 |
| T14 styles | M03, M04, M05 |
| T15 / T27 emoji size, tray | C07 |
| T16 human emoji (not fixed) | TP3 (informative) |
| T18 result over own arena | C04, C06, P4 |
| T19 inventory redraw | M07 |
| T20 match end while away | S13 |
| T21 gem first-purchase bonus (flag off in prod) | M18 (tiles), P04 (ribbon absent) |
| T22 Blood Pact | C03 |
| T23 cover | S03 |
| T24 spheres | C02, S09 |
| T25 bot emoji reply | C08 |
| T26 Lifeline error (known) | S13 allows it, listed as known |
| T28 six-digit gold (known) | L04 shot, listed as known |
| reconnect M1-M5, tiers, menu block, RC codes | S02-S14, C09, P2, TP4-TP6 |
| ads not over the block (e267fd9ef) | S08 |
| ranked result, rewards while away (399ad9c63, c821b2cc0) | S10, S13, P06 |
| tutorial with gacha (a11d880e2), auto-enrol | T0-04, M17 |
| elimination with free choice open (273c59706) | C04 |
| store-failure resilience (6673a46ee) | P04 (emulator has no prices) |
| Google sign-in (3432fe6d7) | C11, T0-04 (flag absent), T3 |
| flags: BattlePassRotation M12 P03 · Fairness S01 · HeroFastPurchase M09 · HeroGacha M01 M07 T0-04 P03 · daily_ad_chest M14 P03 · HeroGachaRegion M16 M17 · HeroLevel M08 · HeroMastery M15 S10 P03 · HeroOffers M11 P03 · HeroShardShop M10 · HeroStyle M03-M06 · Quests M13 S10 P03 | |

**Not covered, and why**: T17 and T29 (open, not in 1.0.4; T29 thousands separators is cosmetic); real purchases and ads (no payments anywhere, ads show "N/A" on emulators); stall detector 46924c881 and empty-match finalize ecc47406b server-side only (seen indirectly in S13 / S12); store 1.0.3 upgrade (U03 BLOCKED, see T5); prod reconnect (no bridge on prod, dev covers the same code); iOS; real low-end hardware (emulator size/density only); store_markers_enabled (server-side, off); mastery devCheats (off).

## Anti-skip rules

1. `results.json` holds one object per scenario of `scenarios.json`: `id, status (PASS|FAIL|BLOCKED|NOT_RUN), started, ended, attempts[], evidence[], build_sha256, device, server_version, note, blocked_reason`. The header has `builds{dev,prod,rc1,prev_dev: sha256}`.
2. A scenario without every evidence kind it lists is NOT_RUN, whatever its status says (the validator demotes it).
3. Totals must add up to the scenario count; unknown or doubled ids make the run invalid.
4. BLOCKED needs `blocked_reason`; NOT_RUN needs a note.
5. No hidden retries: every attempt is in `attempts` with its own status. Allowed retries: one NEED_MATCH requeue, one infra retry (Edgegap/adb timeout). Anything else is a new run.
6. Vision scenarios pass only with `verdict.json` saying `pass: true` plus what was seen (`run_lanes.py verdict`). A vision pass never overrides a machine FAIL.
7. `build_sha256` must equal the header hash of the lane's build; server scenarios must record the server version and endpoint.
8. The worker sends the validator's screen as the report, not its own summary.

## How to be fast

- Five lanes in parallel, one worker: `run_lanes.py` runs a thread per emulator; nothing is tapped by hand on dev.
- Never by hand: matches, shop actions, reconnects (net/kill/home are step verbs), account resets (raw `account`), screenshots (`shot`), log reading (`logged:`, log gate).
- Probe waits, not sleeps: `wait phase:…`, `wait v:round>$RD`, `wait offline>=10`, `wait v:loading=false` (dump field; the old `sleep 3` "loading not waitable" is gone). Sleeps remain only where nothing is observable: the OS Google sheet (A6), the app restart after wipe_session (driver pings), release-build frames on L5.
- Single Player at x8 plus `Skip State` in every phase (C01-C10): a match to KO in about 60 s.
- Stop rule: T0 failures stop the lane at once; T0-01 stops the run.
- Known flaky steps and the fix here: (1) smoke_15dec `sp_advance_to_artifact` raced the phase change and bought a card: `sp_skip` waits for `phase`/`round` to change before the next action; (2) `sp_ko_step` tapped Fight behind the result: `sp_ko` stops on `result:on`; (3) D2 depended on D1 via `fail`: rows are self-sufficient (C05 makes its own KO; server rows say NEED_MATCH and the driver requeues); (4) `sleep 0.4` cheat-panel taps: the bridge `cheat` verb, no panel; (5) Edgegap GroupUp timeout: one recorded infra retry; (6) two_players T8 `OperationCanceledException` from `LinkAvailabilityChecker.IsLinkAvailable` (MenuNavigationPresenter.cs:85 logs every exception as Error on menu teardown): allowed in relaunch rows (`allow_error The operation was canceled`) and filed as KNOWN-1; two_players.py itself still fails T8 on it, so TP8 FAIL with that line only = known issue, fix = ignore OperationCanceledException; (7) accidental matchmaking merges: a global queue lock.

## Speed

Server-authoritative: the client cannot speed up a dev-server match; the server owns the clock.
- **Works today, Single Player**: `cheat "X 8"` (TimerCheat, max preset) + `cheat "Skip State"` per phase. The match server runs on the phone, so x8 applies to the simulation; Skip State zeroes the state timers. Net effect about x20 or more for a whole SP match (shop phases cost 0 s). Used by all C rows.
- **Works today, dev server, no code change**: the dedicated server reads env `MATCH_TIME_SCALE` and `BATTLE_TIME_SCALE` (EdgegapDedicatedServerProcessor.cs:28-29, 166-167, ResolveTimeScale), applies them in BattleInitializer.cs:137-139 through `MatchTimeScaleService.SetTimeScales`, syncs them to clients via BattleStateHolder SyncVars, and both sides set `Time.timeScale`. Setting them on the `0.5.0-dev` app version in the Edgegap console gives the factor to every dev match (a console change: studio-ee does it, not the Mac). Limits: hero pick (CharacterSelection), queue and lobby stay real time (IsMatchTimeScaleActive); Unity `maximumDeltaTime` 0.333 caps the factor to about 0.333 x server fps (x20 needs the server above 60 fps); EmptyMatchMonitor uses real time (shorten with `-emptyMatchGrace 30 -emptyMatchLinger 10` on the dev deployment). It is global: all dev matches, including the x1 rows, get it.
- **x20 per match (needs code, for a builder)**: a dev-only `DevMatchTimeScale` server RPC honoured only when `ApiKeys.TryGetEnvironment` is development and the server env `DEV_ALLOW_TIME_SCALE=1`, clamped 0.25-20, raising `Time.maximumDeltaTime` to keep the frame step; a bridge command `timescale N` that sends it from the client in a match and a `timescale` verb in main.rs. Files: MatchTimeScaleService.cs (or a new DevMatchTimeScale class), GameModeInstaller.cs (registration), EdgegapDedicatedServerProcessor.cs (env gate), DeviceBridgeCommands.cs, Tools/devbridge/src/main.rs + README. Risks: physics at x20 runs about 20 FixedUpdates a frame (tunnelling, CPU spikes on a small server); animation events can be skipped; client-side timeouts and reconnect windows count real time, so reconnect tiers would fire at different game moments; ad and lifeline timers. Production can never enable it (environment check plus env var plus DEVELOPMENT client).
- **Must stay x1**: every reconnect, background and network row (S02-S09, S11-S14, P2, TP4-TP6), rewards (S10, S13), and the production match P05 (one full real-speed match on 1.0.4-prod).

## Lanes (five emulators, one worker)

| lane | serial / host port | build | sequence (scenarios.json `lanes`) | est. min |
|---|---|---|---|---|
| L1 | emulator-5554 / 47800 | dev (over 15dec-6) | T0-02, BOOT, NEWP, LOBBY4, S02-S08, S10, C01-C11 | 32 |
| L2 | emulator-5556 / 47801 | dev | BOOT, NEWP, LOBBY4, S12, M17, M00-M16, S14, S09, S11 | 30 |
| L3 | emulator-5558 / 47802 | dev | BOOT, NEWP, LOBBY4, P2, P4 (host), TP1-8 (A), S01, S13 | 36 |
| L4 | emulator-5560 / 47803 | dev (Play image) | BOOT, NEWP, LOBBY4, P2, P4 (guest), TP1-8 (B), L02-L04, T3 | 32 (+15 with T3) |
| L5 | emulator-5562 | prod rc1 then rc2 | T0-05, U01, P02-P08, U03 | 26 |

- **Accounts**: every dev lane gets a fresh anonymous UGS player through `account wipe_session` (signs out, clears player prefs, restarts as a new guest). The driver reads each lane's player id from logcat and fails T0-04 if two lanes share one (cloned AVD data would do that and lanes would steal each other's seats). L5 keeps its own production account in the rc1 snapshot.
- **Same match on purpose or not**: the matchmaker opens up from 8 players to 1 between 30 and 90 s (EdgegapMatchmakerConfig.json), so lanes queueing within about a minute of each other land together. The driver holds one queue lock: solo queues never overlap; LOBBY4 and the pair rows queue under one lock on purpose (4 humans + bots). Prod is on a different server version, so L5 never meets dev lanes.
- **Emulator settings (Mac, 64 GB)**: arm64-v8a images, API 34, 1080x2400 420 dpi for every AVD (taps harvested on L1 fit L5); L4 and L5 on Google Play images (T3, U03), the rest Google APIs. 4 GB RAM and 2 cores each (5 x 4 = 20 GB), `-gpu host`, `-no-audio`, `-no-boot-anim`, `-port 5554/5556/5558/5560/5562` (adb serials follow), dev lanes `-no-snapshot-save`, L5 boots its snapshot `ag_prod_rc1_base` read-only. Windows stay visible; the worker starts them with `nohup` from its shell and never raises them; adb input needs no focus. Host ports 47800-47804 via `adb forward` (main.rs `--port`).
- **Wall clock**: 5 lanes: full suite about 36 min (L3), release gate about 26 min (L5's real-speed match bounds it). 2 lanes (two dev lanes, prod after): about 85 min.

## Bridge gaps (smallest addition each)

1. `account` has no step or CLI verb (DeviceBridgeAccount.cs handles it, main.rs does not): add `account state|reset_first_launch|wipe_session` to main.rs and a condition `account:FIELD=VALUE`. Today the driver sends it raw.
2. No server version on the client: log the Edgegap app version or a server build id in the match join line; today the endpoint is the proxy.
3. No per-match time scale on dev servers: see Speed.
4. No shell verb for `wm size`/density: add `adb shell` passthrough or a `screen WxH DPI` verb (driver does it today).
5. Release builds have no probes: a production `logcat` line on match end with place and rewards (LogToUnity is 0) would replace the P05/P06 vision checks.
6. `gacha` passes on "refused": make the step fail on a refused answer (scripts add `expect notlogged:refused:`).
7. `expect !A & B` negates one condition only: multi-condition negation would shorten S14.
8. The Google sheet is outside Unity: no probe for it (A6 sleeps 2 s).

## Known issues to report, not to fail the run on

KNOWN-1 LinkAvailabilityChecker OperationCanceledException logged as Error on menu teardown (TP8). T26 Lifeline Error at match end (S13 allows it). T28 six-digit gold wraps. T29 no thousands separators. Dev builds report version 1.0.3.
