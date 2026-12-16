#!/usr/bin/env python3
"""run_lanes.py: one worker drives up to five Android emulators through the 1.0.4 release suite (TEST_PLAN.md).

Python 3.8+ standard library, adb on PATH, and the devbridge CLI (Tools/devbridge, `cargo build --release`) for the
step files. No model in the loop: the scripts wait on game probes; the worker only reads the summary at the end and
gives the vision verdicts the plan asks for.

  python3 run_lanes.py run --plan scenarios.json --builds builds.json --out ~/qa/104 [--lanes L1,L2] [--only IDS]
                           [--ok-pre T0-02,T0-05] [--unblock T3] [--devbridge PATH] [--two-players PATH]
  python3 run_lanes.py verdict --out ~/qa/104 T4-P05 pass "result screen place 6, 11 min 40 s"
  python3 run_lanes.py raw --serial emulator-5556 --port 47801 '{"cmd":"account","action":"state"}'
  python3 run_lanes.py plan --plan scenarios.json          # prints the lane schedule, touches no device

builds.json: {"dev": {"path": ".../ag-16dec-7.apk", "sha256": "<published>"}, "prod": {...rc2}, "rc1": {...},
"prev_dev": {...ag-15dec-6}}. The published hashes come from studio-ee; a mismatch aborts the run (T0-01).

What it does per lane (a thread each): its scenario sequence from scenarios.json, in order. Kinds:
  steps / hybrid  `devbridge --adb --serial S --port P run FILE --rows ROW --report ...` (hybrid adds the raw
                  `account` command before / after and asserts its state fields: DeviceBridgeAccount.cs)
  sync_queue      every lane of the group meets at a barrier; one holds the global queue lock; all run row Q
                  together; same Edgegap endpoint in every lane's logcat = one match (LOBBY4)
  pair            row X of the host and guest scripts started together (barrier), both awaited
  external        two_players.py on the pair (queue lock held until both lanes logged their endpoint)
  driver/vision   production lane (no bridge): adb install, dumpsys, screencap, input tap with coordinates
                  harvested from the dev lane's `clickables`, crash buffer. Vision scenarios wait for `verdict`.
  manual          BLOCKED with its reason unless --unblock names it (T3 real-account steps)
Every attempt is recorded. Only two retries exist: NEED_MATCH (the row found no match: the lane queues one alone under
the lock, then the row runs again) and one infra retry (matchmaker / adb timeouts). Both stay in "attempts".
Stop rule: a T0 failure stops its lane; T0-01 (hashes) failing stops the run.
"""
import argparse
import datetime
import hashlib
import json
import os
import re
import shlex
import socket
import subprocess
import sys
import threading
import time

PACKAGE = "com.dreamcore.autoknights"
ACTIVITY = "com.unity3d.player.UnityPlayerActivity"
DEVICE_PORT = 47800
INFRA = re.compile(r"Request timeout|GroupUp|did not finish in \d+ s|device offline|no answer for|cannot connect to 127", re.I)
RE_PLAYER = re.compile(r"\[AuthenticationProcessor\].*?Player ID:\s*([A-Za-z0-9_-]+)")
RE_ENDPOINT = re.compile(r"Edgegap assignment resolved endpoint:\s*([A-Za-z0-9._-]+:\d+)")
HERE = os.path.dirname(os.path.abspath(__file__))


def now():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds").replace("+00:00", "Z")


def run(cmd, timeout=60, env=None):
    try:
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout, env=env)
        return p.returncode, p.stdout.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        return 124, "timed out after %d s: %s" % (timeout, " ".join(cmd))
    except OSError as e:
        return 127, "%s: %s" % (cmd[0], e)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def mask(pid):
    """Player ids are kept as 4 characters plus a short hash: enough to prove two lanes differ."""
    return None if not pid else pid[:4] + "~" + hashlib.sha256(pid.encode()).hexdigest()[:8]


# =====================================================================================================================
# Results (results.json, written after every scenario)
# =====================================================================================================================

class Results:
    def __init__(self, plan, out, builds):
        self.lock = threading.Lock()
        self.path = os.path.join(out, "results.json")
        self.out = out
        if os.path.isfile(self.path):
            self.doc = json.load(open(self.path, encoding="utf-8"))
        else:
            self.doc = {"suite": plan["suite"], "run_id": time.strftime("%Y%m%d-%H%M%S"), "started": now(), "ended": None,
                        "builds": builds, "lanes": {}, "scenarios": [
                            {"id": s["id"], "status": "NOT_RUN", "note": "not reached", "attempts": [], "evidence": []}
                            for s in plan["scenarios"]]}
        self.by_id = {e["id"]: e for e in self.doc["scenarios"]}

    def get(self, sid):
        return self.by_id[sid]

    def update(self, sid, **fields):
        with self.lock:
            self.by_id[sid].update(fields)
            self.save_locked()

    def save_locked(self):
        counts = {}
        for e in self.doc["scenarios"]:
            counts[e["status"]] = counts.get(e["status"], 0) + 1
        self.doc["totals"] = counts
        tmp = self.path + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(self.doc, f, indent=1, ensure_ascii=False)
        os.replace(tmp, self.path)

    def save(self):
        with self.lock:
            self.save_locked()


# =====================================================================================================================
# One emulator
# =====================================================================================================================

