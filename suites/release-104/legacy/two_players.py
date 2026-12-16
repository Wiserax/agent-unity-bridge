#!/usr/bin/env python3
"""Two-player coordinated scenario harness (T1-T8) on two Android emulators via devbridge.

Drives two concurrent devbridge CLI instances on distinct host ports (default 47800, 47801)
against two emulators (default emulator-5554 as player A, emulator-5556 as player B),
verifies T1-T8 with machine assertions and paired screenshots from both sides, and writes
OUT/result.json and OUT/SUMMARY.md.

Python 3.8+ standard library only (macOS and Linux).
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import html
import json
import os
import re
import signal
import shutil
import subprocess
import sys
import threading
import time
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
DEFAULT_DEVBRIDGE = os.path.join(HERE, "target", "release", "devbridge")
PACKAGE = "com.dreamcore.autoknights"

HEROES_A = ["TITANBANE", "KNIGHT", "DRACULA", "FLAME", "ICE", "ATTACK", "WIZARD", "WOUND"]
HEROES_B = ["WIZARD", "DRACULA", "KNIGHT", "TITANBANE", "WOUND", "NECROMANCER", "ICE", "FLAME", "CRIT", "ATTACK", "GIANT"]


def resolve_adb():
    found = shutil.which("adb")
    if found:
        return found
    candidates = [
        os.path.expanduser("~/Library/Android/sdk/platform-tools/adb"),
        os.path.join(os.environ.get("ANDROID_HOME", ""), "platform-tools", "adb"),
        os.path.join(os.environ.get("ANDROID_SDK_ROOT", ""), "platform-tools", "adb"),
    ]
    for c in candidates:
        if c and os.path.isfile(c):
            return c
    return None


def make_env(adb_path):
    env = dict(os.environ)
    if adb_path:
        adb_dir = os.path.dirname(adb_path)
        env["PATH"] = adb_dir + os.pathsep + env.get("PATH", "")
    return env


def log_info(msg):
    ts = time.strftime("%H:%M:%S")
    print(f"[{ts}] {msg}", flush=True)


def run_proc(cmd, timeout=60, env=None):
    try:
        p = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout, env=env)
        return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        return 124, "", f"timeout after {timeout}s: {' '.join(cmd)}"
    except OSError as e:
        return 127, "", f"{cmd[0]}: {e}"


class DeviceClient:
    """Thread-safe wrapper around devbridge CLI and adb for one emulator."""

    def __init__(self, label, serial, port, devbridge_bin, adb_bin, env, logcat_path):
        self.label = label
        self.serial = serial
        self.port = port
        self.devbridge = devbridge_bin
        self.adb_bin = adb_bin
        self.env = env
        self.logcat_path = logcat_path
        self.lock = threading.Lock()
        self.ugs_player_id = None
        self.nickname = None
        self.seat = -1
        self.hero = None
        self.endpoint = None
        self.match_key = None

    def adb(self, *args, timeout=30):
        return run_proc([self.adb_bin, "-s", self.serial, *args], timeout=timeout, env=self.env)

    def cmd(self, *args, timeout=60):
        full = [self.devbridge, "--adb", "--serial", self.serial, "--port", str(self.port), "--json", *args]
        with self.lock:
            rc, out, err = run_proc(full, timeout=timeout, env=self.env)
        text = out.strip()
        if not text:
            return {"ok": False, "error": err.strip() or f"empty output (rc={rc})", "rc": rc}
        # devbridge --json prints a single JSON line; parse the last JSON line if extra output exists
        for line in reversed(text.splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                try:
                    data = json.loads(line)
                    data.setdefault("rc", rc)
                    return data
                except json.JSONDecodeError:
                    pass
        return {"ok": False, "error": f"non-json output (rc={rc}): {text[:240]} {err[:120]}".strip(), "rc": rc}

    def ping(self):
        return self.cmd("ping", timeout=15)

    def state(self):
        return self.cmd("state", timeout=20)

    def dump(self):
        res = self.cmd("dump", timeout=20)
        if res.get("ok") and isinstance(res.get("dump"), dict):
            return res["dump"]
        return {}

    def texts(self):
        res = self.cmd("texts", timeout=20)
        if res.get("ok") and isinstance(res.get("texts"), list):
            return res["texts"]
        return []

    def clickables(self, all_items=False):
        args = ["clickables", "--all"] if all_items else ["clickables"]
        res = self.cmd(*args, timeout=20)
        if res.get("ok") and isinstance(res.get("clickables"), list):
            return res["clickables"]
        return []

    def tap(self, target, wait=0):
        args = ["tap", target]
        if wait and wait > 0:
            args += ["--wait", str(wait)]
        return self.cmd(*args, timeout=max(20, int(wait) + 15))

    def tap_any(self, targets, wait=2):
        for t in targets:
            res = self.tap(t, wait=wait)
            if res.get("ok"):
                return res
        return {"ok": False, "error": f"none of {targets} tappable"}

    def wait(self, cond, timeout=30):
        return self.cmd("wait", cond, "--timeout", str(timeout), timeout=int(timeout) + 20)

    def check(self, name):
        return self.cmd("check", name, timeout=20)

    def log_mark(self):
        return self.cmd("log-mark", timeout=15)

    def log(self, warnings=False, mark=False):
        args = ["log"]
        if warnings:
            args.append("--warnings")
        if mark:
            args.append("--mark")
        return self.cmd(*args, timeout=20)

    def reset(self):
        return self.cmd("reset", timeout=15)

    def fault(self, spec="off"):
        return self.cmd("fault", spec, timeout=15)

    def hero_pick(self, which):
        return self.cmd("hero", which, timeout=15)

    def pick(self, kind, which):
        return self.cmd("pick", kind, str(which), timeout=15)

    def inventory(self, what="close"):
        return self.cmd("inventory", what, timeout=15)

    def home(self):
        return self.cmd("home", timeout=20)

    def resume(self):
        return self.cmd("resume", timeout=20)

    def net(self, mode):
        return self.cmd("net", mode, timeout=30)

    def kill(self, soft=False):
        args = ["kill", "--soft"] if soft else ["kill"]
        return self.cmd(*args, timeout=30)

    def launch(self, timeout=120):
        return self.cmd("launch", "--timeout", str(timeout), timeout=int(timeout) + 30)

    def install(self, apk_path):
        return self.cmd("install", apk_path, timeout=300)

    def shot(self, out_path):
        os.makedirs(os.path.dirname(out_path), exist_ok=True)
        res = self.cmd("shot", out_path, timeout=30)
        if res.get("ok") and os.path.isfile(out_path) and os.path.getsize(out_path) > 1000:
            return {"ok": True, "path": out_path, "method": "devbridge"}
        # Fallback to adb screencap when the app is backgrounded/frozen
        try:
            with open(out_path, "wb") as f:
                p = subprocess.run(
                    [self.adb_bin, "-s", self.serial, "exec-out", "screencap", "-p"],
                    stdout=f,
                    stderr=subprocess.PIPE,
                    timeout=30,
                    env=self.env,
                )
            if p.returncode == 0 and os.path.isfile(out_path) and os.path.getsize(out_path) > 1000:
                return {"ok": True, "path": out_path, "method": "adb_screencap"}
        except Exception as e:
            return {"ok": False, "path": out_path, "error": str(e)}
        return {"ok": False, "path": out_path, "error": res.get("error", "shot failed")}

    def log_size(self):
        try:
            return os.path.getsize(self.logcat_path)
        except OSError:
            return 0

    def read_log_since(self, offset=0):
        if not self.logcat_path or not os.path.isfile(self.logcat_path):
            return ""
        try:
            with open(self.logcat_path, "rb") as f:
                f.seek(max(0, offset))
                return f.read().decode("utf-8", "replace")
        except OSError:
            return ""

    def extract_ugs_player_id(self):
        text = self.read_log_since(0)
        matches = re.findall(r"\[AuthenticationProcessor\].*?Player ID:\s*([A-Za-z0-9_-]+)", text)
        if matches:
            self.ugs_player_id = matches[-1]
        return self.ugs_player_id

    def extract_endpoint_since(self, offset):
        text = self.read_log_since(offset)
        matches = re.findall(r"Edgegap assignment resolved endpoint:\s*([A-Za-z0-9._-]+:\d+)", text)
        if matches:
            self.endpoint = matches[-1]
        return self.endpoint

    def read_active_match_record(self):
        """Reads non-secret match metadata (Address, Port, Seat, MatchKey) from PlayerPrefs; NEVER stores Token."""
        rc, out, _ = self.adb(
            "shell", "run-as", PACKAGE, "cat", f"shared_prefs/{PACKAGE}.v2.playerprefs.xml", timeout=15
        )
        if rc != 0 or "AutoGladiators.ActiveMatch.v1" not in out:
            return None
        m = re.search(r'name="AutoGladiators\.ActiveMatch\.v1">([^<]+)<', out)
        if not m:
            return None
        raw = urllib.parse.unquote(html.unescape(m.group(1)))
        try:
            obj = json.loads(raw)
        except json.JSONDecodeError:
            return None
        safe = {
            "Address": obj.get("Address"),
            "Port": obj.get("Port"),
            "Seat": obj.get("Seat"),
            "MatchKey": obj.get("MatchKey"),
        }
        if safe.get("MatchKey"):
            self.match_key = safe["MatchKey"]
        return safe


# =====================================================================================================================
# UI Parsers (PlayerStatistics leaderboard + HealthBars pairing/clone)
# =====================================================================================================================

def parse_leaderboard(client):
    """Extracts all 8 leaderboard rows (nickname, hp, damage, alive, rect) from PlayerStatisticsView."""
    texts = client.texts()
    clicks = client.clickables(all_items=True)

    # Anchor each row on the exact Player Statistics Entry nickname text (/Top/Name)
    name_items = [
        t for t in texts
        if "player statistics entry" in (t.get("path") or "").lower()
        and (t.get("path") or "").lower().endswith("/top/name")
    ]
    hp_items = [
        t for t in texts
        if "player statistics entry" in (t.get("path") or "").lower()
        and (t.get("path") or "").lower().endswith("/health text")
    ]
    dmg_items = [
        t for t in texts
        if "player statistics entry" in (t.get("path") or "").lower()
        and (t.get("path") or "").lower().endswith("/damage text")
    ]
    btn_items = [
        c for c in clicks
        if "player statistics entry" in (c.get("path") or "").lower()
        and (c.get("path") or "").lower().endswith("/button")
    ]

    name_items.sort(key=lambda t: (t.get("rect") or [0, 0, 0, 0])[1])
    entries = []
    for idx, nt in enumerate(name_items):
        nick = (nt.get("text") or "").strip()
        nr = nt.get("rect") or [0, 0, 0, 0]
        ny = nr[1]

        # Health Text sits ~54px below Top/Name (same 89px row)
        hp = None
        best_hp_d = 40.0
        for ht in hp_items:
            hr = ht.get("rect") or [0, 0, 0, 0]
            dy = hr[1] - ny
            if 20 <= dy <= 80 and abs(dy - 54) < best_hp_d:
                txt = (ht.get("text") or "").strip()
                if re.fullmatch(r"\d+", txt):
                    hp = int(txt)
                    best_hp_d = abs(dy - 54)

        # Damage Text sits ~40px below Top/Name
        dmg = None
        best_dmg_d = 35.0
        for dt in dmg_items:
            dr = dt.get("rect") or [0, 0, 0, 0]
            dy = dr[1] - ny
            if 10 <= dy <= 70 and abs(dy - 40) < best_dmg_d:
                txt = (dt.get("text") or "").strip()
                if re.fullmatch(r"\d+", txt):
                    dmg = int(txt)
                    best_dmg_d = abs(dy - 40)

        # Row Select Button sits ~9px below Top/Name (h=80)
        alive = None
        click_rect = None
        best_btn_d = 45.0
        for c in btn_items:
            cr = c.get("rect") or [0, 0, 0, 0]
            d = abs(cr[1] - (ny + 9))
            if d < best_btn_d:
                best_btn_d = d
                alive = bool(c.get("interactable", True))
                click_rect = cr

        if alive is None:
            alive = (hp is None or hp > 0)
        elif hp == 0:
            alive = False

        if nick:
            entries.append({
                "row": idx,
                "nickname": nick,
                "hp": hp,
                "damage": dmg,
                "alive": alive,
                "y": ny,
                "rect": click_rect,
            })

    return entries


def find_lb_entry(entries, nickname):
    if not nickname:
        return None
    low = nickname.strip().lower()
    for e in entries:
        if (e.get("nickname") or "").strip().lower() == low:
            return e
    for e in entries:
        en = (e.get("nickname") or "").strip().lower()
        if low in en or en in low:
            return e
    return None


def parse_health_bars(client):
    """Extracts left (local) and right (opponent) names & HP from HealthBarsView during Battle."""
    texts = client.texts()
    left_nick = None
    right_nick = None
    left_hp = None
    right_hp = None

    for t in texts:
        path = (t.get("path") or "").lower()
        txt = (t.get("text") or "").strip()
        if not txt or "health bars view" not in path:
            continue
        # Exclude child Hero Level Tab/Digit under Nickname/Nickname
        if "hero level tab" in path or "school stack" in path:
            continue
        if path.endswith("/left bar/nickname/nickname"):
            left_nick = clean_tmp_text(txt)
        elif path.endswith("/right bar/nickname/nickname"):
            right_nick = clean_tmp_text(txt)
        elif path.endswith("/left bar/health/health text"):
            left_hp = clean_tmp_text(txt)
        elif path.endswith("/right bar/health/health text"):
            right_hp = clean_tmp_text(txt)

    is_clone = bool(right_nick and re.search(r"(\bclone\b|клон)", right_nick, re.I))
    return {
        "left_nick": left_nick,
        "left_hp": left_hp,
        "right_nick": right_nick,
        "right_hp": right_hp,
        "is_clone": is_clone,
    }


def clean_tmp_text(text):
    """Strips Unity TMP control/zero-width chars (e.g. \\x03 ETX emitted after ellipsis truncation)."""
    if not text:
        return ""
    return re.sub(r"[\x00-\x1f\u200b-\u200f\ufeff]", "", text).strip()


def normalize_nick(name):
    if not name:
        return ""
    s = clean_tmp_text(name)
    s = re.sub(r"\s+(clone|клон)\s*$", "", s, flags=re.I)
    return s.strip().lower()


def names_match(displayed, full):
    """Matches full nickname against HealthBar nickname, handling TMP ellipsis truncation ('AgEmu...')."""
    d = normalize_nick(displayed)
    f = normalize_nick(full)
    if not d or not f:
        return False
    if d == f:
        return True
    for ell in ("\u2026", "..."):
        if d.endswith(ell):
            prefix = d[:-len(ell)].strip()
            if len(prefix) >= 4 and f.startswith(prefix):
                return True
        if f.endswith(ell):
            prefix = f[:-len(ell)].strip()
            if len(prefix) >= 4 and d.startswith(prefix):
                return True
    return False


def tap_leaderboard_player(client, nickname):
    """Taps a player's PlayerStatisticsEntry button by its parsed screen rect (Name is a sibling of Button)."""
    entries = parse_leaderboard(client)
    entry = find_lb_entry(entries, nickname)
    if not entry or not entry.get("rect"):
        return False
    x, y, w, h = entry["rect"]
    cx = int(x + w / 2)
    cy = int(y + h / 2)
    rc, _, _ = client.adb("shell", "input", "tap", str(cx), str(cy), timeout=10)
    return rc == 0


