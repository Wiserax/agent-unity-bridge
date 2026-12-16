#!/usr/bin/env python3
"""Checks a 1.0.4 suite run (results.json) against the canonical scenario list (scenarios.json). Python 3 stdlib only.

  python3 validate_results.py scenarios.json RUN/results.json

Rules (TEST_PLAN.md, "Anti-skip rules"):
  - one result object per scenario of scenarios.json, no unknown ids, totals add up to the scenario count;
  - status is PASS, FAIL, BLOCKED or NOT_RUN; BLOCKED needs blocked_reason, NOT_RUN needs a note;
  - PASS and FAIL need started/ended (ISO 8601, ended >= started), every attempt listed (n = 1, 2, ...; the last
    attempt's status is the final status), build_sha256 equal to the run header's hash of the lane's build, a device,
    and every evidence kind the scenario requires as an existing, non-empty file (relative to the results folder);
  - a PASS that lacks its evidence is reported as NOT_RUN (it does not count as a pass);
  - a vision scenario passes only with a verdict file that says "pass": true;
  - server scenarios (needs_server) need server_version.
Exit code: 0 = results valid and every gate scenario PASS; 1 = valid but the release gate is not met; 2 = invalid.
"""
import fnmatch
import json
import os
import sys
from datetime import datetime

STATUSES = ("PASS", "FAIL", "BLOCKED", "NOT_RUN")


def parse_ts(text):
    if not isinstance(text, str) or not text:
        return None
    try:
        return datetime.fromisoformat(text.replace("Z", "+00:00"))
    except ValueError:
        return None


def kind_ok(kind, files, patterns, root, scenario, problems):
    """Is there an existing, non-empty evidence file of this kind? Verdict files must also say pass for a PASS."""
    if kind.startswith("file:"):
        wanted = kind[5:]
        matches = [f for f in files if os.path.basename(f) == wanted]
    else:
        pattern = patterns.get(kind)
        if pattern is None:
            problems.append(f"{scenario}: scenarios.json names an unknown evidence kind '{kind}'")
            return False
        matches = [f for f in files if fnmatch.fnmatch(os.path.basename(f), pattern)]
    good = [f for f in matches if os.path.isfile(os.path.join(root, f)) and os.path.getsize(os.path.join(root, f)) > 0]
    return good