class Lane:
    def __init__(self, name, cfg, out, devbridge):
        self.name, self.serial, self.port, self.build = name, cfg["serial"], cfg["port"], cfg["build"]
        self.dir = os.path.join(out, name)
        os.makedirs(self.dir, exist_ok=True)
        self.devbridge = devbridge
        self.logcat_path = os.path.join(self.dir, "logcat.txt")
        self.logcat = None
        self.endpoint = None
        self.player = None

    def adb(self, *args, timeout=60):
        return run(["adb", "-s", self.serial, *args], timeout)

    def start_logcat(self):
        self.adb("logcat", "-c", timeout=15)
        f = open(self.logcat_path, "ab")
        self.logcat = subprocess.Popen(["adb", "-s", self.serial, "logcat", "-v", "threadtime"], stdout=f, stderr=subprocess.STDOUT)

    def stop_logcat(self):
        if self.logcat:
            self.logcat.terminate()

    def offset(self):
        return os.path.getsize(self.logcat_path) if os.path.isfile(self.logcat_path) else 0

    def log_since(self, off):
        if not os.path.isfile(self.logcat_path):
            return ""
        with open(self.logcat_path, "rb") as f:
            f.seek(off)
            return f.read().decode("utf-8", "replace")

    def excerpt(self, off, dest):
        text = self.log_since(off)
        with open(dest, "w", encoding="utf-8") as f:
            f.write(text)
        m = RE_ENDPOINT.findall(text)
        if m:
            self.endpoint = m[-1]
        p = RE_PLAYER.findall(text)
        if p:
            self.player = p[-1]
        return text

    def device(self):
        _, model = self.adb("shell", "getprop", "ro.product.model", timeout=10)
        _, size = self.adb("shell", "wm", "size", timeout=10)
        return "%s %s %s" % (self.serial, model.strip(), size.strip().split(":")[-1].strip())

    def bridge(self, *args, timeout=900, env=None):
        cmd = [self.devbridge, "--adb", "--serial", self.serial, "--port", str(self.port), *args]
        return run(cmd, timeout, env)

    def raw(self, request, timeout=30.0):
        """One line-JSON request to the game's bridge (DeviceBridgeServer.cs): used for `account`, which the CLI lacks."""
        self.adb("forward", "tcp:%d" % self.port, "tcp:%d" % DEVICE_PORT, timeout=15)
        try:
            with socket.create_connection(("127.0.0.1", self.port), timeout=5) as s:
                s.settimeout(timeout)
                s.sendall((json.dumps(request) + "\n").encode())
                buf = b""
                while not buf.endswith(b"\n"):
                    chunk = s.recv(65536)
                    if not chunk:
                        break
                    buf += chunk
            return json.loads(buf.decode("utf-8", "replace") or "{}")
        except (OSError, ValueError) as e:
            return {"ok": False, "error": str(e)}

    def wait_bridge(self, seconds):
        t0 = time.time()
        while time.time() - t0 < seconds:
            a = self.raw({"cmd": "ping"}, 3)
            if a.get("ok"):
                return True
            time.sleep(1)  # the app is restarting: nothing to wait on but time
        return False

    def shot(self, dest):
        with open(dest, "wb") as f:
            p = subprocess.run(["adb", "-s", self.serial, "exec-out", "screencap", "-p"], stdout=f, timeout=30)
        return p.returncode == 0 and os.path.getsize(dest) > 0

    def tap(self, xy):
        return self.adb("shell", "input", "tap", str(xy[0]), str(xy[1]))[0] == 0

    def alive(self):
        code, out = self.adb("shell", "pidof", PACKAGE, timeout=10)
        return code == 0 and out.strip() != ""

    def launch(self):
        return self.adb("shell", "am", "start", "-n", "%s/%s" % (PACKAGE, ACTIVITY))

    def dismiss_nickname(self):
        st = self.raw({"cmd": "state"}, 5)
        if not st.get("ok"):
            return False
        popups = " ".join(st.get("open", []) if isinstance(st.get("open"), list) else []) + " " + str(st.get("popups", ""))
        if "Nickname Enter View" not in popups:
            return False
        nick = "QA" + self.name + "Play"
        self.bridge("tap", "InputField (TMP)", timeout=15)
        time.sleep(0.5)
        self.adb("shell", "input", "text", nick, timeout=15)
        time.sleep(0.5)
        self.adb("shell", "input", "keyevent", "66", timeout=15)
        time.sleep(0.5)
        self.bridge("tap", "Confirm Button", timeout=15)
        time.sleep(1.0)
        return True


# =====================================================================================================================
# Runner
# =====================================================================================================================