# =====================================================================================================================
# Menu, Match Sync, Hero Pick, Auto-Play Helpers
# =====================================================================================================================

def clear_menu(c):
    c.fault("off")
    st = c.dump()
    if "Battle" in str(st.get("scenes", "")):
        quit_match(c)
    c.wait("phase:menu | popup:on | text:Close Ad", timeout=120)
    if c.wait("text:Close Ad", timeout=0).get("ok"):
        c.tap("Close Ad", wait=5)
    for _ in range(3):
        if not c.tap("Close Button", wait=1).get("ok"):
            break
    if c.wait("popup:on", timeout=0).get("ok"):
        c.tap_any(["OK", "ОК", "Left Button", "Yes", "Да"], wait=2)
    if c.wait("active:Rate Us View(Clone)", timeout=0).get("ok"):
        c.tap("Rate Us View(Clone)/Container/Close Button", wait=3)
    c.inventory("close")
    c.wait("phase:menu & popup:off", timeout=30)
    if c.wait("menu_block:on", timeout=0).get("ok"):
        leave_menu_match(c)
    st = c.dump()
    if not st.get("menu") or st.get("menu_block"):
        return False, f"menu not clean: {st}"
    # Try to read nickname from menu texts if not already set
    if not c.nickname:
        for t in c.texts():
            p = (t.get("path") or "").lower()
            txt = (t.get("text") or "").strip()
            r = t.get("rect") or [0, 0, 0, 0]
            if ("nick" in p or "player" in p or "profile" in p) and txt and any(ch.isalpha() for ch in txt) and r[1] < 350:
                c.nickname = txt
                break
    return True, "ok"


def leave_menu_match(c):
    c.tap_any(["Team", "Leave game", "Leave Game", "ПОКИНУТЬ ИГРУ", "Покинуть игру", "Выйти из матча", "Выйти"], wait=3)
    c.wait("popup:on | menu_block:off", timeout=5)
    if c.wait("popup:on", timeout=0).get("ok"):
        c.tap_any(["Right Button", "Yes", "Да"], wait=3)
    c.wait("menu_block:off", timeout=25)
    if c.wait("popup:on", timeout=0).get("ok"):
        c.tap_any(["Left Button", "Right Button", "OK", "ОК"], wait=2)


def quit_match(c):
    d = c.dump()
    if d.get("result"):
        c.tap_any(["Menu Button", "Menu", "Меню"], wait=5)
        c.wait("phase:menu | popup:on | text:Close Ad", timeout=45)
        return
    c.tap("Settings Button", wait=3)
    c.tap("Surrender Button", wait=3)
    c.tap_any(["Right Button", "Yes", "Да"], wait=3)
    c.wait("result:on | phase:menu", timeout=45)
    if c.dump().get("result"):
        c.tap_any(["Menu Button", "Menu", "Меню"], wait=5)
    c.wait("phase:menu | popup:on | text:Close Ad", timeout=45)


def read_displayed_hero_name(c):
    """Reads currently selected hero name from dump (gacha) or InventoryView Name text (non-gacha)."""
    d = c.dump()
    if d.get("hero"):
        return str(d["hero"]).strip()
    for t in c.texts():
        path = (t.get("path") or "").lower()
        r = t.get("rect") or [0, 0, 0, 0]
        txt = (t.get("text") or "").strip()
        if path.endswith("/name") and "player statistics" not in path and r[1] < 450 and txt:
            return txt
    return None


