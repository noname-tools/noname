# Code editor

noname has a small code editor built in. This page covers how to open it, work with files and tabs, follow what the agent changes, search, send code to the chat, use language servers and turn on vim keys.

## Opening it

`ctrl+e` opens the editor over the chat, and `ctrl+e` again takes you back. `/code` does the same. The chat keeps running behind it, and the status line at the bottom says `chat working` or `chat waits for you` when something happens there.

The editor opens on the folder you started noname in. It stays as you left it while noname runs, so files, cursors and the tree are still there when you come back.

To use the editor on its own, without a chat:

```sh
noname code             # the current folder
noname code src         # a folder
noname code src/main.rs # a file
```

With a file inside the current folder, the editor opens on the current folder with that file open. With a file somewhere else, it opens on that file's folder. In this mode `ctrl+q` quits noname.

`f1` shows a list of the keys. Any key closes it.

## Files and tabs

The file tree is on the left. `ctrl+b` shows or hides it. Files that other programs add or remove, the agent included, show up within a few seconds. `.git`, `.hg`, `.svn` and `.DS_Store` are never listed.

| Key | What it does |
|---|---|
| `ctrl+p` | open a file by name |
| `ctrl+b` | show or hide the file tree |
| `tab` | from the tree, go to the editor |
| `esc` | from the editor, go to the tree (clears the selection first) |
| `ctrl+s` | save |
| `ctrl+w` | close the tab |
| `alt+,` `alt+.` | previous / next tab (also `ctrl+pgup` `ctrl+pgdn`) |
| `ctrl+r` | load the file again from disk |
| `ctrl+e` | back to the chat |
| `ctrl+q` | back to the chat, or quit in `noname code` |

In the tree, the arrow keys move, `enter`, `right` or `space` open a folder or file, and `left` closes a folder or jumps to its parent. `esc` in the tree takes you back to the chat, except in `noname code`.

`ctrl+p` matches the letters you type in order, and prefers matches in the file name. In a git repository it lists the files git knows about, so files in `.gitignore` are left out. Outside a repository it walks the folder and skips `target`, `node_modules`, `.venv`, `dist` and `build`.

The mouse works too: the wheel scrolls, a click picks a tab, a tree row or a place in the text, dragging selects, and a click on the scrollbar jumps there.

### Editing

| Key | What it does |
|---|---|
| `ctrl+z` `ctrl+y` | undo / redo |
| `ctrl+c` `ctrl+x` `ctrl+v` | copy / cut / paste, the whole line when nothing is selected |
| `ctrl+a` | select all |
| `ctrl+d` | duplicate the line |
| `shift+arrows` | select |
| `ctrl+arrows` | jump by word |
| `shift+tab` | outdent the line |

Copy and cut use the system clipboard when there is a clipboard tool. Otherwise the text stays inside noname, and the status line says so.

### Saving and closing

A tab with unsaved changes shows `●`. noname asks before it throws work away, by asking you to press the key a second time:

- `ctrl+w` on an unsaved tab: `ctrl+w` again closes it without saving.
- `ctrl+q` in `noname code` with unsaved tabs: `ctrl+q` again quits without saving.
- `ctrl+s` when the file changed on disk since you opened it: `ctrl+s` again overwrites it.

A file you may not write, such as a read-only one, is not saved over.

Files that are not valid UTF-8 open read-only. Files over 8 MB, binary files, pipes and devices do not open. Saving keeps a byte order mark and the file's own line endings, also when it mixes them; a new line gets the ending of the line above.

### Tabs are remembered

noname remembers the open tabs, the cursor in each, the open folders in the tree and whether vim keys are on. Tabs are kept per folder, so each project gets its own set back. Vim keys are one setting for all folders. All of it lives in `code.json` in the config folder, see [config.md](config.md).

## When the agent changes a file

noname checks your open files for changes on disk a few times a second.

- If you have no unsaved edits in that file, it loads the new version at once. The lines that changed get a cyan bar in the gutter, and the view scrolls to them if they are off screen. The bar goes away when you edit the file.
- If you do have unsaved edits, noname keeps them and shows `changed on disk` in the status line. `ctrl+r` loads the file from disk and drops your edits. `ctrl+s` twice keeps your version.

### Git marks

In a git repository, the editor shows what changed since the last commit. The marks refresh every few seconds.

In the tree:

| Colour | Meaning |
|---|---|
| green | new file, not tracked yet |
| second accent colour | changed |
| red | the language server reports an error in this file |

A folder takes the colour of what is inside it.

In the gutter, each line is compared with the last committed version of the file:

| Mark | Meaning |
|---|---|
| green `▎` | new line |
| `▎` in the second accent colour | changed line |
| red `▔` | lines were removed just above |
| cyan `▎` | changed on disk just now (see above) |

The branch shows on the right of the status line.

