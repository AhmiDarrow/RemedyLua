//! Runs the official PUC-Rio Lua 5.4.7 test suite (`lua-5.4.7-tests`, downloaded by
//! `tools/puc-suite.sh`, never vendored) file by file through RemedyLua's public API, and
//! prints one line per file plus a Markdown table.
//!
//! `cargo run --release -p remedy-lua --example puc_suite -- <tests dir> [--md out.md]
//!   [--only file.lua] [--time-limit SECS]`
//!
//! Each file runs twice in a fresh state with generous limits:
//! - **strict**: as the suite means it; the file passes if it runs to the end. The first
//!   failure (message and line) is recorded.
//! - **soft**: `assert` is replaced by one that counts a false condition instead of
//!   raising, so one failing assertion does not hide the rest. This gives a per-assertion
//!   count (`asserts failed / asserts run`); an error that is not an assertion still ends
//!   the file, and is reported.
//!
//! `_soft` and `_port` are set (as `all.lua` does for a portable, quick run). `main.lua`
//! (drives the standalone `lua` binary) and `api.lua` (needs the C test library `T`) are
//! N/A, as is `all.lua` (the driver). `PUC_VERBOSE=1` echoes what each file printed.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    missing_docs,
    clippy::print_stdout,
    clippy::indexing_slicing
)]

use remedy_lua::{IoError, Libs, Limits, Lua, Stream, Value};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// `all.lua`'s files, in its order.
const FILES: &[&str] = &[
    "main.lua",
    "gc.lua",
    "db.lua",
    "calls.lua",
    "strings.lua",
    "literals.lua",
    "tpack.lua",
    "attrib.lua",
    "gengc.lua",
    "locals.lua",
    "constructs.lua",
    "code.lua",
    "big.lua",
    "cstack.lua",
    "nextvar.lua",
    "pm.lua",
    "utf8.lua",
    "api.lua",
    "events.lua",
    "vararg.lua",
    "closure.lua",
    "coroutine.lua",
    "goto.lua",
    "errors.lua",
    "math.lua",
    "sort.lua",
    "bitwise.lua",
    "verybig.lua",
    "files.lua",
];

/// Not runnable in an embedded sandbox, and why.
fn not_applicable(f: &str) -> Option<&'static str> {
    match f {
        "main.lua" => Some("drives the standalone `lua` executable (CLI only)"),
        "api.lua" => Some("needs the C test library `T` (ltests.c); there is no C API"),
        _ => None,
    }
}

const PRELUDE: &str = r#"
_soft = true
_port = true
local __read = __puc_read
__puc_read = nil
function dofile(n, ...)
  local src = assert(__read(n))
  local f = assert(load(src, "@" .. n))
  return f(...)
end
function loadfile(n, mode, env)
  local src, err = __read(n)
  if not src then return nil, err end
  if env ~= nil then return load(src, "@" .. n, mode, env) end
  return load(src, "@" .. n, mode)
end
"#;

