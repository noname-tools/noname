# Code editor

`ctrl+e` opens the editor over the chat. The chat keeps running behind it, and `ctrl+e` again takes you back.

- When the agent changes a file you have open, it reloads and the changed lines light up.
- Select code and press `ctrl+l` to drop it into the chat.
- `f1` shows every key, `f2` turns on vim keys.
- `noname code [path]` starts the editor on its own, without a chat.

## Language servers

rust-analyzer, gopls, pyright and others start once you trust the folder with `ctrl+k`. They run the project's code, so noname asks first.
