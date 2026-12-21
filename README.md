<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/deck-lockup-reverse.svg">
    <img alt="Frugale Deck" src="docs/brand/deck-lockup.svg" width="320">
  </picture>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%2010%2F11-0078D4?logo=windows&logoColor=white" alt="Platform: Windows 10/11">
  <img src="https://img.shields.io/badge/license-MIT-F5B94A" alt="License: MIT">
  <img src="https://img.shields.io/badge/built%20with-Tauri%202-24C8DB?logo=tauri&logoColor=white" alt="Built with Tauri 2">
  <img src="https://img.shields.io/badge/status-0.1.0%20in%20development-lightgrey" alt="Status: 0.1.0 in development">
</p>

Open-source desktop client for the official Claude Code CLI. It runs the real terminal and adds what the CLI lacks: session history, attachments, voice, several accounts, usage limits, and automatic handoff with [Frugale](https://github.com/Frugale/frugale).

![Frugale Deck: demo sessions grouped by folder, two chats side by side in split view, and the details of the focused chat with its tasks and failed delegates](docs/screenshots/main.png)

## How it fits together

One window runs as many Claude Code chats as you open, side by side, each in its own tab. Accounts, plugins, projects, and settings live around it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/overview-dark.png">
  <img src="docs/charts/overview-light.png" alt="Frugale Deck: every Claude Code chat you run, in one window. Tabs or a split view of up to four chats, each a real terminal, with sessions, accounts, plugins and projects around them. An illustration of the app shows a tab bar, a sidebar with workspaces and groups, two chats in split view with the focused one outlined in yellow, a Chat details panel for pane 1 (state, account, tasks, delegates), and a status bar with the account, context use and accent colors. Split view: up to 4 chats side by side, details follow the focus. Accounts: switch once and every open chat follows. Plugins and MCP: Frugale and others, one sign-in for all. Projects: workspaces and groups with their folders." width="880">
</picture>

## Features

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/charts/features-dark.png">
  <img src="docs/charts/features-light.png" alt="What Frugale Deck does. Real terminal: official Claude Code, a tab per chat. Session history: search, resume and pin every session. Automatic handoffs: starts on its own from 150K tokens. Several accounts: switch every open chat at once. Voice and files: attach files, dictate locally. MCP and plugins: one MCP sign-in for all accounts." width="880">
</picture>

The tiles are the short version. In full:

| Area | What you get |
|---|---|
| Terminal and tabs | The official Claude Code binary in a PTY (xterm), one tab per chat, pinnable tabs, context and usage-limit meters, optional mouse clicks in menus, optional administrator chats |
| Sessions and history | Index of every local session with search by title and message, optional AI search, resume, pins, spaces and tags, grouping by folder or topic, archive that never deletes, and the last 7, 30 or 90 days (or all) loaded in the sidebar |
| Chat history view | Earlier sessions of a chat show above the terminal as a chat with markdown, plus tasks and commands as system rows |
| Handoffs | Offered at the end of a turn and again after a restart. Starts on its own from 150K tokens of context after a delay you set, with an optional note box. Opens in the same tab with session history, replaces the old tab, or opens a new tab |
| Accounts and limits | Several Claude accounts switched for every open chat at once, usage limits per account, and delegate accounts for Frugale: Claude, Codex, Grok, Antigravity, API keys, and OpenCode with a multi-model picker |
| Voice and attachments | Attach files and folders to the prompt. Dictate with a local whisper.cpp model or Anthropic's voice mode. Optional screen recorder that sends key frames and speech to a chat |
| MCP and plugins | MCP servers per folder, workspace, group, or all chats, with one sign-in shared by your accounts. Plugins and the Frugale plugin managed in Deck |
| Settings and languages | Permissions, accent color, performance limits for what chats start, privacy, debug log. 18 locale files covering 14 languages, picked from your system language |
| Chat details | A side panel per chat with its state, account, model, context and tokens, plus its tasks, delegates, commands and monitors. Failed items show why they failed |
| Summaries | Optional, with a small model: long titles shortened to one line, failure reasons and results cut to the cause, and a one-line description per task or command. Cached, with the original one click away |
| Notifications | A stack in a corner of the window for summary progress, chats that finished or wait for you, failures and updates. Settings > Notifications sets the corner, how long they stay, how many show at once and which kinds appear |
| Installer and updates | Styled setup and uninstaller. Settings > Updates shows Deck and the Frugale plugin with when they were last checked. Updates come from GitHub releases; on the computer that builds Deck, each new local build shows up too |

## Screenshots

All captured from the release build with demo sessions.

**Chat details.** Tasks, delegates and commands of the open chat; a failed delegate shows why it failed.

![Chat details panel with tasks and commands, and the card of a failed delegate with its failure reason](docs/screenshots/details.png)

**Notifications.** Failed delegates, finished chats, summary progress and updates, in the corner of the window you pick.

![Notification stack in the bottom-right corner: a failed delegate and a failed command, each with its reason and a See details button](docs/screenshots/notifications.png)

**Search.** Finds chats by title and message; Ask AI searches by description.

![Chat search with a match and the Ask AI options](docs/screenshots/search.png)

**Settings > Chats.** Handoff behavior and which texts get summarized.

![Settings, Chats section, with its subsections in the nav](docs/screenshots/settings-chats.png)

**Settings > Notifications.** Corner, duration, how many at once, and which kinds.

![Settings, Notifications section](docs/screenshots/settings-notifications.png)

Releases do not carry a downloadable installer yet, so build it from source (below).

## Principles

1. The terminal is the real one. Deck runs the official Claude Code binary unchanged, in a PTY.
2. Zero added tokens. No feature adds to the prompt, MCP servers, or model calls. If one does, it is optional and off.
3. Deck never touches your Claude login. Login is the official flow inside the terminal. The one exception: Deck copies the `mcpOAuth` entries of `.credentials.json` between your own accounts on this computer, so one MCP sign-in serves them all.
4. Nothing is lost. Archiving never deletes, and Deck keeps its own copy of every session.

## Install

Build `frugale-deck-setup.exe` (see [Build from source](#build-from-source)); it is written to `setup/target/release/`. It is one window in Deck's own design around the NSIS installer, which runs silently inside it. The setup:

- installs for the current user (no administrator rights) or for all users (Program Files, Windows asks for permission), in the folder you choose
- can show your existing Claude Code and Claude Desktop sessions in Deck without moving them, and offers an import and clean step for plugins, MCP servers, and old sessions, with a backup first
- can install OpenCode so Frugale can delegate light tasks to free models
- opens Deck when it finishes, and updates an existing install in place. An install under the old name, Frugal Deck, is replaced: its shortcuts, uninstall entry and program folder go, its data does not
- on the first start, Deck renames its data folders (`~/.frugal-deck`, `~/Frugal Deck`, the plugin data and store) to the new names and records what it did in `~/.frugale-deck/migration.log`
- doubles as the uninstaller, with choices for what to keep and an optional backup zip

Deck then checks GitHub releases of `Frugale/deck` for newer versions. Releases are not signed.

## Requirements

- Windows 10 or 11, 64-bit
- [Claude Code](https://docs.claude.com/en/docs/claude-code) installed. Deck wraps it and does not bundle it
- WebView2 runtime (the installer downloads it if missing)
- Optional: Node.js and npm for OpenCode, Python for Frugale's delegation, a Frugale plugin install for handoffs

## Build from source

Needs Rust, Node.js, and the Tauri CLI (`cargo install tauri-cli`).

```powershell
npm install

# 1. The app and its NSIS installer
cd src-tauri
cargo tauri build --bundles nsis

# 2. The setup that embeds that installer (frugale-deck-setup.exe)
cd ../setup
cargo build --release

# Checks
cd ..
foreach ($f in Get-ChildItem test\*.check.mjs) { node $f.FullName }
cargo test --manifest-path src-tauri/Cargo.toml
```

## Project layout

| Folder | Content |
|---|---|
| `src/renderer/` | Window UI: `app.js`, styles, markdown, i18n, and `locales/` |
| `src-tauri/` | Rust backend (PTY, index, accounts, MCP, handoff, voice, recorder, updates) and the NSIS installer files |
| `setup/` | Rust source and UI of `frugale-deck-setup.exe` |
| `test/` | Node checks for the renderer (`*.check.mjs`) |
| `docs/` | Requirements, plan, decisions, research, brand marks, charts, screenshots |
| `assets/` | App icon |
| `spikes/` | Throwaway experiments |

## Documents

| File | Content |
|---|---|
| [docs/REQUIREMENTS.md](docs/REQUIREMENTS.md) | Everything requested for the client |
| [docs/PLAN.md](docs/PLAN.md) | Complete 0.1.0 plan, by phases |
| [docs/DECISIONS.md](docs/DECISIONS.md) | Decisions made, reasons, and alternatives |
| [docs/RESEARCH.md](docs/RESEARCH.md) | Verified data, token measurement, competitors, and sources |

## License

MIT. See [LICENSE](https://github.com/Frugale/deck/blob/main/LICENSE).
