# Agent-Unity Bridge and unity-mcp

A feature comparison with [unity-mcp](https://github.com/CoplayDev/unity-mcp) v10.3.0. For speed and token numbers see [BENCHMARKS.md](BENCHMARKS.md).

| | Agent-Unity Bridge | unity-mcp |
|---|---|---|
| Interface | Shell command, any agent with a terminal | MCP tools, any MCP client, including chat apps without a shell |
| Fixed context | 1,148 tokens (rules + `--help`) | 17,606 to 29,168 tokens (by tool groups) |
| Runtime | One native binary, no server | Python server via `uv`, stdio or HTTP |
| Editor state, hierarchy, components | `status`, `state`, `dump`, `get` | resources, `manage_scene`, `find_gameobjects` |
| Set fields, add and remove components | yes, with Undo and prefab overrides | yes |
| Create objects, prefabs, materials, assets | through a `run` snippet | dedicated tools |
| C# snippets in the editor | `run`: compiled outside the editor against your assemblies; may `yield` over frames | `execute_code`: a method body, Roslyn if installed, else C# 6 |
| Play, stop, screenshots (game view, camera, scene view, several angles) | yes | yes |
| Image inline in the answer | no, always a file path | optional |
| A blank capture fails the command | yes | no equivalent found |
| Block until a game condition holds | `wait active:X`, `text:X`, `scene:X` | no, the client polls |
| Tap UI by name or visible text, list texts and clickables | yes | no built-in tool |
| Compile and list errors in one answer | `refresh` | `refresh_unity` + `read_console` |
| Console | repeats folded, markers, `--since` | `read_console` with filters and paging |
| Tests | `run-tests` waits and returns totals | `run_tests` + `get_test_job` |
| Editor health: reload timing, restart of a slow editor | yes | no equivalent found |
| Many agents on one editor: command queue, a person's Play session protected | yes | no equivalent found (routes between several editors) |
| Agent hooks: session rules, block direct Unity commands | for Claude Code | no |
| Script editing tools | no, agents edit files directly | yes, with validation |
| Build, packages, profiler, animation, VFX, shaders, UI Toolkit, ProBuilder, Cinemachine | no | yes |
| Unity API docs and reflection lookup | no | yes |
| Unity versions | Unity 6 | 2021.3 to 6.x |
| Platforms | macOS, Linux (Windows untested) | Windows, macOS, Linux |

## When to pick unity-mcp instead

Your client only speaks MCP (a desktop chat app, some IDE assistants); you want an agent to build content through many specialised tools (materials, VFX, animation, builds, profiling); you are on Windows or an older Unity. It is a mature, widely used project with a large tool catalogue. The bridge is for coding agents with a shell that spend long sessions in one project and care about context and round trips.
