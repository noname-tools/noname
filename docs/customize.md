# Customize

On Windows, config lives in `%APPDATA%\noname\` instead of `~/.config/noname/`.

## Themes

Pick one in `/theme`. For your own, put a `<name>.theme` file in `~/.config/noname/themes/`. Anything you leave out comes from the default theme.

```ini
fg     = #ececec
accent = #e0362b
base   = #0a0a0a
```

## Backgrounds

`/background` picks an animated background: rain, stars, snow, matrix and more. Some use tools like `cbonsai` or `asciiquarium` if you have them installed.

## Environments

Skill sets that only load when you want them. Put skills in `~/.config/noname/envs/design/.claude/skills/` and start with `noname design`.

## Agent profiles

Markdown files in `~/.config/noname/agents/`. With an API engine as the default, `noname --agent <name>` starts one.

```markdown
---
model: openrouter/anthropic/claude-sonnet-5-5
tools: read, grep, glob
---
Review the code you are pointed at. Do not change files.
```

## Environment variables

| | |
|---|---|
| `NONAME_THEME` | theme for this run |
| `NONAME_COLOR` | `truecolor`, `256` or `16` |
| `NONAME_MODEL` | model for the API engine, like `openrouter/qwen-4-coder` |
| `NONAME_NO_UPDATE` | turn self-updates off |
