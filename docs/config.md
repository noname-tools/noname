# Files and variables

This page lists every file and folder noname reads or writes, the format of the files you can write yourself, and the environment variables it understands. The pages for each feature explain how to use them; this page is the reference.

## Where noname keeps things

noname uses three folders: one for settings, one for data it keeps, and one for things it can rebuild.

| Folder | Linux and macOS | Windows |
|---|---|---|
| config | `$XDG_CONFIG_HOME/noname`, or `~/.config/noname` | `%APPDATA%\noname` |
| data | `$XDG_DATA_HOME/noname`, or `~/.local/share/noname` | `%LOCALAPPDATA%\noname` |
| cache | `$XDG_CACHE_HOME/noname`, or `~/.cache/noname` | `%LOCALAPPDATA%\noname` |

macOS uses the same paths as Linux, not `~/Library`. In the rest of this page, `<config>` stands for the config folder.

On Windows, the data and cache files share `%LOCALAPPDATA%\noname`. The install script also puts the program there, in `%LOCALAPPDATA%\noname\bin\noname.exe`. On Linux and macOS the install script uses `~/.local/bin`. See [install.md](install.md).

## Config files

Each setting is one small plain text file in `<config>`. You can open them in any editor, change them or delete them. A missing file means the default. For most files, a value noname does not know also means the default. noname creates the folder the first time it saves something. A file can be a link, to your dotfiles for example: noname then writes to the file the link points to.

### Settings from /noname

These files are written by the `/noname` panel. [settings.md](settings.md) explains each row.

| File | Holds | Example |
|---|---|---|
| `autoupdate` | update track: `stable`, `nightly` or `off` | `nightly` |
| `theme` | theme name | `tokyo-night` |
| `model` | default engine and model, separated by a space; no file means Claude | `native openrouter/qwen/qwen3-coder` |
| `permission` | default permission mode | `accept edits` |
| `effort` | default effort for Claude: `low`, `medium`, `high`, `xhigh` or `max`; no file means Claude's own | `high` |
| `background` | background name, or `off` | `snow` |
| `bars` | the usage bars you turned off, separated by commas: `context`, `5h`, `week` | `5h,week` |
| `layout` | one `name=value` line for each layout row you changed | `input=top` |
| `rclick` | right-click paste, `on` or `off` | `on` |
| `opacity` | window opacity in percent: 100, 90, 80, 70, 60, 50, 40 or 30 | `80` |
| `clear-files` | what `/clear` does with the old session files: `off`, `move` or `delete` | `move` |
| `clear-folder` | the folder `move` uses, a full path | `/home/me/archive/claude-sessions` |
| `codemode` | Code Mode at start, `on` or `off` | `on` |
| `autocompact` | whether noname's own agent compacts by itself, `on` or `off` | `off` |
| `profile` | Claude profile at start; `default` means `~/.claude` | `work` |

