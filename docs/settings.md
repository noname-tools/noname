# Settings

This page explains the noname settings panel, row by row. Open it with `/noname`.

| Key | What it does |
|---|---|
| `up`, `down` | move between rows |
| `enter`, `right`, `space` | turn the row on or off, step to its next value, or open its picker |
| `left` | step back to the previous value, on rows that have a list of values |
| `esc` | close the panel |

Changes apply right away, unless a row says otherwise. Each setting is saved in its own small text file in the noname config folder:

- Linux and macOS: `~/.config/noname`, or `$XDG_CONFIG_HOME/noname` when that is set
- Windows: `%APPDATA%\noname`

The tables below name the file for each row. You can edit these files by hand too, see [config.md](config.md).

## Updates

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| updates | Which releases noname updates itself to. `stable` takes only stable releases, `nightly` takes every release, `off` never updates. `enter` steps stable, nightly, off, `left` steps back. | `stable`, `nightly`, `off` | `stable` | `autoupdate` |

If a package manager installed noname (Homebrew, Scoop, winget, npm, `cargo install`, or a system package), the row shows `via brew` or similar and cannot be changed. Update with that package manager instead. The environment variable `NONAME_NO_UPDATE` turns updates off whatever the file says; while it is set the row shows `off` and leaves the file as it is. See [install.md](install.md).

## Engine, permission, effort

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| default engine | The engine and model noname starts with. `enter` opens the model picker, `left` goes back to Claude. | any engine and model from the picker | `claude` | `model` |
| default permission | The permission mode new sessions start in. `enter` opens a picker. The current session switches to it too. | `default`, `accept edits`, `plan`, `auto`, `bypass` | `default` | `permission` |
| default effort | The effort level new Claude Code sessions start with. `claude` leaves it to Claude Code. Applies from the next session. | `claude`, `low`, `medium`, `high`, `xhigh`, `max` | `claude` | `effort` |

The `model` file holds the engine and the model, separated by a space. Going back to Claude removes the file, and so does setting the effort back to `claude` for `effort`. A permission mode or effort you give on the command line wins over these. See [engines.md](engines.md) and [commands.md](commands.md#command-line).

## Looks

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| theme | The colour theme. `enter` opens the theme picker. | `default`, `dracula`, `tokyo-night`, `mocha`, `sunflower`, and your own themes | `default` | `theme` |
| background | The animated background. `enter` opens the background picker. | `off` and every background that is built in or installed | `off` | `background` |
| opacity | How see-through the terminal window is. `right` makes it more solid and `left` more see-through. `enter` steps it more see-through and wraps from 30% back to 100%. | 100% to 30% in steps of 10 | 100% | `opacity` |

The environment variable `NONAME_THEME` picks a theme over the saved one. Opacity works in kitty, Alacritty, Ptyxis and GNOME Terminal. In other terminals the row reads "set it in your terminal". At 100% noname leaves the terminal's own opacity alone. See [looks.md](looks.md).

## Layout

These rows decide what the screen shows and where. `enter` or `right` steps to the next value, `left` to the previous one.

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| context bar | The context usage bar. | `on`, `off` | `on` | `bars` |
| 5h bar | The 5-hour limit bar. | `on`, `off` | `on` | `bars` |
| week bar | The weekly limit bar. | `on`, `off` | `on` | `bars` |
| input | Where the input box sits. | `bottom`, `top` | `bottom` | `layout` |
| usage | Where the usage bars sit. With `off`, the effort level moves next to the model name. | `bottom left`, `bottom right`, `top left`, `top right`, `off` | `bottom left` | `layout` |
| model | Where the model name sits. | `top`, `bottom`, `off` | `top` | `layout` |
| title | Where the noname logo sits. | `middle`, `top left`, `top center`, `top right`, `bottom right` | `middle` | `layout` |
| title visibility | When the logo shows. `on start` shows it until your first message. | `on start`, `always`, `off` | `on start` | `layout` |
| location | Where the current folder and git branch sit. | `top left`, `top center`, `top right`, `bottom left`, `bottom center`, `bottom right`, `off` | `top left` | `layout` |

The `bars` file lists the bars you turned off, separated by commas: `context`, `5h`, `week`. The `layout` file has one `name=value` line per row you changed, such as `input=top`. The logo only shows when the window is at least 24 rows high and a little wider than the logo. See [usage.md](usage.md).

## Input and mouse

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| right-click paste | Pastes the clipboard into the input when you click the right mouse button. | `on`, `off` | `off` | `rclick` |

See [keys.md](keys.md) for the other keys and mouse actions.

## Sessions

Claude Code keeps every session on disk. These rows decide what happens to the files of the session you leave with `/clear`.

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| session files on /clear | `off` leaves the files to Claude Code. `move` moves them to the move folder. `delete` removes them for good. | `off`, `move`, `delete` | `off` | `clear-files` |
| move folder | The folder `move` puts the files in, one folder per session. `enter` puts `/clear-folder` with the current folder in the input, so you can edit it and press `enter`. | a full path, `~/` works | `cleared-sessions` in the config folder | `clear-folder` |
| auto compact | Whether noname's own agent summarizes the conversation by itself before the context is full, see [engines.md](engines.md#context-and-compact). | `on`, `off` | `on` | `autocompact` |

A moved or deleted session no longer shows up in `/resume`. A moved session keeps the same layout as under `~/.claude`, so you can put it back by hand. The work runs in the background, so a slow drive does not hold up the screen. See [sessions.md](sessions.md).

## Claude

| Row | What it does | Values | Default | File |
|---|---|---|---|---|
| code mode at start | Whether Claude Code's Code Mode is on when noname starts. Changing it also turns Code Mode on or off for this run. Linux and macOS only. | `on`, `off` | `off` | `codemode` |
| profile at start | The Claude config folder noname starts with: `default` is `~/.claude`, any other name is `~/.claude-NAME`. `enter` or `right` steps to the next folder, `left` to the previous one. Applies from the next start. | `default` and every `~/.claude-NAME` folder | `default` | `profile` |

`/codemode` and `/profile` change these for the current run only, and `--codemode` and `--profile` do the same from the command line. See [commands.md](commands.md).

## Version

| Row | What it does |
|---|---|
| check for updates | Shows the version of noname and its build date. `enter` checks for an update now and shows the result in the row. |