A repository can set up its own filter programs, as git-crypt and nbstripout do. noname lets git run them only in a folder you trust, see [Trusting a folder](#trusting-a-folder). Without trust, a file whose filter would hide the difference shows as changed, and changes inside submodules do not show.

## Searching

| Key | What it does |
|---|---|
| `ctrl+f` | find in the file: `enter` next, `shift+enter` back, `esc` closes |
| `ctrl+g` | go to a line number |
| `ctrl+t` | search text in all files |

`ctrl+t` starts searching once you type two characters. It ignores case and matches the text as typed, not as a pattern. It uses ripgrep when it is installed and `git grep` otherwise, and shows up to 300 lines. Pick one with the arrow keys and `enter` to jump there.

## Sending code to the chat

Select some code and press `ctrl+l`. noname goes back to the chat and puts the file name, the line numbers and the code in a code block into the input. You can add your question and send it.

With nothing selected, `ctrl+l` puts `@path/to/file` into the input instead.

`ctrl+l` does nothing in `noname code`, since there is no chat.

## Language servers

Language servers give you errors, completion and go to definition. noname starts one when you open a file of its language and the server is installed on your `PATH`.

| Language | Server |
|---|---|
| Rust | `rust-analyzer` |
| C, C++ | `clangd` |
| Go | `gopls` |
| Python | `pyright-langserver`, `basedpyright-langserver` or `pylsp`, the first one found |
| JavaScript, TypeScript | `typescript-language-server` |
| Lua | `lua-language-server` |
| Swift | `sourcekit-lsp` |

### Trusting a folder

Most language servers run code from the project. rust-analyzer runs build scripts, the Python servers run the project's interpreter, and so on. So noname does not start them until you trust the folder. The status line tells you when a server is waiting.

`ctrl+k` trusts the folder, and `ctrl+k` again stops trusting it and stops the servers. Trusted folders are listed one per line in the `trusted` file in the config folder.

`clangd` only reads files, so it starts without trust.

Trust also covers the filter programs of a git repository, see [Git marks](#git-marks).

### What you get

| Key | What it does |
|---|---|
| `ctrl+space` | show completions |
| `f12` | go to definition |
| `ctrl+o` | jump back |
| `f8` | next problem |

Completions also pop up on their own after you type two letters of a word, and after `.`, `::` or `->`. Move with `up` and `down` (`pgup` `pgdn` for bigger steps), take one with `tab` or `enter`, close the list with `esc`. A list that arrives after you moved away from the word is not shown, and a definition that arrives after you pressed a key or clicked does not move you.

Errors are underlined in red and warnings in the second accent colour. The line number takes the same colour, errors show as marks on the scrollbar, and the counts show on the right of the status line. When the cursor is on a problem, the status line shows its message. `f8` jumps to the next problem of the worst kind in the file.

### Syntax highlighting

Highlighting is built in and works without a language server. It covers keywords, types, strings, numbers, comments and function calls.

| Language | Files |
|---|---|
| Rust | `.rs` |
| Python | `.py` `.pyi` |
| JavaScript | `.js` `.mjs` `.cjs` `.jsx` |
| TypeScript | `.ts` `.mts` `.tsx` |
| Go | `.go` |
| C, C++ | `.c` `.h` `.cc` `.cpp` `.cxx` `.hpp` `.hh` |
| Java, Kotlin, C#, Scala, Dart | `.java` `.kt` `.kts` `.cs` `.scala` `.dart` |
| Swift | `.swift` |
| Shell | `.sh` `.bash` `.zsh` `.fish`, `Makefile`, `Dockerfile`, `.bashrc`, `.zshrc`, `.profile` |
| Ruby | `.rb` |
| Lua | `.lua` |
| Config | `.toml` `.ini` `.cfg` `.conf` `.yaml` `.yml` |
| JSON | `.json` `.jsonc` |
| CSS | `.css` `.scss` |
| Markup | `.html` `.xml` `.svg` `.vue` |
| SQL | `.sql` |
| Markdown | `.md` `.markdown` |

Other files show as plain text. The colours come from your theme, see [looks.md](looks.md).

## Vim keys

`f2` turns vim keys on or off. The mode shows on the left of the status line: `NORMAL`, `INSERT`, `VISUAL` or `V-LINE`. noname remembers the choice for next time.

Keys that vim does not use, like `ctrl+s`, `ctrl+p` or `f12`, keep working as usual.

### Normal mode

| Keys | What they do |
|---|---|
| `h` `j` `k` `l` | left, down, up, right (arrow keys work too) |
| `w` `b` `e` | next word, previous word, end of word |
| `0` `^` `$` | start of line, first non-blank, end of line |
| `gg` `G` | first line, last line; with a count, that line (`12G`) |
| `f` `F` `t` `T` + a character | jump to the character on this line |
| `ctrl+d` `ctrl+u` | half a page down / up |
| `i` `a` `I` `A` | insert before, after, at the line start, at the line end |
| `o` `O` | new line below / above |
| `x` `X` | delete the character under / before the cursor |
| `D` `C` | delete / change to the end of the line |
| `J` | join with the next line |
| `r` + a character | replace the character, `enter` breaks the line there |
| `p` `P` | paste after / before |
| `u` `ctrl+r` | undo / redo |
| `v` `V` | visual mode, by character / by line |
| `/` `n` `N` | find, next, previous |
| `:` | command |

A number before a key repeats it, like `3j` or `5x`. Numbers before and after an operator multiply: `2d3w` deletes six words.

### Operators

`d` (delete), `c` (change), `y` (copy), `>` and `<` (indent, outdent) work with any motion above, like `dw`, `c$`, `y3j` or `dt)`. Press the operator twice for whole lines: `dd`, `cc`, `yy`, `>>`, `<<`. Copied and deleted text goes to the system clipboard.

### Visual mode

Move to grow the selection, then press `d` or `x`, `y`, `c`, `>`, `<`, `p` or `P`. `o` jumps to the other end of the selection. `esc` leaves visual mode.

`p` replaces the selection with the copied text and copies what it replaced. `P` does the same and keeps the copied text, so you can paste it again. Copied lines split the line around a selection of characters and go in between the two halves.

### Commands

| Command | What it does |
|---|---|
| `:w` | save |
| `:wq` `:x` | save and close the tab |
| `:q` | close the tab, refused when it has unsaved changes |
| `:q!` | close the tab without saving |
| `:qa` | leave the editor, refused when any tab has unsaved changes |
| `:qa!` | leave the editor without saving |
| `:e!` | load the file again from disk |
| `:42` | go to line 42 |

Closing the last tab leaves the editor, or quits in `noname code`.

See [keys.md](keys.md) for the keys in the chat.
