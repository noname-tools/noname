# Extras

This page covers the smaller features: environments with their own skills, agent profiles for the native engine, background tasks, side questions with `/btw`, voice dictation, the commands that only work with Claude, and Code Mode.

## Environments

An environment is a named set of skills that you load only when you want them. Use one to keep, say, design skills or writing skills out of your normal sessions.

Each environment is a folder under `envs` in noname's config folder (see [config.md](config.md)). Its skills sit in `.claude/skills`, one folder per skill, in the same format Claude Code uses:

```text
<config>/envs/design/.claude/skills/brand-colors/SKILL.md
<config>/envs/design/.claude/skills/icons/SKILL.md
```

Start noname in an environment in one of these ways:

| How | Example |
|---|---|
| the name as the first word | `noname design` |
| the `--env` flag | `noname --env design` or `noname --env=design` |
| the `NONAME_ENV` variable | `NONAME_ENV=design noname` |

`--env` and the first word win over `NONAME_ENV`. The first word only counts when that environment exists, so `noname -r design` still resumes a session called `design`. Environment names use letters, digits, `-` and `_`. The folder must have a `.claude` folder inside, or noname stops with an error that tells you where to put the skills.

`code` is taken: `noname code` opens the code editor (see [editor.md](editor.md)). For an environment named `code`, use `noname --env code`. `noname code` itself never uses an environment, not even from `NONAME_ENV`.

How the skills reach the engine:

| Engine | How |
|---|---|
| Claude | the environment folder is added with `--add-dir`, so Claude Code loads its skills like any others |
| native | the skills are listed in the system prompt |
| other engines | the skills are listed in the first message of each session, with the path to each `SKILL.md` |

`/skills` lists them on every engine, together with the engine's own skills.

The environment name shows in the window title, after `noname`.

## Agent profiles

Agent profiles are for the native engine (see [engines.md](engines.md)). A profile gives the model its own instructions, and can pick the model and limit the tools.

Each profile is a markdown file in the `agents` folder of noname's config folder:

```markdown
---
model: openrouter/qwen/qwen3-coder
tools: read, grep, glob
---
You review code. Read the files you are asked about, point out bugs and risky
changes, and never edit anything.
```

Save it as `<config>/agents/reviewer.md` and the profile is called `reviewer`.

| Field | Meaning |
|---|---|
| `model` | the model to use, as `PROVIDER/MODEL`; optional |
| `tools` | the tools the agent may use, split by commas or spaces; leave it out for all tools |
| body | the instructions, added to the system prompt |

The native engine's tools are `read`, `write`, `edit`, `bash`, `grep` and `glob`, plus those of [MCP servers](engines.md#mcp-servers): name `mcp__SERVER` or `mcp__SERVER__TOOL` to keep some, a list without them leaves them out. The front matter is optional. A file without it is all instructions.

With the native engine running:

| Command | |
|---|---|
| `/agent` | shows the active profile |
| `/agent NAME` | switches to that profile |
| `/agents` | lists your profiles |

To start with a profile, use `noname --agent NAME`. This only works when your default engine is the native engine or an API engine you added. With Claude as the default, `--agent` goes to Claude Code, which has its own agents.

The profile's model is used unless you picked one yourself with `-m` or `/model`.

## Background tasks

Claude can run work in the background while you keep chatting: shell commands, monitors, subagents, workflows and code agents. noname shows them under the prompt, one line each, with the time they have been running and their last activity. Workflows and a batch of agents get a progress bar.

Press `ctrl+b` while Claude is working to move the running work to the background, like in Claude Code.

`/tasks` (or `/bashes`) opens the list of all tasks of this session:

