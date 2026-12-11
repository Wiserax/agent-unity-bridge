"""The task list, each done through both tools the way their own docs say to do it.

A task returns the list of steps (round trips) it took. setup/cleanup run outside the measurement and always
through the bridge, so both tools start every run from the same editor state.
"""
import itertools
import time
from pathlib import Path

import config
from harness import instance_id

CAPTURES = config.PROJECT / "Captures"
BROKEN = config.PROJECT / "Assets" / "Scripts" / "Broken.cs"
BROKEN_TEXT = "public class Broken\n{\n    int value = ;\n}\n"
MCP_SHOTS = config.PROJECT / "Assets" / "Screenshots"


def break_script():
    BROKEN.write_text(BROKEN_TEXT)


def fix_script():
    for p in (BROKEN, BROKEN.with_suffix(".cs.meta")):
        if p.exists():
            p.unlink()


def ensure_stopped(b):
    b("stop", check=False)


def ensure_clean_compile(b):
    fix_script()
    b("refresh", check=False)


def remove_cube(b):
    b("run", "-e", 'foreach (var g in Object.FindObjectsByType<GameObject>(FindObjectsSortMode.None)) '
                   'if (g.name == "BenchCube") Object.DestroyImmediate(g); return "ok";', check=False)


def save_scene(b):
    """Tests refuse to start over unsaved scene edits (the bridge) or may ask to save; start from the saved scene."""
    b("open-scene", "Assets/Scenes/Bench.unity", "--force", check=False)


def remove_rigidbody(b):
    b("remove-component", "Player", "Rigidbody", check=False)


def clear_mcp_shots(b):
    if MCP_SHOTS.exists():
        for f in MCP_SHOTS.iterdir():
            f.unlink()
        MCP_SHOTS.rmdir()
        meta = MCP_SHOTS.with_suffix(".meta")
        if meta.exists():
            meta.unlink()
        b("refresh", check=False)


# ---------------------------------------------------------------------------------------------------------------
# Tasks: (bridge steps, mcp steps)
# ---------------------------------------------------------------------------------------------------------------

def b_state(b):
    return [b("status")]


def m_state(m):
    return [m.read("mcpforunity://editor/state")]


def b_console(b):
    return [b("console")]


def m_console(m):
    return [m("read_console", action="get", types=["error", "warning"])]


def b_hierarchy(b):
    return [b("dump")]


def m_hierarchy(m):
    return [m("manage_scene", action="get_hierarchy")]


def b_read_component(b):
    return [b("get", "Player", "Mover")]


def m_read_component(m):
    found = m("find_gameobjects", search_term="Player")
    iid = instance_id(found)
    return [found, m.read(f"mcpforunity://scene/gameobject/{iid}/component/Mover")]


def b_set_field(b):
    return [b("set", "Player", "Mover.speed", "2")]


def m_set_field(m):
    return [m("manage_components", action="set_property", target="Player", component_type="Mover",
              property="speed", value=2)]


def b_add_component(b):
    return [b("add-component", "Player", "Rigidbody")]


def m_add_component(m):
    return [m("manage_components", action="add", target="Player", component_type="Rigidbody")]


# Every run sends a new snippet (a different constant), so neither tool can answer from a compile cache:
# an agent rarely sends the same code twice.
_serial = itertools.count(1)


def b_create(b):
    n = next(_serial)
    return [b("run", "-e", 'var g = GameObject.CreatePrimitive(PrimitiveType.Cube); g.name = "BenchCube"; '
                           f'g.transform.position = new Vector3(2, 0.5f, {n} * 0.001f); '
                           'Undo.RegisterCreatedObjectUndo(g, "Create BenchCube"); return g.name;')]


def m_create(m):
    n = next(_serial)
    return [m("manage_gameobject", action="create", name="BenchCube", primitive_type="Cube", position=[2, 0.5, n * 0.001])]


SNIPPET = "return UnityEngine.Object.FindObjectsByType<Transform>(FindObjectsSortMode.None).Length + {n} * 0;"


def b_snippet(b):
    return [b("run", "-e", SNIPPET.format(n=next(_serial)))]


def m_snippet(m):
    return [m("execute_code", action="execute", code=SNIPPET.format(n=next(_serial)))]


