# Chat

This page covers the chat: typing and sending prompts, pasting text and images, answering permission prompts and questions, finding your way around a long chat, copying, and rewinding. The full key list is in [keys.md](keys.md).

## Sending a message

Type your prompt and press `enter` to send it.

To start a new line instead of sending, use one of these:

| Key | |
|---|---|
| `shift+enter` | new line |
| `alt+enter` | new line |
| `ctrl+j` | new line |
| `\` then `enter` | the backslash is removed and a new line starts |

Some terminals do not tell `shift+enter` apart from `enter`. If `shift+enter` sends your message, use `ctrl+j` or the backslash.

Type `/` at the start of the input and a menu of commands shows up. Move with `up` and `down`, press `enter` to run the highlighted command, or `tab` (or `right`) to put it in the input so you can add arguments. While you type a command, the rest of the best match shows as faint text. `tab` or `right` at the end of the line fills it in. See [commands.md](commands.md) for the list.

If the connection breaks in the middle of an answer, Claude Code asks again, and noname replaces the half answer with the whole one. When nothing else comes, the half stays.

When the input is empty, the engine may suggest a next prompt. It shows as faint text in the input box. Press `tab` or `right` to take it, then edit it or press `enter`. Just start typing to ignore it.

## Stopping and quitting

`esc` does the first thing that applies:

1. closes the `/btw` side question, if one is open
2. gives up a pasted image that is still being read
3. stops the agent if it is working
4. leaves out the older messages of a resumed session, if they are still being read
5. clears the input if there is text in it (the text goes into your history, so `up` brings it back)
6. on an empty input, a second `esc` right after the first opens [rewind](#rewind)

`ctrl+c` works like in Claude Code. The first press stops the agent or clears the input, and shows "press ctrl+c again to exit". A second press within about two seconds quits noname. When a menu or picker is open, the first press only shows the hint.

`ctrl+d` quits right away, but only when the input is empty.

When you quit, noname prints a line with the command that resumes this chat. More on resuming in [sessions.md](sessions.md).

## Writing longer prompts

**History.** `up` on the first line of the input goes back through the prompts you sent before, `down` goes forward again. What you were typing is kept and comes back when you go past the newest entry. For a command or an `@` path from the history, the menu only opens once you change it. In a prompt with several lines, `up` and `down` move between the lines first. The mouse wheel over a multi-line input moves the cursor too.

**Undo.** `ctrl+z` undoes changes to the input, `ctrl+y` or `ctrl+shift+z` redoes them.

**Your own editor.** `ctrl+g` opens the input in an external editor. noname uses `$VISUAL`, then `$EDITOR`, then `nano` or `vi` (Notepad on Windows). Save and close the editor and the text comes back into the input. If the editor does not start or exits with an error, the input stays as it was, and noname says why. What you wrote until then is kept in a file, which it names.

```sh
export VISUAL="code --wait"
```

**Moving and deleting.** The usual readline keys work:

| Key | |
|---|---|
| `ctrl+a` | start of the input (`ctrl+e` opens the [code editor](editor.md) instead) |
| `home` / `end` | start / end of the line |
| `ctrl+left` / `ctrl+right` | word left / right (also `alt+left`, `alt+right`, `alt+b`, `alt+f`) |
| `ctrl+backspace` | delete the word before the cursor (also `alt+backspace`, `ctrl+h`) |
| `ctrl+delete` | delete the word after the cursor (also `alt+delete`, `alt+d`) |
| `ctrl+w` | delete back to the previous space |
| `ctrl+u` | delete everything before the cursor |
| `ctrl+k` | delete everything after the cursor |

## Pasting, images and files

**Long text.** When you paste more than 4 lines or more than 800 characters, it is folded into a short token like `[pasted #1 +42 lines]`. The full text is sent with your prompt. The token moves and deletes as one piece. To see or edit the text, put the cursor on the token and press `ctrl+o`: it unfolds into the input.

**Images.** There are three ways to attach an image:

- copy an image and press `ctrl+v` (or `alt+v`)
- copy image files in your file manager and press `ctrl+v`
- paste or drop the path of an image file into the terminal

Each image becomes an `[image #1]` token in the input. PNG, JPEG, GIF and WebP work. Images larger than about 3.75 MB are shrunk before they are sent. If one is still too large, noname tells you and leaves it out.

On Linux, reading the clipboard needs `wl-paste` (Wayland) or `xclip` (X11). On macOS and Windows it works out of the box.

With `wl-paste`, text is pasted only when the clipboard offers it as text. If it holds something else, say a BMP or TIFF picture, nothing is pasted and noname says so.

**Files.** Type `@` and a few letters, and a menu of matching files and folders in your project shows up. Hidden files and build folders like `target` and `node_modules` are left out. Move with `up` and `down`, take one with `enter`, `tab` or `right`, or press `esc` to hide the menu. The path goes into your prompt as `@path/to/file`, so the agent knows which file you mean.

## Permissions

Before the agent does something that changes your machine, like editing a file or running a command, it may ask first. A permission box shows up in the chat with what it wants to do:

| Key | |
|---|---|
| `y` or `enter` | allow this once |
| `n` | deny |
| `a` | always allow: allow it and don't ask again for this kind of action |
| `p` | allow it and save a [rule](#permission-rules) for this project. Only shown when the box names the rule |

`a` lasts for the session. `p` is there with noname's own agent, opencode, ACP agents and Codex, and the box shows the exact rule it would write, for example `Bash(cargo test *)`. For a command of `git`, `cargo`, `npm` and a few other tools the rule names the tool and its subcommand, otherwise the exact command. Claude Code has its own wording for this, so its box has no `p`.

On Claude Code the lines under the keys say what `a` allows from then on, and for how long. The box always holds the whole text, and it says when a command is to run outside Claude Code's sandbox. When it is taller than the window, a line above or below the chat says how many of its lines are out of view. Scroll to read them before you answer.

In [Code Mode](extras.md#code-mode) the box has no keys of its own. A [question panel](#questions-from-the-agent) above the input lists the answers instead.

A box says `withdrawn` instead of `allowed` or `denied` when the question was taken back before you answered, for example because it was answered on claude.ai with remote control, or because the agent stopped running.

These keys only answer the box while the input is empty, so you can keep typing a prompt without answering by accident. For the same reason, keys are ignored for a short moment right after a box appears.

### Permission modes

The permission mode decides how often you are asked. `shift+tab` switches to the next one, and noname shows the new mode for a moment:

| Mode | What it means |
|---|---|
| default | The agent asks before it edits files or runs commands. The safest choice, and a good one to start with. |
| accept edits | File edits go through without asking. Commands still ask. |
| plan | The agent only reads and plans. It changes nothing until you approve its plan. Good for thinking a task through first. |
| auto | Claude Code decides for itself which actions are safe and asks you much less. |
| bypass | Nothing is asked. The agent can do anything your user account can do. Use it only in a place where mistakes don't matter, like a throwaway container. |

noname's own agent also asks before it reads outside the project or reads a `.env` file, except in auto and bypass, see [engines.md](engines.md#apis-nonames-own-agent). It asks before every call of an [MCP](engines.md#mcp-servers) tool in default and accept edits, unless a [rule](#permission-rules) decides. In plan mode it refuses the call unless an allow rule names the tool. Before it starts a server from a project's `.mcp.json` for the first time, noname asks in every mode, also for ACP agents. [Permission rules](#permission-rules) decide before the mode does.

When Claude Code switches the mode itself, for example to plan before a bigger task, noname shows that mode too.

`shift+tab` goes default, accept edits, plan, auto, and back to default. Bypass only joins the cycle when the session started in it, for example with Claude Code's `--dangerously-skip-permissions` flag, or when bypass is your default permission.

These are Claude Code's modes. Other engines have their own permission systems, and some modes may not mean the same there. See [engines.md](engines.md).

### Default permission

To start every session in a mode, set a default:

```text
/default-permission accept edits
```

`/default-permission` without a mode opens a picker. You can also set it in `/noname`, under **default permission**. The choice is saved and also applied to the chat you are in.

The command understands a few other names:

| Mode | Also accepted |
|---|---|
| default | `ask`, `normal`, `manual` |
| accept edits | `acceptedits`, `accept-edits`, `edits` |
| plan | |
| auto | |
| bypass | `bypasspermissions`, `yolo` |

### Permission rules

Rules decide without asking you, or make sure you are asked. `/permissions` shows them. You can change them at any time, also while the agent works: the new rule counts from its next step on.

| List | |
|---|---|
| Allow | it is done without asking |
| Ask | you are asked first, even when Allow has it too |
| Deny | it is never done, whatever the other lists say |
| Folders | other folders the agent may work in |

| Key | |
|---|---|
| `left` / `right` (or `tab` / `shift+tab`) | go to another list |
| `up` / `down` | move |
| `a` or `+` | add a rule, for example `Bash(npm run *)`, `Read(~/notes/**)` or `Edit`. `enter` on the first row does the same. |
| `tab` | while you type a rule: choose for whom it is |
| `d` twice | delete the selected rule (also `delete` or `backspace` twice) |
| `esc` | close |

`/add-dir PATH` opens the same window with a folder filled in.

**With Claude Code** the window shows Claude Code's rules, and Claude Code applies them. A rule is for **this project, only you** unless you choose another place with `tab`: **all projects**, or **this project, shared**, which others get too when the project is in git. noname writes the rules into Claude Code's own settings files and leaves everything else in them as it is. A rule from your organization is shown but cannot be changed.

**With every other engine** the window shows noname's own rules. They work with [noname's own agent](engines.md#apis-nonames-own-agent), with [opencode](engines.md#opencode), with [ACP agents](engines.md#acp-agents) and with [Codex](engines.md#codex), where they reach only what Codex asks about. Antigravity does not ask noname before it acts, so the rules do not apply to it.

#### noname's own rules

A rule is for **this project** or, with `tab`, for **all projects**. Both are [files in noname's config folder](config.md#permission-rules). noname reads no rules from a file inside the project, so a repository you cloned cannot allow itself anything. All worktrees of a repository share the rules of its main checkout.

Rules are written as in [Claude Code](https://code.claude.com/docs/en/permissions):

| Rule | Names |
|---|---|
| `Bash` | every command |
| `Bash(git push *)` | commands that start with `git push` |
| `Read(~/.ssh/**)` | reading and searching anything in `~/.ssh` |
| `Edit(src/**)` | changing files in `src` |
| `WebFetch(domain:example.com)` | fetching pages from that host |
| `mcp__server`, `mcp__server__tool` | the tools of an MCP server, or one of them |

In a path, `//` starts at the root of the file system, `~/` in your home folder, `./` or nothing in the working folder, and `/` at the top of the project, or in the rules for all projects in noname's config folder. A file name alone, such as `*.pem`, counts at any depth. `!` exceptions are not supported.

**Which rule wins.** Deny goes before ask, ask before allow, and only when no rule names an action does the permission mode decide. Deny and ask rules count in every mode, also auto and bypass. In plan mode an allow rule never lets anything be written or run, except that noname's own agent runs a call of an MCP tool that an allow rule names.

**Commands.** A line with several commands (`&&`, `||`, `;`, `|`, `&`, new lines, `(…)`, `$(…)`, backticks) is allowed only when every part is, and one denied part denies all of it. No allow rule matches a line noname cannot take apart for certain, such as one with `<<`, or one longer than 10,000 characters. Allow rules look past `timeout`, `time`, `nice`, `nohup`, `stdbuf`, `command`, `builtin`, `noglob`, a bare `xargs` and a few harmless variables such as `RUST_LOG=debug`; deny and ask rules look past much more. A file a command writes to with `>` needs an `Edit` rule of its own, unless accept edits covers it. A `git` command after `cd` asks.

**Files.** A path is compared by where it really leads, so links and `..` do not get around a rule. An allow rule has to match both the path as written and the real one; a deny or ask rule needs only one of them. `Read` and `Edit` rules also count for commands that name the file, such as `cat`, `cp`, `rm` or `>`. They cannot see what another program opens by itself: `Read(~/.ssh/**)` does not stop a script that reads those files.

**What still asks.** A `Read` rule can allow reading outside the project. `.env` files (`.env` and `.env.*`, but not `.env.example`, `.env.sample` and `.env.template`) need an allow rule whose last part names `.env`, such as `Read(.env)`, `Edit(~/x/.env)` or `Read(**/.env.local)`. `Read`, `Read(**)` or a folder rule such as `Read(~/x/**)` do not allow them, and `p` on a `.env` file offers exactly that file. The **Folders** count as part of the project for reading and editing, but not for `.env` files. `.git` and noname's config folder always ask before an edit, unless an `Edit` rule names them, such as `Edit(.git/**)`. On Windows, commands are read the way `cmd` reads them, and a deny or ask rule that starts with `//` and names no drive counts on every drive.

**When a rule refuses**, the line of the call says so, for example `denied by your rule Bash(rm *)`.

**A broken rules file** never allows anything. The chat names the file and the line, no allow rule or folder counts until you repair it, and accept edits, auto and bypass ask like default. The deny and ask rules that can still be read keep counting.

## Questions from the agent

Sometimes the agent asks you a question with a few answers to choose from. A question panel shows up above the input. If it has several questions, they come one after another, with a counter like `1/3` at the top.

| Key | |
|---|---|
| `1` to `9` | pick that answer |
| `up` / `down` | move the highlight |
| `enter` | pick the highlighted answer |
| `space` | tick or untick an answer, when you can pick several |
| `esc` | dismiss the question |

When you can pick several answers, they show as `[ ]` boxes. Tick the ones you want with `space` or a number, then press `enter`.

To give your own answer, move down to **other**, type your answer in the input and press `enter`. In a question with several answers, the ticked ones are sent along with your text.

Like permission boxes, the panel ignores keys for a short moment after it appears. If a picker or menu is open at that time, it keeps the keys until you close it.

## Reading the chat

| Key | |
|---|---|
| mouse wheel | scroll 3 lines |
| `page up` / `page down` | scroll 10 lines |
| `alt+up` / `alt+down` | jump to the previous / next prompt you sent |
| `ctrl+o` | show or hide the full details of tool calls |
| `ctrl+t` | show or hide the todo list |
| `ctrl+f` | search the chat |

While you are scrolled up, new text does not move the lines you read. A `↓ 42` in the corner says how many lines are below them.

Long tool output is cut short, with a hint like `+40 lines · ctrl+o`. Press `ctrl+o` to see all of it. (When the cursor is on a `[pasted #N]` token, `ctrl+o` unfolds the paste instead.)

Three or more commands in a row show as one line, like `Ran 12 commands`. When the same error comes up several times in a row, it shows once with a count, like `x15`. `ctrl+o` shows every call.

**Search.** `ctrl+f` opens a search bar. Type to search. A search wider than the bar shows its end after `…`, next to the hit count. Case does not matter. `enter` or `up` goes to the previous match, `down` or `shift+enter` to the next. `ctrl+u` clears the search, `esc` closes it.

## Links and copying

**Links.** Web links, markdown links and file paths in the chat can be clicked. A web link opens in your browser. A folder opens in your file manager. A file opens with your system's default app.

To open files in your editor instead, set `NONAME_OPEN`. `{}` is replaced with the path and `{line}` with the line number. For a path like `src/main.rs:42` that is `42`, otherwise `1`. Without `{}`, the path is added at the end.

```sh
export NONAME_OPEN="code --goto {}:{line}"
export NONAME_OPEN="kitty -e nvim +{line} {}"
```

Without `NONAME_OPEN`, files that could run as programs (scripts, installers, `.exe`, `.desktop` files, files with the executable bit and so on) are never started. noname shows them in your file manager instead.

**Copying with the mouse.** Drag over text to select it. It is copied when you let go of the button. Double-click selects a word, triple-click a whole line. Both copy too.

noname copies through the terminal (OSC 52) and through the system clipboard tool. On Linux that needs `wl-copy` (Wayland) or `xclip` (X11).

**Copying the answer.**

| Command | |
|---|---|
| `/copy` | copy the agent's last answer |
| `/copy code` | copy the last code block of that answer |

**Right-click paste.** In `/noname`, turn on **right-click paste** and a right click pastes the clipboard, the same as `ctrl+v`: images and files are attached, text is typed. If there is no clipboard tool, it pastes the last text you copied with the mouse in noname. It is off by default.

## Rewind

Rewind takes the chat back to an earlier prompt. Press `esc` twice quickly on an empty input. A list of your prompts shows up above the input.

1. Pick the prompt to go back to with `up` and `down`, then press `enter`.
2. Choose what to rewind with `left` and `right` (or `tab`, or `1` to `3`), then press `enter`.

| Option | What happens |
|---|---|
| code + conversation | the chat goes back to before that prompt, and file changes the agent made since then are undone |
| conversation | only the chat goes back, your files stay as they are |
| code | only the file changes are undone, the chat stays |

When the conversation goes back, the prompt you picked comes back into the input, so you can change it and send it again.

`esc` goes back from the options to the list, and a second `esc` closes it.

Both work on every engine. With Claude as the engine, Claude Code restores the files itself. With the others, noname does, from its own file snapshots, and the question says how many files will change. If the files cannot be restored, the conversation stays as it is too.

### File snapshots

This is about every engine but Claude. Before a message goes to the engine, noname records the files of the working folder, and a rewind brings them back to that state: changed and deleted files return, and files made since are removed. A file keeps its permissions, and links stay links. Only files that differ are written, and nothing outside the working folder is touched.

The message waits for its snapshot. `esc` in that moment takes the message back into the input, unsent.

The snapshots live in a git repository of noname's own, in the [cache folder](config.md#cache-folder). Your repository, its index, config, hooks and stash are never touched. They are kept for 7 days.

Not covered, so never restored or removed:

- ignored files (`.gitignore`, `.git/info/exclude` and your global excludes)
- files over 5 MB
- repositories and submodules inside the working folder
- empty folders

There are no snapshots when git is not installed, when the working folder is your home folder, a folder above it or the root, or when it holds more than 50,000 files that are not ignored. noname says so when you try to rewind files. If a snapshot takes longer than 5 seconds, the message goes out without it, the chat says so, and noname does not try again until you restart it.

Messages sent while Claude was the engine have no snapshot from noname, so after `/model` to another engine their files cannot be rewound.