const SOFT: &str = r##"
__puc_asserts, __puc_fails, __puc_lines = 0, 0, {}
local rawassert, select, error = assert, select, error
local getinfo = debug and debug.getinfo
local file = __puc_file
function assert(v, ...)
  local here = getinfo and getinfo(2, "S")
  if here and here.source ~= file then return rawassert(v, ...) end
  __puc_asserts = __puc_asserts + 1
  if not v then
    __puc_fails = __puc_fails + 1
    local line = getinfo and getinfo(2, "Sl")
    if line and #__puc_lines < 20 then
      __puc_lines[#__puc_lines + 1] = line.short_src .. ":" .. line.currentline
    end
    if select("#", ...) == 0 then return v, "assertion failed!" end
  end
  return v, ...
end
"##;

/// A real file in the scratch directory, for `io.open`.
struct RealFile(std::fs::File);

fn ioerr(e: &std::io::Error) -> IoError {
    let code = i64::from(e.raw_os_error().unwrap_or(0));
    IoError::new(e.to_string(), code)
}

impl Stream for RealFile {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, IoError> {
        self.0.read(buf).map_err(|e| ioerr(&e))
    }
    fn write(&mut self, data: &[u8]) -> Result<(), IoError> {
        self.0.write_all(data).map_err(|e| ioerr(&e))
    }
    fn flush(&mut self) -> Result<(), IoError> {
        self.0.flush().map_err(|e| ioerr(&e))
    }
    fn seek(&mut self, pos: std::io::SeekFrom) -> Result<u64, IoError> {
        self.0.seek(pos).map_err(|e| ioerr(&e))
    }
}

struct Outcome {
    ok: bool,
    error: String,
    secs: f64,
    last_section: String,
    asserts: i64,
    fails: i64,
    fail_lines: Vec<String>,
}

fn run_file(dir: &Path, file: &str, soft: bool, time_limit: u64) -> Outcome {
    let limits = Limits::default()
        .fuel(u64::MAX / 4)
        .memory(2 << 30)
        // A depth cap: an error raised N frames deep costs O(N) (charged) here and O(1) in C;
        // RemedyLua does not cap nested protected calls at C Lua's 200 C levels (memory
        // bounds them), so without a depth cap `calls.lua`'s pcall/xpcall recursion runs
        // for as long as 2 GiB allows.
        .call_depth(2_000)
        .native_depth(200)
        .stack_bytes(16 << 20)
        .output(64 << 20)
        .hash_seed(0x5EED);
    let libs = Libs::ALL | Libs::DEBUG_INFO | Libs::REQUIRE | Libs::ENV | Libs::IO;
    let mut lua = Lua::new(limits, libs);
    let out = Arc::new(Mutex::new(String::new()));
    {
        let out = Arc::clone(&out);
        lua.set_print(move |s| out.lock().unwrap().push_str(s));
    }
    let start = Instant::now();
    let clock: remedy_lua::Clock = Arc::new(move || start.elapsed());
    lua.set_time_limit(Some((clock, Duration::from_secs(time_limit))));
    let scratch = std::env::temp_dir().join(format!("puc-suite-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&scratch);
    {
        let scratch = scratch.clone();
        let dir = dir.to_path_buf();
        lua.set_file_opener(Some(move |name: &str, mode: &str| -> Result<Box<dyn Stream>, IoError> {
            // Relative names are the test dir (read) or scratch (anything else).
            let p = Path::new(name);
            let p: PathBuf = if p.is_absolute() {
                p.to_path_buf()
            } else if mode.starts_with('r') && dir.join(p).exists() {
                dir.join(p)
            } else {
                scratch.join(p)
            };
            let mut o = std::fs::OpenOptions::new();
            let plus = mode.contains('+');
            match mode.as_bytes().first() {
                Some(b'w') => o.write(true).create(true).truncate(true).read(plus),
                Some(b'a') => o.append(true).create(true).read(plus),
                _ => o.read(true).write(plus),
            };
            let f = o.open(&p).map_err(|e| {
                IoError::new(format!("{name}: {e}"), i64::from(e.raw_os_error().unwrap_or(0)))
            })?;
            Ok(Box::new(RealFile(f)))
        }));
    }
    {
        let dir = dir.to_path_buf();
        lua.register("__puc_read", move |lua: &mut Lua, a: &[Value]| {
            let name = a.first().and_then(|v| lua.to_string_lossy(*v)).unwrap_or_default();
            match std::fs::read(dir.join(&name)) {
                Ok(bytes) => Ok(vec![lua.create_string(bytes)?]),
                Err(e) => Ok(vec![Value::Nil, lua.create_string(format!("cannot open {name}: {e}"))?]),
            }
        })
        .unwrap();
    }
    lua.set_env("PATH", Some(b"/usr/bin:/bin"));
    lua.exec(PRELUDE, "=prelude").unwrap();
    for m in ["tracegc", "bwcoercion"] {
        if let Ok(code) = std::fs::read(dir.join(format!("{m}.lua"))) {
            lua.add_module(m, code);
        }
    }
    if soft {
        let f = lua.create_string(format!("@{file}")).unwrap();
        lua.set_global("__puc_file", f).unwrap();
        lua.exec(SOFT, "=soft").unwrap();
    }
    let src = std::fs::read(dir.join(file)).unwrap();
    let r = lua.exec(&src, &format!("@{file}"));
    let secs = start.elapsed().as_secs_f64();
    let (ok, error) = match r {
        Ok(_) => (true, String::new()),
        Err(e) => (false, e.message()),
    };
    let text = out.lock().unwrap().clone();
    if !soft && std::env::var_os("PUC_VERBOSE").is_some() {
        println!(
            "---- {file} output ----
{text}---- end {file} ----"
        );
    }
    let last_section =
        text.lines().rev().find(|l| l.trim_start().starts_with("testing")).unwrap_or("").trim().to_owned();
    let int = |lua: &mut Lua, n: &str| match lua.get_global(n) {
        Ok(Value::Int(i)) => i,
        _ => 0,
    };
    let (asserts, fails) =
        if soft { (int(&mut lua, "__puc_asserts"), int(&mut lua, "__puc_fails")) } else { (0, 0) };
    let mut fail_lines = Vec::new();
    if soft && let Ok(Value::Table(t)) = lua.get_global("__puc_lines") {
        for (_, v) in lua.table_pairs(t) {
            if let Some(s) = lua.to_string_lossy(v) {
                fail_lines.push(s);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Outcome { ok, error, secs, last_section, asserts, fails, fail_lines }
}

fn one_line(s: &str) -> String {
    let s = s.replace(['\n', '\r'], " ").replace('|', "\\|");
    if s.len() > 160 {
        format!("{}…", &s[..s.char_indices().nth(160).map_or(s.len(), |(i, _)| i)])
    } else {
        s
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut dir = None;
    let mut md = None;
    let mut only = None;
    let mut time_limit = 300u64;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--md" => md = args.next(),
            "--only" => only = args.next(),
            "--time-limit" => time_limit = args.next().and_then(|s| s.parse().ok()).unwrap_or(300),
            d => dir = Some(PathBuf::from(d)),
        }
    }
    let dir = dir.expect("usage: puc_suite <lua-5.4.7-tests dir> [--md out.md] [--only f.lua]");
    let mut rows = Vec::new();
    let (mut pass, mut ran, mut tot_asserts, mut tot_fails) = (0, 0, 0i64, 0i64);
    for &file in FILES {
        if only.as_deref().is_some_and(|o| o != file) {
            continue;
        }
        if let Some(why) = not_applicable(file) {
            println!("{file:<16} N/A     {why}");
            rows.push(format!("| `{file}` | N/A | – | – | {why} |"));
            continue;
        }
        // A big native stack: library callbacks may nest deeply.
        let d = dir.clone();
        let f = file.to_owned();
        let run = move |soft: bool| {
            let (d, f) = (d.clone(), f.clone());
            std::thread::Builder::new()
                .stack_size(256 << 20)
                .spawn(move || run_file(&d, &f, soft, time_limit))
                .unwrap()
                .join()
        };
        let strict = run(false);
        let soft = run(true);
        ran += 1;
        let (status, detail, secs) = match &strict {
            Ok(o) if o.ok => {
                pass += 1;
                ("PASS".to_owned(), String::new(), o.secs)
            }
            Ok(o) => ("FAIL".to_owned(), one_line(&o.error), o.secs),
            Err(_) => ("PANIC".to_owned(), "the run panicked".to_owned(), 0.0),
        };
        let soft_col = match &soft {
            Ok(o) => {
                tot_asserts += o.asserts;
                tot_fails += o.fails;
                let end =
                    if o.ok { "ran to end".to_owned() } else { format!("stopped: {}", one_line(&o.error)) };
                let lines = if o.fail_lines.is_empty() {
                    String::new()
                } else {
                    format!(" at {}", o.fail_lines.join(", "))
                };
                format!("{}/{} failed{lines}; {end}", o.fails, o.asserts)
            }
            Err(_) => "panicked".to_owned(),
        };
        let section = strict.as_ref().map(|o| o.last_section.clone()).unwrap_or_default();
        println!("{file:<16} {status:<6} {secs:>7.2}s  {detail}\n{:<24}soft: {soft_col}", "");
        rows.push(format!(
            "| `{file}` | {status} | {secs:.2} | {} | {} |",
            one_line(&soft_col),
            if detail.is_empty() {
                String::new()
            } else {
                format!("{} (last section: {})", detail, one_line(&section))
            }
        ));
    }
    let summary = format!(
        "{pass}/{ran} runnable files pass strict; soft mode: {} of {tot_asserts} assertions failed",
        tot_fails
    );
    println!("{summary}");
    if let Some(md) = md {
        let mut s = String::new();
        s.push_str(&format!("{summary}\n\n| File | Strict | Seconds | Soft (asserts failed/run) | First strict failure |\n|---|---|---|---|---|\n"));
        for r in rows {
            s.push_str(&r);
            s.push('\n');
        }
        std::fs::write(md, s).unwrap();
    }
}
