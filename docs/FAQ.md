# FAQ

**Does my agent need MCP support?** No. Any agent that can run a shell command can use the bridge: Claude Code, Codex CLI, Gemini CLI, Aider, your own scripts.

**Can I use it together with unity-mcp?** Yes. The benchmark ran both in the same editor.

**Why count tokens with an OpenAI tokenizer?** It is published and reproducible; Claude's is not. Both tools are counted with the same one, so the ratios are fair; absolute numbers for Claude differ somewhat.

**Is the fixed-context number fair? Some clients load MCP tools lazily.** Then unity-mcp's fixed cost is lower in that client, and the per-task numbers are the ones to compare. We count what the server returns from `tools/list`, which most clients hand to the model as is.

**Does the bridge send anything anywhere?** No. It reads and writes files in your project and in `~/.config/unity-bridge`.

**What happens when a modal dialog is open in the editor?** The editor's main thread is blocked, so the bridge waits and `status` says the heartbeat is old. A person has to close the dialog.
