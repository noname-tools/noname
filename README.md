<div align="center">

<pre>
   ____  ____  ____  ____ _____ ___  ___
  / __ \/ __ \/ __ \/ __ `/ __ `__ \/ _ \
 / / / / /_/ / / / / /_/ / / / / / /  __/
/_/ /_/\____/_/ /_/\__,_/_/ /_/ /_/\___/
</pre>

**A quiet terminal UI for Claude Code, written in Rust**

Themes, animated backgrounds, a built-in code editor, image paste and live usage bars.<br>
Runs on your Claude subscription. Linux, macOS and Windows.

[![CI](https://img.shields.io/github/actions/workflow/status/noname-tools/noname/ci.yml?branch=main&style=flat-square&label=ci)](https://github.com/noname-tools/noname/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/noname-tools/noname?include_prereleases&style=flat-square&color=b497ff&label=release)](https://github.com/noname-tools/noname/releases)
[![crates.io](https://img.shields.io/crates/v/noname?style=flat-square&color=d0a9ff)](https://crates.io/crates/noname)
[![Rust](https://img.shields.io/badge/rust-2024-b497ff?style=flat-square&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![license](https://img.shields.io/badge/license-AGPL--3.0-f38ba8?style=flat-square)](LICENSE)

<picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-dark.gif"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-light.gif"><img src="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-dark.gif" width="860" alt="noname terminal UI for Claude Code: streaming answers, tool calls and an animated starfield background"></picture>

[Install](#install) · [Usage](#usage) · [Keys and commands](#keys-and-commands) · [Code view](#code-view) · [Engines](#engines) · [Customize](#customize) · [FAQ](#faq)

</div>

---

## What it is

noname is a terminal UI (TUI) for [Claude Code](https://claude.com/claude-code), built in Rust with [ratatui](https://ratatui.rs). It replaces Claude Code's interface, not its engine: the official `claude` CLI runs underneath, so your login, subscription, plugins, skills, MCP servers and hooks keep working exactly as before.

It is a single self-contained binary with no runtime to install. It is made for [kitty](https://sw.kovidgoyal.net/kitty) with a transparent background, but it works in any terminal.

## Features

**Chat**
- streaming text, thinking and tool calls; diffs write themselves in line by line
- permissions and questions inline in the chat, no modal screens
- rewind with `esc esc`, side questions with `/btw`, find in the chat with `ctrl+f`
- image paste, `@` file mentions, unfoldable pasted text, `$EDITOR` for long prompts

**Overview**
- live bars for context, the 5-hour limit and the weekly limit
- time, tokens and cost under every answer; `/stats` for usage over time
- background shells and subagents in `/tasks`, `/diff` for the workspace, `/mcp` for servers

**Look**
- five built-in themes (default, dracula, tokyo-night, catppuccin mocha, sunflower) plus your own
- animated backgrounds: starfield, matrix, rain, snow and an eye that follows the mouse, or programs like cava and cbonsai
- true colour where the terminal supports it, a 256 or 16 colour fallback where not (Terminal.app, tmux, the Linux console)

**More**
- a [code view](#code-view) with file tree, tabs, git gutter, language servers and vim keys
- [environments](#environments): skill sets that only load when you ask for them
- other [engines](#engines): any model through the native engine (Ollama, OpenRouter, OpenAI, Gemini, Anthropic API and more), plus Codex, opencode and the Antigravity CLI
- local voice dictation, remote control from claude.ai, self updates on a stable or nightly track

<table>
<tr>
<td><picture><source media="(prefers-color-scheme: dark)" srcset="assets/start-dark.png"><source media="(prefers-color-scheme: light)" srcset="assets/start-light.png"><img src="assets/start-dark.png" alt="noname start screen with the logo, input box and usage bars for context, 5-hour and weekly limits"></picture></td>
<td><picture><source media="(prefers-color-scheme: dark)" srcset="assets/commands-dark.png"><source media="(prefers-color-scheme: light)" srcset="assets/commands-light.png"><img src="assets/commands-dark.png" alt="noname showing an edit diff, a failing and a passing cargo test, and the slash command menu"></picture></td>
</tr>
</table>

## Install

You need a logged-in [Claude Code](https://claude.com/claude-code) (`claude` on your `PATH`).

**Linux and macOS**

```sh
curl -fsSL https://github.com/noname-tools/noname/releases/latest/download/install.sh | sh
```

**Windows** (PowerShell)

```powershell
irm https://github.com/noname-tools/noname/releases/latest/download/install.ps1 | iex
```

**Package managers**

| | |
|---|---|
| Homebrew | `brew tap noname-tools/noname && brew trust noname-tools/noname && brew install noname` |
| Scoop | `scoop bucket add noname https://github.com/noname-tools/scoop-noname && scoop install noname` |
| Cargo | `cargo install noname` |
| Debian, Ubuntu, Fedora | `.deb` and `.rpm` from the [latest release](https://github.com/noname-tools/noname/releases/latest) |
| Arch Linux | AUR packages are coming |

**Docker.** Claude Code is installed into the volume with Anthropic's installer on first start, then you sign in once:

```sh
docker run -it --rm -v noname-home:/root -v "$PWD":/work ghcr.io/noname-tools/noname
```

The install scripts put the binary in `~/.local/bin` (`%LOCALAPPDATA%\noname\bin` on Windows); set `NONAME_INSTALL_DIR` to change that.

### Release channels

Every `0.MINOR.0` release (`0.4.0`, `0.5.0`) is **stable**. Releases in between, like `0.3.21`, are **nightly** builds from `main`. The install scripts, Homebrew, Scoop, crates.io and the Docker `latest` tag ship stable releases only; nightlies are GitHub pre-releases and the Docker `nightly` tag.

noname updates itself. Pick the track in `/noname` → **updates**: `stable` (default), `nightly` or `off`. Installs from a package manager update through it instead. Details are in [CONTRIBUTING.md](CONTRIBUTING.md#releases-and-versions).

## Usage

```sh
noname              # new session
noname -c           # continue the latest session
noname -r <id>      # resume a session
noname code [path]  # only the code view, no chat
noname design       # start in the environment "design" (see Environments)
noname --native -m ollama/qwen3   # any model, through noname's own agent loop
noname --codex      # use Codex as the engine (also --opencode, --agy)
```

Any other flag goes straight to `claude`.

### Keys and commands

| key | action |
|---|---|
| `enter` | send |
| `shift+enter`, `ctrl+j`, `\` + `enter` | new line |
| `esc` / `esc esc` | stop / rewind |
| `shift+tab` | cycle mode: manual, accept edits, plan, auto |
| `ctrl+o` | details; on a paste: unfold it |
| `→` | accept suggestion |
| `ctrl+v`, `alt+v` | paste image |
| `@` | mention a file |
| `ctrl+g` | edit the prompt in `$EDITOR` |
| `ctrl+b` | move to background |
| `↓` | tasks |
| `ctrl+f` | find in chat |
| `alt+↑` / `alt+↓` | jump between prompts |
| `ctrl+z` / `ctrl+y` | undo / redo input |
| `ctrl+backspace` | delete word |
| drag, double or triple click | select and copy, copy word, copy line |
| `ctrl+e` | code view |

| command | action |
|---|---|
| `/noname` | settings |
| `/theme`, `/background` | color theme, animated background |
| `/default-permission` | starting permission mode |
| `/model`, `/effort` | cycle models, effort level |
| `/resume`, `/rename` | older sessions, name the session |
| `/btw` | side question |
| `/stats` | usage and stats (`←/→` or `v` view, `r` date range) |
| `/tasks`, `/mcp`, `/diff` | background tasks, MCP servers, workspace diff |
| `/copy`, `/copy code` | copy the last answer, the last code block |
| `/code` | code view |
| `/rc` | remote control from claude.ai or the app |
| `/voice` | local dictation |

Every Claude Code command and skill works as usual. The one exception is Claude Code's own `/voice`, which only works in its own screen; noname has its own.

## Code view

`ctrl+e` (or `/code`) puts a code editor over the chat: file tree, tabs, syntax highlighting, find, go to line, undo and the usual shortcuts. The chat keeps running behind it and `ctrl+e` brings it back. When the agent changes an open file, the view reloads it and marks the changed lines; with unsaved edits it asks first. Select code and press `ctrl+l` to send it to the chat. `f1` lists every key. `noname code [path]` opens the editor on its own.

- **git**: the gutter shows changes against `HEAD`, the status line shows the branch.
- **language servers**: with rust-analyzer, clangd, gopls, pyright, typescript-language-server and a few others installed, errors and warnings are underlined, completions pop up while you type (`ctrl+space` asks), `f12` jumps to a definition, `ctrl+o` jumps back and `f8` goes to the next problem.
- **search**: `ctrl+t` searches all files with ripgrep, or `git grep` without it.
- **vim**: `f2` switches to vim keys: normal, insert and visual modes (`v`, `V`), motions with counts (`hjkl w b e 0 ^ $ gg G f t`), operators (`d c y > <`), `x r J p P u ctrl+r`, `/` with `n N`, and `:w :q :wq :q! :qa :e!` or `:<line>`.
- **sessions**: open tabs, cursors, open folders and the vim setting are saved per folder.

Language servers can run a project's code (build scripts, toolchains, the project's Python or tsserver), so they only start once you trust the folder with `ctrl+k`. Press it again to stop trusting it. Trusted folders are kept in `trusted` in the config folder. clangd only reads files and starts everywhere.

## Environments

An environment is a set of skills that only loads when you ask for it, so a design session does not carry your video skills and the other way round. Make a folder per environment with its skills in it:

```
~/.config/noname/envs/design/.claude/skills/<skill>/SKILL.md     (Windows: %APPDATA%\noname\envs\...)
```

Start it with `noname design`, `noname --env design` or `NONAME_ENV=design`. A first word only counts as an environment when that folder exists, so anything else still goes to `claude`. `code` stays the code view, so an environment named code needs `--env code`.

noname passes the folder to `claude` with `--add-dir`, which loads its skills next to your global ones, and the window title shows the environment (`noname design · project`). Unlike `--profile`, it keeps your one Claude config: same login, sessions and settings.

Environments work with every engine: `noname --native design` puts the skills in the system prompt, and Codex, opencode and agy get the list of skills with the first message of a new session, since their CLIs have no flag for extra skill folders.

## Engines

Claude Code is the default engine. noname can also drive:

| flag | engine | note |
|---|---|---|
| `--native` | noname's own agent loop | any model through its API, see [Native engine](#native-engine) |
| `--codex` | [Codex](https://github.com/openai/codex) | |
| `--opencode` | [opencode](https://opencode.ai) | the `/` menu adds `/models` (`/models provider/model` switches), `/sessions`, `/agents`, `/mcps`, `/stats` and opencode's custom commands and skills |
| `--agy` | Antigravity CLI | |

`NONAME_ENGINE=native|codex|opencode|agy` does the same. Codex, opencode and agy run one process per message and cannot ask for permission, so allow trusted commands in their own config or use auto or bypass mode. Debug them with `NONAME_ENGINE_LOG=/tmp/events.log`.

### Native engine

`noname --native -m provider/model` talks to a model API directly, with noname's own tools (read, write, edit, bash, grep, glob). It asks before edits and commands like Claude Code: default asks, accept edits allows edits, plan only reads, auto and bypass allow everything.

Built-in providers: `ollama`, `lmstudio`, `openrouter`, `openai`, `anthropic`, `gemini`, `groq`, `deepseek`, `mistral`. Their keys come from the usual variables (`OPENROUTER_API_KEY`, `OPENAI_API_KEY`, ...); local servers need none. Add or change a provider with a plain file in `~/.config/noname/providers/` (`%APPDATA%\noname\providers\` on Windows):

```ini
# ~/.config/noname/providers/work
url   = https://llm.example.com/v1
key   = env:WORK_LLM_KEY        # or cmd:pass show llm, or file:/path
api   = openai                  # or anthropic
model = big-model
```

In a session, `/model provider/model` switches (and is remembered), `/models` lists what a provider offers, `/providers` shows which keys are set. Sessions are saved as JSON lines in `~/.local/share/noname/sessions/`; `noname --native -c` continues the latest one in this folder, `-r ID` a given one. Requests go through the system `curl`, so keys never appear in the process list. `AGENTS.md` or `CLAUDE.md` of the working folder becomes part of the system prompt.

Agent profiles are Markdown files in `~/.config/noname/agents/`: an optional front matter with `model:` and `tools:` (a subset of the six), and the instructions as body. Start one with `noname --native --agent reviewer`, switch with `/agent reviewer`, list them with `/agents`.

```markdown
---
model: openrouter/anthropic/claude-sonnet-5-5
tools: read, grep, glob
---
Review the code you are pointed at. Do not change files.
```

## Customize

### Backgrounds

Pick one with `/background`. Built in, on every platform: `stars`, `matrix`, `rain`, `snow` and `eye`. On Linux and macOS noname can also run these programs in the background when they are installed: cava, lavat, pipes.sh, asciiquarium, cbonsai, unimatrix, neo-matrix, tty-clock, weathr and globe. The picker tells you how to install a missing one.

### Custom themes

Drop a `<name>.theme` into `~/.config/noname/themes/` (`%APPDATA%\noname\themes\` on Windows) and pick it with `/theme`. Missing keys fall back to the default theme.

```ini
desc    = black, steel, red
fg      = #ececec
bright  = #ffffff
muted   = #b4b4b4
faint   = #7a7a7a
accent  = #e0362b
accent2 = #c9ccd1
soft    = #d6d9de
cyan    = #9aa7b4
green   = #a9c4b0
red     = #ff6b5e
pink    = #d08a8a
base    = #0a0a0a
```

### Environment variables

| variable | effect |
|---|---|
| `NONAME_THEME` | theme to start with |
| `NONAME_COLOR` | `truecolor`, `256` or `16`; overrides colour detection |
| `NONAME_ASCII` | `1` uses plain stand-ins for symbols that basic fonts lack, `0` never does |
| `NONAME_ENV` | environment to start in |
| `NONAME_ENGINE` | `native`, `codex`, `opencode` or `agy` |
| `NONAME_MODEL` | model of the native engine, as `provider/model` |
| `NONAME_ENGINE_LOG` | file to write the raw engine events to |
| `NONAME_OPEN` | command that opens files, `{}` is the path and `{line}` the line |
| `NONAME_NO_UPDATE` | turns automatic updates off |
| `NONAME_INSTALL_DIR` | where the install scripts put the binary |

### Extras

- `/voice whisper|parakeet`: local dictation; the model is downloaded once (Linux only for now). Build with `--no-default-features` to leave it out.
- `/phone`: text dropped as `.txt` into `~/.cache/slashphone/text/` lands in the input box.
- `/noname` → **session files on /clear**: keep, move or delete Claude Code's session files on `/clear`. Moved sessions still count in `/stats`.

## FAQ

**Do I need an API key?** No. noname runs your installed `claude` CLI, so it uses whatever that is signed in with: a Claude Pro or Max subscription, or an API key.

**Does it change Claude Code?** No. It starts `claude` in the background and draws its own interface on top. Your Claude Code config, sessions, plugins, skills, MCP servers and hooks stay as they are, and plain `claude` still works next to it.

**Which terminals work?** Any. Terminals that announce true colour (`COLORTERM=truecolor`, as kitty, WezTerm, Ghostty, iTerm2 and most modern ones do) get it; others, like Terminal.app or the Linux console, get the 256 or 16 colour palette. `NONAME_COLOR` overrides the guess.

**Is this an official Anthropic product?** No. noname is an independent open source project and is not affiliated with or endorsed by Anthropic.

## Contributing

Pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) first; coding agents follow [AGENTS.md](AGENTS.md).

## License

[AGPL-3.0](LICENSE). noname bundles nothing; Claude Code, the other engines and the background programs run from your own installation.
