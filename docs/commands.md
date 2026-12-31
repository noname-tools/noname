# Commands

This page lists every slash command noname understands and every option you can give `noname` on the command line. Type `/` in the input and the command menu shows what works with the engine you are on, each with a short description.

## Slash commands

These commands are handled by noname itself. "All" means they work the same with every engine. For switching engines, see [engines.md](engines.md).

| Command | What it does | Engines |
|---|---|---|
| `/noname` | Opens the noname settings. See [settings.md](settings.md). | All |
| `/model` | Opens the model picker, with a tab for each engine or provider. Picking a model on another engine switches to it, and the chat comes along. | All |
| `/model NAME` | Switches the Claude model right away. `NAME` can be the model id, its display name, or the start of it, such as `opus` or `sonnet`. A name noname does not know goes to Claude Code as it is. | Claude Code, Codex, native (see below) |
| `/effort` | Opens the effort picker. | Claude Code, Codex, native |
| `/effort LEVEL` | Sets the effort, in any case: one of the levels of the current model. `auto` (or `unset`) goes back to the engine's own level. Any other text changes nothing and lists the valid ones. The level stays over `/clear`. On Claude Code, `ultracode` or `ultracode on` turns ultracode on where Claude offers it, `ultracode off` turns it off, and a change Claude refuses leaves the level before it. | Claude Code, Codex, native |
| `/clear`, `/new` | Starts a new session with an empty context. With Claude Code, what happens to the old session's files is up to **session files on /clear** in [settings](settings.md#sessions). | All |
| `/resume`, `/continue` | Opens a list of older sessions in this folder, newest first. | Claude Code, Codex, opencode, native, ACP agents that list sessions |
| `/resume ID` | Continues session `ID`. With Claude Code it loads right away. With other engines the next message continues that session. | All |
| `/btw QUESTION` | Asks a quick side question. The answer is brief and apart from the chat, on a copy of the session that cannot write, and the main chat keeps going. See [extras.md](extras.md#side-questions-with-btw). | Claude Code, Codex, native, opencode, some ACP agents |
| `/compact`, `/compact WHAT TO KEEP` | Summarizes the conversation to free context. `esc` stops it. See [engines.md](engines.md#context-and-compact). | Claude Code, Codex, native |
| `/context` | Shows what takes how much of the context. | Claude Code, native |
| `/tasks`, `/bashes` | Shows background shells, monitors, agents and workflows. | All |
| `/copy` | Copies the last answer to the clipboard. | All |
| `/copy code` | Copies the last code block of the last answer. | All |
| `/export` | Copies the chat to the clipboard or saves it as Markdown, as you pick. | All |
| `/export FILE` | Saves the chat to `FILE`. A file that is already there is never replaced. | All |
| `/rewind`, `/checkpoint` | Lists your messages, to go back to one of them, like `esc` twice. See [chat.md](chat.md). | All |
| `/code` | Opens the code editor over the chat, like `ctrl+e`. See [editor.md](editor.md). | All |
| `/theme` | Opens the theme picker. | All |
| `/theme NAME` | Switches to theme `NAME`. `catppuccin` works for `mocha` and `tokyo` for `tokyo-night`. See [looks.md](looks.md). | All |
| `/background`, `/bg` | Opens the background picker. | All |
| `/background NAME`, `/bg NAME` | Switches the animated background. `/bg off` turns it off. | All |
| `/default-permission` | Opens a picker for the permission mode new sessions start in. | All |
| `/default-permission MODE` | Sets it directly: `default` (also `manual`, `ask`, `normal`), `accept edits` (also `edits`, `acceptedits`, `accept-edits`), `plan`, `auto`, or `bypass` (also `yolo`, `bypasspermissions`). The current session switches to it too. | All |
| `/project` | Shows the project of this chat and the known projects. The project shows in the window title. | All |
| `/project NAME` | Sets the project. A new name is added to the list of known projects, unless the list would read it as a rule: a name that starts with `-`, `#` or `scan `, or holds a `:`. | All |
| `/project off` | Clears the project. | All |
| `/voice` | Starts dictation. `enter` puts the text in the input, `esc` cancels. Until you picked a speech model, it tells you how to pick one. Not on macOS. See [extras.md](extras.md#voice). | All |
| `/voice whisper`, `/voice parakeet` | Picks the speech model and starts dictation. The first time, noname downloads the model and whisper.cpp once. noname remembers the choice. | All |
| `/mcp` | Lists the MCP servers. From there you can reconnect, enable or disable them. On Codex the list is read only, on ACP agents it shows what is passed on. See [engines.md](engines.md#mcp-servers). | Claude Code, Codex, opencode, ACP agents, noname's own agent |
| `/diff` | Shows all changes in this workspace. See [Changes](#changes-with-diff). | All |
| `/rename NAME` | Names this session. The name shows in the resume list and the window title. | Claude Code, Codex, native, some ACP agents |
| `/status`, `/usage`, `/cost`, `/stats` | Opens the settings panel. On Claude Code `/cost` opens Usage and the others open the tab of their name. On the other engines the panel has two tabs: `/status` opens Status, the others open Usage. See [usage.md](usage.md#the-usage-panel). | All |
| `/config`, `/settings` | Opens the settings panel on Claude Code's settings. | Claude Code |
| `/help` | Shows noname's keys. | All |
| `/remote-control`, `/rc` | Turns remote control on or off, so you can continue this session from claude.ai or the Claude app. `/rc on` and `/rc off` set it, no argument toggles it. | Claude Code |
| `/profile` | Opens a picker for the Claude config folder: the default `~/.claude` or any `~/.claude-NAME`. Only before the first message. | Claude Code |
| `/profile NAME` | Switches to `~/.claude-NAME` for this run and creates it if needed. `/profile default` goes back to `~/.claude`. Names use letters, digits, `-` and `_`. Only before the first message. | Claude Code |
| `/permissions`, `/allowed-tools` | Opens a window with the permission rules: what may be done without asking, what always asks, what is never done, and which other folders may be worked in. With Claude Code these are its rules, otherwise noname's own. See [chat.md](chat.md#permission-rules). | All |
| `/add-dir PATH` | Lets the agent work in another folder too. Opens the same window with the folder filled in. | All |
| `/memory` | Lists the instruction files the engine reads: on Claude Code `CLAUDE.md`, `CLAUDE.local.md`, rules and what Claude noted itself, elsewhere the `AGENTS.md`, `CLAUDE.md`, `GEMINI.md` or `QWEN.md` files of the project and of your config folders. `enter` opens one in the [code editor](editor.md) and makes it if it is not there yet. | Claude Code, Codex, native, opencode, `gemini acp`, `qwen acp` |
| `/skills` | Lists your skills, of the environment and of the engine. `enter` puts one into the input. | All |
| `/hooks` | Lists the hooks in your settings files. `enter` opens the file. | Claude Code |
| `/plugin`, `/plugins` | Lists your plugins. `enter` turns one on or off. | Claude Code |
| `/plugin COMMAND` | Runs `claude plugin COMMAND` in the background and shows what it says, for example `/plugin install NAME`. | Claude Code |
| `/branch`, `/branch NAME` | Copies this session and goes on in the copy, with the name you give. The old session stays as it is. | Claude Code, Codex, native, opencode, some ACP agents |
| `/release-notes` | Shows what is new in the last three versions of Claude Code. | Claude Code |
| `/keybindings` | Opens the key file of Claude Code's own screen in the code editor. | Claude Code |
| `/logout` | Signs out from your Anthropic account, after a question. | Claude Code |
| `/clear-folder PATH` | Sets the folder that `/clear` moves session files to. Give a full path, `~/` works. | Claude Code |
| `/codemode` | Turns Claude Code's Code Mode on or off for this run. `/codemode on` and `/codemode off` set it, no argument toggles it. Linux and macOS only. | Claude Code |
| `/quit`, `/exit` | Closes noname. | All |

`/voice` is missing from builds made with `--no-default-features`.

A command marked "Claude Code" gives the note `/NAME is not available with ENGINE` on most other engines. opencode and Antigravity pass unknown commands on to the CLI, see [Commands from other engines](#commands-from-other-engines).

### Changes with /diff

On Claude, Claude Code lists the changes. On the other engines, and when Claude Code's request fails, noname computes them with git:

- in a git repository: everything that differs from the last commit, staged or not, plus untracked files
- outside a repository: everything that changed since the first [file snapshot](chat.md#file-snapshots) of this chat

Binary files and files over 5 MB are only named, and long diffs are cut. External diff drivers, textconv filters and pagers never run.

## Commands from Claude Code

On Claude Code, the command menu lists the commands your Claude Code reports, including your own commands and skills. noname sends them to Claude Code and shows the result in the chat. This covers commands like `/compact` and `/context`. Until Claude Code has reported its list, the menu shows a short built-in list.

Some commands only work in Claude Code's own screen:

| Command | What it does |
|---|---|
| `/login` | sign in or switch Anthropic accounts |
| `/privacy-settings` | view and update privacy settings |
| `/sandbox` | configure the bash sandbox |
| `/upgrade` | upgrade your plan |
| `/feedback`, `/bug` | send feedback or report a bug |
| `/teleport` | resume a cloud session here |
| `/install-github-app`, `/web-setup`, `/remote-env` | set up cloud sessions and GitHub |
| `/chrome`, `/desktop`, `/mobile` | connect the other Claude apps |
| `/passes`, `/stickers` | share a free week, look at stickers |

They show up in the menu with "opens Claude Code" at the end of the description. noname never leaves without asking: a small window says that Claude Code opens and how many background tasks would stop. `enter` opens it, `esc` stays in noname.

This is what happens then:

1. noname stops its own Claude Code process, so only one program writes the session.
2. It starts interactive Claude Code on the same session, with the same model and permission mode, and runs the command.
3. On Linux and macOS, noname comes back by itself once the command is done. On Windows, Claude Code stays open until you leave it, for example with `/exit`.
4. noname starts its engine again, so a new login or setting applies, and shows "/NAME ran in Claude Code" with what the command printed.

If an answer is still running, noname asks you to try again when the turn is done.

`/statusline`, `/terminal-setup`, `/tui` and `/ide` only change Claude Code's own screen. noname says so and what helps instead.

A command or skill of your own with the name of one of these always wins.

If Claude Code answers another command with "isn't available in this environment", noname asks in the same way and remembers it for the rest of the run. With Code Mode on, a command that nobody knows stays in noname: it says "unknown command" and names the closest one.

## Commands from other engines

Every engine has `/clear`, `/new`, `/resume ID`, `/quit` and `/exit`, plus the commands marked "All" above. On top of that:

**Codex**:

| Command | What it does |
|---|---|
| `/model NAME` | runs the next messages on another model; `/model default` goes back to Codex's own |

**native** (noname's own engine):

| Command | What it does |
|---|---|
| `/model` | opens the model picker |
| `/model PROVIDER/MODEL` | switches the model and saves it for next time |
| `/models`, `/models PROVIDER` | lists the models, of one provider if you name it |
| `/providers` | lists the configured providers and whether their key is set |
| `/agent` | shows the current agent profile |
| `/agent NAME` | switches to agent profile `NAME` |
| `/agents` | lists the agent profiles |
| `/mcp` | lists the [MCP servers](engines.md#mcp-servers) |

**opencode**:

| Command | What it does |
|---|---|
| `/models` | lists models |
| `/models PROVIDER` | lists the models of one provider |
| `/models PROVIDER/MODEL` | switches the model |
| `/sessions` | lists opencode sessions, go back to one with `/resume ID` |
| `/agents` | lists opencode agents |
| `/mcps` | lists MCP servers and their state |
| `/stats` | shows token usage and cost |

The menu also lists opencode's own commands and skills. noname reads them in the background when opencode starts, which takes about a second. With opencode 1, any other `/NAME` is passed to opencode as its own command or skill. opencode 2 does not run a command before it answers over ACP, so noname sends the template of the command as the prompt and asks the model to load a skill. Of the commands built into opencode 2, `/compact` is available. The others, such as `/init`, have no template and are not.

**Antigravity** (`agy`): its menu commands (`/model`, `/effort`, `/usage`, `/quota`, `/config`, `/settings`, `/logout`, `/help`, `/mcp`, `/plan`, `/agents`, `/skills`, `/hooks`) need its own TUI, so noname tells you to start with `--model`, `--effort` or `--agent` instead. Any other `/NAME` is passed to Antigravity, which expands its own commands and skills.

**ACP agents**: the menu lists the commands the agent advertises, and noname sends them to the agent.

## Command line

```sh
noname                    # new chat
noname -c                 # continue the last chat in this folder
noname -r ID              # resume a Claude Code session
noname -r codex:ID        # resume a session of another engine
noname code [PATH]        # only the code editor, no chat
noname NAME               # start in environment NAME
noname --version          # print the version
```

| Option | What it does |
|---|---|
| `--version`, `-V` | Prints `noname VERSION (LABEL)` and exits. It has to be the first argument. |
| `--help`, `-h` | Prints these options and exits. It has to be the first argument. |
| `code [PATH]` | Opens only the code editor. `PATH` can be a folder, which becomes the root, or a file, which opens. Without `PATH` the root is the current folder. See [editor.md](editor.md). |
| `NAME` | When the first word names an environment, noname starts in it. Same as `--env NAME`. |
| `--env NAME`, `--env=NAME` | Starts in environment `NAME`: the folder `envs/NAME` in the config folder, which must hold a `.claude` folder. Its skills in `.claude/skills` come along. Names use letters, digits, `-` and `_`. An environment called `code` needs `--env code`. Without this option, noname uses the `NONAME_ENV` environment variable if it is set. See [config.md](config.md). |
| `--profile NAME`, `--profile=NAME` | Uses the Claude config folder `~/.claude-NAME` for this run and creates it if needed. `--profile default` uses `~/.claude`. |
| `--codemode`, `--code-mode` | Turns Claude Code's Code Mode on for this run. Linux and macOS only. |
| `-c`, `--continue` | Continues the last session. |
| `-r ID`, `--resume ID` | Resumes session `ID` on Claude Code, or on the default engine if you set one. |
| `-r ENGINE:ID` | Resumes a session of another engine and starts on that engine. `ENGINE` is `claude`, `codex`, `opencode`, `agy`, `native`, `acp:NAME` such as `acp:gemini`, or the name of an engine you added. |
| `--agent NAME` | Starts the native engine with agent profile `NAME`. Only the native engine reads it. |

Everything else goes to the engine. On Claude Code, noname passes all remaining arguments to `claude`, so its flags work as usual:

```sh
noname --model opus
noname --permission-mode plan
noname -c --model sonnet
noname --add-dir ../other-repo
```

With Codex and Antigravity, noname reads `-c`, `-r` and `-m` or `--model` itself and passes the rest to the CLI. For opencode see [engines.md](engines.md#opencode). The native engine reads `-m`, `--model`, `-r`, `-c` and `--agent` and ignores the rest.

A few things noname adds on its own:

- If you set a **default engine** in [settings](settings.md#engine-permission-effort), noname starts on it and its model. A model you give yourself wins, and `-r ENGINE:ID` starts on the engine of that session.
- On Claude Code, noname adds your **default permission** and **default effort** unless you give `--permission-mode`, `--dangerously-skip-permissions` or `--effort` yourself.

The engine flags of older versions are gone: `--native`, `--codex`, `--opencode`, `--agy`, `--antigravity` and `--acp`. With one of them noname stops with:

```text
noname: --codex is gone: start noname and pick the engine with /model, or set one under /noname -> default engine
```

The variable `NONAME_ENGINE` is gone too. If it still names an engine, noname says so in the chat and starts on your default engine.

When you close noname, it prints how to come back to the session:

```text
resume this session:  noname -r ID
```

For other engines the line names the engine, such as `noname -r codex:ID`. See [sessions.md](sessions.md).
