<div align="center">

<pre>
   ____  ____  ____  ____ _____ ___  ___
  / __ \/ __ \/ __ \/ __ `/ __ `__ \/ _ \
 / / / / /_/ / / / / /_/ / / / / / /  __/
/_/ /_/\____/_/ /_/\__,_/_/ /_/ /_/\___/
</pre>

**A quiet terminal UI for Claude Code, written in Rust**

[![CI](https://img.shields.io/github/actions/workflow/status/noname-tools/noname/ci.yml?branch=main&style=flat-square&label=ci)](https://github.com/noname-tools/noname/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/noname-tools/noname?include_prereleases&style=flat-square&color=b497ff&label=release)](https://github.com/noname-tools/noname/releases)
[![crates.io](https://img.shields.io/crates/v/noname?style=flat-square&color=d0a9ff)](https://crates.io/crates/noname)
[![license](https://img.shields.io/badge/license-AGPL--3.0-f38ba8?style=flat-square)](LICENSE)

<picture><source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-dark.gif"><source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-light.gif"><img src="https://raw.githubusercontent.com/noname-tools/noname/main/assets/demo-dark.gif" width="860" alt="noname terminal UI for Claude Code: streaming answers, tool calls and an animated starfield background"></picture>

</div>

noname gives Claude Code a new interface and keeps the rest. The official `claude` CLI runs underneath, so your login, subscription, skills, plugins, MCP servers and hooks work as before. It is one binary for Linux, macOS and Windows.

What you get on top:

- live bars for context, the 5-hour limit and the weekly limit, plus time, tokens and cost under each answer
- permissions and questions right in the chat, rewind with `esc esc`, side questions with `/btw`
- a built-in code editor with file tree, git gutter, language servers and vim keys
- themes and animated backgrounds
- other models if you want them: Ollama, OpenRouter, OpenAI, Gemini and more, or Codex and opencode

## Install

You need Claude Code installed and logged in.

```sh
# Linux, macOS
curl -fsSL https://github.com/noname-tools/noname/releases/latest/download/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://github.com/noname-tools/noname/releases/latest/download/install.ps1 | iex
```

Or use a package manager:

| | |
|---|---|
| Homebrew | `brew tap noname-tools/noname && brew trust noname-tools/noname && brew install noname` |
| Scoop | `scoop bucket add noname https://github.com/noname-tools/scoop-noname && scoop install noname` |
| Cargo | `cargo install noname` |
| Debian, Fedora | `.deb` / `.rpm` from the [latest release](https://github.com/noname-tools/noname/releases/latest) |
| Docker | `docker run -it --rm -v noname-home:/root -v "$PWD":/work ghcr.io/noname-tools/noname` |

noname updates itself. In `/noname` → **updates** you choose `stable` (default), `nightly` or `off`.

## Usage

```sh
noname              # new session
noname -c           # continue the last session
noname -r <id>      # resume a session
noname code [path]  # only the code editor
```

Other flags are passed on to `claude`. All Claude Code commands and skills keep working.

The keys you need first:

| key | action |
|---|---|
| `enter` / `shift+enter` | send / new line |
| `esc` / `esc esc` | stop / rewind |
| `shift+tab` | switch mode: manual, accept edits, plan, auto |
| `ctrl+v` | paste an image |
| `@` | mention a file |
| `ctrl+f` | find in the chat |
| `ctrl+e` | open or close the code editor |
| `/` | every command, with a short description |

Settings live in `/noname`. Themes in `/theme`, backgrounds in `/background`, usage history in `/stats`.

## Code editor

`ctrl+e` opens an editor over the chat, and the chat keeps running behind it. When Claude changes an open file, the editor reloads it and marks the lines. Select code and press `ctrl+l` to send it to the chat. `f1` lists all keys, `f2` turns on vim keys.

Language servers (rust-analyzer, gopls, pyright, ...) start once you trust the folder with `ctrl+k`, because they can run the project's code.

## Other models

noname starts on Claude. Press `/model` to run the chat on something else: a tab per engine (←/→), its models (↑↓), enter switches. The chat so far goes along with the next message. To start there every time, pick it under `/noname` → **default engine**.

Out of the box noname offers Claude Code, Codex, opencode and Antigravity, any agent that speaks the Agent Client Protocol (copilot, gemini, qwen, goose, cline, junie, auggie, devin, vibe, opencode), and its own agent on any HTTP API (ollama, lmstudio, openrouter, openai, anthropic, gemini, groq, deepseek, mistral). Keys come from the usual variables like `OPENAI_API_KEY`. Sign in to a CLI or agent itself first.

noname's own agent reads, edits and runs commands, and asks first like Claude Code does. Codex, opencode and agy cannot ask, so allow commands in their own config or use auto mode.

### Add your own engine

One file in `~/.config/noname/engines/`, named like the tab it should get. An agent that speaks ACP:

```ini
acp = my-agent --acp
```

An HTTP API:

```ini
url   = https://llm.example.com/v1
key   = env:MY_KEY        # or cmd:pass show llm, or file:/path
api   = openai            # or anthropic
model = big-model
```

Keys noname does not know are ignored, so a file keeps working when noname learns new ones. A file named like an engine noname ships with extends it, which is how you change its default model. The older `~/.config/noname/providers/` folder still counts.

Agent profiles are Markdown files in `~/.config/noname/agents/`. With noname's own engine as the default, `noname --agent <name>` starts one:

```markdown
---
model: openrouter/anthropic/claude-sonnet-5-5
tools: read, grep, glob
---
Review the code you are pointed at. Do not change files.
```

## Customize

**Environments** are skill sets that only load when you need them. Put skills in `~/.config/noname/envs/design/.claude/skills/` and start with `noname design`.

**Themes:** put a `<name>.theme` file in `~/.config/noname/themes/` and pick it with `/theme`. Missing keys fall back to the default theme:

```ini
fg     = #ececec
accent = #e0362b
base   = #0a0a0a
```

**Environment variables:** `NONAME_THEME`, `NONAME_COLOR` (`truecolor`, `256`, `16`), `NONAME_MODEL`, `NONAME_NO_UPDATE`.

On Windows the config folder is `%APPDATA%\noname\` instead of `~/.config/noname/`.

## FAQ

**Do I need an API key?** No. noname uses whatever your `claude` is logged in with, a Pro or Max plan or an API key.

**Does it change my Claude Code setup?** No. Plain `claude` keeps working next to it.

**Which terminal?** Any. It looks best in one with true colour, such as kitty, WezTerm, Ghostty or iTerm2.

**Is this from Anthropic?** No. noname is an independent open source project.

## Contributing

Pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md); coding agents follow [AGENTS.md](AGENTS.md).

## License

[AGPL-3.0](LICENSE)
