# Benchmarks

Measured against [unity-mcp](https://github.com/CoplayDev/unity-mcp) v10.3.0 on the same editor and the same tasks ([method](../bench/METHOD.md), [raw data](../bench/results/)):

- **25x fewer tokens before the first action.** The bridge costs an agent 1,148 tokens of rules and `--help`; unity-mcp's default tool list is 29,168 (17,606 with every optional tool group off).
- **2.3x fewer tokens across 12 common tasks** (1,068 vs 2,408), because answers are short text instead of JSON envelopes.
- **2x to 3.6x faster on reads and Inspector edits.** Reading the editor state, the hierarchy or a component, and setting a field take 0.04 to 0.06 s vs 0.08 to 0.19 s. A bridge call starts in 0.05 s; the MCP server needs 2.0 s to start and connect. unity-mcp is faster at other tasks, so a whole fix-play-check job took about the same time (18.2 s vs 19.8 s).

## Fixed context before the first action

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/context-dark.svg">
  <img alt="Tokens in context before the first Unity action: bridge rules and help 1,148; with the full manual 5,786; unity-mcp core tools only 17,606; unity-mcp default 29,168" src="img/context-light.svg">
</picture>

## Twelve tasks

Twelve tasks, each done the way each tool's own docs say, ten measured runs after two warm-ups, medians shown. Tokens counted with `o200k_base` for both tools, request plus response. Below are the tasks where the bridge does better, plus the ones where the two tools are about equal (within 15%). All twelve tasks, losses included, are in [bench/RESULTS.md](../bench/RESULTS.md), and every number traces to rows in [`bench/results/`](../bench/results/).

## Where the bridge is faster

| Task | Bridge | unity-mcp | |
|---|---:|---:|---|
| Find an object, read a component | 0.05 s | 0.19 s | **3.6x faster** |
| List the scene hierarchy | 0.05 s | 0.14 s | **2.8x faster** |
| Set a serialized field | 0.06 s | 0.15 s | **2.6x faster** |
| Read the editor state | 0.04 s | 0.08 s | **2.0x faster** |
| Run a C# snippet | 1.25 s | 1.71 s | **1.4x faster** |
| Camera screenshot to a file | 0.24 s | 0.32 s | **1.3x faster** |
| Cold start to the first answer | 0.05 s | 2.05 s | **45x faster** |

The gaps on reads and edits are a tenth of a second per call; they add up over a long session. About equal: adding a component (0.17 s vs 0.18 s) and play, wait, stop (7.1 s for both).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/tasks-faster-dark.svg">
  <img alt="Tasks where the bridge is faster, in seconds: find object and read component 0.05 vs 0.19 (3.6x); list hierarchy 0.05 vs 0.14 (2.8x); set a field 0.06 vs 0.15 (2.6x); read editor state 0.04 vs 0.08 (2.0x); run a C# snippet 1.25 vs 1.71 (1.4x); camera screenshot 0.24 vs 0.32 (1.3x); about equal: add a component 0.17 vs 0.18" src="img/tasks-faster-light.svg">
</picture>

## Where the bridge uses fewer tokens

| Task | Bridge | unity-mcp | |
|---|---:|---:|---|
| Fixed context before the first action | 1,148 | 17,606 to 29,168 | **15x to 25x fewer** |
| List the scene hierarchy | 62 | 442 | **7.1x fewer** |
| Create an object | 97 | 311 | **3.2x fewer** |
| Read the editor state | 151 | 442 | **2.9x fewer** |
| Find an object, read a component | 52 | 151 | **2.9x fewer** |
| Run EditMode tests | 136 | 372 | **2.7x fewer** |
| Recompile, get errors | 67 | 171 | **2.6x fewer** |
| Play, wait for a condition, stop | 83 | 123 | **1.5x fewer** |
| Camera screenshot to a file | 95 | 122 | **1.3x fewer** |
| All twelve tasks together | 1,068 | 2,408 | **2.3x fewer** |

About equal: running a C# snippet (61 vs 68 tokens).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/tasks-fewer-tokens-dark.svg">
  <img alt="Tasks where the bridge uses fewer tokens: list hierarchy 62 vs 442 (7.1x); create an object 97 vs 311 (3.2x); read editor state 151 vs 442 (2.9x); find object and read component 52 vs 151 (2.9x); run tests 136 vs 372 (2.7x); recompile 67 vs 171 (2.6x); play, wait, stop 83 vs 123 (1.5x); camera screenshot 95 vs 122 (1.3x); about equal: run a C# snippet 61 vs 68" src="img/tasks-fewer-tokens-light.svg">
</picture>

A realistic job, from a project with a compile error: read the errors, fix the file, recompile, enter Play, wait until the game is ready, read a value, take a screenshot, stop. The bridge used **1.8x fewer tokens** (341 vs 606) and **7 round trips instead of 9**. The time was about the same: 18.2 s vs 19.8 s.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="img/scenario-dark.svg">
  <img alt="Scenario totals: 341 vs 606 tokens, 18.2 vs 19.8 seconds, 7 vs 9 round trips" src="img/scenario-light.svg">
</picture>

**Where unity-mcp does better.** It creates objects 4x faster, because it has a create tool and the bridge compiles a C# snippet for it. Its answers are shorter for setting a field, adding a component and reading the console, and it recompiled, ran the tests and read the console faster in our runs. The numbers are in [bench/RESULTS.md](../bench/RESULTS.md).

**What these numbers do not show.** One Linux machine with software rendering; Claude's own tokenizer is not public, so absolute counts differ somewhat; some MCP clients load tool definitions lazily, which lowers unity-mcp's fixed cost; agent thinking time is not included. Everything is in [bench/METHOD.md](../bench/METHOD.md), with three commands to reproduce.