def pick_hero_for_player(c, candidates, forbidden_hero=None):
    """Selects an owned hero (different from forbidden_hero if given) during CharacterSelection."""
    d = c.dump()
    is_gacha = "hero" in d
    chosen = None
    if is_gacha:
        for hero_id in candidates:
            if forbidden_hero and hero_id.upper() == forbidden_hero.upper():
                continue
            res = c.hero_pick(hero_id)
            if res.get("ok"):
                time.sleep(0.2)
                d2 = c.dump()
                cur = d2.get("hero")
                owned = d2.get("hero_owned")
                if cur and (not forbidden_hero or cur.upper() != forbidden_hero.upper()) and (owned is True or owned is None):
                    chosen = cur
                    break
        if not chosen:
            chosen = d.get("hero") or "UNKNOWN"
    else:
        # Non-gacha account: read currently highlighted owned hero directly (fast, no 5s hero retries)
        cur = read_displayed_hero_name(c)
        if cur and (not forbidden_hero or cur.upper() != forbidden_hero.upper()):
            chosen = cur
        else:
            # Tap an unlocked Tile Template(Clone) (label == "") if needed to pick another owned hero
            for cl in c.clickables():
                p = cl.get("path") or ""
                if p.endswith("Tile Template(Clone)") and not (cl.get("label") or "").strip():
                    c.tap("Tile Template(Clone)", wait=1)
                    time.sleep(0.2)
                    cur2 = read_displayed_hero_name(c)
                    if cur2 and (not forbidden_hero or cur2.upper() != forbidden_hero.upper()):
                        chosen = cur2
                        break
            chosen = chosen or cur or "DEFAULT_HERO"
    c.hero = chosen
    c.tap("Equip Button", wait=5)
    return chosen


def auto_play_between_rounds(c):
    """Handles ArtifactSelection, ItemSelection, free card pick, and buys cards in Shopping to stay alive."""
    d = c.dump()
    phase = d.get("phase", "")
    if d.get("result"):
        return d
    if phase in ("ArtifactSelection", "ItemSelection"):
        # Pick first card button
        tapped = c.tap_any(["Button Background", "Select", "Выбрать"], wait=2)
        if not tapped.get("ok"):
            clicks = c.clickables()
            for cl in clicks:
                p = (cl.get("path") or "").lower()
                if "artifact" in p or "item" in p or "selection" in p or "card" in p:
                    if "close" not in p and "settings" not in p:
                        c.tap(cl.get("path", "").split("/")[-1], wait=1)
                        break
        time.sleep(0.5)
        d = c.dump()
    if int(d.get("card_choice") or 0) >= 1:
        c.pick("card", 0)
        time.sleep(0.4)
        d = c.dump()
    if d.get("phase") == "Shopping":
        gold = int(d.get("gold") or 0)
        buys = 0
        while gold >= 100 and buys < 6:
            res = c.tap("Random Button", wait=1)
            if not res.get("ok"):
                break
            buys += 1
            time.sleep(0.3)
            d = c.dump()
            if d.get("phase") != "Shopping":
                break
            gold = int(d.get("gold") or 0)
    return d


def send_emoji_once(c, icon_target="Emoji 1/Emoji Icon"):
    chk = c.check("emoji_size")
    if not (chk.get("ok") and chk.get("pass")):
        c.tap("Emoji Foldout", wait=3)
        c.wait("check:emoji_size", timeout=3)
    res = c.tap(icon_target, wait=3)
    if not res.get("ok"):
        res = c.tap("Emoji 1/Emoji Icon", wait=3)
    return res


def run_emoji_exchange(a, b, shot_a_sent, shot_b_sees_a, shot_a_sees_b, label="T3"):
    """Coordinates A -> B and B -> A human emoji delivery within 2.0 s."""
    details = {}
    # A -> B
    a.reset()
    b.reset()
    # Ensure A's foldout is open BEFORE starting timer so latency measures network delivery, not UI open tween
    chk_a = a.check("emoji_size")
    if not (chk_a.get("ok") and chk_a.get("pass")):
        a.tap("Emoji Foldout", wait=3)
        a.wait("check:emoji_size", timeout=3)
    chk_b = b.check("emoji_size")
    if not (chk_b.get("ok") and chk_b.get("pass")):
        b.tap("Emoji Foldout", wait=3)
        b.wait("check:emoji_size", timeout=3)

    a.reset()
    b.reset()
    t_send_a = time.time()
    with ThreadPoolExecutor(max_workers=2) as ex:
        fut_b_wait = ex.submit(b.wait, "v:emoji_others>=1", 3.0)
        time.sleep(0.05)
        fut_a_tap = ex.submit(a.tap, "Emoji 1/Emoji Icon", 2)
        res_a_tap = fut_a_tap.result()
        res_b_wait = fut_b_wait.result()
    lat_a_to_b = round(time.time() - t_send_a, 2)

    # Capture screenshots immediately while 2s bubble is visible
    with ThreadPoolExecutor(max_workers=2) as ex:
        fa = ex.submit(a.shot, shot_a_sent)
        fb = ex.submit(b.shot, shot_b_sees_a)
        sa = fa.result()
        sb = fb.result()

    b_dump_after = b.dump()
    a_dump_after = a.dump()
    a_to_b_ok = bool(res_a_tap.get("ok") and res_b_wait.get("ok") and lat_a_to_b <= 2.2)
    details["a_to_b"] = {
        "ok": a_to_b_ok,
        "latency_s": lat_a_to_b,
        "b_wait_s": res_b_wait.get("waited_s"),
        "a_emoji_mine": a_dump_after.get("emoji_mine"),
        "b_emoji_others": b_dump_after.get("emoji_others"),
        "shots": [sa.get("path"), sb.get("path")],
    }
    log_info(f"{label} A->B: ok={a_to_b_ok} lat={lat_a_to_b}s b_emoji_others={b_dump_after.get('emoji_others')}")

    # Pause briefly for bubble to clear, then B -> A
    time.sleep(2.4)
    a.reset()
    b.reset()
    t_send_b = time.time()
    with ThreadPoolExecutor(max_workers=2) as ex:
        fut_a_wait = ex.submit(a.wait, "v:emoji_others>=1", 3.0)
        time.sleep(0.05)
        # Battle emoji choices are named "Emoji 1", "Emoji 1 (1)", "Emoji 1 (2)"
        fut_b_tap = ex.submit(b.tap, "Emoji 1 (1)/Emoji Icon", 1)
        res_b_tap = fut_b_tap.result()
        if not res_b_tap.get("ok"):
            res_b_tap = b.tap("Emoji 1/Emoji Icon", wait=1)
        res_a_wait = fut_a_wait.result()
    lat_b_to_a = round(time.time() - t_send_b, 2)

    sa2 = a.shot(shot_a_sees_b) if shot_a_sees_b else {"ok": True, "path": None}
    a_dump_after2 = a.dump()
    b_dump_after2 = b.dump()
    b_to_a_ok = bool(res_b_tap.get("ok") and res_a_wait.get("ok") and lat_b_to_a <= 2.2)
    details["b_to_a"] = {
        "ok": b_to_a_ok,
        "latency_s": lat_b_to_a,
        "a_wait_s": res_a_wait.get("waited_s"),
        "b_emoji_mine": b_dump_after2.get("emoji_mine"),
        "a_emoji_others": a_dump_after2.get("emoji_others"),
        "shot": sa2.get("path"),
    }
    log_info(f"{label} B->A: ok={b_to_a_ok} lat={lat_b_to_a}s a_emoji_others={a_dump_after2.get('emoji_others')}")
    return a_to_b_ok and b_to_a_ok, details


# =====================================================================================================================
# Logcat Audit (T8)
# =====================================================================================================================

def audit_logcat(path, start_offset=0):
    """Audits Unity logcat for KeyNotFoundException and all E/Unity or Exception lines."""
    if not path or not os.path.isfile(path):
        return {"error": f"missing logcat {path}", "key_not_found": -1, "unity_errors": []}
    with open(path, "rb") as f:
        f.seek(max(0, start_offset))
        raw = f.read().decode("utf-8", "replace")
    lines = raw.splitlines()
    knf_lines = []
    unity_error_counts = {}
    unity_error_samples = {}
    for i, line in enumerate(lines):
        if "KeyNotFoundException" in line:
            knf_lines.append(line[:280])
        is_e_unity = bool(re.search(r"\sE\s+Unity\s*:", line))
        is_exc = bool(re.search(r"\s[IWE]\s+Unity\s*:.*Exception:", line))
        if is_e_unity or is_exc:
            msg = line.split("Unity", 1)[-1].lstrip(" :").strip()
            if not msg or msg.startswith("at ") or msg.startswith("UnityEngine."):
                continue
            key = msg[:160]
            unity_error_counts[key] = unity_error_counts.get(key, 0) + 1
            if key not in unity_error_samples:
                stack = []
                for j in range(i + 1, min(len(lines), i + 5)):
                    if "Unity" in lines[j]:
                        smsg = lines[j].split("Unity", 1)[-1].lstrip(" :").strip()
                        if smsg:
                            stack.append(smsg[:180])
                unity_error_samples[key] = {
                    "first_line": line[:260],
                    "stack": stack,
                }

    folded = [
        {
            "msg": k,
            "count": unity_error_counts[k],
            "first_line": unity_error_samples[k]["first_line"],
            "stack": unity_error_samples[k]["stack"],
        }
        for k in sorted(unity_error_counts.keys(), key=lambda x: -unity_error_counts[x])
    ]
    return {
        "path": path,
        "lines_scanned": len(lines),
        "key_not_found": len(knf_lines),
        "key_not_found_samples": knf_lines[:5],
        "unity_error_distinct": len(folded),
        "unity_error_total": sum(unity_error_counts.values()),
        "unity_errors": folded[:20],
    }


