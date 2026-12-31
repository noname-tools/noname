# Troubleshooting

This page answers common questions and helps when something does not work. If your problem is not here, see [Reporting a bug](#reporting-a-bug) at the end.

## Common questions

**Do I need an API key?**\
No. noname runs the `claude` command and uses whatever it is logged in with: a Pro or Max plan, or an API key. If `claude` works in your terminal, noname works too. Other engines have their own logins or keys, see [engines.md](engines.md).

**Does noname change my Claude Code setup?**\
No. It starts `claude` underneath and keeps its own settings in a separate folder (`~/.config/noname`, or `%APPDATA%\noname` on Windows). Plain `claude` keeps working next to it, with the same login, settings and chats.

**Which terminal should I use?**\
Any terminal works. noname looks best with true colour, for example in kitty, WezTerm, Ghostty, iTerm2, Alacritty, Konsole or Windows Terminal. The window needs at least 24 columns and 7 rows.

## Common problems

### Where errors show up

When something does not work, noname writes a red line starting with `!` into the chat: what did not work, why, and what you can do. It stays there, unlike the short notes at the bottom. The same line is not repeated until you send your next message. Short notes at the bottom tell you small things, such as "copied" or "no tasks".

| What you see | What to do |
|---|---|
| `codex stopped in the middle of the answer: …` (also opencode, agy) | The half answer is not complete. Read the reason and send the message again. |
| `codex app-server does not work here (…)` | Codex runs without questions. Update codex. |
| `setting not saved: …` | The setting could not be written. Check that you may write the file that is named. |
| `pasting did not work: wl-paste or xclip is not installed` | Install wl-clipboard (Wayland) or xclip. |
| `could not search: …` in the code view | Install ripgrep (`rg`), or open a folder that uses git. |

### "claude not found"

noname could not start the `claude` command. The full message is:

```
claude not found, install Claude Code first: https://claude.com/claude-code
```

Install Claude Code from [claude.com/claude-code](https://claude.com/claude-code) and log in once by running `claude`. Then check that your shell finds it:

```sh
claude --version
```

If that fails too, the folder with `claude` is not on your `PATH`. Add it, open a new terminal and start noname again.

### The bars show "–"

The bars at the bottom show how full the context is and how much of your 5-hour and 7-day limits you have used. A dash means noname has no number for that bar yet.

- Right after start, the numbers appear once Claude Code reports them, usually with the first answer.
- The 5-hour and 7-day numbers come from your plan's limits. If you log in to Claude Code with an API key instead of a plan, there may be no such numbers to show.
- Engines that send no usage numbers at all leave the bars out entirely. See [usage.md](usage.md) for more about the bars.

### Colours look wrong

noname reads the terminal's environment to find out how many colours it can show. If it guesses wrong, set `NONAME_COLOR`:

| Value | Meaning |
|---|---|
| `truecolor` (or `24bit`) | full colour |
| `256` | 256 colours |
| `16` | the 16 basic terminal colours |

```sh
NONAME_COLOR=truecolor noname
```

Most terminals tell programs about true colour through `COLORTERM=truecolor`. Inside tmux or over ssh this often gets lost, which is a common reason for washed-out colours. Setting `NONAME_COLOR` fixes it.

If you see boxes or question marks instead of symbols such as `❯` or `▰`, your font lacks them. Set `NONAME_ASCII=1` to use plain characters instead. noname does this by itself on the Linux console. `NONAME_ASCII=0` turns it off again if it was switched on by mistake.

To keep a setting, put it in your shell's startup file, for example `export NONAME_COLOR=truecolor` in `~/.bashrc`. See [looks.md](looks.md) for themes.

### I can't select text with the mouse

noname takes the mouse so you can click and scroll inside it. Because of that, a normal drag goes to noname and not to your terminal. In most terminals, hold `shift` while you drag to select text the usual way, then copy it as you always do.

### Opacity does nothing

noname can only change the window opacity in these terminals:

| Terminal | Notes |
|---|---|
| kitty | needs `allow_remote_control` and `dynamic_background_opacity` in `kitty.conf` |
| Alacritty | changes this window only |
| Ptyxis | changes all tabs that use the same profile |
| GNOME Terminal | changes all tabs that use the same profile |

Ptyxis and GNOME Terminal also need `gsettings`. Inside tmux, kitty only works when `KITTY_LISTEN_ON` is set and `kitten` is installed. In every other terminal, set the opacity in the terminal's own settings. noname puts the old opacity back when it quits.

### An engine tab is missing in /model

`/model` only shows engines that can run on your machine. For a CLI engine such as Codex, opencode or Antigravity, its command has to be on your `PATH`. For an engine that talks to an API, it needs its URL and API key, for example from an environment variable. Install the CLI or set the key, then open `/model` again. To add an engine noname does not know, see [engines.md](engines.md).

### noname does not update

Open `/noname` and look at the **check for updates** row. It shows your version and the result of the last check. Select it to check right away. Common reasons:

| What you see | Why |
|---|---|
| `via brew`, `via scoop`, `via your package manager` on the **updates** row | A package manager owns this install. Update with it, see [install.md](install.md#updates). |
| **updates** is `off` | Automatic updates are off. Switch the row to `stable` or `nightly`. |
| updates stay `off` and cannot be turned on | `NONAME_NO_UPDATE` is set in your environment. Unset it or set it to `0`. |
| `installed, restart to use` | The update is done. Quit noname and start it again. |
| `needs curl` or `needs tar` | Install that tool. |
| `could not reach github` | No connection to GitHub right now, or GitHub was asked too often. noname tries again later. |
| `another noname is updating` | A second noname window is already doing it. |

noname checks at most every 6 hours, at start. On the `stable` track a nightly release is never installed, so it can be a while between updates.

## Platform notes

### Windows

- Use Windows Terminal. The old console window lacks many symbols, so noname switches to plain characters there.
- Only the built-in backgrounds work: stars, matrix, rain, snow and eye. Backgrounds that run another program are not available. See [extras.md](extras.md).
- Code Mode is not available on Windows.
- Copying uses the built-in `clip` command.
- After an update, the old binary is kept as `noname.old.exe` next to the new one and deleted on the next start.
- Settings are in `%APPDATA%\noname`. Data, cache and the crash log are in `%LOCALAPPDATA%\noname`.

### macOS

- Voice dictation (`/voice`) is not available on macOS.
- Apple's Terminal app has no true colour, so noname uses 256 colours there. iTerm2, kitty, WezTerm or Ghostty look better.
- Copying uses `pbcopy`.
- Settings are in `~/.config/noname`, as on Linux, not in `~/Library`.

### Linux

- Copying needs a clipboard tool: `wl-copy` (from wl-clipboard) on Wayland, or `xclip` on X11. If an X display and `xclip` are both there, noname uses `xclip` first, because `wl-copy` can hang on GNOME. Without either tool, noname can only try the terminal's own clipboard, which not every terminal supports.
- Backgrounds that run another program (for example `cava`, `cbonsai` or `asciiquarium`) need that program installed. noname shows the install command when one is missing.
- Voice dictation works on x86_64 and ARM64.
- On the Linux console (outside a desktop) noname uses 16 colours and plain characters.

## Reporting a bug

Open an issue at [github.com/noname-tools/noname/issues](https://github.com/noname-tools/noname/issues). These things help a lot:

**Your version.** Run:

```sh
noname --version
```

Also say which system and terminal you use, and which engine was running.

**The crash log.** If noname crashed, it prints `noname: panic saved to <path>` and writes the details to `panic.log`:

| System | File |
|---|---|
| Linux, macOS | `~/.cache/noname/panic.log` |
| Windows | `%LOCALAPPDATA%\noname\panic.log` |

New crashes are added at the end, so attach the last entry.

**An engine log.** For problems with Codex, opencode, an ACP agent or Antigravity, set `NONAME_ENGINE_LOG` to a file name. noname then saves every raw line the engine sends. The file is readable only by you and starts over past 32 MB:

```sh
NONAME_ENGINE_LOG=/tmp/engine.log noname
```

Reproduce the problem, quit, and attach the file. Look through it first: it contains your prompts and the engine's answers.
