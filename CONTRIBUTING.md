# Contributing

Thanks for helping. The bridge is small on purpose: one Rust binary and one editor folder, no server, no extra runtime.

## Report a problem

Open an issue with the command you ran, what it printed (add `-v`), your OS and Unity version. If an agent hit the problem, `unity-bridge report` usually shows it already: paste the relevant lines.

## Build and test

```sh
cd cli
cargo build --release          # the client
cargo test                     # client tests
```

The editor side is plain C# in `unity/Editor`. Copy it into a test project as `Assets/Editor/AgentBridge` (or use the package path), open the project, and check a few commands:

```sh
UNITY_BRIDGE_PROJECT=/path/to/TestProject unity-bridge open
unity-bridge status
unity-bridge run -e 'Application.unityVersion'
```

## Pull requests

- One change per pull request, with a line in the description on how you checked it.
- Keep output compact: every line a command prints is read by an agent and paid for in tokens. Add detail behind `-v` or `--json`, not in the default output.
- A new command needs a line in `unity-bridge --help`, a row in `docs/COMMANDS.md`, and a test in the client when it parses arguments.
- Do not change the command and result file formats without a version bump on both sides.

## Benchmarks

`bench/` holds the comparison with an MCP server. If you change a command that the benchmark uses, re-run it (see `bench/METHOD.md`) and commit the new results together with the regenerated charts. Never edit numbers by hand.

## Licence

By contributing you agree that your contribution is licensed under the MIT licence of this repository.