| Symbol | Kind |
|---|---|
| `$` | shell |
| `~` | monitor |
| `&` | agent |
| `%` | workflow |
| `{` | code agent (see [Code Mode](#code-mode)) |

| Key | |
|---|---|
| `up` / `down` | move |
| `enter` / `right` | show the task's output or activity |
| `left` / `esc` | back to the list, `esc` again closes it |
| `x`, `delete` or `backspace` | stop the selected task, if it is still running |

## Side questions with /btw

`/btw QUESTION` asks something on the side while the main chat keeps working. The answer shows on its own, apart from the chat. Press `esc` to close it.

It works on Claude Code, Codex, noname's own agent, opencode and ACP agents that can fork a session and have a read-only mode, see [engines.md](engines.md#nonames-commands-on-each-engine). Nothing of it goes into the main chat, and it cannot write.

On Claude Code the side question runs in a separate Claude session that starts as a copy of the current one, so it knows what you have been talking about. It runs on the model and effort of the current session, whether you chose them at start or with `/model` and `/effort` (with ultracode on it uses `xhigh`), and takes none of its other start flags. It has no tools, answers in a few sentences, and is not saved.

## Voice

`/voice` lets you dictate into the input box. It records your microphone and turns the speech into text on your own machine, with whisper.cpp. Nothing is sent to a server.

The first time, pick a model:

| Command | Model | Download |
|---|---|---|
| `/voice whisper` | OpenAI Whisper base, many languages | 148 MB |
| `/voice parakeet` | NVIDIA Parakeet TDT 0.6B v3, 25 European languages, more accurate | 356 MB |

The model and whisper.cpp are downloaded once and checked against a fixed checksum. They are stored in `~/.local/share/noname/voice` (or under `XDG_DATA_HOME`), on Windows in `%LOCALAPPDATA%\noname\voice`. noname remembers your choice, so after that a plain `/voice` starts recording.

While it records, the footer shows the time.

| Key | |
|---|---|
| `enter` | stop and put the text in the input at the cursor |
| `esc` | stop and throw the recording away |

Running `/voice` again while it records also stops and transcribes. The text is not sent on its own, so you can read and fix it first.

Voice works on Linux and Windows, not on macOS. On Linux it records with the first of `pw-record`, `parecord` or `arecord` that is installed. On Windows it uses the built-in Windows recorder (MCI). Builds made with `--no-default-features` leave voice out.

## Claude-only commands

These commands only exist when Claude is the engine. These are some of them, [commands.md](commands.md) lists all.

| Command | What it does |
|---|---|
| `/remote-control` or `/rc` | lets you continue this session from claude.ai or the Claude app; `/rc on` and `/rc off` set it, without an argument it toggles |
| `/profile` | switches the Claude config folder, see [sessions.md](sessions.md#claude-profiles) |
| `/clear-folder` | where `/clear` moves old session files, see [sessions.md](sessions.md#starting-fresh-with-clear) |

### Commands that open Claude Code

Some Claude Code commands only work in its own interactive screen, for example `/login`, `/sandbox` and `/upgrade`. In the `/` menu they are marked "opens Claude Code". Many others, such as `/memory`, `/hooks`, `/plugin` and `/export`, work in noname itself, see [commands.md](commands.md).

When you run one, noname first asks whether to open Claude Code and says which background tasks would stop. Then it hands the terminal to the real Claude Code with this session, model and permission mode, and runs the command there. On Linux and macOS you come back to noname by yourself once the command is done. On Windows you come back when you leave Claude Code. noname then restarts its engine, so a new login or setting applies, and shows what the command printed.

This only works between turns. While Claude is working, noname asks you to try again when the turn is done.

If Claude Code answers another command with "isn't available in this environment", noname remembers that and asks the same question for that command from then on.

## Code Mode

Code Mode is an experimental feature of Claude Code. In it, Claude can write a small JavaScript program that chains many tool calls (reads, searches, shell commands) in one step, instead of one call at a time. That helps with big sweeps: searches over many files, bulk edits, checks on many hosts.

It works with Claude only, and only on Linux and macOS.

Turn it on in one of these ways:

| How | |
|---|---|
| `noname --codemode` | on for this run (`--code-mode` works too) |
| `/codemode` | toggles it for this session; `/codemode on` and `/codemode off` set it |
| `/noname` → **code mode at start** | on every time noname starts |

A permission mode or model you switch to during a turn counts from the next turn on. Messages you send in the meantime wait for it.

When Claude asks for permission or has a question, a [question panel](chat.md#questions-from-the-agent) with its answers opens above the input. The whole command is in a box in the chat. Pick an answer with the arrow keys or its number and press `enter`. `esc` says no and ends the turn.

The flags you started noname with apply in Code Mode and to code agents too, such as `--disallowedTools`, `--add-dir`, `--mcp-config` or `--append-system-prompt`. Your `--settings` (a file or inline JSON) are combined with the hooks noname needs. When they cannot be read or are no JSON, Code Mode does not start and the chat says why. It does not start with `--bare`, `--safe-mode`, `--worktree` or `--tmux` either. Flags that Claude Code reads only with `-p`, such as `--max-budget-usd`, have no effect there.

`esc` ends the running turn. Messages you sent during it then run as the next one. A second `esc` before that one prints anything puts them back into the input.

While it is on, the footer shows `code mode` next to the model. When you turn it off in a session that already used it, noname resumes the same session in the normal way.

Before the first use, Claude Code needs your confirmation once. Run this in a terminal and choose "Yes, turn on Code Mode":

```sh
CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1 claude
```

The folder you work in must also be trusted in Claude Code. Run `claude` there once if it is not.

### Code agents

On Linux and macOS, noname gives Claude an extra tool called `code_agent`. With it, Claude can hand a task to a separate Claude Code session with Code Mode on, and get the final answer back. Claude decides when to use it, usually for tasks that need many tool calls. The task runs in the background and shows in `/tasks` as a code agent, with the `{` symbol.

A code agent cannot answer permission prompts. If it hits one, it stops and says so. Use the auto or bypass permission mode when you expect code agents to run (see [chat.md](chat.md)). A code agent that makes no progress for 10 minutes, or runs longer than 100 minutes, is stopped.
