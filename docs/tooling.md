# Tooling: `rlua` and `rlua-lsp`

Two small binaries sit on top of the library:

| crate            | binary     | what it does                                                    |
|------------------|------------|-----------------------------------------------------------------|
| `remedy-lua-cli` | `rlua`     | check, run and format `.rlua` / `.lua` files from the terminal  |
| `remedy-lua-lsp` | `rlua-lsp` | a minimal language server: diagnostics and hover types          |

Install from crates.io (or from a checkout with `cargo install --path crates/remedy-lua-cli`):

```sh
cargo install remedy-lua-cli
cargo install remedy-lua-lsp
```

(The crates.io name `rlua` belongs to another project, so the package is
`remedy-lua-cli`; only the binary is called `rlua`.)

## `rlua`

```text
rlua check [--format human|json] [--no-color] <files>...
rlua run [--fuel N] [--memory BYTES] [--time-ms N] [--no-color] <file> [-- args...]
rlua fmt [--check | --write] <files>...
```

- `check` parses each file and, for `.rlua`, runs the gradual type checker
  (`remedy_lua::check`). Diagnostics are rendered rustc style, with hints:

  ```text
  error: local 'count': expected number, got "5"
   --> app.rlua:1:23
    |
  1 | local count: number = "5"
    |                       ^^^
    = help: convert the string with `tonumber(...)` (it gives nil when the text is not a number)
  ```

  `--format json` prints one object per diagnostic and line:
  `{"file","severity","line","col","end_line","end_col","message","hints":[...]}`
  (lines and byte columns from 1; `end` is just past the span). Color is on for a
  terminal unless `NO_COLOR` is set or `--no-color` is given.
- `run` runs a script in a fresh state with the standard safe libraries plus `print`
  (`Libs::STANDARD`: no `io`, no `require`), under `Limits::default()` changed by the
  flags: `--fuel` (steps), `--memory` (bytes), `--time-ms` (wall clock). As with the
  `lua` command, `arg[0]` is the script, and the arguments after `--` are in `arg[1]` on
  and in the chunk's `...`.
- `fmt` re-indents source with `remedy_lua::format` (four spaces a level; tokens and
  comments kept as written). It prints the result, or rewrites files with `--write`, or
  with `--check` lists files that are not formatted.

Exit codes: `0` fine; `1` errors found, the script failed or hit a limit, or files are
not formatted; `2` bad usage or unreadable files.

## The library side

- `Diagnostic::render(&source)` / `render_color(&source)` give the text above (tabs
  expanded, invalid UTF-8 shown as `�`, long lines cut to a window around the span,
  spans over many lines shortened). They never panic.
- `Diagnostic::hints` holds the suggestions `check` adds: `tonumber` / `tostring` for
  string-number mismatches, `//` for float-to-integer, optional types for `nil`, "did you
  mean" for misspelled type names, record fields and names, and the opening keyword of a
  block that is never closed. Lua's own messages (`lua_message`, `load`'s errors, runtime
  errors) are unchanged.
- `remedy_lua::type_at(&source, name, pos)` gives the name at a position and its type as
  the checker sees it there (for hover).

## `rlua-lsp`

Speaks LSP over stdio: `initialize`, `shutdown`, `exit`; `textDocument/didOpen`,
`didChange` (full sync) and `didClose`, each followed by `publishDiagnostics`; and
`textDocument/hover` with the declared or inferred type of the local under the cursor
in `.rlua` files (globals show `any`; plain `.lua` files have no types, so no hover);
and `textDocument/formatting`, which formats the whole document as `rlua fmt` does
(nothing when it does not parse; the formatter always indents with four spaces, so the
editor's tab options are not used). The dialect follows the file's extension. Hints are
appended to each diagnostic's message as `help:` lines. Requests before `initialize` and
after `shutdown` are answered with errors, as the protocol asks. Nothing else
(completion, go to definition) yet.

### Neovim (nvim-lspconfig)

```lua
local configs = require("lspconfig.configs")
if not configs.rlua then
  configs.rlua = {
    default_config = {
      cmd = { "rlua-lsp" },
      filetypes = { "rlua", "lua" },
      root_dir = require("lspconfig.util").root_pattern(".git"),
      single_file_support = true,
    },
  }
end
require("lspconfig").rlua.setup({})
vim.filetype.add({ extension = { rlua = "rlua" } })
```

(Drop `"lua"` from `filetypes` if another Lua server handles plain `.lua` files.)

On Neovim 0.11+ without lspconfig:

```lua
vim.filetype.add({ extension = { rlua = "rlua" } })
vim.lsp.config("rlua", { cmd = { "rlua-lsp" }, filetypes = { "rlua" } })
vim.lsp.enable("rlua")
```

### VS Code

There is no dedicated extension yet. Use a generic LSP client extension, for example
"Generic LSP Client" (`zsol.vscode-glspc`), with settings like these (check the extension's README for its exact setting names):

```json
{
  "files.associations": { "*.rlua": "rlua" },
  "glspc.server.command": "rlua-lsp",
  "glspc.server.languageId": ["rlua"]
}
```

Any client that can start a stdio server for a language id works the same way: the
command is `rlua-lsp`, with no arguments.

### Helix

```toml
# languages.toml
[[language]]
name = "rlua"
scope = "source.rlua"
file-types = ["rlua"]
language-servers = ["rlua-lsp"]

[language-server.rlua-lsp]
command = "rlua-lsp"
```
