<div align="center">

<picture><source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.png"><source media="(prefers-color-scheme: light)" srcset="assets/logo-light.png"><img src="assets/logo-dark.png" width="420" alt="noname"></picture>

**The quiet terminal UI for coding agents.**

<a href="https://github.com/noname-tools/noname/releases"><picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/github/noname-tools/noname/release.svg?variant=outline&mode=dark"><source media="(prefers-color-scheme: light)" srcset="https://shieldcn.dev/github/noname-tools/noname/release.svg?variant=outline&mode=light"><img src="https://shieldcn.dev/github/noname-tools/noname/release.svg?variant=outline&mode=dark" alt="release"></picture></a>
<a href="https://crates.io/crates/noname"><picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/crates/noname.svg?variant=outline&mode=dark"><source media="(prefers-color-scheme: light)" srcset="https://shieldcn.dev/crates/noname.svg?variant=outline&mode=light"><img src="https://shieldcn.dev/crates/noname.svg?variant=outline&mode=dark" alt="crates.io"></picture></a>
<a href="LICENSE"><picture><source media="(prefers-color-scheme: dark)" srcset="https://shieldcn.dev/github/noname-tools/noname/license.svg?variant=outline&mode=dark"><source media="(prefers-color-scheme: light)" srcset="https://shieldcn.dev/github/noname-tools/noname/license.svg?variant=outline&mode=light"><img src="https://shieldcn.dev/github/noname-tools/noname/license.svg?variant=outline&mode=dark" alt="license"></picture></a>

<picture><source media="(prefers-color-scheme: dark)" srcset="assets/demo-dark.gif"><source media="(prefers-color-scheme: light)" srcset="assets/demo-light.gif"><img src="assets/demo-dark.gif" width="860" alt="noname terminal UI: streaming answers, tool calls and an animated starfield background"></picture>

<a href="#install">Install</a> · <a href="#getting-started">Getting started</a> · <a href="#documentation">Docs</a> · <a href="#faq">FAQ</a> · <a href="#contributing">Contributing</a>

</div>

noname is a terminal UI for coding agents. It runs the real CLI underneath, Claude Code by default, so your login, plan and setup keep working. You just get a calmer, nicer place to work in.

- see how much context and usage limit you have left, and what each answer cost
- a cleaner chat: readable diffs and markdown, themes, calm animated backgrounds
- a code editor over the chat on `ctrl+e`
- switch to another engine with `/model`, the chat comes along

One binary for Linux, macOS and Windows.

## Install

Linux, macOS

```sh
curl -fsSL noname-tools.github.io/install | sh
```

Windows (PowerShell)

```powershell
irm noname-tools.github.io/install.ps1 | iex
```

Homebrew

```sh
brew tap noname-tools/noname && brew trust noname-tools/noname && brew install noname
```

Scoop

```sh
scoop bucket add noname https://github.com/noname-tools/scoop-noname && scoop install noname
```

npm

```sh
npm i -g @nettersilver/noname
```

Cargo

```sh
cargo binstall noname
```

Or build it yourself with `cargo install noname`.

`.deb`, `.rpm` and plain binaries are on the [releases page](https://github.com/noname-tools/noname/releases/latest). There is also a Docker image: `ghcr.io/noname-tools/noname`.

noname keeps itself up to date. Pick `stable`, `nightly` or `off` in `/noname` → **updates**.

## Getting started

**1. Start it.** Open a terminal in your project and run `noname`. It uses your Claude Code login, so there is nothing to set up.

```sh
noname              # new chat
noname -c           # continue the last one
noname -r <id>      # resume a chat
```

**2. Find your way.** Keys work like in Claude Code. Type <kbd>/</kbd> and every command shows up with a short description.

| | |
|---|---|
| <kbd>ctrl+e</kbd> | code editor over the chat |
| <kbd>ctrl+f</kbd> | search the chat |
| `/model` | switch engines, the chat comes along |
| `/noname` | settings and updates |
| `/theme`, `/background` | looks |
| `/stats` | your usage over time |

## Documentation

Everything is in [docs](docs/README.md). The most used pages:

| Guide | |
|---|---|
| [Install and update](docs/install.md) | every way to install, updates, uninstalling |
| [Chat](docs/chat.md) | input, images, `@` files, permission modes, rewind |
| [Engines](docs/engines.md) | switching with `/model`, what each engine can do, adding your own |
| [Code editor](docs/editor.md) | keys, vim mode, language servers, sending code to the chat |
| [Looks](docs/looks.md) | themes, backgrounds, layout, opacity |
| [Keys](docs/keys.md) and [Commands](docs/commands.md) | every key and every command |
| [Troubleshooting](docs/troubleshooting.md) | common problems and reporting a bug |

## FAQ

**Do I need an API key?**\
No. noname uses whatever `claude` is logged in with: a Pro or Max plan, or an API key.

**Does it change my Claude Code setup?**\
No. Plain `claude` keeps working next to it.

**Which terminal?**\
Any. It looks best with true colour: kitty, WezTerm, Ghostty, iTerm2.

**Missing an engine?**\
One small file in `~/.config/noname/engines/` adds it, see [Add your own](docs/engines.md#add-your-own). If others could use it too, open a pull request and it ships with noname.

## Known risk in 0.4.0 stable

0.4.0 still has a hidden `/switch` command for a second Claude account. It reads a Claude token you saved in your system keyring yourself and passes it to `claude`. Anthropic does not allow tools to store or pass on Claude login tokens, so in theory using it could cause trouble for your account.

The risk is very, very small: `/switch` only shows up if you saved such a token for noname yourself. If you never did, it does nothing and you are not affected.

It is gone since 0.4.1 (nightly). On 0.4.0, just don't use `/switch`, or pick `nightly` in `/noname` → **updates**. For a second account, use a [profile](docs/sessions.md) with its own login.

## Contributing

Pull requests welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md). Coding agents read [AGENTS.md](AGENTS.md).

Found a bug, want a feature, or just like it? [Open an issue](https://github.com/noname-tools/noname/issues). We read all of them.

## License

[AGPL-3.0](LICENSE)

---

noname is an independent open source project, not made by Anthropic.
