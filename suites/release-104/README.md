# Auto Gladiators 1.0.4 release suite (read TEST_PLAN.md first)
Needs: adb, Python 3.8+, devbridge built from Tools/devbridge (`cargo build --release`), two_players.py, five AVDs as in TEST_PLAN "Lanes", builds.json with path + published sha256 of dev, prod, rc1, prev_dev.
Schedule without devices: `python3 run_lanes.py plan`
Full run (T0, T1, T2, T4, T5 in parallel): `python3 run_lanes.py run --builds builds.json --out ~/qa/104 --ok-pre T0-02,T0-05`
One tier or a few ids: add `--only T1-C01,T1-C02` or `--lanes L5` (T4/T5 production gate alone).
T3 once account_google_link is on: `--lanes L4 --only T3-A1,...,T3-A8 --unblock T3`; R1-R7 by hand, then `verdict`.
Vision scenarios (L5, loc rows): look at the shots, then `python3 run_lanes.py verdict --out ~/qa/104 T4-P05 pass "what you saw"`.
Long prod match: `touch ~/qa/104/T4-P05/STOP` once the result screen is in `latest.png`.
Judge: `python3 validate_results.py scenarios.json ~/qa/104/results.json` (exit 0 = gate met, 1 = not met, 2 = invalid results).
Single step file by hand: `devbridge --adb --serial emulator-5554 run t1_core.steps --rows C01 --out out --report r.json`.
