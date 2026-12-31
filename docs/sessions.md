# Sessions

This page covers how to pick up an older chat, start a fresh one, name a chat, tie it to a project, and keep separate Claude accounts or setups apart with profiles.

## Continue and resume

Every chat is a session that the engine saves on disk. You can come back to it later.

From the command line:

| Command | What it does |
|---|---|
| `noname -c` | continues the newest session in the current folder |
| `noname -r ID` | resumes the session with that id |
| `noname -r ENGINE:ID` | resumes a session of another engine, such as `noname -r codex:ID` |

With `-r ENGINE:ID`, noname starts on that engine for this run, whatever your default engine is. A plain `-r ID` uses your default engine. See [engines.md](engines.md) for the engine names.

When you quit, noname prints the command that brings you back:

```text
resume this session:  noname -r 3f2a...
```

For a session that is not Claude's, the line already has the engine in it (`noname -r codex:...`). No line is printed when the chat never got a session, for example when you quit before sending anything.

### The resume picker

Inside noname, type `/resume` or `/continue` to open a picker with your older sessions. It lists up to 50 sessions of the current folder, newest first, and leaves out the one you are in. Each row shows the session title (or its first message) and, under it, how long ago it was used, how many messages it has and the git branch. Sessions with a [project](#projects) start with the project name in brackets.

| Key | |
|---|---|
| type | filter the list by title, age, message count or branch |
| `up` / `down` | move |
| `enter` | resume the selected session |
| `backspace` | remove the last filter character |
| `esc` | clear the filter, a second `esc` closes the picker |

You can also skip the picker with `/resume ID`.

A long session opens right away. A line at the bottom shows how much of the older messages is read, and you can type and send in the meantime. `esc` leaves them out: they are not shown then, but Claude still knows them.

The picker also works with Codex, opencode and ACP agents that can list their sessions. They list the sessions of the current folder (title and age). Other engines have no list: `/resume ID` sets the session that your next message continues.

## Starting fresh with /clear

`/clear` (or `/new`) ends the current session and starts a new one with an empty context. Your input history carries over, so `up` still brings back earlier prompts.

### What happens to the old session files

Claude Code keeps every session on disk, so your `~/.claude` folder grows over time. You can tell noname what to do with the files of the session you leave. Set it in `/noname` under **session files on /clear**:

| Choice | What happens |
|---|---|
| `off` | Claude Code keeps the files. This is the default. |
| `move` | the files are moved to the move folder |
| `delete` | the files are deleted for good, no copy is kept |

The files are the transcript, its tool results and subagents, the file history, and the session's todos, tasks, plans and debug logs. Nothing else in Claude's folder is touched. The old claude process is stopped first, and the work runs in the background, so a slow drive does not block the screen. A short note in the footer tells you how many items were moved or deleted. A session that is still open in another window keeps its files. If something cannot be moved or deleted, the chat says how many items, why, and where they still are. If the choice cannot be saved, the chat says so and the row keeps the old value; switching it `off` still holds in that window, so `/clear` leaves the files alone.

With `move`, each session gets its own folder, named after the date and the session id, such as `2026-11-24_<id>`. Inside, the files keep the same layout as under `~/.claude`, so you can put a session back by hand.

The move folder is `<config>/cleared-sessions` unless you set another one. Change it with:

```text
/clear-folder ~/archive/claude-sessions
```

`~/` is expanded, and the path must be a full path. The **move folder** row in `/noname` puts this command in the input for you. `<config>` is noname's config folder, see [config.md](config.md).

A session that was moved or deleted no longer shows up in `/resume` and cannot be resumed. Its numbers still count in `/stats`, see [usage.md](usage.md#where-the-numbers-come-from).

`/clear-folder` and the file handling only apply to Claude sessions.

## Naming a session

`/rename NAME` gives the current session a title. It works with Claude Code, Codex, noname's own agent and ACP agents that can name their sessions. The title shows in the resume picker and in the terminal window title.

The window title is built like this:

```text
noname · <project> · <session title>
```

Without a project or title, the name of the current folder is used. When you started in an [environment](extras.md#environments), its name comes after `noname`. A symbol at the start tells you what the window is doing, which helps when you have several noname windows open:

| Symbol | Meaning |
|---|---|
| `●` | the agent is working |
| `?` | the agent waits for your answer, such as a permission prompt or a question |
| `✓` | the agent finished; the mark goes away at your next key press |

## Projects

noname can tie a chat to a project. The project shows in the window title and in the resume picker, and noname warns you when another noname window already works on the same project.

### Setting the project

When a chat has no project yet, noname looks at your first message. If it names a known project, that becomes the project. If not, it checks the path of the current folder. Names only match as whole words, and the one named first wins.

You can also set it yourself:

| Command | |
|---|---|
| `/project` | shows the current project, the known projects and where the list lives |
| `/project NAME` | sets the project; a new name is added to the list |
| `/project off` | clears the project for this chat |

The project is saved with the session, so resuming the session brings it back.

### The projects file

The known projects live in the file `projects` in noname's config folder, one per line:

```text
BananaSplit: banana split, bananasplit.tech
noname
scan ~/projects/project *
-review
```

| Line | Meaning |
|---|---|
| `Name` | a project |
| `Name: alias, alias` | a project with other spellings that also match |
| `scan DIR/PREFIX*` | every folder in `DIR` whose name starts with `PREFIX` is a project; the rest of the folder name is the project name |
| `-name` | leaves a name out, for example a scanned folder with a too common name |
| `# ...` | a comment |

Matching ignores upper and lower case. With `scan`, leave the prefix empty (`scan ~/code/*`) to take every folder.

### Another window on the same project

When you set a project that another running noname window already works on, a line in the chat tells you, for example `noname is already open in 1 other noname window`. This only works on Linux. The windows find each other through small files under `$XDG_RUNTIME_DIR/noname-projects`.

## Claude profiles

A profile is a separate Claude Code config folder: `~/.claude-NAME` instead of `~/.claude`. Each profile has its own login, settings, sessions and stats. Use one to keep, say, a work and a personal account apart.

Start with a profile from the command line:

```sh
noname --profile work
```

The folder is created if it does not exist yet. The first time, sign in as you would in a fresh Claude Code.

Inside noname, `/profile` opens a picker with the default folder and every `~/.claude-NAME` it finds. `/profile NAME` switches straight to that profile, and creates it when it is missing. Switching restarts Claude, so it only works before the first message of a session. After that, use `/clear` first.

Profile names use letters, digits, `-` and `_`. `default` or `~` means the normal `~/.claude` folder. You can also write the folder name, `.claude-work` is the same as `work`.

To start in a profile every time, pick it in `/noname` under **profile at start**. It applies from the next start. `--profile` overrides it for one run.

When a profile is active, its name shows in the footer next to the model. With the default folder nothing is shown. Profiles only apply to Claude.