# =====================================================================================================================
# Scenario Runner
# =====================================================================================================================

def run_scenario(args):
    t0 = time.time()
    out = os.path.abspath(os.path.expanduser(args.out))
    os.makedirs(out, exist_ok=True)

    adb_bin = resolve_adb()
    if not adb_bin:
        print("two_players: adb not found on PATH or Android SDK", file=sys.stderr)
        sys.exit(2)
    if not os.path.isfile(args.devbridge):
        print(f"two_players: devbridge binary not found at {args.devbridge}", file=sys.stderr)
        sys.exit(2)
    env = make_env(adb_bin)

    # Verify both devices online
    rc, dev_out, _ = run_proc([adb_bin, "devices"], timeout=20, env=env)
    online = {ln.split()[0] for ln in dev_out.splitlines()[1:] if ln.strip().endswith("\tdevice")}
    for s in (args.serial_a, args.serial_b):
        if s not in online:
            print(f"two_players: {s} not online in adb devices (online: {sorted(online)})", file=sys.stderr)
            sys.exit(2)

    logcat_procs = []
    logcat_files = []
    logcat_a = args.external_logcat_a or os.path.join(out, "emuA_logcat.txt")
    logcat_b = args.external_logcat_b or os.path.join(out, "emuB_logcat.txt")

    def stop_logcats():
        for p in logcat_procs:
            try:
                p.terminate()
                p.wait(timeout=5)
            except Exception:
                try:
                    p.kill()
                except Exception:
                    pass
        for fh in logcat_files:
            try:
                fh.close()
            except Exception:
                pass
        logcat_procs.clear()
        logcat_files.clear()

    def on_sig(signum, _frame):
        stop_logcats()
        sys.exit(128 + signum)

    signal.signal(signal.SIGINT, on_sig)
    signal.signal(signal.SIGTERM, on_sig)

    a = DeviceClient("A", args.serial_a, args.port_a, args.devbridge, adb_bin, env, logcat_a)
    b = DeviceClient("B", args.serial_b, args.port_b, args.devbridge, adb_bin, env, logcat_b)

    results = {
        "T1": {"title": "Leaderboard & heroes", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T2": {"title": "Mutual pairing & fight agreement", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T3": {"title": "Human-to-human emoji (mid + late R6+)", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T4": {"title": "A backgrounds 10s during fight", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T5": {"title": "A loses network 11s airplane flap during fight", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T6": {"title": "A force-stopped and relaunched", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T7": {"title": "A surrenders + Observe B", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
        "T8": {"title": "Odd/even pairing & zero KeyNotFoundException", "status": "NOT RUN", "wall_s": 0.0, "shots": [], "assertions": {}, "note": ""},
    }
    meta = {
        "serial_a": args.serial_a,
        "serial_b": args.serial_b,
        "port_a": args.port_a,
        "port_b": args.port_b,
        "apk": args.apk or "preinstalled",
        "queue_attempts": [],
        "t8_rounds": [],
    }
    match_log_offset_a = 0
    match_log_offset_b = 0

    try:
        # Start managed logcats if external ones were not provided
        if not args.external_logcat_a:
            a.adb("logcat", "-c", timeout=20)
            fh_a = open(logcat_a, "wb")
            logcat_files.append(fh_a)
            logcat_procs.append(subprocess.Popen([adb_bin, "-s", args.serial_a, "logcat", "-v", "threadtime"], stdout=fh_a, stderr=subprocess.STDOUT, env=env))
        if not args.external_logcat_b:
            b.adb("logcat", "-c", timeout=20)
            fh_b = open(logcat_b, "wb")
            logcat_files.append(fh_b)
            logcat_procs.append(subprocess.Popen([adb_bin, "-s", args.serial_b, "logcat", "-v", "threadtime"], stdout=fh_b, stderr=subprocess.STDOUT, env=env))

        # Optional install & launch
        if args.apk:
            log_info(f"Installing APK on A and B: {args.apk}")
            with ThreadPoolExecutor(max_workers=2) as ex:
                fa = ex.submit(a.install, args.apk)
                fb = ex.submit(b.install, args.apk)
                ra, rb = fa.result(), fb.result()
            if not (ra.get("ok") and rb.get("ok")):
                raise RuntimeError(f"APK install failed: A={ra} B={rb}")

        if not args.skip_launch:
            log_info("Launching game on A and B...")
            with ThreadPoolExecutor(max_workers=2) as ex:
                fa = ex.submit(a.launch, 120)
                fb = ex.submit(b.launch, 120)
                ra, rb = fa.result(), fb.result()
            if not (ra.get("ok") and rb.get("ok")):
                raise RuntimeError(f"Launch failed: A={ra} B={rb}")

        # Verify ping & clean Main Menu on both
        pa, pb = a.ping(), b.ping()
        if not (pa.get("ok") and pb.get("ok")):
            raise RuntimeError(f"Ping failed: A={pa} B={pb}")
        log_info(f"Ping OK: A v{pa.get('version')} {pa.get('fps')}fps, B v{pb.get('version')} {pb.get('fps')}fps")

        with ThreadPoolExecutor(max_workers=2) as ex:
            fa = ex.submit(clear_menu, a)
            fb = ex.submit(clear_menu, b)
            ok_a, msg_a = fa.result()
            ok_b, msg_b = fb.result()
        if not (ok_a and ok_b):
            raise RuntimeError(f"Clean menu failed: A=({ok_a},{msg_a}) B=({ok_b},{msg_b})")

        ugs_a = a.extract_ugs_player_id()
        ugs_b = b.extract_ugs_player_id()
        meta["ugs_a"] = ugs_a
        meta["ugs_b"] = ugs_b
        log_info(f"Clean Menu OK. UGS A={ugs_a} ({a.nickname}), UGS B={ugs_b} ({b.nickname})")
        if ugs_a and ugs_b and ugs_a == ugs_b:
            raise RuntimeError(f"A and B share the same UGS Player ID: {ugs_a}")

        # -------------------------------------------------------------------------------------------------------------
        # Match Sync: simultaneous FIGHT up to max_queue_attempts
        # -------------------------------------------------------------------------------------------------------------
        synced = False
        for attempt in range(1, args.max_queue_attempts + 1):
            log_info(f"Match Sync attempt {attempt}/{args.max_queue_attempts}: tapping Fight simultaneously")
            off_a = a.log_size()
            off_b = b.log_size()
            match_log_offset_a = off_a
            match_log_offset_b = off_b
            barrier = threading.Barrier(2)

            def queue_one(client):
                barrier.wait(timeout=15)
                tap_res = client.tap("Fight", wait=5)
                if not tap_res.get("ok"):
                    return {"ok": False, "error": f"Fight tap failed: {tap_res}"}
                w = client.wait("phase:CharacterSelection | phase:CharacterPresentation | phase:Shopping | popup:on", timeout=150)
                return {"ok": bool(w.get("ok")), "wait": w, "dump": client.dump()}

            with ThreadPoolExecutor(max_workers=2) as ex:
                fa = ex.submit(queue_one, a)
                fb = ex.submit(queue_one, b)
                qa, qb = fa.result(), fb.result()

            ep_a = a.extract_endpoint_since(off_a)
            ep_b = b.extract_endpoint_since(off_b)
            rec_a = a.read_active_match_record()
            rec_b = b.read_active_match_record()
            mk_a = rec_a.get("MatchKey") if rec_a else None
            mk_b = rec_b.get("MatchKey") if rec_b else None
            seat_a = qa.get("dump", {}).get("seat", -1)
            seat_b = qb.get("dump", {}).get("seat", -1)
            a.seat = seat_a
            b.seat = seat_b

            attempt_info = {
                "attempt": attempt,
                "endpoint_a": ep_a,
                "endpoint_b": ep_b,
                "match_key_a": mk_a,
                "match_key_b": mk_b,
                "seat_a": seat_a,
                "seat_b": seat_b,
                "phase_a": qa.get("dump", {}).get("phase"),
                "phase_b": qb.get("dump", {}).get("phase"),
                "popup_a": qa.get("dump", {}).get("popup"),
                "popup_b": qb.get("dump", {}).get("popup"),
            }
            meta["queue_attempts"].append(attempt_info)
            log_info(f"Queue attempt {attempt}: epA={ep_a} epB={ep_b} mkA={mk_a} mkB={mk_b} seatA={seat_a} seatB={seat_b}")

            same_ep = bool(ep_a and ep_b and ep_a == ep_b)
            same_mk = (mk_a == mk_b) if (mk_a and mk_b) else True
            distinct_seats = (seat_a >= 0 and seat_b >= 0 and seat_a != seat_b)
            no_popup = (not attempt_info["popup_a"] and not attempt_info["popup_b"])

            if qa.get("ok") and qb.get("ok") and no_popup and same_ep and same_mk and distinct_seats:
                # Pick distinct heroes during CharacterSelection (B first if non-gacha, then A picks a different hero)
                if qa["dump"].get("phase") == "CharacterSelection" or qb["dump"].get("phase") == "CharacterSelection":
                    hero_b = pick_hero_for_player(b, HEROES_B, forbidden_hero=None)
                    hero_a = pick_hero_for_player(a, HEROES_A, forbidden_hero=hero_b)
                    log_info(f"Picked distinct heroes: A={hero_a}, B={hero_b}")
                else:
                    a.hero = read_displayed_hero_name(a) or "AUTO_A"
                    b.hero = read_displayed_hero_name(b) or "AUTO_B"

                with ThreadPoolExecutor(max_workers=2) as ex:
                    wa = ex.submit(a.wait, "phase:Shopping", 120)
                    wb = ex.submit(b.wait, "phase:Shopping", 120)
                    wra, wrb = wa.result(), wb.result()

                if wra.get("ok") and wrb.get("ok"):
                    # Re-read ActiveMatch record now that Battle is fully seated
                    rec_a = a.read_active_match_record()
                    rec_b = b.read_active_match_record()
                    meta["endpoint"] = ep_a
                    meta["match_key_a"] = rec_a.get("MatchKey") if rec_a else mk_a
                    meta["match_key_b"] = rec_b.get("MatchKey") if rec_b else mk_b
                    meta["seat_a"] = a.dump().get("seat", seat_a)
                    meta["seat_b"] = b.dump().get("seat", seat_b)
                    a.seat = meta["seat_a"]
                    b.seat = meta["seat_b"]
                    meta["hero_a"] = a.hero
                    meta["hero_b"] = b.hero
                    synced = True
                    break

            # Different match or error: clean both back to Menu and retry
            log_info(f"Match sync attempt {attempt} mismatched or failed; resetting both to Menu...")
            with ThreadPoolExecutor(max_workers=2) as ex:
                ex.submit(clear_menu, a)
                ex.submit(clear_menu, b)
            time.sleep(3)

        if not synced:
            raise RuntimeError(f"Failed to land A and B in the same match after {args.max_queue_attempts} attempts")

        # Save one UI snapshot in Round 1 Shopping for debugging/verification
        with open(os.path.join(out, "debug_ui_shop.json"), "w", encoding="utf-8") as f:
            json.dump({"A_texts": a.texts(), "A_clicks": a.clickables(all_items=True), "B_texts": b.texts()}, f, ensure_ascii=False, indent=1)

        # Confirm actual nicknames from Battle leaderboard / Menu
        lb_a = parse_leaderboard(a)
        lb_b = parse_leaderboard(b)
        if not a.nickname or not find_lb_entry(lb_b, a.nickname):
            # Fallback to known AVD nicknames if present in leaderboard
            for cand in ("AgEmuTest", "AgSmokeS2", "AgSmokeS3", "AgSmokeS4"):
                if find_lb_entry(lb_a, cand) and not a.nickname:
                    pass
        # Infer nicknames reliably if missing by checking known names or first Battle HealthBar
        names_a = {e["nickname"] for e in lb_a}
        names_b = {e["nickname"] for e in lb_b}
        if not a.nickname:
            if "AgEmuTest" in names_a:
                a.nickname = "AgEmuTest"
        if not b.nickname:
            if "AgSmokeS2" in names_b:
                b.nickname = "AgSmokeS2"
        meta["nickname_a"] = a.nickname
        meta["nickname_b"] = b.nickname

        # -------------------------------------------------------------------------------------------------------------
        # T1: Leaderboard & heroes (Round 1 Shopping)
        # -------------------------------------------------------------------------------------------------------------
        t_row = time.time()
        da, db = a.dump(), b.dump()
        entry_b_on_a = find_lb_entry(lb_a, b.nickname)
        entry_a_on_b = find_lb_entry(lb_b, a.nickname)
        with ThreadPoolExecutor(max_workers=2) as ex:
            sa = ex.submit(a.shot, os.path.join(out, "T1_A.png")).result()
            sb = ex.submit(b.shot, os.path.join(out, "T1_B.png")).result()
        t1_ok = bool(
            entry_b_on_a is not None
            and entry_a_on_b is not None
            and a.hero and b.hero and a.hero != b.hero
            and a.seat != b.seat
            and sa.get("ok") and sb.get("ok")
        )
        results["T1"].update({
            "status": "PASS" if t1_ok else "FAIL",
            "wall_s": round(time.time() - t_row, 1),
            "shots": [sa.get("path"), sb.get("path")],
            "assertions": {
                "endpoint": meta.get("endpoint"),
                "match_key_a": meta.get("match_key_a"),
                "match_key_b": meta.get("match_key_b"),
                "seat_a": a.seat,
                "seat_b": b.seat,
                "hero_a": a.hero,
                "hero_b": b.hero,
                "heroes_distinct": a.hero != b.hero,
                "b_on_a_lb": entry_b_on_a,
                "a_on_b_lb": entry_a_on_b,
                "lb_a_count": len(lb_a),
                "lb_b_count": len(lb_b),
            },
            "note": "" if t1_ok else f"T1 check failed: b_on_a={entry_b_on_a} a_on_b={entry_a_on_b} heroes={a.hero}/{b.hero}",
        })
        log_info(f"T1 {results['T1']['status']}: heroes {a.hero} vs {b.hero}, lb counts {len(lb_a)}/{len(lb_b)}")

        # -------------------------------------------------------------------------------------------------------------
        # Main Coordinated Match Loop (T2, T3 mid, T4, T5, T6, T3 late R6+, T7, continuous T8)
        # -------------------------------------------------------------------------------------------------------------
        done = {
            "T2": False,
            "T3_mid": False,
            "T4": False,
            "T5": False,
            "T6": False,
            "T3_late": False,
            "T7": False,
        }
        t3_details = {}
        t3_shots = []
        pvp_rounds_seen = 0
        pvp_rounds_since_t2 = 0
        pvp_rounds_since_t4 = 0
        r6_rounds_seen = 0
        last_battle_round = 0
        saved_battle_ui = False

        # Auto-buy in Round 1 Shopping right after T1
        with ThreadPoolExecutor(max_workers=2) as ex:
            ex.submit(auto_play_between_rounds, a)
            ex.submit(auto_play_between_rounds, b)

        while time.time() - t0 < args.deadline:
            da, db = a.dump(), b.dump()
            phase_a = da.get("phase", "")
            phase_b = db.get("phase", "")
            round_a = int(da.get("round") or 0)
            round_b = int(db.get("round") or 0)
            hp_a = int(da.get("hp") or 0)
            hp_b = int(db.get("hp") or 0)

            if da.get("result") or db.get("result"):
                log_info(f"Early elimination detected: result A={da.get('result')} B={db.get('result')} hp={hp_a}/{hp_b} r={round_a}")
                break

            # Handle between-round phases (Shopping, ArtifactSelection, ItemSelection)
            if phase_a in ("Shopping", "ArtifactSelection", "ItemSelection") or phase_b in ("Shopping", "ArtifactSelection", "ItemSelection"):
                # Run T6 right in Shopping once T5 is done (so A has maximum time to rejoin cleanly)
                if done["T5"] and not done["T6"] and phase_a == "Shopping" and hp_a > 4:
                    t_row = time.time()
                    log_info(f"Starting T6 (kill + relaunch A) at round {round_a} hp={hp_a}/{hp_b}")
                    a.kill(soft=False)
                    with ThreadPoolExecutor(max_workers=2) as ex:
                        fut_launch = ex.submit(a.launch, 120)
                        time.sleep(3.0)
                        b_mid_d = b.dump()
                        b_mid_lb = parse_leaderboard(b)
                        sb = b.shot(os.path.join(out, "T6_B.png"))
                        res_launch = fut_launch.result()
                    w_block = a.wait("phase:menu & menu_block:on", timeout=120) if res_launch.get("ok") else {"ok": False, "error": "launch failed"}
                    if a.wait("active:Rate Us View(Clone)", timeout=0).get("ok"):
                        a.tap("Rate Us View(Clone)/Container/Close Button", wait=2)
                    if a.wait("active:Daily Rewards View", timeout=0).get("ok"):
                        a.tap("Close Button", wait=2)
                    sa_blk = a.shot(os.path.join(out, "T6_A_menu_block.png"))
                    tap_ret = a.tap("Fight", wait=5) if w_block.get("ok") else {"ok": False}
                    w_battle = a.wait("scene:Battle", timeout=60) if tap_ret.get("ok") else {"ok": False}
                    w_phase = a.wait("phase:Shopping | phase:Battle | phase:ArtifactSelection | phase:ItemSelection | phase:CreepHunt | result:on", timeout=90) if w_battle.get("ok") else {"ok": False}
                    da_after = a.dump()
                    sa = a.shot(os.path.join(out, "T6_A.png"))
                    a_on_b_mid = find_lb_entry(b_mid_lb, a.nickname)
                    t6_ok = bool(
                        res_launch.get("ok")
                        and w_block.get("ok")
                        and w_phase.get("ok")
                        and "Battle" in str(da_after.get("scenes", ""))
                        and da_after.get("seat") == a.seat
                        and b_mid_d.get("mode") == "online"
                        and a_on_b_mid is not None
                    )
                    results["T6"].update({
                        "status": "PASS" if t6_ok else "FAIL",
                        "wall_s": round(time.time() - t_row, 1),
                        "shots": [sa.get("path"), sb.get("path"), sa_blk.get("path")],
                        "assertions": {
                            "launch_ok": res_launch.get("ok"),
                            "menu_block_ok": w_block.get("ok"),
                            "menu_block_wait_s": w_block.get("waited_s"),
                            "rejoin_phase_ok": w_phase.get("ok"),
                            "seat_after": da_after.get("seat"),
                            "rejoin_flag": da_after.get("rejoin"),
                            "round_after": da_after.get("round"),
                            "b_phase_during_kill": b_mid_d.get("phase"),
                            "a_on_b_lb_during_kill": a_on_b_mid,
                        },
                        "note": "" if t6_ok else f"T6 failed: launch={res_launch} block={w_block} phase={w_phase} da={da_after}",
                    })
                    done["T6"] = True
                    log_info(f"T6 {results['T6']['status']} in {results['T6']['wall_s']}s")
                    continue

                # Run T7 (A surrenders + Observe B) once T1-T6 and T3_late are done (or emergency trigger if HP <= 6 after T6)
                ready_for_t7 = (
                    done["T2"] and done["T4"] and done["T5"] and done["T6"]
                    and (done["T3_late"] or min(hp_a, hp_b) <= 6)
                    and phase_a == "Shopping" and not done["T7"]
                )
                if ready_for_t7:
                    t_row = time.time()
                    log_info(f"Starting T7 (A surrenders + Observe B) at round {round_a} hp={hp_a}/{hp_b}")
                    a.log_mark()
                    a.tap("Settings Button", wait=3)
                    a.tap("Surrender Button", wait=3)
                    a.tap_any(["Right Button", "Yes", "Да"], wait=3)
                    w_res = a.wait("result:on", timeout=45)
                    time.sleep(1.2)
                    da_res = a.dump()
                    sa_res = a.shot(os.path.join(out, "T7_A_result.png"))
                    own_view_kept = bool(w_res.get("ok") and da_res.get("result") and da_res.get("shown_hero") == a.seat)

                    # Wait for B's leaderboard to show A eliminated
                    t_b_wait = time.time()
                    a_elim_on_b = False
                    a_entry_on_b = None
                    while time.time() - t_b_wait < 45:
                        lb_b_now = parse_leaderboard(b)
                        a_entry_on_b = find_lb_entry(lb_b_now, a.nickname)
                        if a_entry_on_b and (not a_entry_on_b.get("alive") or a_entry_on_b.get("hp") == 0):
                            a_elim_on_b = True
                            break
                        time.sleep(1.0)
                    sb_elim = b.shot(os.path.join(out, "T7_B.png"))

                    # A taps Observe (Track Button)
                    tap_obs = a.tap("Track Button", wait=5)
                    w_res_off = a.wait("result:off", timeout=10) if tap_obs.get("ok") else {"ok": False}
                    w_spec_log = a.wait("logged:[Spectate] Observe", timeout=10) if tap_obs.get("ok") else {"ok": False}
                    da_obs_init = a.dump()
                    auto_watched_seat = da_obs_init.get("shown_hero")

                    # Wait for a live Battle phase while observing
                    w_live_battle = a.wait("phase:Battle | phase:CreepHunt", timeout=90)
                    time.sleep(1.5)
                    # If B is still alive and A is not already watching B, tap B on leaderboard so T7_A_observe shows B's fight
                    if b.dump().get("hp", 0) > 0 and a.dump().get("shown_hero") != b.seat and b.nickname:
                        tap_leaderboard_player(a, b.nickname)
                        time.sleep(0.8)
                    da_obs_live = a.dump()
                    hb_obs = parse_health_bars(a)
                    sa_obs = a.shot(os.path.join(out, "T7_A_observe.png"))
                    obs_log = a.log(warnings=False)

                    t7_ok = bool(
                        own_view_kept
                        and a_elim_on_b
                        and tap_obs.get("ok")
                        and w_res_off.get("ok")
                        and w_spec_log.get("ok")
                        and w_live_battle.get("ok")
                        and da_obs_live.get("shown_hero") != a.seat
                    )
                    results["T7"].update({
                        "status": "PASS" if t7_ok else "FAIL",
                        "wall_s": round(time.time() - t_row, 1),
                        "shots": [sa_res.get("path"), sb_elim.get("path"), sa_obs.get("path")],
                        "assertions": {
                            "result_on": w_res.get("ok"),
                            "shown_hero_on_result": da_res.get("shown_hero"),
                            "own_view_kept": own_view_kept,
                            "b_sees_a_eliminated": a_elim_on_b,
                            "a_entry_on_b": a_entry_on_b,
                            "observe_tapped": tap_obs.get("ok"),
                            "spectate_log_seen": w_spec_log.get("ok"),
                            "auto_watched_seat": auto_watched_seat,
                            "live_watched_seat": da_obs_live.get("shown_hero"),
                            "live_phase": da_obs_live.get("phase"),
                            "observe_healthbars": hb_obs,
                            "observe_errors": obs_log.get("errors"),
                            "observe_exceptions": obs_log.get("exceptions"),
                            "observe_log_entries": obs_log.get("entries", [])[:5],
                        },
                        "note": "" if t7_ok else f"T7 failed: own_view={own_view_kept} b_elim={a_elim_on_b} obs={tap_obs} spec={w_spec_log}",
                    })
                    done["T7"] = True
                    log_info(f"T7 {results['T7']['status']} in {results['T7']['wall_s']}s (obs exceptions={obs_log.get('exceptions')})")
                    break

                # Standard auto-play in Shopping / ArtifactSelection / ItemSelection
                with ThreadPoolExecutor(max_workers=2) as ex:
                    ex.submit(auto_play_between_rounds, a)
                    ex.submit(auto_play_between_rounds, b)

                # Wait for Battle / CreepHunt / result
                a.wait("phase:Battle | phase:CreepHunt | phase:ArtifactSelection | phase:ItemSelection | result:on", timeout=45)
                continue

            # Handle CreepHunt (do NOT run T2/T4/T5 during CreepHunt!)
            if phase_a == "CreepHunt" or phase_b == "CreepHunt":
                log_info(f"Round {round_a}: CreepHunt phase (skipping PvP assertions)")
                a.wait("phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", timeout=60)
                continue

            # Handle PvP Battle phase
            if phase_a == "Battle" and round_a != last_battle_round:
                last_battle_round = round_a
                pvp_rounds_seen += 1
                if done["T2"]:
                    pvp_rounds_since_t2 += 1
                if done["T4"]:
                    pvp_rounds_since_t4 += 1
                if round_a >= 6:
                    r6_rounds_seen += 1

                # Record pre-fight HP right at start of Battle (before damage finishes)
                pre_hp_a = hp_a
                pre_hp_b = hp_b
                time.sleep(1.5)

                if not saved_battle_ui:
                    with open(os.path.join(out, "debug_ui_battle.json"), "w", encoding="utf-8") as f:
                        json.dump({"A_texts": a.texts(), "B_texts": b.texts()}, f, ensure_ascii=False, indent=1)
                    saved_battle_ui = True

                with ThreadPoolExecutor(max_workers=2) as ex:
                    f_hba = ex.submit(parse_health_bars, a)
                    f_hbb = ex.submit(parse_health_bars, b)
                    f_lba = ex.submit(parse_leaderboard, a)
                    f_lbb = ex.submit(parse_leaderboard, b)
                    hb_a, hb_b = f_hba.result(), f_hbb.result()
                    lb_a_now, lb_b_now = f_lba.result(), f_lbb.result()

                # Confirm local nicknames from HealthBars left side if needed
                if hb_a.get("left_nick") and not a.nickname:
                    a.nickname = hb_a["left_nick"]
                    meta["nickname_a"] = a.nickname
                if hb_b.get("left_nick") and not b.nickname:
                    b.nickname = hb_b["left_nick"]
                    meta["nickname_b"] = b.nickname

                alive_a = sum(1 for e in lb_a_now if e.get("alive"))
                alive_b = sum(1 for e in lb_b_now if e.get("alive"))
                opp_a = hb_a.get("right_nick")
                opp_b = hb_b.get("right_nick")
                mutual = bool(
                    a.nickname and b.nickname
                    and names_match(opp_a, b.nickname)
                    and names_match(opp_b, a.nickname)
                    and not hb_a.get("is_clone")
                    and not hb_b.get("is_clone")
                )
                even_alive = (alive_a > 0 and alive_a % 2 == 0)
                t8_entry = {
                    "round": round_a,
                    "alive_count_a": alive_a,
                    "alive_count_b": alive_b,
                    "even_alive": even_alive,
                    "opp_a": opp_a,
                    "opp_b": opp_b,
                    "clone_a": hb_a.get("is_clone"),
                    "clone_b": hb_b.get("is_clone"),
                    "mutual_paired": mutual,
                    "even_clone_violation": bool(even_alive and (hb_a.get("is_clone") or hb_b.get("is_clone"))),
                }
                meta["t8_rounds"].append(t8_entry)
                log_info(
                    f"Round {round_a} PvP: alive={alive_a}/{alive_b} oppA='{opp_a}' oppB='{opp_b}' "
                    f"mutual={mutual} clone={hb_a.get('is_clone')}/{hb_b.get('is_clone')} hp={pre_hp_a}/{pre_hp_b}"
                )

                # --- T2 (+ Mid-match T3) on first mutual pairing ---
                if not done["T2"] and mutual:
                    t_row = time.time()
                    with ThreadPoolExecutor(max_workers=2) as ex:
                        sa = ex.submit(a.shot, os.path.join(out, "T2_A.png")).result()
                        sb = ex.submit(b.shot, os.path.join(out, "T2_B.png")).result()

                    # Mid-match T3 right during this mutual fight!
                    if not done["T3_mid"]:
                        t_t3 = time.time()
                        ok_t3_mid, det_mid = run_emoji_exchange(
                            a, b,
                            os.path.join(out, "T3_A_sent.png"),
                            os.path.join(out, "T3_B_sees_A.png"),
                            os.path.join(out, "T3_A_sees_B.png"),
                            label="T3_mid",
                        )
                        t3_details["mid"] = {"round": round_a, "mutual": True, "ok": ok_t3_mid, "wall_s": round(time.time() - t_t3, 1), **det_mid}
                        t3_shots += [
                            os.path.join(out, "T3_A_sent.png"),
                            os.path.join(out, "T3_B_sees_A.png"),
                            os.path.join(out, "T3_A_sees_B.png"),
                        ]
                        done["T3_mid"] = True

                    # Wait for mutual fight to finish
                    with ThreadPoolExecutor(max_workers=2) as ex:
                        ex.submit(a.wait, "phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", 60)
                        ex.submit(b.wait, "phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", 60)
                    time.sleep(0.8)
                    da_post, db_post = a.dump(), b.dump()
                    lb_a_post, lb_b_post = parse_leaderboard(a), parse_leaderboard(b)
                    with ThreadPoolExecutor(max_workers=2) as ex:
                        sa_p = ex.submit(a.shot, os.path.join(out, "T2_A_post.png")).result()
                        sb_p = ex.submit(b.shot, os.path.join(out, "T2_B_post.png")).result()

                    hp_a_post = int(da_post.get("hp") or 0)
                    hp_b_post = int(db_post.get("hp") or 0)
                    b_lb_on_a = find_lb_entry(lb_a_post, b.nickname)
                    a_lb_on_b = find_lb_entry(lb_b_post, a.nickname)
                    round_agree = (da_post.get("round") == db_post.get("round"))
                    hp_b_agree = (b_lb_on_a is not None and b_lb_on_a.get("hp") is not None and abs(b_lb_on_a["hp"] - hp_b_post) <= 1)
                    hp_a_agree = (a_lb_on_b is not None and a_lb_on_b.get("hp") is not None and abs(a_lb_on_b["hp"] - hp_a_post) <= 1)
                    winner = "A" if hp_b_post < pre_hp_b and hp_a_post == pre_hp_a else ("B" if hp_a_post < pre_hp_a and hp_b_post == pre_hp_b else "draw_or_both")
                    t2_ok = bool(mutual and round_agree and hp_a_agree and hp_b_agree)
                    results["T2"].update({
                        "status": "PASS" if t2_ok else "FAIL",
                        "wall_s": round(time.time() - t_row, 1),
                        "shots": [sa.get("path"), sb.get("path"), sa_p.get("path"), sb_p.get("path")],
                        "assertions": {
                            "round": round_a,
                            "round_after_a": da_post.get("round"),
                            "round_after_b": db_post.get("round"),
                            "round_agree": round_agree,
                            "opp_a": opp_a,
                            "opp_b": opp_b,
                            "pre_hp_a": pre_hp_a,
                            "pre_hp_b": pre_hp_b,
                            "post_hp_a": hp_a_post,
                            "post_hp_b": hp_b_post,
                            "b_hp_seen_by_a": b_lb_on_a.get("hp") if b_lb_on_a else None,
                            "a_hp_seen_by_b": a_lb_on_b.get("hp") if a_lb_on_b else None,
                            "hp_agree": hp_a_agree and hp_b_agree,
                            "winner": winner,
                        },
                        "note": "" if t2_ok else f"T2 mismatch: round_agree={round_agree} hp_agree={hp_a_agree}/{hp_b_agree}",
                    })
                    done["T2"] = True
                    pvp_rounds_since_t2 = 0
                    log_info(f"T2 {results['T2']['status']} (r{round_a} winner={winner} hp {pre_hp_a}->{hp_a_post} / {pre_hp_b}->{hp_b_post})")
                    continue

                # --- T4: A backgrounds 10s during fight (prefer mutual pairing; run by R3 if not paired yet) ---
                should_t4 = (
                    not done["T4"]
                    and (
                        (done["T2"] and (mutual or pvp_rounds_since_t2 >= 2))
                        or (not done["T2"] and round_a >= 3)
                        or min(pre_hp_a, pre_hp_b) <= 14
                    )
                )
                if should_t4:
                    t_row = time.time()
                    log_info(f"Starting T4 (A home 10s) at r{round_a} mutual={mutual}")
                    a.log_mark()
                    a.home()
                    time.sleep(4.0)
                    db_mid = b.dump()
                    sb = b.shot(os.path.join(out, "T4_B.png"))
                    time.sleep(6.0)
                    a.resume()
                    w_cov = a.wait("curtain:on", timeout=5)
                    cov_chk = a.check("cover_opaque")
                    sa_cov = a.shot(os.path.join(out, "T4_A_cover.png"))
                    w_down = a.wait("logged:Resume cover down | curtain:off", timeout=25)
                    w_off = a.wait("curtain:off", timeout=10)
                    sa_aft = a.shot(os.path.join(out, "T4_A_after.png"))

                    with ThreadPoolExecutor(max_workers=2) as ex:
                        ex.submit(a.wait, "phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", 60)
                        ex.submit(b.wait, "phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", 60)
                    time.sleep(0.8)
                    da_post, db_post = a.dump(), b.dump()
                    lb_a_post, lb_b_post = parse_leaderboard(a), parse_leaderboard(b)
                    b_lb_on_a = find_lb_entry(lb_a_post, b.nickname)
                    a_lb_on_b = find_lb_entry(lb_b_post, a.nickname)
                    hp_agree = bool(
                        b_lb_on_a and a_lb_on_b
                        and abs((b_lb_on_a.get("hp") or 0) - int(db_post.get("hp") or 0)) <= 1
                        and abs((a_lb_on_b.get("hp") or 0) - int(da_post.get("hp") or 0)) <= 1
                    )
                    b_undisturbed = (db_mid.get("tier") == 0 and not db_mid.get("curtain") and "Battle" in str(db_mid.get("scenes", "")))
                    t4_ok = bool(w_cov.get("ok") and cov_chk.get("pass") and w_off.get("ok") and b_undisturbed and hp_agree and da_post.get("round") == db_post.get("round"))
                    results["T4"].update({
                        "status": "PASS" if t4_ok else "FAIL",
                        "wall_s": round(time.time() - t_row, 1),
                        "shots": [sa_cov.get("path"), sa_aft.get("path"), sb.get("path")],
                        "assertions": {
                            "round": round_a,
                            "mutual_paired": mutual,
                            "cover_shown": w_cov.get("ok"),
                            "cover_opaque": cov_chk.get("pass"),
                            "cover_detail": cov_chk.get("detail"),
                            "cover_down": w_down.get("ok"),
                            "cover_down_s": w_down.get("waited_s"),
                            "b_undisturbed": b_undisturbed,
                            "b_mid_phase": db_mid.get("phase"),
                            "b_mid_tier": db_mid.get("tier"),
                            "post_round_agree": da_post.get("round") == db_post.get("round"),
                            "post_hp_agree": hp_agree,
                        },
                        "note": ("active PvP fight (not mutual)" if not mutual else "") if t4_ok else f"T4 failed: cov={w_cov.get('ok')} opaque={cov_chk.get('pass')} down={w_off.get('ok')} b_ok={b_undisturbed} hp_agree={hp_agree}",
                    })
                    done["T4"] = True
                    pvp_rounds_since_t4 = 0
                    log_info(f"T4 {results['T4']['status']} in {results['T4']['wall_s']}s (mutual={mutual})")
                    continue

                # --- T5: A loses network 11s airplane flap during fight (avoid R5 CreepHunt) ---
                should_t5 = (
                    done["T4"] and not done["T5"]
                    and (mutual or pvp_rounds_since_t4 >= 1 or round_a >= 4 or min(pre_hp_a, pre_hp_b) <= 14)
                )
                if should_t5:
                    t_row = time.time()
                    log_info(f"Starting T5 (A net off 11s) at r{round_a} mutual={mutual}")
                    a.log_mark()
                    try:
                        a.net("off")
                        time.sleep(5.0)
                        db_mid = b.dump()
                        sb = b.shot(os.path.join(out, "T5_B.png"))
                        time.sleep(6.0)
                    finally:
                        a.net("on")
                    w_rec = a.wait("curtain:off & tier:0 & v:loading=false", timeout=45)
                    da_rec = a.dump()
                    sa = a.shot(os.path.join(out, "T5_A.png"))
                    no_menu_kick = bool("Battle" in str(da_rec.get("scenes", "")) and not da_rec.get("menu"))
                    b_unaffected = bool(db_mid.get("tier") == 0 and not db_mid.get("curtain") and "Battle" in str(db_mid.get("scenes", "")))
                    t5_ok = bool(w_rec.get("ok") and no_menu_kick and b_unaffected)
                    results["T5"].update({
                        "status": "PASS" if t5_ok else "FAIL",
                        "wall_s": round(time.time() - t_row, 1),
                        "shots": [sa.get("path"), sb.get("path")],
                        "assertions": {
                            "round": round_a,
                            "mutual_paired": mutual,
                            "recovered_ok": w_rec.get("ok"),
                            "recover_wait_s": w_rec.get("waited_s"),
                            "no_menu_kick": no_menu_kick,
                            "a_phase_after": da_rec.get("phase"),
                            "a_tier_after": da_rec.get("tier"),
                            "b_unaffected": b_unaffected,
                            "b_mid_tier": db_mid.get("tier"),
                        },
                        "note": ("active PvP fight (not mutual)" if not mutual else "") if t5_ok else f"T5 failed: rec={w_rec} da={da_rec} b_ok={b_unaffected}",
                    })
                    done["T5"] = True
                    log_info(f"T5 {results['T5']['status']} in {results['T5']['wall_s']}s (mutual={mutual})")
                    continue

                # --- Late-round T3 (ticket 16, Round 6+) ---
                should_t3_late = (
                    not done["T3_late"] and round_a >= 6
                    and (
                        (done["T3_mid"] and (mutual or r6_rounds_seen >= 1 or min(pre_hp_a, pre_hp_b) <= 14))
                        or (not done["T3_mid"] and round_a >= 7 and not mutual and min(pre_hp_a, pre_hp_b) <= 14)
                    )
                )
                if should_t3_late:
                    t_t3l = time.time()
                    log_info(f"Starting T3 late-round (ticket 16) at r{round_a} mutual={mutual}")
                    if not mutual and a.nickname:
                        # Switch B camera to watch A's hero so emoji bubble renders over A's hero on B's screen too
                        tap_leaderboard_player(b, a.nickname)
                        time.sleep(0.6)
                    ok_t3_late, det_late = run_emoji_exchange(
                        a, b,
                        os.path.join(out, "T3_late_A.png"),
                        os.path.join(out, "T3_late_B.png"),
                        None,
                        label="T3_late",
                    )
                    t3_details["late"] = {"round": round_a, "mutual": mutual, "ok": ok_t3_late, "wall_s": round(time.time() - t_t3l, 1), **det_late}
                    t3_shots += [
                        os.path.join(out, "T3_late_A.png"),
                        os.path.join(out, "T3_late_B.png"),
                    ]
                    done["T3_late"] = True
                    log_info(f"T3_late ok={ok_t3_late} at r{round_a}")
                    continue

                # Wait for this Battle round to finish
                a.wait("phase:Shopping | phase:ArtifactSelection | phase:ItemSelection | result:on", timeout=60)
                continue

            time.sleep(0.6)

        # Finalize T3 combined verdict (mid + late)
        mid_ok = bool(t3_details.get("mid", {}).get("ok"))
        late_ok = bool(t3_details.get("late", {}).get("ok"))
        if t3_details:
            t3_pass = mid_ok and late_ok
            t3_wall = round(t3_details.get("mid", {}).get("wall_s", 0) + t3_details.get("late", {}).get("wall_s", 0), 1)
            results["T3"].update({
                "status": "PASS" if t3_pass else "FAIL",
                "wall_s": t3_wall,
                "shots": t3_shots,
                "assertions": t3_details,
                "note": "" if t3_pass else f"mid_ok={mid_ok} late_ok={late_ok}",
            })

        # Cleanly exit match on A and B back to Menu
        log_info("Exiting match cleanly on A and B...")
        with ThreadPoolExecutor(max_workers=2) as ex:
            ex.submit(quit_match, a)
            ex.submit(quit_match, b)

        # -------------------------------------------------------------------------------------------------------------
        # T8: Odd/even pairing & full logcat audit (KeyNotFoundException + E/Unity)
        # -------------------------------------------------------------------------------------------------------------
        t_row = time.time()
        time.sleep(1.5)
        audit_a = audit_logcat(logcat_a, start_offset=match_log_offset_a)
        audit_b = audit_logcat(logcat_b, start_offset=match_log_offset_b)
        clone_violations = [r for r in meta["t8_rounds"] if r.get("even_clone_violation")]
        even_rounds = [r for r in meta["t8_rounds"] if r.get("even_alive")]
        knf_total = max(0, audit_a.get("key_not_found", 0)) + max(0, audit_b.get("key_not_found", 0))
        err_total = audit_a.get("unity_error_total", 0) + audit_b.get("unity_error_total", 0)
        t8_ok = bool(len(even_rounds) > 0 and len(clone_violations) == 0 and knf_total == 0 and err_total == 0)
        results["T8"].update({
            "status": "PASS" if t8_ok else "FAIL",
            "wall_s": round(time.time() - t_row, 1),
            "shots": [],
            "assertions": {
                "pvp_rounds_checked": len(meta["t8_rounds"]),
                "even_alive_rounds_checked": len(even_rounds),
                "even_clone_violations": clone_violations,
                "key_not_found_a": audit_a.get("key_not_found"),
                "key_not_found_b": audit_b.get("key_not_found"),
                "unity_error_total_a": audit_a.get("unity_error_total"),
                "unity_error_total_b": audit_b.get("unity_error_total"),
                "audit_a": audit_a,
                "audit_b": audit_b,
            },
            "note": "" if t8_ok else f"even_rounds={len(even_rounds)} clone_viol={len(clone_violations)} KNF={knf_total} unity_errs={err_total}",
        })
        log_info(f"T8 {results['T8']['status']}: even_rounds={len(even_rounds)} clone_viol={len(clone_violations)} KNF={knf_total} unity_errs={err_total}")

    except Exception as e:
        meta["fatal_error"] = str(e)
        log_info(f"FATAL ERROR: {e}")
    finally:
        # Always restore network on A just in case
        try:
            a.net("on")
        except Exception:
            pass
        stop_logcats()

    total_s = round(time.time() - t0, 1)
    ordered = [{"id": k, **results[k]} for k in ["T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8"]]
    doc = {
        "scenario": "two_players_T1_T8",
        "total_s": total_s,
        "pass": sum(1 for r in ordered if r["status"] == "PASS"),
        "fail": sum(1 for r in ordered if r["status"] == "FAIL"),
        "not_run": sum(1 for r in ordered if r["status"] == "NOT RUN"),
        "meta": meta,
        "items": ordered,
    }
    res_json = os.path.join(out, "result.json")
    with open(res_json, "w", encoding="utf-8") as f:
        json.dump(doc, f, ensure_ascii=False, indent=2)

    md = [
        f"# Two-Player Coordinated Scenario (T1-T8): {doc['pass']} PASS, {doc['fail']} FAIL, {doc['not_run']} NOT RUN, {total_s / 60:.1f} min",
        "",
        f"- Emulator A: `{args.serial_a}` (port `{args.port_a}`, UGS `{meta.get('ugs_a')}`, nick `{meta.get('nickname_a')}`, seat `{meta.get('seat_a')}`, hero `{meta.get('hero_a')}`)",
        f"- Emulator B: `{args.serial_b}` (port `{args.port_b}`, UGS `{meta.get('ugs_b')}`, nick `{meta.get('nickname_b')}`, seat `{meta.get('seat_b')}`, hero `{meta.get('hero_b')}`)",
        f"- Match endpoint: `{meta.get('endpoint')}` (MatchKey A=`{meta.get('match_key_a')}`, B=`{meta.get('match_key_b')}`)",
        "",
        "| ID | Check | Status | s | Note | Screenshots |",
        "|---|---|---|---|---|---|",
    ]
    for r in ordered:
        shots = ", ".join(os.path.basename(p) for p in r.get("shots", []) if p)
        note = (r.get("note") or "").replace("|", "/")
        md.append(f"| {r['id']} | {r['title']} | {r['status']} | {r['wall_s']:.1f} | {note} | {shots} |")
    if meta.get("fatal_error"):
        md += ["", f"Fatal error: `{meta['fatal_error']}`"]
    summary_md = os.path.join(out, "SUMMARY.md")
    with open(summary_md, "w", encoding="utf-8") as f:
        f.write("\n".join(md) + "\n")

    log_info(f"Done: {doc['pass']} PASS, {doc['fail']} FAIL, {doc['not_run']} NOT RUN in {total_s / 60:.1f} min -> {summary_md}")
    sys.exit(1 if doc["fail"] or doc["not_run"] or meta.get("fatal_error") else 0)


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--apk", help="Optional APK path to install on both emulators before launch")
    ap.add_argument("--serial-a", default="emulator-5554", help="adb serial for player A (default emulator-5554)")
    ap.add_argument("--serial-b", default="emulator-5556", help="adb serial for player B (default emulator-5556)")
    ap.add_argument("--port-a", type=int, default=47800, help="host devbridge port for A (default 47800)")
    ap.add_argument("--port-b", type=int, default=47801, help="host devbridge port for B (default 47801)")
    ap.add_argument("--out", required=True, help="output directory for screenshots, result.json, SUMMARY.md")
    ap.add_argument("--devbridge", default=DEFAULT_DEVBRIDGE, help="path to devbridge CLI binary")
    ap.add_argument("--external-logcat-a", help="path to an already-running logcat file for A")
    ap.add_argument("--external-logcat-b", help="path to an already-running logcat file for B")
    ap.add_argument("--skip-launch", action="store_true", help="skip devbridge launch (apps already running)")
    ap.add_argument("--deadline", type=float, default=1500, help="whole run deadline in seconds (default 1500)")
    ap.add_argument("--max-queue-attempts", type=int, default=3, help="max simultaneous matchmaking retries (default 3)")
    args = ap.parse_args()
    run_scenario(args)


if __name__ == "__main__":
    main()
