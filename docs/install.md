# Install and update

This page shows how to install noname, start it for the first time, keep it up to date and remove it again.

## Requirements

- **Claude Code**, installed and logged in. noname runs the `claude` command underneath, so it has to be on your `PATH`. Get it at [claude.com/claude-code](https://claude.com/claude-code). Other engines are optional, see [engines.md](engines.md).
- **A terminal window of at least 24 columns and 7 rows.** Below that, noname only shows a short note asking for a bigger window.
- **True colour is recommended.** noname works with 256 or 16 colours too, but themes and backgrounds look best with true colour. kitty, WezTerm, Ghostty, iTerm2 and Windows Terminal all have it.
- **git** is optional. With it, noname can show the branch of the folder you work in.

noname is a single binary for Linux, macOS and Windows, on x86_64 and ARM64.

## Install

### Linux and macOS

```sh
curl -fsSL https://github.com/noname-tools/noname/releases/latest/download/install.sh | sh
```

The script downloads the latest release for your system and puts it in `~/.local/bin/noname`. If that folder is not on your `PATH` yet, the script tells you. It also tells you when it cannot find `claude`.

To install somewhere else, set `NONAME_INSTALL_DIR`:

```sh
curl -fsSL https://github.com/noname-tools/noname/releases/latest/download/install.sh | NONAME_INSTALL_DIR=~/bin sh
```

The install scripts for Linux, macOS and Windows check the download against the `SHA256SUMS` file of the release. If the checksum is missing or does not match, they stop and install nothing.

### Windows

In PowerShell:

```powershell
irm https://github.com/noname-tools/noname/releases/latest/download/install.ps1 | iex
```

The script puts `noname.exe` in `%LOCALAPPDATA%\noname\bin` and adds that folder to your user `PATH`. Open a new terminal afterwards so the new `PATH` is picked up. `NONAME_INSTALL_DIR` works here too:

```powershell
$env:NONAME_INSTALL_DIR = "C:\tools\noname"; irm https://github.com/noname-tools/noname/releases/latest/download/install.ps1 | iex
```

### Homebrew, Scoop, npm, Cargo

Homebrew (macOS and Linux):

```sh
brew tap noname-tools/noname && brew trust noname-tools/noname && brew install noname
```

Scoop (Windows):

```sh
scoop bucket add noname https://github.com/noname-tools/scoop-noname && scoop install noname
```

npm (any system with Node.js):

```sh
npm i -g @nettersilver/noname
```

Cargo, which builds noname from source:

```sh
cargo install noname
```

`cargo binstall noname` also works and downloads the prebuilt binary instead.

When a package manager installed noname, it does not update itself. You update it the same way you installed it, see [Updates](#updates). `cargo binstall` is the exception: it installs the release binary, which updates itself.

### Packages and Docker

The [releases page](https://github.com/noname-tools/noname/releases/latest) has:

| File | For |
|---|---|
| `.deb` | Debian, Ubuntu and similar. Installs to `/usr/bin/noname`. |
| `.rpm` | Fedora, openSUSE and similar. Installs to `/usr/bin/noname`. |
| `noname-<target>.tar.gz` | Plain binary for Linux and macOS. Unpack it and put `noname` anywhere on your `PATH`. |
| `noname-<target>.zip` | Plain binary for Windows. |

On Arch Linux there are three AUR packages: `noname` (built from the release source), `noname-bin` (prebuilt) and `noname-git` (latest commit).

There is also a Docker image, `ghcr.io/noname-tools/noname`. It contains noname, git and ripgrep. Mount your project at `/work`, and keep a volume at `/root` so Claude Code and your login survive between runs:

```sh
docker run -it --rm -v "$PWD":/work -v noname-home:/root ghcr.io/noname-tools/noname
```

On the first run the container installs Claude Code with the official installer. If you are not signed in yet, it starts `claude` once: sign in, then quit it with `/exit` and noname starts. You can skip the sign-in by passing `ANTHROPIC_API_KEY` or `CLAUDE_CODE_OAUTH_TOKEN` with `-e`. Anything after the image name is passed on to noname, for example `-c` to continue the last chat.

## First start

Open a terminal in your project folder and run:

```sh
noname
```

noname uses the login of your `claude` command: a Pro or Max plan, or an API key. There is nothing to set up and no API key to enter.

```sh
noname              # new chat
noname -c           # continue the last chat
noname -r <id>      # resume a chat
noname --version    # print the version
```

From here, [chat.md](chat.md) explains the chat and [keys.md](keys.md) lists the keys. Type `/` to see every command.

## Updates

noname keeps itself up to date. About every 6 hours, when you start it, it checks for a new release in the background. When one is installed, a line in the chat says so, and the new version runs the next time you start noname.

You pick what it follows in `/noname` → **updates**. Selecting the row switches between:

| Choice | What you get |
|---|---|
| `stable` | Only stable releases, the ones whose version ends in `.0` (`0.4.0`). This is the default. |
| `nightly` | Every release, stable and nightly (`0.4.3`). Newer features, less tested. |
| `off` | No automatic updates. |

Every download is checked against the SHA-256 checksum that comes with the release. If the checksum is missing or does not match, nothing is installed. Updating needs `curl` and `tar` on your system.

**Check now.** The **check for updates** row in `/noname` shows your version and runs a check right away when you press `enter`. It also shows the result of the last check, such as "up to date" or why an update was skipped. This works even when updates are `off`; it then looks for stable releases. With `NONAME_NO_UPDATE` set it does nothing.

**Package manager installs.** If noname was installed by Homebrew, Scoop, npm, Cargo, a `.deb` or `.rpm`, the AUR, or anything else under `/usr`, `/opt` or `/nix`, it never updates itself. The **updates** row then shows `via brew`, `via scoop` and so on. Update it with that tool:

| Installed with | Update with |
|---|---|
| Homebrew | `brew upgrade noname` |
| Scoop | `scoop update noname` |
| npm | `npm i -g @nettersilver/noname` |
| Cargo | `cargo install noname` |
| `.deb`, `.rpm`, AUR | your package manager, or the new package from the releases page |
| Docker | `docker pull ghcr.io/noname-tools/noname` |

**Turning updates off for good.** Set the environment variable `NONAME_NO_UPDATE` to `1`. That counts as `off` no matter what `/noname` says. This is useful on shared machines or in scripts.

```sh
export NONAME_NO_UPDATE=1
```

**Built from a git checkout.** If you built noname yourself from the repository, it updates by fetching the newest source into its cache folder and building it there. That needs `git` and `cargo`. A build with uncommitted changes is not replaced automatically.

## Uninstall

First remove the binary, the same way you installed it:

| Installed with | Remove with |
|---|---|
| install script, Linux and macOS | `rm ~/.local/bin/noname` (or the file in your `NONAME_INSTALL_DIR`) |
| install script, Windows | delete `%LOCALAPPDATA%\noname\bin`, and remove that folder from your user `PATH` in the environment variable settings |
| Homebrew | `brew uninstall noname`, then `brew untap noname-tools/noname` |
| Scoop | `scoop uninstall noname`, then `scoop bucket rm noname` |
| npm | `npm rm -g @nettersilver/noname` |
| Cargo | `cargo uninstall noname` |
| `.deb` | `sudo apt remove noname` |
| `.rpm` | `sudo dnf remove noname` (or your distribution's tool) |
| AUR | `sudo pacman -R noname-bin` (or `noname`, `noname-git`) |
| Docker | `docker rmi ghcr.io/noname-tools/noname`, and `docker volume rm noname-home` if you made that volume |

Then, if you want, remove what noname saved:

| What | Linux and macOS | Windows |
|---|---|---|
| Settings and engine files | `~/.config/noname` | `%APPDATA%\noname` |
| Data: native engine chats, voice models | `~/.local/share/noname` | `%LOCALAPPDATA%\noname` |
| Cache: crash log, update downloads | `~/.cache/noname` | `%LOCALAPPDATA%\noname` |

If you set `XDG_CONFIG_HOME`, `XDG_DATA_HOME` or `XDG_CACHE_HOME` to a full path, the folders are under those instead.

```sh
rm -rf ~/.config/noname ~/.local/share/noname ~/.cache/noname
```

Your Claude Code setup and its chats live in Claude Code's own folder, not in noname's. They stay where they are, and plain `claude` keeps working.
