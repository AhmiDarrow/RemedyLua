# The PUC-Rio Lua 5.4.7 test suite

RemedyLua runs the official test suite of the reference interpreter
(`lua-5.4.7-tests.tar.gz` from <https://www.lua.org/tests/>), file by file, through its
public API. The suite is downloaded (SHA-256 checked), never vendored.

    tools/puc-suite.sh [out-dir]      # writes out-dir/puc-suite.md and puc-suite.txt

CI runs it on every pull request and push to `main` as a separate, non-blocking workflow
(`.github/workflows/puc-suite.yml`) and uploads the table. The runner is the example
`crates/remedy-lua/examples/puc_suite.rs`.

## How a file is run

Each file runs in a fresh state with every library (`Libs::ALL` plus `DEBUG_INFO`,
`REQUIRE`, `ENV` and `IO`), 2 GiB of memory, unlimited fuel, a 2,000-frame call depth, a
fixed hash seed and a 300 s time limit. `_soft` and `_port` are set, as `all.lua` sets them
for a quick, portable run. The host supplies what the suite expects from a standalone
interpreter: `dofile` and `loadfile` (reading the test directory), `require` of the suite's
helper modules (`tracegc`, `bwcoercion`), `io.open` on real files (a scratch directory)
and `os.getenv("PATH")`.

Each file runs twice:

- **Strict**: as the suite means it. A file passes when it runs to the end.
- **Soft**: `assert` in the file itself counts a false condition instead of raising, so one
  failing assertion does not hide the rest. A soft count is a hint, not a verdict: a test
  that uses `assert` to raise on purpose inside a helper it then `pcall`s (`checkfield` in
  `bitwise.lua`, the `loop` of `calls.lua:160`) counts as failing in soft mode, and an
  error that is not an assertion still ends the file.

`main.lua` (drives the standalone `lua` executable) and `api.lua` (needs the C test
library `T` from `ltests.c`) are not applicable: there is no executable and no C API.

## Results

15 of the 27 runnable files pass strict (0.3.0 plus the fixes below). In soft mode, 15 of
144,320 assertions run failed, and every one of those is explained below.

| File | Strict | Soft (failed / run) | Where it stops, and why |
|---|---|---|---|
| `main.lua` | N/A | | CLI only |
| `api.lua` | N/A | | C test library |
| `strings.lua` | pass | 0 / 326 | |
| `literals.lua` | pass | 0 / 871 | |
| `tpack.lua` | pass | 0 / 471 | |
| `constructs.lua` | pass | 0 / 9,484 | |
| `code.lua` | pass | 0 / 0 | needs `T`: skips itself |
| `big.lua` | pass | 0 / 0 | `_soft`: skips itself |
| `nextvar.lua` | pass | 0 / 9,941 | |
| `pm.lua` | pass | 0 / 391 | (failed before fix F2) |
| `utf8.lua` | pass | 0 / 1,193 | |
| `vararg.lua` | pass | 0 / 73 | |
| `coroutine.lua` | pass | 0 / 84 | |
| `math.lua` | pass | 0 / 78,808 | |
| `sort.lua` | pass | 0 / 33,507 | |
| `bitwise.lua` | pass | 8 / 1,328 | soft-mode artifacts only (`checkfield`'s asserts under `pcall`) |
| `verybig.lua` | pass | 0 / 5 | |
| `gc.lua` | fail | 1 / 5,115 | line 194: D1; then line 312: S2 (`__gc`) |
| `db.lua` | fail | 0 / 0 | line 16: S1 (`debug.gethook`) |
| `calls.lua` | fail | 2 / 2,088 | line 331: S3 (`string.dump`); soft 162/166 are artifacts; see D2 for its run time |
| `attrib.lua` | fail | 3 / 11 | line 13: S4 (`package.path`, `cpath`, `config`) (failed at line 443 before fix F1) |
| `gengc.lua` | fail | 0 / 9 | line 51: S2 |
| `locals.lua` | fail | 0 / 13 | line 74: S1 (`debug.getupvalue`) |
| `cstack.lua` | fail | 0 / 0 | `tracegc` sets a `__gc`: S2 |
| `events.lua` | fail | 0 / 426 | line 441: S1 (`debug.setmetatable`) |
| `closure.lua` | fail | 0 / 47 | line 245: S1 (`debug.upvalueid`) |
| `goto.lua` | fail | 0 / 20 | line 188: S1 (`debug.upvalueid`) |
| `errors.lua` | fail | 1 / 96 | line 30 (`checkmessage` of a light userdata made with `debug.upvalueid`): S1; then line 276: S3 (failed at line 59 before fix F3) |
| `files.lua` | fail | 0 / 13 | line 49: S5 (`os.tmpname`) |

No file panicked, and no file hit a limit except where D2 says.

## Fixed here (real bugs, each with a regression test in `tests/puc_regress.rs`)

- **F1** `attrib.lua:443`: a compile-time constant `_ENV` (`local _ENV <const> = 11; X = 1`)
  was refused when the chunk compiled ("_ENV is a constant"). C Lua loads the constant into
  a register and indexes it, so the error comes when the code runs ("attempt to index a
  number value"). A string `_ENV` even works (`local _ENV <const> = "x"; return len`). Fixed
  in both the compiler and the reference compiler (`front_oracle`).
- **F2** `pm.lua:413`: `string.gsub` returned a new string when it replaced nothing. C Lua
  returns the subject itself (the same object, which `%p` shows) when there was no match, or
  when every function or table result was `nil` or `false`.
- **F3** `errors.lua:59`: a field named `_ENV` made a name "global": `a._ENV.x + 1` said
  "global 'x'" where C Lua 5.4.7 says "field 'x'". C's `isEnv` names the indexed table with
  `basicgetobjname`, which follows locals, moves, upvalues and constants, never a field.

## Intentional sandbox divergences

- **S1, `debug`**: `Libs::DEBUG_INFO` is `debug.traceback` and a read-only `debug.getinfo`
  only. No hooks (`sethook`, `gethook`), locals, upvalues (`getupvalue`, `upvalueid`,
  `upvaluejoin`), registry, `setmetatable` or user values: these reach into other functions'
  state and around metatable protection, which a sandbox does not hand to a script.
- **S2, `__gc` finalizers**: refused ("__gc metamethods are not supported"). A finalizer
  runs script code at a time the collector picks, which would break exact fuel accounting
  and allow resurrection. A host tracks userdata with `Lua::create_userdata_tracked` and
  `take_collected` instead. Generational mode is accepted as a name only (`gengc.lua`).
- **S3, `string.dump` and binary chunks**: there is no bytecode format. `string.dump`
  exists and always raises "unable to dump given function", and `load` takes text only.
  Loading bytecode is a sandbox escape in C Lua.
- **S4, `package` paths**: `require` loads only modules the host registers, so `package.path`,
  `cpath`, `config`, `searchpath` and C loaders do not exist.
- **S5, the process and file system**: no `os.tmpname`, `os.remove`, `os.rename`,
  `os.execute`, `os.exit`, `io.popen` or `io.tmpfile`. `io.open` asks the host's opener.
- **S6, limits instead of C's fixed levels**: no 200-level C stack. Nested protected calls
  and syntax levels are bounded by memory and `Limits` (`docs/reference.md`, Budgets).
  `calls.lua:160` (`xpcall(loop, loop)`, where `loop` calls `assert(pcall(loop))`) ends in
  60 ms in C Lua because `pcall` refuses the 200th C level. Here the recursion goes as deep
  as `Limits::call_depth` or memory allows, and the message handler re-runs it about 216
  times, so the runner caps the depth at 2,000 frames (D2).

## Divergences that remain

- **D1, `collectgarbage("step", 0)`** (`gc.lua:194`; VER-G2 in `docs/known-issues.md`): it
  returns true when the basic step *began* a cycle as well as when one ended. C Lua 5.4.7
  returns true only when the step leaves the collector paused, so after
  `repeat until collectgarbage("step", 0)` C has freed a small heap's garbage and RemedyLua
  may not have. Answering as C does was tried and backed out: the step a cycle ends at
  follows the hash seed, so a script branching on the answer used different fuel under
  different seeds. The known-issues entry records what a real fix needs.

Fixed on this branch (each with a regression test that fails without the fix):

- **D2, errors deep in a protected chain**: the position of an error was charged for the
  whole stack depth on every raise; it is now charged for the levels actually walked, so a
  caught error costs the same at any depth (`tests/puc_regress.rs`).
- **VER-M1** (found by the fuzzer): under a small memory cap, garbage-only loops ended with a
  memory error and `memory_used` read past the cap; every object is now charged at least its
  slab slot (`tests/gc_slab.rs`).
- **VER-G1**: `collectgarbage("count")` reported the counted memory, free slots included, so
  a cycle of steps never lowered it; it reports the live objects, as C does.

## Not covered by the suite as run

`api.lua` and the parts of `code.lua`, `gc.lua` and others that need `T`; `heavy.lua` and
the `_soft`-skipped tests (very big strings and tables); the parts of each failing file after
its first error that soft mode cannot get past.
