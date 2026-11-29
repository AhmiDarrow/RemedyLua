# remedy-lua-cli

The `rlua` command for [RemedyLua](https://github.com/AhmiDarrow/RemedyLua).

```sh
cargo install remedy-lua-cli      # installs the `rlua` binary

rlua check src/*.rlua             # rustc-style diagnostics; exit 1 on errors
rlua check --format json a.rlua   # one JSON object per line, for tools
rlua run script.rlua --fuel 1000000 --memory 16777216 --time-ms 500
rlua fmt --check src/*.rlua       # or --write to re-indent in place
```

Exit codes: 0 fine, 1 errors found (or the script failed / `fmt --check` found
unformatted files), 2 usage or I/O error.

See `docs/tooling.md` in the repository for the editor (LSP) setup.
