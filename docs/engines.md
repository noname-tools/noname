# Engines

noname runs a real coding agent underneath and shows its work in the chat. This page covers which engines there are, how to switch between them, what works differently on each, and how to add your own.

## What an engine is

An engine is the agent that does the work. By default it is Claude Code: noname starts the `claude` command, so your login, plan, settings and `CLAUDE.md` all keep working.

Other engines plug in the same way. noname starts their command line tool, reads what it reports, and shows it in the same chat. There are three kinds:

| Kind | What noname runs |
|---|---|
| CLIs | Claude Code, Codex, opencode, Antigravity |
| ACP agents | any agent that speaks the Agent Client Protocol, such as copilot or gemini |
| APIs | noname's own agent, talking straight to a model API such as OpenAI or a local ollama |

Log in to each CLI or agent on its own first, the way you would without noname. noname uses that login and never asks for your password.

## Switching with /model

Type `/model` to open the model picker. Each engine has a tab, and each tab lists its models.

| Key | |
|---|---|
| `left` / `right` (or `tab` / `shift+tab`) | previous / next engine |
| `up` / `down` | pick a model |
| `enter` | switch |
| `esc` | close |

The picker opens on the engine you are using now. Some lists take a moment, for example opencode's models or the model list of an API. They fill in while the picker is open.

When you pick another engine, the chat stays on screen and goes along with your next message. noname puts the conversation so far in front of that message as plain text, so the new engine knows what was said. Your next message starts a new session on the new engine.

Wait until the current answer is done before you switch. noname tells you to wait if a turn is still running.

When you pick another model on the same engine, only the model changes. This works on Claude, on Codex, on the API tabs, on opencode and on ACP agents that offer models. Antigravity shows one row, "default", which uses the model from the engine's own settings. The Codex tab starts with "default" too, followed by the models Codex lists. An ACP agent's tab has that row too, and below it the models the agent offered since noname started, so it lists more once the agent has answered a message.

### Default engine

noname starts on Claude Code. To always start somewhere else, open `/noname` and choose **default engine**. The same picker opens: pick an engine and model and press `enter` to save it. `left` on that row goes back to Claude. More in [settings.md](settings.md).

## Which engines show up

`/model` only shows engines that can run on your machine:

- a CLI or ACP agent shows up when its command is on your `PATH`
- an API shows up when it has a URL and a usable key

ollama and lmstudio need no key, so they always show up, even when the server is not running. If it isn't, the first message tells you.

The tabs come in this order: the CLIs, then the APIs by name, then the ACP agents, then engines you added yourself.

| Kind | Built in |
|---|---|
| CLIs | `claude`, `codex`, `opencode`, `agy` (Antigravity) |
| ACP agents | `copilot`, `gemini`, `qwen`, `goose`, `cline`, `junie`, `auggie`, `devin`, `vibe`, `opencode` |
| APIs | `ollama`, `lmstudio`, `openrouter`, `openai`, `anthropic`, `gemini`, `groq`, `deepseek`, `mistral` |

Some names are two engines at once. opencode is a CLI and an ACP agent, and gemini is an API and an ACP agent. Then the second one gets its own tab with " acp" added, like **opencode acp** or **gemini acp**. The **opencode acp** tab runs the same engine as **opencode**.

The APIs read their key from these environment variables:

| API | Key | Default model |
|---|---|---|
| ollama | none | `qwen3` |
| lmstudio | none | the server's |
| openrouter | `OPENROUTER_API_KEY` | `openrouter/auto` |
| openai | `OPENAI_API_KEY` | `gpt-5` |
| anthropic | `ANTHROPIC_API_KEY` | `claude-sonnet-5-5` |
| gemini | `GEMINI_API_KEY` | `gemini-2.5-pro` |
| groq | `GROQ_API_KEY` | the first one listed |
| deepseek | `DEEPSEEK_API_KEY` | `deepseek-chat` |
| mistral | `MISTRAL_API_KEY` | `mistral-large-latest` |

An API tab lists the models the API reports, with its default model first.

## What differs between engines

