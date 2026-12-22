# Looks

This page covers how noname looks: colour themes, animated backgrounds, where things sit on the screen, window opacity, and what to do when colours or symbols come out wrong.

## Themes

`/theme` opens the theme picker. Move with `up` and `down` to try each theme on the spot, `enter` keeps it, `esc` goes back to the one you had. You can also give the name directly, like `/theme dracula`. The theme row in `/noname` opens the same picker, see [settings.md](settings.md).

| Theme | Description |
|---|---|
| `default` | white, gray, light purple |
| `dracula` | purple, pink, neon |
| `tokyo-night` | night blue, city lights |
| `mocha` | soft pastels on dark roast |
| `sunflower` | bright yellow with warm orange, sunny |

Names ignore case and punctuation, so `tokyonight` works too. `catppuccin` is another name for `mocha`, and `tokyo` for `tokyo-night`.

noname saves your choice in the `theme` file in the config folder. To use a different theme for one run only, set `NONAME_THEME`:

```sh
NONAME_THEME=mocha noname
```

### Your own theme

Put a file called `<name>.theme` in the `themes` folder inside the config folder:

- Linux and macOS: `~/.config/noname/themes/`, or `$XDG_CONFIG_HOME/noname/themes/` when that is set
- Windows: `%APPDATA%\noname\themes\`

The file name, in lower case, becomes the theme name. Each line is `key = colour`. Anything you leave out keeps the colour of the `default` theme.

```ini
# black and red
desc    = black and red
fg      = #ececec
accent  = #e0362b
accent2 = #ff8a65
base    = #0a0a0a
red     = #f00
```

Colours are hex, with or without `#`, as six digits or three (`#f00` is `#ff0000`). Lines that start with `#` are comments. A line with an unknown key or a colour noname cannot read is skipped. A `#` after a space ends the value, so `fg = #fff # note` works.

| Key | What it colours |
|---|---|
| `fg` | normal text |
| `bright` | headings and emphasis |
| `muted` | quieter text |
| `faint` | hints, borders and code comments |
| `accent` | the main accent: highlights and code keywords; the selection is this colour faded into `base` |
| `accent2` | the second accent: changed files and lines in the editor, warnings, numbers in code |
| `soft` | code identifiers, function calls and quiet highlights |
| `cyan` | running state and info, types in code |
| `green` | success, added lines, strings in code |
| `red` | errors and removed lines |
| `pink` | numbers in the chat, tasks, questions and permission prompts |
| `base` | the background of panels, and text drawn on an accent colour |
| `desc` | not a colour: the description shown in the picker (`custom` when left out) |

noname does not paint the whole screen with `base`. The chat sits on your terminal's own background, so pick a `base` close to it.

A theme file with the name of a built-in theme, like `default.theme`, replaces that theme. noname reads the theme files when it starts and again each time you use `/theme`, so a new or changed file needs no restart.

## Backgrounds

`/background` (or `/bg`) opens the background picker. Like the theme picker, it shows each one as you move, `enter` keeps it and `esc` goes back. `/background rain` picks one directly and `/background off` turns it off. The choice is saved in the `background` file in the config folder.

These are built in and work everywhere, Windows included:

| Background | What it shows |
|---|---|
| `stars` | a starfield |
| `matrix` | falling characters |
| `rain` | rain |
| `snow` | falling snow that piles up on the bottom and on top of text |
| `eye` | an eye that follows your mouse |

In November and December, `snow` also hangs a string of blinking lights along the top.

The others run a program you install yourself. noname runs it in a hidden terminal and draws its screen behind the chat. This needs a Unix system, so on Windows only the built-in ones work.

| Background | Program | Other names |
|---|---|---|
| `cava` | `cava` | |
| `lavat` | `lavat` | |
| `pipes.sh` | `pipes.sh` | `pipes` |
| `asciiquarium` | `asciiquarium` | `aquarium` |
| `cbonsai` | `cbonsai` | `bonsai` |
| `unimatrix` | `unimatrix` | |
| `neo-matrix` | `neo-matrix` | `neo` |
| `tty-clock` | `tty-clock` | `clock` |
| `weathr` | `weathr` | `weather` |
| `globe` | `globe` | |

The built-in ones have other names too: `cmatrix` for `matrix`, `terminal-rain` and `thunder` for `rain`, `snowfall` for `snow`, `starfield` for `stars`, `auge` for `eye`.

The picker only lists what is installed. If you pick one that is missing, noname tells you how to install it, with the command for your package manager (pacman or an AUR helper, apt, dnf, Homebrew), or `cargo install` for `globe`, and for `weathr` on systems without pacman.

A message that is only a background name, like `snow` or `clock`, switches the background instead of going to the agent.

## Layout

`/noname` has rows that decide what shows on the screen and where:

- **input**: the input box at the bottom or the top
- **usage**: the usage bars in one of the four corners, or off
- **model**: the model name at the top, the bottom, or off
- **title**: where the noname logo sits
- **title visibility**: show the logo only until your first message, always, or never
- **location**: where the current folder and git branch sit, or off
- **context bar**, **5h bar**, **week bar**: turn each usage bar on or off

[settings.md](settings.md#layout) lists every value and the file each row is saved in.

## Opacity

noname can make the terminal window see-through. Set it in `/noname` → **opacity**, from 100% down to 30% in steps of 10. Or hold `alt` and turn the mouse wheel over noname: up makes the window more solid, down more see-through.

This works in these terminals:

| Terminal | What changes | Needs |
|---|---|---|
| kitty | this window | `allow_remote_control` and `dynamic_background_opacity` in `kitty.conf`. Inside tmux, kitty's remote control socket (`KITTY_LISTEN_ON`) and `kitten` |
| Alacritty | this window | Alacritty's IPC socket, which is on by default |
| Ptyxis | every tab that uses the same profile | `gsettings` |
| GNOME Terminal | every tab that uses the default profile | `gsettings` |

In other terminals, set the opacity in the terminal's own settings.

When you quit, noname puts the opacity back to what it was. In Ptyxis and GNOME Terminal it waits until the last noname using that profile has quit. At 100%, noname leaves the terminal's opacity alone.

## Colours and glyphs

noname works out how many colours your terminal can show and which symbols its font has. When it guesses wrong, two environment variables set it by hand:

| Variable | Values | What it does |
|---|---|---|
| `NONAME_COLOR` | `truecolor` (or `24bit`), `256`, `16` | how many colours to use |
| `NONAME_ASCII` | `1`, `0` | `1` draws plain ASCII instead of symbols like `❯` or `▰`, `0` always uses the symbols |

Without `NONAME_COLOR`, noname uses full colour when `COLORTERM` says so or the terminal is one it knows (kitty, Alacritty, WezTerm, Ghostty, iTerm2, Windows Terminal, VS Code and others), 16 colours on the Linux console, and 256 colours otherwise. Without `NONAME_ASCII`, it uses plain symbols on the Linux console and in the classic Windows console.

```sh
NONAME_COLOR=256 NONAME_ASCII=1 noname
```

See [config.md](config.md) for the other environment variables.
