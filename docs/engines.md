# Engines

noname starts on Claude Code. Open `/model` to move the chat somewhere else: each engine gets a tab (`←` `→`), each tab lists its models (`↑` `↓`), `enter` switches. The chat so far goes along with the next message.

To always start somewhere else, set `/noname` → **default engine**.

## What shows up

Only what is installed or has a key:

| | |
|---|---|
| CLIs | Claude Code, Codex, opencode, Antigravity |
| ACP agents | copilot, gemini, qwen, goose, cline, junie, auggie, devin, vibe, opencode |
| APIs | ollama, lmstudio, openrouter, openai, anthropic, gemini, groq, deepseek, mistral |

Log in to a CLI or agent on its own first. API keys come from the usual variables, like `OPENAI_API_KEY`.

On an API, noname runs its own agent: it reads, edits and runs commands, and asks before it does, like Claude Code. Codex, opencode and Antigravity can't ask, so allow commands in their own config or use auto mode.

## Resuming

`noname -r <id>` resumes a Claude chat. For other engines put the engine in front: `noname -r opencode:<id>`.

## Add your own

Drop a file into `~/.config/noname/engines/`. Its name becomes the tab.

```ini
# an agent that speaks ACP
acp = my-agent --acp
```

```ini
# any OpenAI- or Anthropic-style API
url   = https://llm.example.com/v1
key   = env:MY_KEY        # or cmd:pass show llm, or file:/path
api   = openai            # or anthropic
model = big-model
```

Unknown keys are ignored, so the file survives future updates. A file named after a built-in engine extends it, for example to change its default model. The older `~/.config/noname/providers/` folder still counts.