Every engine shows its answers, tool calls and diffs in the same chat, and every engine has `/clear`, `/new` and `/resume ID`. Beyond that, they differ. The permission modes are described in [chat.md](chat.md#permission-modes).

| Engine | Runs | Asks before actions | Rewind | Usage bars and cost |
|---|---|---|---|---|
| Claude Code | one long running `claude` | yes | code and conversation | yes |
| Codex | `codex app-server`, kept running | yes | code and conversation | context, 5-hour and weekly limits |
| opencode | `opencode acp`, kept running | yes | code and conversation | no |
| Antigravity | `agy -p` per message | no | code and conversation, as a new session | no |
| ACP agents | the agent, kept running | yes | code and conversation, as a new session | no |
| APIs | noname's own agent | yes | code and conversation | context |

Only Claude reports what an answer cost. Claude, Codex and the APIs report how full the context is. Codex also reports the 5-hour and weekly limits of a ChatGPT plan, so those two bars show once it has sent them. On other engines the footer leaves the usage bars out, and after each answer noname shows the time it took and the tokens used, when the engine reports them. See [usage.md](usage.md).

Rewind brings back files on every engine. Claude Code does that itself, for the others noname keeps [file snapshots](chat.md#file-snapshots). The sections below say how each engine takes the conversation back. `/diff` also works everywhere.

Antigravity runs once per message with no one to answer, so it cannot ask you, and noname's [permission rules](chat.md#permission-rules) do not apply to it. The same goes for opencode when `opencode acp` does not start. noname maps the permission mode to their own flags instead, as the sections below show. In default mode they either work inside their sandbox or get refused, so to let them do more, use another mode or allow things in the engine's own config.

The slash commands each engine adds are listed in [commands.md](commands.md#commands-from-other-engines).

### noname's commands on each engine

Claude Code has its own commands for all of these. On the other engines noname provides them as far as the engine can. A command of the engine with the same name wins over noname's `/status`, `/usage`, `/compact`, `/context`, `/btw`, `/branch`, `/memory`, `/skills` and `/help`.

| Command | Codex | ACP agents | APIs | opencode | Antigravity |
|---|---|---|---|---|---|
| `/status`, `/usage`, `/skills`, `/help` | yes | yes | yes | yes | yes |
| `/memory` | yes | `gemini acp`, `qwen acp` | yes | yes | no |
| `/compact` | yes | no | yes | opencode's own | no |
| `/context` | no | no | yes | no | no |
| `/effort` | yes | no | yes | no | no |
| `/btw` | yes | agents that fork sessions and have a read-only mode | yes | yes | no |
| `/rename` | yes | agents that name sessions | yes | no | no |
| `/branch` | yes | agents that fork sessions | yes | yes | no |

What an ACP agent can do is known once it runs, so the menu offers `/btw`, `/rename` and `/branch` until then, and they ask you to send a message first.

### Claude Code

noname starts `claude` once and keeps talking to it for the whole session. Everything Claude Code offers works: your settings, hooks, MCP servers, skills and slash commands.

- **Permissions:** the modes and [rules](chat.md#permission-rules) are Claude Code's own. When Claude asks, the box shows up in the chat and you answer with `y`, `n` or `a`.
- **Models:** the tab lists the models Claude reports, or a built-in list until it has.
- **Resume:** `noname -r ID`, with no engine in front.
- **Rewind:** all three options work, including undoing file changes, also in Code Mode. noname goes on in a copy of the session that ends before the message, so the full one stays in `/resume`. If the files cannot be restored, the conversation stays as it is too. Messages Claude took in together go together.
- **Usage:** context, limits and cost per answer.
- **Commands:** Claude Code's own commands, see [commands.md](commands.md#commands-from-claude-code).

### Codex

noname starts `codex app-server` with your first message and keeps it running for the session. It ends together with noname. When it stops on its own, your next message starts it again and continues the same Codex session.

Codex asks before it acts, and you answer in the chat with `y`, `n`, `a` or `p`, where `a` allows it for the rest of the session. The box shows the whole command, or every file a change touches. Several questions wait in line and show one at a time. MCP tools from your Codex config ask too, with the server, the tool and its arguments.

The mode picks Codex's sandbox and what noname answers:

| Mode | Codex's sandbox | What happens |
|---|---|---|
| default | read-only | commands that only read run on their own. You are asked for file changes and for commands that need to write or use the network |
| accept edits | read-only | file changes in the project are accepted without a question, the rest asks. Outside the working folder, in a `.git` folder and in noname's config folder they ask too |
| plan | read-only | nothing gets written and you are not asked |
| auto | workspace-write, with your `[sandbox_workspace_write]` settings | what needs more than the sandbox is allowed without a question |
| bypass | none | nothing is asked |

A mode you switch to during a turn counts from the next question on. The sandbox of a running turn stays as it is until your next message.

noname's [permission rules](chat.md#permission-rules) decide about every question before the mode does:

- A deny rule answers no, and the chat names the rule. An ask rule shows the box also where the mode would have answered. An allow rule accepts that one time only, never for the session, and `p` saves such a rule for this project.
- MCP tools are named `mcp__server__tool`. Codex's commands are read as `sh` reads them. On Windows, deny and ask rules also read what Codex hands to PowerShell.
- No allow rule covers input to a running command, network access, writing to a whole folder, or a command Codex wants to run in another folder than the one noname runs in.
- **Rules only reach what Codex asks about.** What its sandbox does on its own never gets to noname: a `Read` deny rule cannot stop reads inside the sandbox, and a `Bash` deny rule cannot stop a command that runs there without a question, such as one that only reads. In auto mode Codex also changes files in the workspace without asking. In plan and bypass it does not ask, so in bypass the rules do not stop anything.
- What you allowed with `a` Codex does not ask about again in this session, also after you write a rule against it.

noname cannot show questions with a form or free text, whether an MCP server or Codex itself asks them. It refuses them and says so in the chat.

- **Models:** the tab lists "default" and the models Codex offers. Picking one, or `/model NAME`, counts from your next message on. "default" or `/model default` goes back to the model from Codex's config (`~/.codex/config.toml`, or `CODEX_HOME`). Start noname with `--model` to pick one right away.
- **Effort:** `/effort` offers the levels Codex lists for the model, and counts from your next message on.
- **Compact:** `/compact` asks Codex to summarize the session. Codex takes no note of what to keep.
- **Side questions:** `/btw` runs on a copy of the session that is not saved, in a read-only sandbox that asks for nothing. It ends if Codex calls an MCP tool.
- **Name and branch:** `/rename` names the Codex session, `/branch` forks it.
- **Images:** pasted images go along.
- **Resume:** `noname -r codex:ID`, or `/resume` to pick from the Codex sessions of this folder.
- **Rewind:** noname restores the files from its snapshot and forks the session without the dropped turns.
- **Arguments:** `--config`, `--enable`, `--disable` and `--strict-config` go to `codex app-server`. It takes no other Codex options, so noname leaves them out and says so.

#### Without app-server

When your `codex` has no `app-server`, or it does not start, noname runs `codex exec --json` for every message instead, continues the session with `codex exec resume`, and says so once. Codex cannot ask there, so the rules do not apply, the mode only picks its sandbox, and `/effort`, `/compact`, `/btw`, `/rename` and `/branch` are not available:

| Mode | Codex runs with |
|---|---|
| default, accept edits, auto | `-s workspace-write` |
| plan | `-s read-only` |
| bypass | `--dangerously-bypass-approvals-and-sandbox` |

### opencode

noname starts `opencode acp` once and talks to it over ACP for the whole session, so opencode can ask before it acts. You answer in the chat with `y`, `n`, `a` or `p`, and noname's [permission rules](chat.md#permission-rules) and modes answer for you the same way as for [ACP agents](#acp-agents). In plan mode noname also switches opencode to its `plan` agent.

opencode allows most things on its own. So that there is something to answer, noname starts it with inline config in `OPENCODE_CONFIG_CONTENT` that makes edits, commands, access outside the project and MCP tools ask. It only turns an allow for everything into a question: what your own config denies stays denied, an allow for one command or folder stays, and none of your files change. The rule for MCP tools also covers opencode's own tools with `_` in their name, such as `generate_image`. If you set `OPENCODE_CONFIG_CONTENT` yourself, noname leaves it alone, and opencode asks only where your config says so.

- **Models:** the tab lists what `opencode models` prints. Picking one switches, and so does `/models PROVIDER/MODEL`.
- **Resume:** `noname -r opencode:ID`, or `/resume` to pick from the opencode sessions of this folder. `/sessions` lists the ids.
- **Rewind:** noname restores the files from its snapshot, and forks the session through `opencode api`, before the oldest dropped message.
- **Commands:** `/models`, `/sessions`, `/agents`, `/mcps`, `/stats`, plus opencode's own commands and skills.
- **MCP servers:** noname passes its [MCP servers](#mcp-servers) on, next to the ones in your opencode config. `/mcp` shows what noname passes on, `/mcps` what opencode says. See [MCP tools on opencode](#mcp-tools-on-opencode).
- **Arguments:** noname reads `-c`, `-r` or `-s`, `-m`, `--agent` and `--variant`. `opencode acp` takes no others, so the chat names the ones it left out.
- **Questions:** opencode's question tool does not work. opencode is told that the question could not be shown.

#### MCP tools on opencode

opencode asks before every call of an MCP tool, from noname's servers and from your opencode config. The tool has the name it has on noname's own agent, `mcp__SERVER__TOOL`, so [rules](chat.md#permission-rules) and `p` work for it. Default, accept edits and plan ask, auto and bypass run it unless a deny or ask rule says otherwise.

opencode would keep an "always" in its database for good, so noname only ever answers "once" and remembers `a` itself until the session ends, for every kind of call: deny rules and plan mode still count. What you allowed for good in opencode itself runs without a question.

- noname turns the Code Mode of opencode 2 off, because a call from inside it does not say which tool it is. MCP tools are then offered to the model directly.
- Where the server cannot be told from the name opencode gives, for example with servers `a` and `a_b`, the question shows that name, deny and ask rules check every reading of it and no allow rule matches.
- Where noname cannot make opencode ask, because you set `OPENCODE_CONFIG_CONTENT` or opencode's settings could not be read, it does not pass its servers on and says so. The servers of your opencode config then ask only where that config says so.

If `opencode acp` does not start, noname says so once and goes on with one `opencode run --format json` per message, continuing the session with `-s ID`. `opencode run` cannot ask, and noname passes it no MCP servers; those of your opencode config run as that config says. Without `--auto` it rejects every permission request, and the tool call shows "not allowed here, use auto or bypass mode".

| Mode | `opencode run` runs with |
|---|---|
| default | nothing extra, so actions that need permission are refused |
| accept edits | `--auto --standalone`, with commands denied through `OPENCODE_CONFIG_CONTENT` |
| auto, bypass | `--auto` |
| plan | `--agent plan` |

In accept edits, `--auto` approves edits and noname adds `{"permission":{"bash":"deny"}}` as inline config, so commands are refused. `--standalone` gives the run its own opencode server, because the shared background server does not read inline config. If you set `OPENCODE_CONFIG_CONTENT` yourself, noname leaves it alone and commands are then not refused.

### Antigravity

The engine is called `agy`, after its command. noname runs `agy -p --output-format stream-json` for every message and continues with `--conversation ID`.

Antigravity cannot ask either:

| Mode | agy runs with |
|---|---|
| default | its own default |
| accept edits, auto | `--mode accept-edits` |
| plan | `--mode plan` |
| bypass | `--dangerously-skip-permissions` |

When agy refuses a tool, noname shows the reason as a line in the chat.

- **Models:** agy uses the model from `~/.gemini/antigravity-cli/settings.json` and shows the real one once it starts. Start noname with `--model` to pick another one.
- **Images:** pasted images go in as file paths the agent can open.
- **Resume:** `noname -r agy:ID`.
- **Rewind:** noname restores the files from its snapshot. agy can only rewind its conversation in its own TUI, so noname starts a new session and sends the chat you kept along with your next message.
- **Commands:** agy's menu commands, like `/model` or `/config`, need its own TUI. Any other `/NAME` goes to agy, which runs its own commands and skills.

### ACP agents

noname starts the agent once and talks to it over ACP for the whole session. It gives the agent no file system or terminal of its own, so the agent uses its own tools.

ACP agents ask before they act, and you answer in the chat with `y`, `n`, `a` or `p`. noname's [permission rules](chat.md#permission-rules) come first, then some modes answer for you:

| Mode | What noname answers |
|---|---|
| default | you are asked |
| accept edits | edits, deletes and moves in the project are allowed, the rest asks. Outside the working folder, in a `.git` folder, in noname's config folder and without a file name they ask too |
| plan | edits and commands are refused, the rest asks |
| auto, bypass | everything is allowed |

A mode you switch to during a turn counts from the next question on.

What the rules can do depends on what the agent tells:

- They only see what the agent asks about. What it does without asking, no rule stops.
- An allow rule counts only when the request leaves no doubt: one command, the files of an edit, the paths of a read or search, the address of a fetch, or the name of an MCP tool, with nothing else that could change what happens. Otherwise you are asked. noname answers such a request with "allow once" only.
- Deny and ask rules look at everything the request names.
- The protocol has no place for a reason, so the agent only learns that the request was rejected. The call in the chat says which rule it was.
- The **Folders** of the rules count as part of the project for noname's answers. The agent itself is not told about them.

- **Models:** the agent's own setting. When the agent offers models, its `/model` tab lists them and `/model NAME` switches. noname shows the model once the agent names it.
- **Images:** an agent that takes none gets the message without them, and the chat says so.
- **MCP servers:** noname passes its [MCP servers](#mcp-servers) on to the agent, also when `/branch` copies the session. `/status` says which are passed on.
- **Resume:** `noname -r acp:NAME:ID`, for example `noname -r acp:gemini:abc123`, or `/resume` when the agent can list its sessions, which shows those of this folder. This only works when the agent can load sessions. Otherwise noname says so and starts a new session.
- **Rewind:** noname restores the files from its snapshot. ACP cannot cut a session, so noname starts a new one and sends the chat you kept along with your next message.
- **Commands:** the menu lists the commands the agent offers, and noname sends them to it.
- **Name and branch:** `/rename` and `/branch` work when the agent can name or fork its sessions. A title the agent gives its session shows as well.
- **Side questions:** `/btw` needs an agent that forks sessions and has a `plan` or `read-only` mode. The copy goes into that mode, gets no MCP servers and no permission for anything, ends when it uses a tool that may write, and is dropped after.

### APIs (noname's own agent)

On an API tab, noname runs its own agent. It talks straight to the API: any OpenAI-style chat completions API, local or hosted, or Anthropic's messages API. Internally this engine is called `native`.

The agent has six tools:

| Tool | What it does |
|---|---|
| `read` | reads a text file |
| `write` | creates or overwrites a file |
| `edit` | replaces exact text in a file |
| `bash` | runs a shell command in the working folder |
| `grep` | searches file contents |
| `glob` | lists files that match a pattern |

It can also use the tools of [MCP servers](#mcp-servers).

One turn ends after 200 steps of the agent; send `continue` to go on.

When an answer reaches a length limit in the middle of a tool call, that call does not run. The chat says so, and the model is asked to split it into smaller steps. Complete calls before it still run. After three steps in a row with such a call, the turn ends.

Reading in the project is free. Reading outside it and reading a `.env` file ask first. noname's [permission rules](chat.md#permission-rules) come first, and where no rule names an action the permission mode decides:

| Mode | Reads outside the project and of `.env` files | Edits (`write`, `edit`) | Commands (`bash`) |
|---|---|---|---|
| default | asks | asks | asks |
| accept edits | asks | allowed in the project, asks elsewhere | asks |
| plan | asks | refused | refused |
| auto, bypass | allowed | allowed | allowed |

For edits, elsewhere means outside the working folder, in a `.git` folder and in noname's config folder. The question then names where the file really is. A mode you switch to during a turn counts from the agent's next action on.

For reads:

- **Outside the project** means outside the working folder once links and `..` are followed. A link in the project that leads out of it asks, and the question and the line in the chat show the full path of where it leads.
- **`.env` files** are `.env` and `.env.*`, except `.env.example`, `.env.sample` and `.env.template`. They ask inside the project too, and only an allow [rule](chat.md#permission-rules) that names `.env` takes that question away. `grep` over a folder skips them, so their lines only show up when the call names the file itself. It does not follow links it finds in the folder.
- **Skills** of an [environment](extras.md#environments) and the other files in its folder are read without asking, except its `.env` files.

This covers the `read` and `grep` tools. `glob` only lists files in the project. A shell command can read any file, and it asks as a command unless a rule allows it.

The **Folders** of the rules count as part of the project, and the agent is told about them. A file a `Read` deny rule names is left out of what `grep` and `glob` find. A denied call tells the model which rule did it.

`a` allows all edits in the project for the rest of the session, that one file elsewhere, or that exact command. For a read outside the project, it allows reading that folder and everything below it, or only that file when it lies directly in your home folder or above it; for a `.env` file, reading only that file. `/clear` and `/resume` end the session. An ask rule still asks after `a`. `p` saves a rule instead, which also counts in later sessions.

- **Project rules:** the agent reads `AGENTS.md` from the working folder, or `CLAUDE.md` if there is no `AGENTS.md`. A rules file that is a link leading out of the project is read only after you allowed it, asked once per session. Modes that read outside the project without asking do not ask here either, and the [permission rules](chat.md#permission-rules) count for it as for a read of that file.
- **Skills:** skills from an environment come along, see [extras.md](extras.md#environments).
- **Agent profiles:** `/agent NAME` gives the agent its own instructions, model and tools, see [extras.md](extras.md#agent-profiles).
- **Models:** picked in `/model`, or with `/model PROVIDER/MODEL`, which also saves it for next time. At start, `--model` comes first, then the `NONAME_MODEL` environment variable, then the saved model. Without any of them, noname starts on ollama.
- **Sessions:** saved as files in `~/.local/share/noname/sessions` (`%LOCALAPPDATA%\noname\sessions` on Windows). `noname -c` continues the latest one started in the same folder.
- **Resume:** `noname -r native:ID`, or `/resume` to pick from the sessions of this folder.
- **Name and branch:** `/rename` gives the session a title. `/branch` goes on in a copy of its session file.
- **Rewind:** restores the files from noname's snapshot and cuts the conversation back. A resumed session keeps its snapshots for 7 days. Messages that `/compact` summarized cannot be rewound to.
- **Effort:** `/effort` sends `reasoning_effort` to OpenAI-style APIs and `output_config.effort` to Anthropic-style ones. The levels are the ones the provider's model list names, else `low` to `max`. A provider that refuses the setting gets the request once more without it, and the chat says so.
- **Side questions:** `/btw` asks the model with a copy of the conversation and no tools.
- **Commands:** `/model`, `/models`, `/providers`, `/agent`, `/agents`, `/permissions`, `/add-dir`.

#### Context and /compact

The footer shows how full the context is when the model's window is known: from the provider's model list, or from `context` in the [engine file](#add-your-own). Otherwise it shows the tokens only. `/context` says what takes how much, with the tools of [MCP servers](#mcp-servers) on a line of their own, as estimates of about four characters a token.

`/compact` has the model summarize the older part of the conversation. The history becomes that summary plus the last messages, tool calls stay together with their results, and the chat says how large it was before and after. `/compact WHAT TO KEEP` tells the summary what matters. `esc` stops it and keeps the history as it was.

At 85 % of a known window noname compacts by itself before the next request. When that does not free enough room, it says so and does not try again in this session. Turn it off with **auto compact** in [settings](settings.md#sessions).

## MCP servers

noname's own agent, opencode and ACP agents use the [MCP](https://modelcontextprotocol.io) servers you list for noname, see [config.md](config.md#mcp-servers) for the files. Claude Code, Codex and Antigravity each read their own MCP settings instead. opencode reads its own too.

A server is a program noname starts (stdio) or an address it talks to over streamable HTTP, which needs `curl`. The old SSE transport is not supported.

`/mcp` lists the servers with their state, the number of tools and why one failed, and shows the last lines the selected server wrote to stderr. `enter` reconnects a server, or asks about a project server you have not allowed yet. `space` or `d` turns it off or on, which noname remembers for this project.

### With noname's own agent

noname uses the tools of a server, nothing else. Resources, prompts, sampling, elicitation and sign-in with OAuth are not supported, and a server that asks for one of them gets an error. To reach a server that wants a token, put it into its `headers`.

- Servers start when the first turn or `/mcp` needs them and end with noname. A server that quits is started again, at most three times.
- A turn waits at most 10 seconds for a server that is starting, then goes on without it and says so. A server has 60 seconds in all to start and list its tools. A tool call may take 120 seconds, and `esc` ends it.
- The model sees a tool as `mcp__SERVER__TOOL`, shortened or changed where an API would not take the name. It is offered at most 100 of them; `/mcp` says how many of a server were left out.
- Long results are cut like other tool output. Images go to Anthropic's API; on OpenAI-style APIs the model is told that there was an image.

Every call of a tool is decided by the [permission rules](chat.md#permission-rules) and, where no rule names it, by the permission mode. What a server says about a tool, for example that it only reads, does not count.

| Mode | A call of an MCP tool |
|---|---|
| default, accept edits | asks, with the server, the tool and the arguments; `a` allows that tool for the rest of the session |
| plan | refused, unless an allow rule names the tool |
| auto, bypass | allowed |

### With ACP agents

noname passes the servers on when it opens or loads a session, and the agent runs them itself. HTTP servers only go to an agent that says it takes them; `/mcp` shows what is passed on. The agent gets the env and header values of the servers. It decides itself when to ask before a call, except that noname makes [opencode](#mcp-tools-on-opencode) always ask, and noname answers as the [table above](#acp-agents) says. Changes in `/mcp` and in the files count from the next session, so send `/clear`.

### Codex

On Codex, `/mcp` lists the servers Codex reports, from its own settings. The list is read only: change the servers with `codex mcp`. Without app-server, noname has no list.

## Resuming on another engine

When you quit, noname prints the command that resumes the chat. On Claude it looks like `noname -r ID`. On every other engine the engine's name comes first:

```sh
noname -r codex:ID
noname -r opencode:ID
noname -r agy:ID
noname -r native:ID
noname -r acp:gemini:ID
noname -r mine:ID        # an engine you added
```

noname starts that engine and continues the session there, whatever your default engine is. Inside a chat, `/resume ID` makes the next message continue that session on the engine you are on. More in [sessions.md](sessions.md).

The old flags like `--codex` or `--native` are gone. Pick the engine with `/model`, or set a default engine.

## Add your own

Put a file in `~/.config/noname/engines/` (`%APPDATA%\noname\engines` on Windows). Its file name becomes the tab name. The file holds `key = value` lines. Lines that start with `#` are comments.

An agent that speaks ACP:

```ini
acp = my-agent --acp
```

Any OpenAI- or Anthropic-style API. noname runs its own agent on it:

```ini
url   = https://llm.example.com/v1
key   = env:MY_KEY
api   = openai
model = big-model
```

A second name for one of the CLIs noname drives:

```ini
cli = codex
```

| Key | What it does |
|---|---|
| `acp` | the command line that starts an ACP agent |
| `url` | the base URL of an API. noname adds `/chat/completions`, `/messages` or `/models` |
| `key` | where the API key comes from, see below |
| `api` | `openai` (the default) or `anthropic` |
| `model` | the model to use when you don't pick one |
| `max_tokens` | the longest answer of one step of an API, in tokens, as a positive whole number |
| `context` | the context window of the models of an API, in tokens, as a positive whole number. It wins over the provider's model list |
| `cli` | `claude`, `codex`, `opencode` or `agy` |

The key can come from four places:

| Value | Where the key comes from |
|---|---|
| `env:VAR` | the environment variable `VAR` |
| `cmd:COMMAND` | the first line the command prints, for example `cmd:pass show llm` |
| `file:PATH` | the first line of a file |
| anything else | the value itself |

Without `max_tokens`, noname asks Anthropic's own API (`api.anthropic.com`) for up to 64000 tokens and other Anthropic-style APIs for 16000. OpenAI-style APIs get no limit, so their own default counts. A limit that the model does not allow is refused by the server.

Prefer `env:`, `cmd:` or `file:` over writing the key into the file. Leave `key` out for a server that needs none. If the key source is set but gives nothing, the tab does not show up.

A `#` after a space ends the value, so `model = x # note` works. A `#` with no space before it, as in a URL, stays part of the value.

Keys noname does not know are ignored, so a file keeps working when noname learns new ones.

A file named like a built-in engine extends it. Only the keys you write change. For example, to point ollama at another machine and change its default model:

```ini
# ~/.config/noname/engines/ollama
url   = http://box:11434/v1
model = llama4
```

An `acp` line in a file named like a built-in API, such as `gemini`, changes the command of the ACP agent and leaves the API tab alone.

The same works for the CLIs. A file named `codex`, `opencode` or `agy` with `model = NAME` starts that engine on this model when you don't pick one. A second name made with `cli = codex` takes its own `model` line first.

The older `~/.config/noname/providers/` folder still works for APIs. When both folders have a file of the same name, the one in `engines/` wins.

noname only falls back to the older file or the built-in engine when a file does not exist. A file that is there but cannot be read, for example one without read permission or a link to a missing file, stops an API: the first message, `/models` and `/providers` show the file's path and the reason, `/model` shows them in that tab, and nothing is sent to the built-in address. The other engines keep working. A CLI or a built-in ACP agent still starts without the file, and noname reports that it could not read it.

More about noname's config files in [config.md](config.md).