def b_play_wait_stop(b):
    return [b("play"), b("wait", "active:Ready", "--timeout", "120"), b("stop")]


def poll_until(m, check, timeout=120):
    """An MCP client has no blocking wait: poll until check(step) holds. Every poll is a round trip."""
    steps = []
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < timeout:
        s = check[0](m)
        steps.append(s)
        if check[1](s):
            return steps
    raise TimeoutError("poll timed out")


READY = (lambda m: m("find_gameobjects", search_term="Ready"), lambda s: instance_id(s) is not None)


def m_play_wait_stop(m):
    steps = [m("manage_editor", action="play")]
    steps += poll_until(m, READY)
    steps.append(m("manage_editor", action="stop"))
    return steps


def b_screenshot(b):
    return [b("screenshot", str(CAPTURES / "bridge.png"), "--camera", "main")]


def m_screenshot(m):
    return [m("manage_camera", action="screenshot", camera="Main Camera")]


def m_screenshot_inline(m):
    return [m("manage_camera", action="screenshot", camera="Main Camera", include_image=True)]


def b_compile_errors(b):
    return [b("refresh")]


def m_compile_errors(m):
    return [m("refresh_unity", mode="force", scope="all", compile="request", wait_for_ready=True),
            m("read_console", action="get", types=["error"])]


def b_tests(b):
    return [b("run-tests", "EditMode")]


def m_tests(m):
    steps = [m("run_tests", mode="EditMode")]
    import json
    try:
        data = json.loads(steps[0].response)
        job = (data.get("data") or {}).get("job_id") or data.get("job_id")
    except ValueError:
        job = None
    t0 = time.perf_counter()
    while time.perf_counter() - t0 < 600:
        s = m("get_test_job", job_id=job, wait_timeout=60)
        steps.append(s)
        low = s.response.lower()
        if '"status": "succeeded"' in low or '"status":"succeeded"' in low or '"status": "failed"' in low \
                or '"status":"failed"' in low or '"completed"' in low:
            break
    return steps


TASKS = [
    dict(id="state", expect=(r'bridge: idle', r'ready_for_tools'), label="Read editor state", bridge=b_state, mcp=m_state),
    dict(id="hierarchy", expect=(r'Player', r'Player'), label="List scene hierarchy", bridge=b_hierarchy, mcp=m_hierarchy),
    dict(id="read_component", expect=(r'speed', r'speed'), label="Find object, read component", bridge=b_read_component, mcp=m_read_component),
    dict(id="set_field", expect=(r'speed: .* -> 2', r'Properties set'), label="Set a serialized field", bridge=b_set_field, mcp=m_set_field),
    dict(id="add_component", expect=(r'Rigidbody', r'"success":\s*true'), label="Add a component", bridge=b_add_component, mcp=m_add_component,
         cleanup=remove_rigidbody),
    dict(id="create", expect=(r'BenchCube', r'"success":\s*true'), label="Create an object", bridge=b_create, mcp=m_create, cleanup=remove_cube),
    dict(id="snippet", expect=(r'\n\s+\d+', r'"success":\s*true'), label="Run a C# snippet", bridge=b_snippet, mcp=m_snippet),
    dict(id="screenshot", expect=(r'\.png', r'\.png'), label="Camera screenshot (file)", bridge=b_screenshot, mcp=m_screenshot),
    dict(id="play_wait_stop", expect=(r'active:Ready after', r'"instanceIDs":\s*\[-?\d'), label="Play, wait for condition, stop", bridge=b_play_wait_stop, mcp=m_play_wait_stop,
         cleanup=ensure_stopped),
    dict(id="compile_errors", expect=(r'Broken\.cs', r'Broken\.cs'), label="Recompile, get errors", bridge=b_compile_errors, mcp=m_compile_errors,
         setup=lambda b: break_script(), cleanup=ensure_clean_compile),
    dict(id="console", expect=(r'Broken\.cs', r'Broken\.cs'), label="Read console after compile error", bridge=b_console, mcp=m_console,
         setup_once=lambda b: (break_script(), b("refresh", check=False)), cleanup_once=ensure_clean_compile),
    dict(id="tests", expect=(r'3 passed|passed: 3|3/3', r'"passed":\s*3'), label="Run EditMode tests", bridge=b_tests, mcp=m_tests, setup=save_scene),
]
