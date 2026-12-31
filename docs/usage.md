# Usage and costs

This page explains the usage bars in the footer, the short recap after each answer, and the panel behind `/status`, `/config`, `/usage` and `/stats`. It also says where the numbers come from.

## The footer

The footer shows up to three bars:

```text
context ▰▰▰▱▱▱▱▱▱▱ 31%   5h ▰▰▱▱▱▱▱▱▱▱ 18%   week ▰▰▰▰▱▱▱▱▱▱ 42%
```

| Bar | What it shows |
|---|---|
| `context` | how full the context window of this session is |
| `5h` | how much of your 5-hour usage limit is used |
| `week` | how much of your weekly usage limit is used |

When the engine has not sent a number yet, the bar shows `–` instead of a percentage. That is normal right after the start. It also stays that way with an API key, because there are no plan limits then. Engines that report no numbers at all leave those bars out instead of showing dashes.

Claude reports all three. Codex reports the context and the 5-hour and weekly limits of a ChatGPT plan. noname's own agent reports the context, as a bar when the model's window is known and else as a number of tokens. Most other engines report none, so their footer shows no bars. See [engines.md](engines.md) for what each engine can do.

You can turn each bar on or off in `/noname` under **context bar**, **5h bar** and **week bar**. Where the bars sit is a layout setting, see [settings.md](settings.md). In a narrow window the bars get shorter instead of going away.

The footer also shows the model, the effort level, the active [profile](sessions.md#claude-profiles) if there is one, and `code mode` when [Code Mode](extras.md#code-mode) is on.

## After each answer

When a turn ends, a faint line under the answer sums it up. With Claude it looks like this:

```text
12.4s  ·  18.2k new  ·  2.59M cached  ·  $0.08  ·  +1% week  ·  2 edits
```

| Part | Meaning |
|---|---|
| `12.4s` | how long the turn took |
| `18.2k new` | new tokens: input, cache writes and output |
| `2.59M cached` | tokens read from the prompt cache; left out when there are none |
| `$0.08` | what the turn cost, as Claude Code reports it |
| `+1% week` | how much of your weekly limit this turn used; only shown from about half a percent up |
| `2 edits` | how many file edits the turn made |

Cache reads are shown apart because they repeat the whole context on every call. They are cheap, but they add up to big numbers fast.

Only Claude reports cost. Other engines show a shorter recap with the time and the token count, such as `8.3s  ·  12.4k tok`. On Codex it can show `+1% week` as well.

## The usage panel

`/status`, `/config`, `/usage` and `/stats` open the same panel, each on its own tab. On Claude Code it shows this:

| Tab | What it shows |
|---|---|
| Status | Claude Code version, session id, folder, login method and account, model, effort, permission mode, output style, MCP servers, memory files and setting sources |
| Config | the settings in effect |
| Usage | your plan, each usage limit with a bar and when it resets, extra usage, what used your limits this week, and the cost and line count of this session |
| Stats | your Claude Code usage over time |

| Key | |
|---|---|
| `left` / `right`, `tab` / `shift+tab` | switch tabs |
| `up` / `down` | scroll |
| `page up` / `page down`, `space` | scroll a page |
| `esc` | close |

With an API key instead of a Claude subscription, the Usage tab says there are no plan limits.

On the other engines the panel has two tabs and shows no costs:

| Tab | What it shows |
|---|---|
| Status | engine and its version, model, effort, session id, folder, permission mode, noname's [rules files](chat.md#permission-rules) and whether one is broken, instruction files, skills, and the [MCP servers](engines.md#mcp-servers) with their state on noname's own agent, ACP agents and Codex |
| Usage | the tokens used since noname took up the session, how full the context is, and the limits the engine reports |

### Stats

The Stats tab has two views.

**Overview** shows a heat map of the last year, one cell per day, shaded by how many messages you sent. Under it are your totals: favorite model, total tokens, sessions, longest session, active days, longest streak, most active day and current streak. For all time it also splits the tokens into input, output, cache reads and cache writes.

**Models** lists the models you used with their share of the tokens, and the input, output and cache tokens of each.

| Key | |
|---|---|
| `v` | switch between Overview and Models |
| `right` / `left` | also move between the two views before going to the next tab |
| `r` | cycle the date range: all time, last 7 days, last 30 days |

The heat map always shows the whole year. The range changes the totals and the Models view.

## Where the numbers come from

The footer bars, the recap and the Usage tab come straight from Claude Code while it runs. noname asks Claude for the context use and the plan limits after each turn, and Claude also sends limit updates on its own.

The Stats tab starts from Claude Code's own `stats-cache.json` in your Claude folder (`~/.claude`, or the folder of the active [profile](sessions.md#claude-profiles)). Claude Code only updates that file now and then, so noname counts the days after its last update itself, from the session logs. It adds up tokens the way Claude Code does, so the days fit together: an answer with several parts, such as text and tool calls, counts once for each part. The totals are therefore higher than what the plan limits measure.

When [`/clear` moves sessions away](sessions.md#what-happens-to-the-old-session-files), Claude Code's cache stops seeing them. noname then keeps its own count in `stats-counted.json` in its config folder, with a file of its own for every other Claude folder, and reads the moved sessions too, so they still count. Deleted sessions cannot be counted again once they are gone.
