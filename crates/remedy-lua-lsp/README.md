# remedy-lua-lsp

A minimal language server for [RemedyLua](https://github.com/AhmiDarrow/RemedyLua):
the `rlua-lsp` binary speaks LSP over stdio.

- diagnostics (syntax errors, and the gradual type checker's errors in `.rlua` files,
  with hints) on open and on every change (full sync);
- hover: the declared or inferred type of the local under the cursor in `.rlua` files.
- formatting: the whole document, as `rlua fmt` formats it.

```sh
cargo install remedy-lua-lsp
```

See `docs/tooling.md` in the repository for VS Code and Neovim setup.
