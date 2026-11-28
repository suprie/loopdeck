# LoopDeck Iced prototype

Run the prototype from the LoopDeck repository on macOS. It uses your installed, signed-in Codex CLI.

```sh
cargo run --locked --manifest-path prototypes/iced-workspace/Cargo.toml -- "$PWD"
```

The path after `--` opens a project directly. The project picker reads LoopDeck’s existing registry. **Open Folder…** opens another local folder, and you can drag the divider to resize the sidebar.

Try asking **What does this repository do? Cite the README.** Then ask **Which command starts it in development mode?** Use **⌘ Return** or **Send**. Codex runs in read-only mode, and the reply appears as Codex generates it. Tool calls appear inline with their status and available details. Scroll up to pause auto-follow, then return to the bottom to resume it. **New Chat** starts a separate conversation for the current project.

The prototype keeps project selections, drafts, and chat history in memory. Its Codex sessions use the CLI’s own session storage for follow-up turns. The installed LoopDeck app can run alongside it.