The `layout` names are `input`, `usage`, `model`, `title`, `title visibility` and `location`. The values are the ones the panel shows, see [settings.md](settings.md#layout):

```text
input=top
usage=top right
title visibility=always
```

The `permission` file also takes the short names `ask`, `edits` and `yolo`.

### MCP servers

The [MCP servers](engines.md#mcp-servers) of noname's own agent, of opencode and of ACP agents come from two files in the usual format:

- `<config>/mcp.json`: for all projects
- `.mcp.json` in the working folder: for that project. When both have a server of the same name, this one counts.

```json
{
  "mcpServers": {
    "files": {"command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]},
    "database": {"command": "db-mcp", "env": {"DB_URL": "${DB_URL:-postgres://localhost/dev}"}},
    "tracker": {"url": "https://example.com/mcp", "headers": {"Authorization": "Bearer ${TRACKER_TOKEN}"}}
  }
}
```

| Field | Meaning |
|---|---|
| `command`, `args`, `env` | the program to run, its arguments and extra environment variables |
| `url`, `headers` | the address of an HTTP server and headers to send along |
| `type` | `stdio` or `http` (also `streamable-http`); without it, `command` means stdio and `url` means HTTP |

`${VAR}` stands for the environment variable `VAR`, and `${VAR:-default}` for `default` when `VAR` is not set or empty. A server that names an unset variable without a default does not start and says which one.

A server from `.mcp.json` never starts on its own. The first time, noname shows its whole command or address, the names of its `env` values and headers and of the environment variables those take, and asks. The answer is kept per project in `<config>/mcp-state.json`, together with a fingerprint of the entry, so a changed entry asks again. That file also keeps which servers you turned off.

noname never shows or logs env and header values. In the stderr lines of a server, and in the results its tools give noname's own agent, they are replaced by `***`.

### Permission rules

noname's own [permission rules](chat.md#permission-rules), used with every engine but Claude Code, are two files:

| File | Rules for |
|---|---|
| `permissions.json` | all projects |
| `permissions/<name>-<hash>.json` | one project, named after its folder. `<hash>` stands for the real path of the project, of the main checkout for a worktree |

`/permissions` and `p` in a permission box write them, and you can edit them by hand. They have the shape of the rules in Claude Code's settings:

```json
{
  "permissions": {
    "allow": ["Bash(cargo test *)", "Edit(src/**)"],
    "ask": ["Bash(git push *)"],
    "deny": ["Read(~/.ssh/**)"],
    "additionalDirectories": ["~/notes"]
  }
}
```

A project keeps its rules as long as it stays at the same path.

### Other files noname keeps

noname writes these itself. You rarely need to touch them.

| File | What it is |
|---|---|
| `update-check` | the time of the last update check, in seconds since 1970. noname checks again after six hours. |
| `opacity-orig-<id>` | the opacity your Ptyxis or GNOME Terminal profile had before noname changed it, so it can put it back. `<id>` is the profile. The file goes away when the opacity is restored. |
| `native-model` | the last model picked with `/model PROVIDER/MODEL` on noname's own agent, such as `openrouter/qwen/qwen3-coder` |
| `voice` | the speech model `/voice` uses: `whisper` or `parakeet` |
| `projects` | your known projects, see [Projects](#projects) |
| `session-projects` | which session belongs to which project, one `<session id><tab><project>` line per session. At 4000 lines noname cuts it back to the newest 2000. |
| `trusted` | folders where the code editor may start language servers, one full path per line. See [editor.md](editor.md). |
| `code.json` | the code editor's state: the open tabs, cursors and open folders for each project folder, and one `vim` flag for all folders |
| `stats-counted.json`, `stats-counted-FOLDER.json` | the `/stats` numbers noname counted itself, up to yesterday. It only exists once `/clear` has moved sessions away. See [usage.md](usage.md#where-the-numbers-come-from). |

### Folders

| Folder | What goes in it |
|---|---|
| `themes/` | your own themes, one `<name>.theme` file each |
| `engines/` | engines you add or change, one file each, named after the engine |
| `providers/` | the older place for API engines; still read, but `engines/` wins for the same name |
| `agents/` | agent profiles for noname's own agent, one `<name>.md` file each |
| `permissions/` | noname's own permission rules, one file per project, see [Permission rules](#permission-rules) |
| `envs/` | environments, one folder each |
| `cleared-sessions/` | where `/clear` moves old Claude sessions, unless `clear-folder` names another folder. One folder per session, named `<date>_<session id>`. See [sessions.md](sessions.md#starting-fresh-with-clear). |

### Data folder

| Path | What it is |
|---|---|
| `sessions/` | sessions of noname's own agent, one `<id>.jsonl` file each. The first line records the working folder and the model, every line after it is one message. `noname -r native:<id>` resumes one. |
| `voice/` | whisper.cpp, the speech models and the current recording for `/voice`, see [extras.md](extras.md#voice) |

Claude Code, Codex, opencode and Antigravity keep their sessions in their own folders. noname does not copy them.

### Cache folder

| Path | What it is |
|---|---|
| `panic.log` | details of each crash, see [troubleshooting.md](troubleshooting.md#reporting-a-bug) |
| `src/` | a git checkout of noname's source, used to update a build that was made from source with `cargo`. Release builds download the new binary instead. |
| `snapshots/` | [file snapshots](chat.md#file-snapshots) for rewinding, one git repository per working folder, readable only by you. Snapshots older than 7 days are removed. |

During an update you may also see `update.lock` and a `dl-<number>` folder next to `src/`. noname removes them when it is done. An `update.lock` left by a noname that was closed during an update is ignored. Everything in the cache folder can be deleted.

## File formats

The themes, engines and providers files share one rule: a line starting with `#` is a comment, and a `#` after a space ends the value, so a note can follow it on the same line.

### Themes

`<config>/themes/<name>.theme`. The file name in lower case is the theme name. One `key = colour` per line, colours in hex with or without `#`, six digits or three. Keys you leave out keep the colour of the `default` theme.

```ini
# black and red
desc    = black and red
fg      = #ececec
accent  = #e0362b
base    = #0a0a0a
```

The keys are `fg`, `bright`, `muted`, `faint`, `accent`, `accent2`, `soft`, `cyan`, `green`, `red`, `pink`, `base` and `desc` (the text shown in the picker). A file named like a built-in theme replaces it. noname reads themes at start and on every `/theme`. What each key colours is in [looks.md](looks.md#your-own-theme).

### Engines

`<config>/engines/<name>`, no file extension. The file name is the tab name in `/model`. One `key = value` per line:

```ini
url   = https://llm.example.com/v1
key   = env:MY_KEY
api   = openai
model = big-model
```

| Key | Meaning |
|---|---|
| `acp` | the command line that starts an ACP agent |
| `url` | the base URL of an API |
| `key` | the API key: `env:VAR`, `cmd:COMMAND`, `file:PATH` or the key itself |
| `api` | `openai` (the default) or `anthropic` |
| `model` | the model used when you don't pick one |
| `max_tokens` | the longest answer of one step of an API, in tokens |
| `cli` | `claude`, `codex`, `opencode` or `agy` |

Keys noname does not know are ignored. A file named like a built-in engine changes only the keys you write. Files whose name starts with `.` are skipped.

`<config>/providers/<name>` is the older format for APIs. It takes `url`, `key`, `api`, `model` and `max_tokens` the same way.

All the details, with examples for each kind, are in [engines.md](engines.md#add-your-own).

### Agent profiles

`<config>/agents/<name>.md`. An optional front matter between `---` lines, then the instructions:

```markdown
---
model: openrouter/qwen/qwen3-coder
tools: read, grep, glob
---
You review code and never edit anything.
```

| Field | Meaning |
|---|---|
| `model` | `PROVIDER/MODEL`, optional |
| `tools` | the tools the agent may use, split by commas or spaces; leave it out for all |
| body | the instructions, added to the system prompt |

`tools` can also name [MCP](#mcp-servers) tools: `mcp__SERVER` for all tools of a server, `mcp__SERVER__TOOL` for one. A list without any `mcp__` entry leaves MCP tools out.

Profiles only apply to noname's own agent. See [extras.md](extras.md#agent-profiles).

### Environments

`<config>/envs/<name>/`. The folder must contain a `.claude` folder. Skills go in `.claude/skills`, one folder per skill, each with a `SKILL.md` in the format Claude Code uses:

```text
<config>/envs/design/.claude/skills/brand-colors/SKILL.md
<config>/envs/design/.claude/skills/icons/SKILL.md
```

Names use letters, digits, `-` and `_`. Start one with `noname design`, `--env design` or `NONAME_ENV=design`. See [extras.md](extras.md#environments).

### Projects

`<config>/projects`, one entry per line:

```text
BananaSplit: banana split, bananasplit.tech
noname
scan ~/projects/project *
-review
```

| Line | Meaning |
|---|---|
| `Name` | a project |
| `Name: alias, alias` | a project with other spellings |
| `scan DIR/PREFIX*` | every folder in `DIR` whose name starts with `PREFIX`; the rest of the folder name is the project name |
| `-name` | leaves a name out |
| `# ...` | a comment |

`/project NAME` adds a new name to the file for you. See [sessions.md](sessions.md#projects).

## Environment variables

### noname's own

| Variable | What it does |
|---|---|
| `NONAME_THEME` | theme for this run, over the saved one, such as `NONAME_THEME=mocha`. See [looks.md](looks.md#themes). |
| `NONAME_COLOR` | how many colours to use: `truecolor` (or `24bit`), `256` or `16`. See [looks.md](looks.md#colours-and-glyphs). |
| `NONAME_ASCII` | `1` draws plain ASCII instead of symbols, `0` always uses the symbols |
| `NONAME_MODEL` | model for noname's own agent, as `PROVIDER/MODEL`. `--model` wins over it, and it wins over the saved model. See [engines.md](engines.md#apis-nonames-own-agent). |
| `NONAME_NO_UPDATE` | turns automatic updates off. An empty value, `0`, `false`, `no` and `off` leave them on. See [install.md](install.md#updates). |
| `NONAME_ENV` | environment to start in, when neither `--env` nor a first word names one. Ignored by `noname code`. |
| `NONAME_OPEN` | command that opens a file you click in the chat. `{}` is the path, `{line}` the line number (`1` when there is none). Without `{}`, the path goes at the end. It has to start with a program: a blank value, or one that starts with `{}`, counts as not set. See [chat.md](chat.md#links-and-copying). |
| `NONAME_ENGINE_LOG` | a file where noname appends every raw line Codex, opencode, an ACP agent or Antigravity sends. Useful for bug reports. Only you can read the file, and it starts over once it passes 32 MB. If noname cannot write it, the chat says so. Other engines do not write to it. |
| `OPENCODE_CONFIG_CONTENT` | opencode's own inline config. noname sets it for the opencode it starts so that opencode asks, see [engines.md](engines.md#opencode). When you set it yourself, noname keeps yours and passes opencode no MCP servers. |
| `NONAME_STRIP_ENV` | names of environment variables, separated by commas, that noname removes from Claude Code's environment when it starts it, for example `NONAME_STRIP_ENV=FOO,BAR`. Other engines are not affected. |
| `NONAME_INSTALL_DIR` | read by the install scripts only: where to put the program instead of `~/.local/bin` or `%LOCALAPPDATA%\noname\bin`. See [install.md](install.md). |

An example for your shell's startup file:

```sh
export NONAME_OPEN="code --goto {}:{line}"
export NONAME_COLOR=truecolor
```

### API keys

The built-in API engines read their key from these variables. An engine only shows up in `/model` when its key is set. ollama and lmstudio need none.

| Variable | Engine |
|---|---|
| `OPENROUTER_API_KEY` | openrouter |
| `OPENAI_API_KEY` | openai |
| `ANTHROPIC_API_KEY` | anthropic |
| `GEMINI_API_KEY` | gemini |
| `GROQ_API_KEY` | groq |
| `DEEPSEEK_API_KEY` | deepseek |
| `MISTRAL_API_KEY` | mistral |

An engine file can read any other variable with `key = env:VAR`. These keys are only used by noname's own agent. Claude Code, Codex and the other CLIs use their own login.

### Variables from other tools

noname also respects these common variables:

| Variable | Used for |
|---|---|
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` | where the config, data and cache folders are, on Linux and macOS. Each needs a full path; an empty or relative value counts as not set. |
| `XDG_RUNTIME_DIR` | where running noname windows note their project, in `noname-projects`, so they notice each other |
| `APPDATA`, `LOCALAPPDATA` | the config and data folders on Windows |
| `HOME`, or `USERPROFILE` on Windows | your home folder, for `~` and the default paths |
| `CLAUDE_CONFIG_DIR` | Claude Code's config folder instead of `~/.claude`, when no profile is active |
| `CODEX_HOME` | Codex's folder instead of `~/.codex` |
| `VISUAL`, then `EDITOR` | the editor `ctrl+g` opens, see [chat.md](chat.md#writing-longer-prompts) |
| `COLORTERM`, `TERM`, `TERM_PROGRAM` | how many colours the terminal can show, see [looks.md](looks.md#colours-and-glyphs) |

## What noname reads from other tools

noname runs other tools and reads some of their files. The only files of theirs it changes on its own are Claude's session files, when `/clear` is set to `move` or `delete`. Other changes happen only when you ask for them, with `/permissions`, `/memory` or `/keybindings`.

### Claude Code

Claude's folder is `~/.claude`, or `CLAUDE_CONFIG_DIR` when that is set. With a profile active it is `~/.claude-<name>` instead, and `CLAUDE_CONFIG_DIR` is not used.

| Path | What noname does with it |
|---|---|
| `projects/` | the session files: noname lists them in the `/resume` picker and counts them for `/stats` |
| `sessions/` | Claude Code's note of each running claude: with `/clear` set to `move` or `delete`, a session that another window still has open keeps its files |
| `stats-cache.json` | Claude Code's own usage count, the starting point for `/stats` |
| `settings.json`, and `.claude/settings.json` and `.claude/settings.local.json` in your project | `/permissions` shows and changes their rules, `/hooks` lists their hooks |
| `CLAUDE.md`, `rules/` and the memory notes | `/memory` lists them and makes a missing one when you open it |
| `keybindings.json` | `/keybindings` opens it and makes it if it is not there |
| `cache/changelog.md` | read for `/release-notes` |
| `~/.claude.json` | read to see whether Claude Code trusts the folder, before noname hands the screen over to it |
| `~/.claude-<name>/` | each such folder is a profile, see [sessions.md](sessions.md#claude-profiles) |

Claude Code itself reads your settings, `CLAUDE.md`, hooks, skills and MCP servers and acts on them.

### Codex

Until Codex names the model of the session, the model shown comes from the `model` line in `$CODEX_HOME/config.toml`, or `~/.codex/config.toml`. In auto mode noname passes your `[sandbox_workspace_write]` settings on to Codex, see [engines.md](engines.md#codex).

### opencode

The model shown for opencode comes from the `"model"` field of `opencode.jsonc` or `opencode.json`. noname looks in the working folder first, then in `$XDG_CONFIG_HOME/opencode` (or `~/.config/opencode`), like opencode does.

### Antigravity

The model shown for `agy` comes from the `model` or `defaultModel` field of `~/.gemini/antigravity-cli/settings.json`, until agy reports the real one.

### noname's own agent

noname's own agent reads `AGENTS.md` in the working folder, or `CLAUDE.md` when there is no `AGENTS.md`, and adds it to the system prompt as project rules. Only the first 20,000 characters are used. A file that is a link leading out of the project is read only after you allowed it.

`/memory` also lists the files the other engines read, and makes a missing one when you open it: `AGENTS.md` and `AGENTS.override.md` for Codex, in the project and in `$CODEX_HOME`; `AGENTS.md` for opencode, in the project and in its config folder, with `CLAUDE.md` as the fallback; `GEMINI.md` and `QWEN.md` for those agents.