class Runner:
    def __init__(self, args, plan, builds):
        self.args, self.plan = args, plan
        self.scen = {s["id"]: s for s in plan["scenarios"]}
        self.out = os.path.abspath(args.out)
        os.makedirs(self.out, exist_ok=True)
        self.results = Results(plan, self.out, builds)
        self.builds = builds
        wanted = set(args.lanes.split(",")) if args.lanes else set(plan["lanes"])
        self.lanes = {n: Lane(n, c, self.out, args.devbridge) for n, c in plan["lanes"].items() if n in wanted}
        self.queue_lock = threading.Lock()
        self.barriers, self.shared = {}, {}
        self.bl = threading.Lock()
        self.abort = threading.Event()
        self.stopped = set()
        self.coords = {}
        self.only = set(args.only.split(",")) if args.only else None
        self.ok_pre = set((args.ok_pre or "").split(","))
        self.unblock = set((args.unblock or "").split(","))

    # ---- helpers ----------------------------------------------------------------------------------------------------
    def barrier(self, key, parties):
        with self.bl:
            if key not in self.barriers:
                self.barriers[key] = threading.Barrier(parties, timeout=self.args.barrier_s)
                self.shared[key] = {}
            return self.barriers[key], self.shared[key]

    def sdir(self, sid, n=None):
        d = os.path.join(self.out, sid if n is None else os.path.join(sid, "attempt%d" % n))
        os.makedirs(d, exist_ok=True)
        return d

    def rel(self, path):
        return os.path.relpath(path, self.out)

    def build_sha(self, s, lane):
        b = s.get("build") or (lane.build if lane else None)
        return (self.builds.get(b) or {}).get("sha256")

    def server_version(self, s, lane):
        if not s.get("needs_server") or lane is None:
            return None
        ver = self.plan["builds"]["prod" if lane.build == "prod" else "dev"]["server"]
        return "%s (matchmaker profile Ranked)%s" % (ver, " @ " + lane.endpoint if lane.endpoint else " (endpoint not logged)")

    def finish(self, sid, lane, status, attempts, evidence, note="", blocked_reason=None, extra=None):
        s = self.scen[sid]
        fields = {"status": status, "attempts": attempts, "evidence": sorted(set(evidence)), "note": note,
                  "started": attempts[0]["started"] if attempts else now(), "ended": now(),
                  "build_sha256": self.build_sha(s, lane), "device": lane.device() if lane else "all lanes",
                  "server_version": self.server_version(s, lane)}
        if blocked_reason:
            fields["blocked_reason"] = blocked_reason
        if extra:
            fields.update(extra)
        self.results.update(sid, **fields)
        print("[%s] %-10s %-8s %s" % (lane.name if lane else "ALL", sid, status, note[:110]), flush=True)
        if status == "FAIL" and s["tier"] == "T0":
            if s.get("stop") == "run":
                self.abort.set()
            elif lane:
                self.stopped.add(lane.name)

    def parties(self, s):
        return len([x for x in s["lanes"] if x in self.lanes]) if s["kind"] == "sync_queue" else 2

    def skip(self, sid, lane, status, reason):
        s = self.scen[sid]
        if s["kind"] in ("sync_queue", "pair", "external"):
            bar, _ = self.barrier(sid, self.parties(s))
            bar.abort()  # the other lanes of the group must not wait for this one
        self.results.update(sid, status=status, note=reason, blocked_reason=reason if status == "BLOCKED" else None)
        print("[%s] %-10s %-8s %s" % (lane.name if lane else "ALL", sid, status, reason[:110]), flush=True)

    def collect(self, d):
        files = []
        for base, _, names in os.walk(d):
            for n in names:
                files.append(self.rel(os.path.join(base, n)))
        return files

    # ---- devbridge rows ---------------------------------------------------------------------------------------------
    def run_row(self, lane, script, row, d, env_extra=None):
        """One row of a step file: (status PASS|FAIL|NOT_RUN, note, report row)."""
        os.makedirs(d, exist_ok=True)
        env = dict(os.environ)
        for k, v in (env_extra or {}).items():
            env[k] = self.expand(v)
        report = os.path.join(d, "report.json")
        code, out = lane.bridge("run", os.path.join(self.args.steps_dir, script), "--rows", row, "--out", d, "--report", report, env=env)
        with open(os.path.join(d, "runner_stdout.txt"), "w", encoding="utf-8") as f:
            f.write(out)
        try:
            rep = json.load(open(report, encoding="utf-8"))
            r = rep["rows"][0]
        except (OSError, ValueError, KeyError, IndexError):
            return "FAIL", "no report from devbridge (exit %d): %s" % (code, out.strip()[-300:]), {}
        with open(os.path.join(d, "dumps.json"), "w", encoding="utf-8") as f:
            json.dump(r.get("dumps", []), f, indent=1)
        with open(os.path.join(d, "assertions.json"), "w", encoding="utf-8") as f:
            json.dump(r.get("assertions", []), f, indent=1)
        st = {"PASS": "PASS", "FAIL": "FAIL"}.get(r.get("status"), "NOT_RUN")
        return st, r.get("note", ""), r

    def expand(self, v):
        if isinstance(v, str) and v.startswith("$"):
            key = {"$DEV_APK": "dev", "$PROD_APK": "prod", "$RC1_APK": "rc1", "$PREV_DEV_APK": "prev_dev"}.get(v)
            return (self.builds.get(key) or {}).get("path", v) if key else v
        return v

    def queue_solo(self, lane, d):
        with self.queue_lock:
            off = lane.offset()
            st, note, _ = self.run_row(lane, "t1_server.steps", "Q", d)
            lane.excerpt(off, os.path.join(d, "queue_logcat.txt"))
        return st == "PASS", note

    def account(self, lane, action, d, tag):
        a = lane.raw({"cmd": "account", "action": action}, 30)
        with open(os.path.join(d, "%s_state.json" % tag), "w", encoding="utf-8") as f:
            json.dump(a, f, indent=1)
        if action == "wipe_session":
            time.sleep(2)  # the app restarts ~0.5 s after its answer (DeviceBridgeAccount.RestartSoon)
            lane.wait_bridge(120)
        return a

    def do_steps(self, sid, lane, s):
        prior = list(self.results.get(sid).get("attempts") or [])
        attempts, evidence, note = prior, [], ""
        n, need_match_done, infra_done = len(prior), False, False
        while True:
            n += 1
            d = self.sdir(sid, n)
            a = {"n": n, "started": now()}
            off = lane.offset()
            for cmd in s.get("pre_adb", []):
                lane.adb(*shlex.split(cmd))
            if s.get("fn_post") == "same_player" and n == 1:
                lane.bridge("launch", timeout=150)
                t_end = time.time() + 90
                while time.time() < t_end and not RE_PLAYER.search(lane.log_since(off)):
                    time.sleep(2)  # the old build signs in; its player id appears in the logcat
                lane.excerpt(off, os.path.join(d, "before_logcat.txt"))
                self.shared.setdefault("players_before", {})[lane.name] = lane.player
                off = lane.offset()
            if s.get("install"):
                code, out = lane.bridge("install", self.expand(s["install"]), timeout=600)
                if code != 0:
                    a.update(ended=now(), status="FAIL", note="install: " + out[-200:])
                    attempts.append(a)
                    return self.finish(sid, lane, "FAIL", attempts, self.collect(self.sdir(sid)), a["note"])
            if s.get("pre_steps_lang"):
                lane.bridge("lang", s["pre_steps_lang"], timeout=60)
            for action in s.get("pre_account", []):
                ans = self.account(lane, action, d, "pre_" + action)
                if not ans.get("ok"):
                    note = "account %s failed: %s" % (action, ans.get("error"))
            nick_stop = threading.Event()
            nick_thread = None
            if s.get("row") in ("UPG", "BOOT", "NEWP", "A1", "A6", "A8"):
                def _watch_nick():
                    while not nick_stop.wait(1.0):
                        try:
                            lane.dismiss_nickname()
                        except Exception:
                            pass
                nick_thread = threading.Thread(target=_watch_nick, daemon=True)
                nick_thread.start()
            try:
                st, note, _ = self.run_row(lane, s["script"], s["row"], d, s.get("env"))
            finally:
                nick_stop.set()
                if nick_thread:
                    nick_thread.join(timeout=5)
            for cmd in s.get("post_adb", []):
                lane.adb(*shlex.split(cmd))
            lane.excerpt(off, os.path.join(d, "logcat.txt"))
            if st == "PASS" and (s.get("post_account") or "state" in s.get("evidence", [])):
                ans = self.account(lane, "state", d, "post")
                bad = ["%s=%r (want %r)" % (k, ans.get(k), v) for k, v in (s.get("post_account") or {}).items() if ans.get(k) != v]
                if bad:
                    st, note = "FAIL", "account state: " + "; ".join(bad)
            if st == "PASS" and s.get("fn_post"):
                ok, why = getattr(self, "post_" + s["fn_post"])(lane, d)
                if not ok:
                    st, note = "FAIL", why
            if st == "PASS" and s.get("harvest"):
                self.harvest(lane, s["harvest"], d)
            a.update(ended=now(), status=st, note=note)
            attempts.append(a)
            if st != "PASS" and "NEED_MATCH" in note and not need_match_done:
                need_match_done = True
                if s.get("on_need_match") == "solo_queue":
                    a["status"] = "RETRY_NEED_MATCH"
                    ok, qnote = self.queue_solo(lane, self.sdir(sid, n) + "_queue")
                    if ok:
                        continue
                    note = "NEED_MATCH and the solo queue failed: " + qnote
                elif s.get("on_need_match") == "blocked":
                    a["status"] = "BLOCKED"
                    return self.finish(sid, lane, "BLOCKED", attempts, self.collect(self.sdir(sid)), note,
                                       blocked_reason="the pair lost its shared match (eliminated or ended): rerun T2-01 first")
            if st == "FAIL" and INFRA.search(note or "") and not infra_done:
                infra_done = True
                a["status"] = "RETRY_INFRA"
                continue
            break
        attempts[-1]["status"] = st
        return self.finish(sid, lane, st, attempts, self.collect(self.sdir(sid)), note)

    # ---- post checks ------------------------------------------------------------------------------------------------
    def post_same_player(self, lane, d):
        before = self.shared.get("players_before", {}).get(lane.name)
        after = lane.player
        with open(os.path.join(d, "player_ids.json"), "w") as f:
            json.dump({"before": mask(before), "after": mask(after)}, f)
        if not after:
            return False, "no player id in the logcat after the update install"
        if before and before != after:
            return False, "player changed by the update install"
        return True, ""

    def post_distinct_player(self, lane, d):
        with self.bl:
            seen = self.shared.setdefault("players", {})
            seen[lane.name] = lane.player
            other = {k: v for k, v in seen.items() if k != lane.name}
        with open(os.path.join(d, "player_ids.json"), "w") as f:
            json.dump({k: mask(v) for k, v in seen.items()}, f)
        if not lane.player:
            return False, "no new player id logged after wipe_session"
        dup = [k for k, v in other.items() if v == lane.player]
        return (not dup), ("same UGS player as %s: lanes would take over each other's seats (RC-04)" % ",".join(dup) if dup else "")

    def harvest(self, lane, what, d):
        """Screen centres of the visible clickables (DeviceBridgeCommands.Clickables; rects are top-left pixels, the same
        space as `adb shell input tap`). The production lane (same AVD profile) taps there: it has no bridge."""
        a = lane.raw({"cmd": "clickables"}, 15)
        for it in a.get("clickables", []):
            x, y, w, h = it["rect"]
            centre = [x + w // 2, y + h // 2]
            for key in (it.get("label"), it.get("path", "").split("/")[-1]):
                if key:
                    self.coords.setdefault(what, {})[key] = centre
        with open(os.path.join(self.out, "coords.json"), "w", encoding="utf-8") as f:
            json.dump(self.coords, f, indent=1, ensure_ascii=False)

    # ---- group kinds ------------------------------------------------------------------------------------------------
    def do_sync_queue(self, sid, lane, s):
        group = [x for x in s["lanes"] if x in self.lanes]
        bar, shared = self.barrier(sid, len(group))
        d = self.sdir(sid)
        a = {"n": 1, "started": now()}
        try:
            if bar.wait() == 0:
                self.queue_lock.acquire()
                shared["locked"] = True
            bar.wait()
            off = lane.offset()
            st, note, row = self.run_row(lane, s["script"], s["row"], os.path.join(d, lane.name))
            lane.excerpt(off, os.path.join(d, lane.name, "logcat.txt"))
            seat = (row.get("dumps") or [{}])[-1].get("seat")
            shared[lane.name] = {"status": st, "note": note, "endpoint": lane.endpoint, "seat": seat}
            last = bar.wait() == 0
        except threading.BrokenBarrierError:
            shared[lane.name] = {"status": "FAIL", "note": "barrier broken (a lane of the group did not arrive)"}
            last = True
        finally:
            with self.bl:
                if shared.pop("locked", False):
                    self.queue_lock.release()
        if last:
            lanes = {k: v for k, v in shared.items() if k in group}
            eps = {v.get("endpoint") for v in lanes.values()}
            seats = [v.get("seat") for v in lanes.values()]
            ok = all(v.get("status") == "PASS" for v in lanes.values()) and len(lanes) == len(group) and len(eps) == 1 and None not in eps \
                and len(set(seats)) == len(seats)
            with open(os.path.join(d, "lobby.json"), "w") as f:
                json.dump(lanes, f, indent=1)
            prior = list(self.results.get(sid).get("attempts") or [])
            a["n"] = len(prior) + 1
            a.update(ended=now(), status="PASS" if ok else "FAIL")
            note = "" if ok else "lanes %s" % json.dumps(lanes)[:300]
            self.finish(sid, lane, a["status"], prior + [a], self.collect(d), note)
        try:
            bar.wait()
        except threading.BrokenBarrierError:
            pass

    def do_pair(self, sid, lane, s):
        role = "host" if lane.name == s["host"] else "guest"
        bar, shared = self.barrier(sid, 2)
        d = self.sdir(sid)
        a = {"n": 1, "started": now()}
        try:
            bar.wait()
            off = lane.offset()
            st, note, _ = self.run_row(lane, s[role + "_script"], s["row"], os.path.join(d, role))
            lane.excerpt(off, os.path.join(d, role, "logcat.txt"))
            shared[role] = {"status": st, "note": note, "endpoint": lane.endpoint}
            last = bar.wait() == 0
        except threading.BrokenBarrierError:
            shared[role] = {"status": "FAIL", "note": "pair barrier broken"}
            last = True
        if last:
            h, g = shared.get("host", {}), shared.get("guest", {})
            if "NEED_MATCH" in (h.get("note", "") + g.get("note", "")):
                a.update(ended=now(), status="BLOCKED")
                self.finish(sid, lane, "BLOCKED", [a], self.collect(d), "NEED_MATCH",
                            blocked_reason="the pair is no longer in one match (eliminated or ended)")
            else:
                ok = h.get("status") == "PASS" and g.get("status") == "PASS" and h.get("endpoint") and h.get("endpoint") == g.get("endpoint")
                a.update(ended=now(), status="PASS" if ok else "FAIL")
                self.finish(sid, lane, a["status"], [a], self.collect(d), "" if ok else "host: %s | guest: %s" % (h, g))
        try:
            bar.wait()
        except threading.BrokenBarrierError:
            pass

    def do_external(self, sid, lane, s):
        """two_players.py on L3 (A) + L4 (B); fills every scenario derived from it."""
        bar, shared = self.barrier(sid, 2)
        d = self.sdir(sid)
        try:
            leader = bar.wait() == 0
        except threading.BrokenBarrierError:
            leader = True
        if leader:
            a = {"n": 1, "started": now()}
            ln = {x.name: x for x in self.lanes.values()}
            A = ln.get(s.get("host", "L3"))
            B = ln.get(s.get("guest", "L4"))
            offs = (A.offset(), B.offset())
            cmd = [sys.executable, self.args.two_players, "--serial-a", A.serial, "--serial-b", B.serial, "--port-a", str(A.port),
                   "--port-b", str(B.port), "--out", d, "--devbridge", self.args.devbridge, "--skip-launch",
                   "--external-logcat-a", A.logcat_path, "--external-logcat-b", B.logcat_path]
            self.queue_lock.acquire()
            locked = True
            proc = subprocess.Popen(cmd, stdout=open(os.path.join(d, "two_players_stdout.txt"), "w"), stderr=subprocess.STDOUT)
            t0 = time.time()
            while proc.poll() is None and time.time() - t0 < self.args.tp_deadline:
                if locked and (time.time() - t0 > 240 or (RE_ENDPOINT.search(A.log_since(offs[0])) and RE_ENDPOINT.search(B.log_since(offs[1])))):
                    self.queue_lock.release()
                    locked = False
                time.sleep(2)  # polling a child process and two log files
            if proc.poll() is None:
                proc.terminate()
            if locked:
                self.queue_lock.release()
            A.excerpt(offs[0], os.path.join(d, "emuA_logcat.txt"))
            B.excerpt(offs[1], os.path.join(d, "emuB_logcat.txt"))
            try:
                parts = {r["id"]: r for r in json.load(open(os.path.join(d, "result.json")))["items"]}
            except (OSError, ValueError, KeyError):
                parts = {}
            files = self.collect(d)
            for sc in [x for x in self.plan["scenarios"] if x.get("tool") == "two_players.py"]:
                p = parts.get(sc["part"])
                st = {"PASS": "PASS", "FAIL": "FAIL"}.get((p or {}).get("status"), "NOT_RUN")
                mine = files  # one shared run: every derived scenario cites the whole two_players folder
                att = [dict(a, ended=now(), status=st)]
                if st == "NOT_RUN":
                    self.skip(sc["id"], lane, "NOT_RUN", "two_players.py gave no result for %s" % sc["part"])
                else:
                    self.finish(sc["id"], lane, st, att, mine, (p or {}).get("note", ""))
        try:
            bar.wait()
        except threading.BrokenBarrierError:
            pass

    # ---- production lane (no bridge) --------------------------------------------------------------------------------
    def do_prod(self, sid, lane, s):
        d = self.sdir(sid)
        a = {"n": 1, "started": now()}
        off = lane.offset()
        ok, note = getattr(self, "prod_" + s["fn"].replace("prod_", ""))(lane, d)
        lane.excerpt(off, os.path.join(d, "logcat.txt"))
        a.update(ended=now())
        if not ok:
            a["status"] = "FAIL"
            return self.finish(sid, lane, "FAIL", [a], self.collect(d), note)
        if s["kind"] == "vision":
            a["status"] = "NOT_RUN"
            with open(os.path.join(d, "VISION_TODO.txt"), "w") as f:
                f.write("Look at the shots in this folder and judge: %s\nThen: run_lanes.py verdict --out %s %s pass|fail \"what you saw\"\n" % (s["pass"], self.out, sid))
            self.results.update(sid, status="NOT_RUN", note="machine checks passed; awaiting the vision verdict (VISION_TODO.txt)", attempts=[a],
                                evidence=self.collect(d), started=a["started"], ended=a["ended"], build_sha256=self.build_sha(s, lane),
                                device=lane.device(), server_version=self.server_version(s, lane))
            print("[%s] %-10s %-8s %s" % (lane.name, sid, "VISION?", "see %s/VISION_TODO.txt" % self.rel(d)), flush=True)
            return
        a["status"] = "PASS"
        self.finish(sid, lane, "PASS", [a], self.collect(d), note)

    def no_crash(self, lane):
        _, out = lane.adb("logcat", "-b", "crash", "-d", timeout=20)
        return PACKAGE not in out, out

    def prod_boot(self, lane, d):
        lane.launch()
        for t in (30, 60, 90):
            time.sleep(30)  # no bridge in a release build: the screen is sampled on a clock
            lane.shot(os.path.join(d, "boot_%ds.png" % t))
        ok, crash = self.no_crash(lane)
        return (lane.alive() and ok), ("" if ok else "crash buffer: " + crash[-300:]) if lane.alive() else "process not alive 90 s after launch"

    def package_info(self, lane, path):
        _, out = lane.adb("shell", "dumpsys", "package", PACKAGE, timeout=30)
        keep = [l.strip() for l in out.splitlines() if re.search(r"versionName|versionCode|firstInstallTime|lastUpdateTime|pkgFlags", l)]
        with open(path, "w") as f:
            f.write("\n".join(keep) + "\n")
        return {k: (re.search(k + r"=([^\s]+(?: [^\s]+)?)", out) or [None, None])[1] for k in ("versionName", "firstInstallTime", "lastUpdateTime")}

    def prod_upgrade(self, lane, d):
        lane.launch()
        time.sleep(60)
        lane.shot(os.path.join(d, "before_rc1_menu.png"))
        before = self.package_info(lane, os.path.join(d, "package_before.txt"))
        code, out = lane.adb("install", "-r", "-d", self.builds["prod"]["path"], timeout=900)
        with open(os.path.join(d, "install_output.txt"), "w") as f:
            f.write(out)
        after = self.package_info(lane, os.path.join(d, "package_after.txt"))
        lane.launch()
        time.sleep(75)
        lane.shot(os.path.join(d, "after_rc2_menu.png"))
        problems = []
        if code != 0 or "Success" not in out:
            problems.append("install -r failed: " + out.strip()[-200:])
        if before["firstInstallTime"] != after["firstInstallTime"]:
            problems.append("firstInstallTime changed: a reinstall, not an update")
        if before["lastUpdateTime"] == after["lastUpdateTime"]:
            problems.append("lastUpdateTime unchanged")
        if not (after["versionName"] or "").startswith("1.0.4"):
            problems.append("versionName %s" % after["versionName"])
        return (not problems), "; ".join(problems)

    def prod_indicators(self, lane, d):
        problems = []
        _, out = lane.adb("shell", "run-as", PACKAGE, "id", timeout=15)
        with open(os.path.join(d, "run_as.txt"), "w") as f:
            f.write(out)
        if "not debuggable" not in out:
            problems.append("run-as did not refuse: the build is debuggable")
        a = lane.raw({"cmd": "ping"}, 3)
        with open(os.path.join(d, "bridge_probe.json"), "w") as f:
            json.dump(a, f)
        if a.get("ok"):
            problems.append("a DeviceBridge answered on the production build")
        if "[DeviceBridge] listening" in lane.log_since(0):
            problems.append("logcat shows the DeviceBridge listening")
        lane.shot(os.path.join(d, "menu.png"))
        return (not problems), "; ".join(problems)

    def scroll_shots(self, lane, d, prefix, n=4):
        lane.shot(os.path.join(d, "%s_0.png" % prefix))
        for i in range(1, n):
            lane.adb("shell", "input", "swipe", "540", "1800", "540", "700", "400")
            time.sleep(1.5)  # the scroll settles (no probe on a release build)
            lane.shot(os.path.join(d, "%s_%d.png" % (prefix, i)))
        for _ in range(n):
            lane.adb("shell", "input", "swipe", "540", "700", "540", "1800", "300")
        return True, ""

    def prod_menu_tour(self, lane, d):
        return self.scroll_shots(lane, d, "menu")

    def prod_shop(self, lane, d):
        return self.scroll_shots(lane, d, "shop", 5)

    def prod_match(self, lane, d):
        fight = (self.coords.get("menu") or {}).get("Fight")
        menu_btn = (self.coords.get("result") or {}).get("Menu Button")
        if not fight:
            return False, "no harvested coordinates for Fight (T0-03.L1 harvest): cannot tap on a release build"
        lane.shot(os.path.join(d, "before_match_menu.png"))
        lane.tap(fight)
        t0, i = time.time(), 0
        stop = os.path.join(d, "STOP")
        while time.time() - t0 < self.args.prod_match_s and not os.path.exists(stop):
            time.sleep(20)  # frames for the vision check; the release build has no probe
            i += 1
            lane.shot(os.path.join(d, "frame_%03d.png" % i))
            lane.shot(os.path.join(d, "latest.png"))
            if not lane.alive():
                return False, "the game process died during the match (frame %d)" % i
        with open(os.path.join(d, "duration.txt"), "w") as f:
            f.write("%.0f s, %d frames, stopped by %s\n" % (time.time() - t0, i, "the STOP file" if os.path.exists(stop) else "the time limit"))
        lane.shot(os.path.join(d, "result.png"))
        if menu_btn:
            lane.tap(menu_btn)
            time.sleep(10)
            lane.shot(os.path.join(d, "after_menu.png"))
        return True, ""

    def prod_rewards(self, lane, d):
        return self.scroll_shots(lane, d, "after_match", 4)

    def prod_relaunch(self, lane, d):
        lane.adb("shell", "am", "force-stop", PACKAGE)
        lane.launch()
        time.sleep(75)
        lane.shot(os.path.join(d, "relaunch.png"))
        return lane.alive(), "" if lane.alive() else "not alive after relaunch"

    def prod_crashscan(self, lane, d):
        ok, crash = self.no_crash(lane)
        with open(os.path.join(d, "crash_buffer_logcat.txt"), "w") as f:
            f.write(crash)
        anr = [l for l in lane.log_since(0).splitlines() if "ANR in " + PACKAGE in l]
        lane.shot(os.path.join(d, "final.png"))
        return ok and not anr, ("crash buffer names the game; " if not ok else "") + ("ANR: " + anr[0][:200] if anr else "")

    def do_driver_hashes(self, sid):
        d = self.sdir(sid)
        a = {"n": 1, "started": now()}
        problems, table = [], {}
        for key, b in self.builds.items():
            if not b.get("path") or not os.path.isfile(b["path"]):
                problems.append("%s: no file %s" % (key, b.get("path")))
                continue
            got = sha256(b["path"])
            table[key] = {"file": os.path.basename(b["path"]), "sha256": got, "published": b.get("published_sha256")}
            if not b.get("published_sha256"):
                problems.append("%s: no published sha256 to compare" % key)
            elif got != b["published_sha256"]:
                problems.append("%s: sha256 %s != published %s" % (key, got[:12], b["published_sha256"][:12]))
            b["sha256"] = got
        with open(os.path.join(d, "hashes.json"), "w") as f:
            json.dump(table, f, indent=1)
        self.results.doc["builds"] = {k: {"file": v.get("file"), "sha256": v.get("sha256")} for k, v in table.items()}
        a.update(ended=now(), status="FAIL" if problems else "PASS")
        self.finish(sid, None, a["status"], [a], self.collect(d), "; ".join(problems))

    # ---- lanes ------------------------------------------------------------------------------------------------------
    def execute(self, sid, lane):
        s = self.scen[sid]
        if self.only and sid not in self.only:
            return
        if s.get("derived_from"):
            return
        for dep in s.get("after", []):
            st = self.results.get(dep)["status"]
            if st != "PASS":
                return self.skip(sid, lane, "BLOCKED", "prerequisite %s is %s" % (dep, st))
        if s.get("blocked_until") and sid not in self.unblock and s["tier"] not in self.unblock:
            return self.skip(sid, lane, "BLOCKED", "blocked until: " + s["blocked_until"])
        if s.get("precondition") and sid not in self.ok_pre:
            return self.skip(sid, lane, "BLOCKED", "precondition not confirmed (--ok-pre %s): %s" % (sid, s["precondition"]))
        kind = s["kind"]
        if kind in ("steps", "hybrid"):
            self.do_steps(sid, lane, s)
        elif kind == "sync_queue":
            self.do_sync_queue(sid, lane, s)
        elif kind == "pair":
            self.do_pair(sid, lane, s)
        elif kind == "external":
            self.do_external(sid, lane, s)
        elif kind in ("driver", "vision"):
            self.do_prod(sid, lane, s)
        elif kind == "manual":
            self.skip(sid, lane, "NOT_RUN", "manual scenario: drive it by hand per TEST_PLAN.md and record it with `verdict`")

    def lane_main(self, name):
        lane = self.lanes[name]
        lane.start_logcat()
        try:
            for sid in self.plan["lanes"][name]["sequence"]:
                if self.abort.is_set():
                    self.skip(sid, lane, "NOT_RUN", "run aborted: T0-01 failed")
                elif name in self.stopped:
                    self.skip(sid, lane, "NOT_RUN", "lane stopped by the stop rule (a T0 scenario failed on %s)" % name)
                else:
                    try:
                        self.execute(sid, lane)
                    except Exception as e:  # a driver bug must not hide the remaining scenarios
                        self.skip(sid, lane, "NOT_RUN", "driver error: %s: %s" % (type(e).__name__, e))
        finally:
            lane.stop_logcat()

    def run(self):
        for lane in self.lanes.values():
            code, out = run(["adb", "-s", lane.serial, "get-state"], 15)
            if code != 0 or "device" not in out:
                print("lane %s: %s is not online (%s)" % (lane.name, lane.serial, out.strip()), file=sys.stderr)
                return 2
            self.results.doc["lanes"][lane.name] = {"serial": lane.serial, "port": lane.port, "device": lane.device()}
        if not self.only or "T0-01" in self.only:
            self.do_driver_hashes("T0-01")
        threads = [threading.Thread(target=self.lane_main, args=(n,), name=n) for n in self.lanes]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.results.doc["ended"] = now()
        self.results.save()
        print("results: %s\nvalidate: python3 %s %s %s" % (self.results.path, os.path.join(HERE, "validate_results.py"), self.args.plan, self.results.path))
        return 0


def cmd_verdict(args):
    path = os.path.join(args.out, "results.json")
    doc = json.load(open(path, encoding="utf-8"))
    e = next(x for x in doc["scenarios"] if x["id"] == args.id)
    d = os.path.join(args.out, args.id)
    os.makedirs(d, exist_ok=True)
    v = {"pass": args.verdict == "pass", "observed": args.observed, "at": now()}
    with open(os.path.join(d, "verdict.json"), "w") as f:
        json.dump(v, f, indent=1)
    if e["status"] == "FAIL" and v["pass"]:
        print("machine checks already FAILED %s; a vision pass does not change that" % args.id)
        return 1
    e.setdefault("evidence", []).append(os.path.join(args.id, "verdict.json"))
    e["status"] = "PASS" if v["pass"] else "FAIL"
    if e.get("attempts"):
        e["attempts"][-1]["status"] = e["status"]
    else:
        return print("no attempt recorded for %s: run it first" % args.id) or 1
    e["note"] = ("vision: " + args.observed)[:400]
    tmp = path + ".tmp"
    json.dump(doc, open(tmp, "w", encoding="utf-8"), indent=1, ensure_ascii=False)
    os.replace(tmp, path)
    print("%s -> %s" % (args.id, e["status"]))
    return 0


def cmd_plan(args):
    plan = json.load(open(args.plan, encoding="utf-8"))
    scen = {s["id"]: s for s in plan["scenarios"]}
    for name, lane in plan["lanes"].items():
        total = sum(scen[i]["duration_s"] for i in lane["sequence"])
        print("%s %s (%s, port %d): %d scenarios, about %.0f min" % (name, lane["serial"], lane["build"], lane["port"], len(lane["sequence"]), total / 60))
        print("   " + " ".join(lane["sequence"]))
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("--plan", default=os.path.join(HERE, "scenarios.json"))
    r.add_argument("--builds", required=True, help="builds.json: path and published_sha256 per build (dev, prod, rc1, prev_dev)")
    r.add_argument("--out", required=True)
    r.add_argument("--steps-dir", default=HERE)
    r.add_argument("--devbridge", default=os.path.expanduser("~/AutoGladiators/Tools/devbridge/target/release/devbridge"))
    r.add_argument("--two-players", default=os.path.expanduser("~/AutoGladiators/Tools/devbridge/two_players.py"))
    r.add_argument("--lanes", help="subset, e.g. L1,L2 (default: every lane of the plan)")
    r.add_argument("--only", help="only these scenario ids (the rest stay NOT_RUN)")
    r.add_argument("--ok-pre", help="scenario ids whose precondition the worker confirmed (T0-02, T0-05)")
    r.add_argument("--unblock", help="ids or tiers to run although blocked_until (T3 once the flag is on)")
    r.add_argument("--barrier-s", type=float, default=1500)
    r.add_argument("--tp-deadline", type=float, default=1500)
    r.add_argument("--prod-match-s", type=float, default=1500)
    v = sub.add_parser("verdict")
    v.add_argument("--out", required=True)
    v.add_argument("id")
    v.add_argument("verdict", choices=["pass", "fail"])
    v.add_argument("observed")
    w = sub.add_parser("raw")
    w.add_argument("--serial", required=True)
    w.add_argument("--port", type=int, required=True)
    w.add_argument("request")
    p = sub.add_parser("plan")
    p.add_argument("--plan", default=os.path.join(HERE, "scenarios.json"))
    args = ap.parse_args()
    if args.cmd == "verdict":
        return cmd_verdict(args)
    if args.cmd == "plan":
        return cmd_plan(args)
    if args.cmd == "raw":
        lane = Lane("raw", {"serial": args.serial, "port": args.port, "build": "dev"}, os.path.join(os.getcwd(), ".raw"), "")
        print(json.dumps(lane.raw(json.loads(args.request))))
        return 0
    plan = json.load(open(args.plan, encoding="utf-8"))
    builds = json.load(open(args.builds, encoding="utf-8"))
    for b in builds.values():
        b.setdefault("published_sha256", b.get("sha256"))
        b.setdefault("sha256", b.get("published_sha256"))
    if not os.path.isfile(args.devbridge):
        print("no devbridge binary at %s (cd Tools/devbridge && cargo build --release)" % args.devbridge, file=sys.stderr)
        return 2
    return Runner(args, plan, builds).run()


if __name__ == "__main__":
    sys.exit(main())