def main():
    if len(sys.argv) != 3:
        print(__doc__)
        return 2
    plan = json.load(open(sys.argv[1], encoding="utf-8"))
    results_path = sys.argv[2]
    root = os.path.dirname(os.path.abspath(results_path))
    try:
        res = json.load(open(results_path, encoding="utf-8"))
    except (OSError, ValueError) as e:
        print(f"INVALID: cannot read {results_path}: {e}")
        return 2

    patterns = plan.get("evidence_kinds", {})
    scen = {s["id"]: s for s in plan["scenarios"]}
    lanes = plan.get("lanes", {})
    header_builds = res.get("builds", {})
    problems = []  # invalid results (exit 2)
    demoted = []   # PASS without evidence, counted as NOT_RUN

    entries = res.get("scenarios")
    if not isinstance(entries, list):
        print("INVALID: results.json has no 'scenarios' list")
        return 2
    seen = {}
    for e in entries:
        sid = e.get("id")
        if sid not in scen:
            problems.append(f"unknown scenario id in results: {sid}")
            continue
        if sid in seen:
            problems.append(f"{sid}: listed twice")
        seen[sid] = e
    for sid in scen:
        if sid not in seen:
            problems.append(f"{sid}: missing from results (every scenario must be listed, NOT_RUN at least)")

    final = {}
    for sid, e in seen.items():
        s = scen[sid]
        st = e.get("status")
        if st not in STATUSES:
            problems.append(f"{sid}: status '{st}' is not one of {', '.join(STATUSES)}")
            continue
        if st == "BLOCKED" and not (e.get("blocked_reason") or "").strip():
            problems.append(f"{sid}: BLOCKED without blocked_reason")
        if st == "NOT_RUN" and not (e.get("note") or e.get("blocked_reason") or "").strip():
            problems.append(f"{sid}: NOT_RUN without a note saying why")
        if st in ("PASS", "FAIL"):
            t0, t1 = parse_ts(e.get("started")), parse_ts(e.get("ended"))
            if t0 is None or t1 is None:
                problems.append(f"{sid}: {st} needs ISO started and ended timestamps")
            elif t1 < t0:
                problems.append(f"{sid}: ended before it started")
            attempts = e.get("attempts") or []
            if not attempts:
                problems.append(f"{sid}: {st} without attempts (every attempt must be recorded)")
            else:
                for i, a in enumerate(attempts, 1):
                    if a.get("n") != i:
                        problems.append(f"{sid}: attempt numbers must run 1..{len(attempts)} (found {a.get('n')} at {i})")
                        break
                    if parse_ts(a.get("started")) is None or parse_ts(a.get("ended")) is None:
                        problems.append(f"{sid}: attempt {i} lacks timestamps")
                if attempts[-1].get("status") != st:
                    problems.append(f"{sid}: last attempt says {attempts[-1].get('status')} but the scenario says {st}")
            lane = s.get("lane", "")
            build = s.get("build") or ("prod" if lane == "L5" else "dev")
            if lane == "ALL":
                build = None
            want_sha = (header_builds.get(build) or {}).get("sha256") if build else None
            if build and not want_sha:
                problems.append(f"{sid}: results header has no sha256 for build '{build}'")
            elif build and e.get("build_sha256") != want_sha:
                problems.append(f"{sid}: build_sha256 {str(e.get('build_sha256'))[:12]} != header {build} {want_sha[:12]}")
            if not (e.get("device") or "").strip():
                problems.append(f"{sid}: no device recorded")
            if s.get("needs_server") and not (e.get("server_version") or "").strip():
                problems.append(f"{sid}: server scenario without server_version")
            files = e.get("evidence") or []
            missing = []
            for kind in s.get("evidence", []):
                good = kind_ok(kind, files, patterns, root, sid, problems)
                if not good:
                    missing.append(kind)
                elif kind == "verdict" and st == "PASS":
                    try:
                        v = json.load(open(os.path.join(root, good[0]), encoding="utf-8"))
                        if v.get("pass") is not True:
                            problems.append(f"{sid}: PASS but the vision verdict does not say pass")
                    except (OSError, ValueError):
                        problems.append(f"{sid}: unreadable verdict file {good[0]}")
            if missing:
                if st == "PASS":
                    demoted.append(f"{sid}: PASS without evidence {', '.join(missing)} -> counted NOT_RUN")
                    st = "NOT_RUN"
                else:
                    problems.append(f"{sid}: FAIL without evidence {', '.join(missing)}")
        final[sid] = st

    counts = {k: sum(1 for v in final.values() if v == k) for k in STATUSES}
    if sum(counts.values()) != len(scen) and not [p for p in problems if "missing from results" in p]:
        problems.append(f"totals {sum(counts.values())} != scenario count {len(scen)}")
    claimed = res.get("totals")
    if isinstance(claimed, dict):
        for k in STATUSES:
            if k in claimed and claimed[k] != sum(1 for e in seen.values() if e.get("status") == k):
                problems.append(f"header totals.{k}={claimed[k]} does not match the entries")

    # ---- one-screen summary
    tiers = sorted({s["tier"] for s in scen.values()})
    print(f"Auto Gladiators 1.0.4 suite: {len(scen)} scenarios, run {res.get('run_id', '?')}")
    for b, v in sorted(header_builds.items()):
        print(f"  build {b:8} sha256 {str(v.get('sha256'))[:16]}  {v.get('file', '')}")
    print(f"  {'tier':5} {'PASS':>5} {'FAIL':>5} {'BLOCK':>6} {'NOTRUN':>7}")
    for t in tiers:
        ids = [i for i in scen if scen[i]["tier"] == t]
        c = [sum(1 for i in ids if final.get(i) == k) for k in STATUSES]
        print(f"  {t:5} {c[0]:5} {c[1]:5} {c[2]:6} {c[3]:7}")
    print(f"  {'all':5} {counts['PASS']:5} {counts['FAIL']:5} {counts['BLOCKED']:6} {counts['NOT_RUN']:7}")
    gate = [i for i in scen if scen[i].get("gate")]
    gate_bad = [i for i in gate if final.get(i) != "PASS"]
    fails = [i for i in scen if final.get(i) == "FAIL"]
    if fails:
        print("  FAIL: " + ", ".join(fails[:20]) + (" ..." if len(fails) > 20 else ""))
    retried = [i for i, e in seen.items() if len(e.get("attempts") or []) > 1]
    if retried:
        print("  more than one attempt: " + ", ".join(f"{i}x{len(seen[i]['attempts'])}" for i in retried[:15]))
    print(f"  release gate: {len(gate) - len(gate_bad)}/{len(gate)} PASS" + ("" if not gate_bad else "; not PASS: " + ", ".join(gate_bad[:15]) + (" ..." if len(gate_bad) > 15 else "")))
    for d in demoted[:10]:
        print("  DEMOTED " + d)
    if problems:
        print(f"INVALID results: {len(problems)} problem(s)")
        for p in problems[:20]:
            print("  - " + p)
        if len(problems) > 20:
            print(f"  ... {len(problems) - 20} more")
        return 2
    print("results valid" + ("; release gate MET" if not gate_bad else "; release gate NOT met"))
    return 0 if not gate_bad else 1


if __name__ == "__main__":
    sys.exit(main())
