# Keys

This page lists every key and mouse action in noname: the chat, the menus and panels, the code editor and its vim mode. For more about what each feature does, see [chat.md](chat.md), [editor.md](editor.md), [commands.md](commands.md) and [settings.md](settings.md).

A few notes before the tables:

- noname asks the terminal to report keys without ambiguity (the kitty keyboard protocol). Terminals that support it, like kitty, WezTerm, Ghostty and foot, can tell `shift+enter` from `enter` and `ctrl+h` from `backspace`. Other terminals still work, but some of these combinations may arrive as the plain key.
- `alt` means the alt key. On macOS that is `option`, and the terminal has to send it as alt (meta). In Terminal.app turn on "Use Option as Meta key", in iTerm2 set the option key to "Esc+".
- On Windows, AltGr arrives as `ctrl+alt`. noname treats `ctrl+alt` plus a character that is not a plain letter or digit as typed text, so AltGr characters like `@` or `ą` work.

## Chat

### Sending and new lines

| Key | What it does |
|---|---|
| `enter` | send the prompt |
| `shift+enter` | new line |
| `alt+enter` | new line |
| `ctrl+j` | new line |
| `\` then `enter` | the backslash is removed and a new line starts |
| `tab` or `right` | at the end of the input: fill in the rest of the suggested command (the faint text) |
| `tab` or `right` | on an empty input: take the suggested next prompt |

If your terminal sends `enter` for `shift+enter`, use `ctrl+j` or the backslash.

### Editing the input

| Key | What it does |
|---|---|
| `backspace` / `delete` | delete one character before / after the cursor |
| `ctrl+backspace` | delete the word before the cursor (also `alt+backspace`, `ctrl+h`) |
| `ctrl+delete` | delete the word after the cursor (also `alt+delete`, `alt+d`) |
| `ctrl+w` | delete back to the previous space |
| `ctrl+u` | delete everything before the cursor |
| `ctrl+k` | delete everything after the cursor |
| `ctrl+z` | undo a change to the input |
| `ctrl+y` | redo (also `ctrl+shift+z`) |
| `ctrl+v` | paste from the clipboard: an image or copied files are attached, text is typed (also `alt+v`) |
| `ctrl+o` | with the cursor on a `[pasted #N]` token: unfold the pasted text into the input |
| `ctrl+g` | edit the input in your own editor (`$VISUAL`, then `$EDITOR`, then `nano` or `vi`, Notepad on Windows) |

A `[pasted #N]` or `[image #N]` token counts as one piece: `backspace`, `delete`, the word keys and the arrow keys remove or skip the whole token.

Pasting through the terminal (bracketed paste) also works. Long pastes fold into a token, see [chat.md](chat.md#pasting-images-and-files).

### Moving around

| Key | What it does |
|---|---|
| `left` / `right` | one character left / right |
| `ctrl+left` / `ctrl+right` | one word left / right (also `alt+left`, `alt+right`, `alt+b`, `alt+f`) |
| `ctrl+a` | start of the input |
| `home` | start of the line; press again for the start of the input |
| `end` | end of the line; press again for the end of the input |
| `up` / `down` | in a prompt with several lines: move between lines |
| `up` | on the first line: the previous prompt from your history |
| `down` | while in the history: the next prompt, and past the newest one, what you were typing |
| `down` | on an empty input, when background tasks exist: open the [tasks panel](#tasks) |
| `page up` / `page down` | scroll the chat 10 lines |
| `alt+up` / `alt+down` | jump to the previous / next prompt you sent |

`ctrl+e` does not go to the end of the input in the chat. It opens the [code editor](#code-editor). Use `end` instead.

### Permissions

These keys answer a permission box. They only work while the input is empty, and not in the first half second after the box appears, so you cannot answer by accident.

| Key | What it does |
|---|---|
| `y` or `enter` | allow this once |
| `n` | deny |
| `a` | always allow: allow it and do not ask again for this kind of action |
| `p` | allow it and save the rule the box names for this project (noname's own agent, opencode, ACP agents and Codex, see [chat.md](chat.md#permission-rules)) |
| `shift+tab` | switch to the next permission mode: default, accept edits, plan, auto (bypass only when the session started in it) |

More in [chat.md](chat.md#permissions).

### Other

| Key | What it does |
|---|---|
| `esc` | does the first that applies: close the `/btw` answer, give up a pasted image that is still being read, stop the agent, leave out the older messages that still load, clear the input |
| `esc` `esc` | on an empty input, two presses within about half a second: open [rewind](#rewind) |
| `ctrl+c` | stop the agent or clear the input; a second press within about two seconds quits |
| `ctrl+d` | quit, when the input is empty |
| `ctrl+o` | show or hide the full details of tool calls |
| `ctrl+t` | show or hide the todo list |
| `ctrl+b` | move the running command or agent to the background (Claude) |
| `ctrl+f` | search the chat |
| `ctrl+e` | open the code editor |

When you clear the input with `esc` or `ctrl+c`, the text goes into your history, so `up` brings it back. When a menu or panel is open, the first `ctrl+c` only shows the hint.

**Search bar** (`ctrl+f`):

| Key | What it does |
|---|---|
| typing | search as you type, case does not matter |
| `enter` or `up` | previous match |
| `down` or `shift+enter` | next match |
| `backspace` | delete the last character |
| `ctrl+u` | clear the search |
| `esc` | close the search bar |

## Menus

**Command menu.** Type `/` at the start of the input and the commands show up. Typing more letters narrows the list.

| Key | What it does |
|---|---|
| `up` / `down` | move the highlight |
| `enter` | run the command you typed in full, or the one you moved the highlight to; a partly typed name is only filled in, so press `enter` again to run it |
| `tab` or `right` | put the highlighted command in the input, with a space, so you can add arguments |
| `esc` | close the menu; the input stays as it is |

**File menu.** Type `@` and a few letters and matching files and folders show up.

| Key | What it does |
|---|---|
| `up` / `down` | move the highlight |
| `enter`, `tab` or `right` | put the path into the prompt as `@path` |
| `esc` | hide the menu for this `@` word |

Picking a folder leaves the cursor right after it, so you can keep typing to go deeper. A path with a space is put in quotes, and the cursor stays before the closing quote; press `esc` and then `right` to leave them.

## Panels

Panels open above the input. In all of them `up` and `down` move the highlight and `esc` closes. Keys that differ are listed below.

### Settings: /noname

| Key | What it does |
|---|---|
| `enter`, `right` or `space` | change the row: toggle it, step it forward, or open its picker; `right` makes the opacity more solid |
| `left` | step the row back (default effort, profile at start, layout rows), make the opacity more see-through, or set the default engine back to claude |

See [settings.md](settings.md) for the rows.

### Pickers

The pickers for `/model`, `/effort`, `/profile`, `/theme`, `/background` and `/default-permission`:

| Key | What it does |
|---|---|
| `enter` | pick the highlighted entry |
| `right` | pick, in the model, effort and profile pickers |
| `left` / `right`, `tab` / `shift+tab` | switch between engine tabs, in `/model` when it shows several engines |
| `esc` | close without a change |

In `/theme` and `/background`, moving the highlight shows the choice right away. `esc` puts the old one back.

`/mcp` lists your MCP servers. On Codex the list is read only, and on ACP agents it shows what is passed on, see [engines.md](engines.md#mcp-servers).

| Key | What it does |
|---|---|
| `enter` or `right` | reconnect the server, or ask about a project server you have not allowed |
| `space` or `d` | turn the server on or off |

### Resume

`/resume` (or `/continue`) without an id lists the sessions of this folder.

| Key | What it does |
|---|---|
| typing | filter the list |
| `backspace` | delete the last character of the filter |
| `enter` | resume the highlighted session |
| `esc` | clear the filter; with no filter, close |

### Status, config, usage and stats

On Claude Code, `/status`, `/config`, `/usage`, `/stats` and `/settings` open one panel with four tabs: Status, Config, Usage and Stats. On the other engines the panel has two, Status and Usage.

| Key | What it does |
|---|---|
| `left` / `right`, `shift+tab` / `tab` | previous / next tab |
| `up` / `down` | scroll one line |
| `page up` / `page down` | scroll 10 lines (`space` scrolls down too) |
| `r` | on Stats: switch the date range (all time, last 7 days, last 30 days) |
| `v` | on Stats: switch between Overview and Models |

On the Stats tab, `right` goes from Overview to Models before it moves to the next tab, and `left` goes back the same way.

### Diff

`/diff` lists the changed files.

| Key | What it does |
|---|---|
| `enter` or `right` | show the diff of the highlighted file |
| `up` / `down` | in the diff: scroll one line |
| `page up` / `page down` | in the diff: scroll 10 lines (`space` scrolls down too) |
| `esc` or `left` | from the diff back to the file list |

### Tasks

`/tasks` (or `/bashes`), or `down` on an empty input, opens the list of background tasks.

| Key | What it does |
|---|---|
| `enter` or `right` | show the details and output of the task |
| `esc` or `left` | from the details back to the list |
| `x`, `delete` or `backspace` | stop the highlighted task, if it still runs |

### Rewind

Press `esc` twice on an empty input.

| Key | What it does |
|---|---|
| `up` / `down` | pick the prompt to go back to |
| `enter` | go on to the options |
| `left` / `right` or `tab` | choose code + conversation, conversation, or code |
| `1` / `2` / `3` | choose that option |
| `enter` | rewind |
| `esc` | from the options back to the list; from the list, close |

### Questions

When the agent asks a question with answers to choose from. Like permission boxes, it ignores keys for a short moment after it appears.

| Key | What it does |
|---|---|
| `1` to `9` | pick that answer, or tick it when you can pick several |
| `up` / `down` | move the highlight |
| `space` | tick or untick the highlighted answer, when you can pick several |
| `enter` | send the highlighted answer, or the ticked ones |
| `esc` | dismiss the question |

To give your own answer, move down to **other**, type it in the input and press `enter`. The number keys and `space` only pick answers while the input is empty.

### Voice

`/voice` records from your microphone, in builds that include voice input.

| Key | What it does |
|---|---|
| `enter` | stop recording and turn the speech into text in the input |
| `esc` | stop recording and throw it away |

Running `/voice` again while it records does the same as `enter`.

## Mouse

In the chat:

| Action | What it does |
|---|---|
| wheel | scroll the chat 3 lines |
| wheel over the input | when the input has several lines: move the cursor up or down a line |
| `alt` + wheel | terminal opacity: up is more solid, down more see-through (only in terminals where noname can set it) |
| click a link or path | open it: web links in the browser, folders in the file manager, files with the default app |
| drag | select text; it is copied when you let go |
| double-click | select and copy a word |
| triple-click | select and copy a line |
| right click | paste, like `ctrl+v`, when **right-click paste** is on in `/noname` (off by default) |

`ctrl` + wheel is left to the terminal, which usually zooms.

In the code editor:

| Action | What it does |
|---|---|
| wheel | scroll the file tree or the text, whichever is under the mouse |
| click a file in the tree | open it |
| click a folder in the tree | select it; click again to open or close it |
| click a tab | switch to it |
| click in the text | move the cursor there |
| drag in the text | select |
| click the right edge of the text | jump to that part of the file |

## Code editor

`ctrl+e` or `/code` opens the editor over the chat. While it is open it gets every key, so the chat keys above do not apply. `F1` shows a short key list, and any key closes it. More in [editor.md](editor.md).

The editor has two parts: the file tree and the text. `tab` in the tree goes to the text, `esc` in the text goes back to the tree.

### Files and tabs

| Key | What it does |
|---|---|
| `ctrl+p` | open a file by name |
| `ctrl+b` | show or hide the file tree |
| `ctrl+s` | save; if the file changed on disk, press again to overwrite it |
| `ctrl+w` | close the tab; with unsaved changes, press again to close without saving |
| `alt+,` / `alt+.` | previous / next tab (also `ctrl+page up` / `ctrl+page down`) |
| `ctrl+r` | load the file again from disk |
| `ctrl+l` | send the selection to the chat, or `@file` when nothing is selected |
| `ctrl+e` | back to the chat |
| `ctrl+q` | back to the chat; in `noname code`, quit (press twice with unsaved changes) |
| `esc` | in the file tree: back to the chat |

In `noname code`, the editor on its own, `ctrl+e` and `esc` do not leave, and `ctrl+l` is not there.

**File tree:**

| Key | What it does |
|---|---|
| `up` / `down` | move the highlight |
| `page up` / `page down` | move a page |
| `home` / `end` | first / last row |
| `enter`, `right` or `space` | open the file, or open or close the folder |
| `left` | close the folder, or go to the parent folder |
| `tab` | go to the text |

### Editing

| Key | What it does |
|---|---|
| arrows | move the cursor |
| `ctrl+left` / `ctrl+right` | one word left / right (also `alt+left`, `alt+right`) |
| `home` / `end` | start / end of the line |
| `ctrl+home` / `ctrl+end` | start / end of the file |
| `page up` / `page down` | one page up / down |
| `shift` + any of the moves above | select |
| `ctrl+a` | select all |
| `ctrl+c` | copy the selection, or the whole line when nothing is selected |
| `ctrl+x` | cut the selection, or the whole line |
| `ctrl+v` | paste |
| `ctrl+d` | duplicate the line |
| `ctrl+z` / `ctrl+y` | undo / redo |
| `tab` | indent |
| `shift+tab` | outdent the line |
| `esc` | drop the selection; with no selection, go to the file tree |

### Search and navigation

| Key | What it does |
|---|---|
| `ctrl+f` | find in the file: `enter` finds the next match, `shift+enter` the one before |
| `ctrl+g` | go to line |
| `ctrl+t` | search text in all files of the folder (from 2 characters) |

In these prompts, type to fill them in, `up` and `down` move through the results, `enter` takes one and `esc` closes.

### Language servers

| Key | What it does |
|---|---|
| `ctrl+k` | trust the folder so language servers may start, or stop trusting it |
| `ctrl+space` | show completions (they also show while you type) |
| `F12` | go to the definition |
| `ctrl+o` | jump back |
| `F8` | go to the next problem in the file |

**Completion list:**

| Key | What it does |
|---|---|
| `up` / `down` | move the highlight |
| `page up` / `page down` | move a page |
| `tab` or `enter` | take the highlighted completion |
| `esc` | close the list |

## Vim mode

`F2` in the code editor turns vim keys on or off. The choice is remembered. The editor starts in normal mode. `ctrl` and `alt` keys that vim does not use, like `ctrl+s` or `ctrl+p`, keep working as in the [code editor](#code-editor).

**Modes:**

| Key | What it does |
|---|---|
| `i` / `a` | insert before / after the cursor |
| `I` / `A` | insert at the start (after the indent) / end of the line |
| `o` / `O` | open a new line below / above and insert |
| `v` | visual mode (select characters) |
| `V` | visual line mode (select lines) |
| `esc` | back to normal mode; in normal mode, cancel a count or operator, then go to the file tree |

**Motions** (a number before a motion repeats it, like `3w`):

| Key | What it does |
|---|---|
| `h` `j` `k` `l` | left, down, up, right (arrows work too) |
| `w` / `b` / `e` | next word / back a word / end of the word |
| `0` / `^` / `$` | start of the line / first character / end of the line (also `home`, `end`) |
| `gg` / `G` | first / last line; `5G` or `5gg` go to line 5 |
| `f` / `F` + character | to the next / previous character on the line |
| `t` / `T` + character | to just before / after it |
| `ctrl+d` / `ctrl+u` | half a page down / up |
| `enter` / `backspace` | down a line / left a character |

**Editing:**

| Key | What it does |
|---|---|
| `x` / `X` | delete the character under / before the cursor (also `delete`) |
| `r` + character | replace the character under the cursor |
| `D` / `C` | delete / change to the end of the line |
| `J` | join the line below onto this one |
| `d` / `c` / `y` + motion | delete / change / copy over the motion, like `dw` or `ct)` |
| `dd` / `cc` / `yy` | delete / change / copy the whole line (`3dd` for three lines) |
| `>` / `<` + motion | indent / outdent lines; `>>` and `<<` for the current line |
| `p` / `P` | paste after / before the cursor; copied lines go below / above |
| `u` | undo |
| `ctrl+r` | redo |

**Visual mode:**

| Key | What it does |
|---|---|
| motions | grow or shrink the selection |
| `o` | jump to the other end of the selection |
| `d` or `x` / `c` / `y` | delete / change / copy the selection |
| `>` / `<` | indent / outdent the selected lines |
| `p` / `P` | replace the selection with the copied text, a number of times with a count; `p` then copies what was replaced, `P` keeps the copied text. Copied lines stay lines of their own: they split the line around a selection of characters. With nothing copied, nothing changes |
| `v` / `V` | switch between character and line selection, or leave when pressed again |
| `:` | command line |

**Search:**

| Key | What it does |
|---|---|
| `/` | find: type the text and press `enter` |
| `n` / `N` | next / previous match |

**Commands** (type `:`, then the command and `enter`):

| Command | What it does |
|---|---|
| `:w` | save |
| `:wq` or `:x` | save and close the tab |
| `:q` | close the tab; refuses with unsaved changes |
| `:q!` | close the tab and drop the changes |
| `:qa` | close the editor; refuses with unsaved changes |
| `:qa!` | close the editor and drop all changes |
| `:e!` | load the file again from disk |
| `:42` | go to line 42 |

Closing the last tab, or `:qa`, takes you back to the chat. In `noname code` it quits.
