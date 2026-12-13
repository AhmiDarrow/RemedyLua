//! `rlua` end to end: the binary run on files, its stdout, stderr and exit code.
#![allow(clippy::panic, missing_docs)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn file(name: &str, src: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rlua-cli");
    std::fs::create_dir_all(&dir).ok();
    let p = dir.join(name);
    std::fs::write(&p, src).ok();
    p
}

fn rlua(args: &[&str]) -> Output {
    match Command::new(env!("CARGO_BIN_EXE_rlua")).args(args).env_remove("NO_COLOR").output() {
        Ok(o) => o,
        Err(e) => panic!("cannot run rlua: {e}"),
    }
}

fn s(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn path(p: &std::path::Path) -> &str {
    p.to_str().unwrap_or_default()
}

#[test]
fn check_clean_file_exits_zero() {
    let f = file("ok.rlua", "local x: number = 1\nx += 2\nprint(`x is {x}`)\n");
    let o = rlua(&["check", path(&f)]);
    assert_eq!(o.status.code(), Some(0), "{}", s(&o.stdout));
    assert!(o.stdout.is_empty(), "{}", s(&o.stdout));
}

#[test]
fn check_renders_errors_with_hints() {
    let f = file("bad.rlua", "local count: number = \"5\"\nlocal y: nmber = 3\n");
    let o = rlua(&["check", "--no-color", path(&f)]);
    let out = s(&o.stdout);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("error: local 'count': expected number, got \"5\""), "{out}");
    assert!(out.contains(":1:23\n"), "{out}");
    assert!(out.contains("1 | local count: number = \"5\"\n  |                       ^^^\n"), "{out}");
    assert!(out.contains("= help: convert the string with `tonumber(...)`"), "{out}");
    assert!(out.contains("= help: did you mean `number`?"), "{out}");
    assert!(out.ends_with("2 errors, 0 warnings\n"), "{out}");
    assert!(!out.contains('\x1b'), "{out}");
}

#[test]
fn check_json() {
    let f = file("bad2.rlua", "local s: string = 1\n");
    let o = rlua(&["check", "--format", "json", path(&f)]);
    let out = s(&o.stdout);
    assert_eq!(o.status.code(), Some(1));
    let line = out.lines().next().unwrap_or_default();
    assert!(line.starts_with("{\"file\":\""), "{out}");
    assert!(
        line.ends_with(
            "\"severity\":\"error\",\"line\":1,\"col\":19,\"end_line\":1,\"end_col\":20,\"message\":\"local 's': expected string, got integer\",\"hints\":[\"convert the number with `tostring(...)`, or interpolate it in a backtick string (`{...}`)\"]}"
        ),
        "{out}"
    );
    assert_eq!(out.lines().count(), 1, "{out}");
}

#[test]
fn check_syntax_error_and_missing_file() {
    let f = file("open.lua", "local function f()\n  if x then\nend\n");
    let o = rlua(&["check", "--no-color", path(&f)]);
    let out = s(&o.stdout);
    assert_eq!(o.status.code(), Some(1));
    assert!(out.contains("error: 'end' expected (to close 'function' at line 1) near <eof>"), "{out}");
    assert!(out.contains("needs a matching 'end'"), "{out}");
    let o = rlua(&["check", "no/such/file.rlua"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(s(&o.stderr).contains("cannot read"));
}

#[test]
fn usage_errors() {
    assert_eq!(rlua(&[]).status.code(), Some(2));
    assert_eq!(rlua(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(rlua(&["check"]).status.code(), Some(2));
    assert_eq!(rlua(&["check", "--format", "xml", "a.rlua"]).status.code(), Some(2));
    assert_eq!(rlua(&["run", "--fuel", "lots", "a.lua"]).status.code(), Some(2));
    let v = rlua(&["--version"]);
    assert_eq!(v.status.code(), Some(0));
    assert!(s(&v.stdout).starts_with("rlua 0.4"));
}

#[test]
fn run_prints_and_exits() {
    let f = file("hello.rlua", "local n: number = 2\nn += 1\nprint(`n = {n}`)\nprint(arg and arg[1])\n");
    let o = rlua(&["run", path(&f), "--", "first"]);
    assert_eq!(o.status.code(), Some(0), "{}", s(&o.stderr));
    assert_eq!(s(&o.stdout), "n = 3\nfirst\n");
    let f = file("boom.lua", "error('boom')\n");
    let o = rlua(&["run", path(&f)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(s(&o.stderr).contains("boom.lua:1: boom"), "{}", s(&o.stderr));
}

/// `arg` was set only when arguments were given, and `...` was always empty: `arg[0]`
/// failed without arguments, and `local a = ...` got nothing. Both are as the `lua`
/// command gives them now.
#[test]
fn run_gives_arg_and_varargs() {
    let f = file("args.lua", "print(#arg, arg[0] ~= nil, select('#', ...), ...)\n");
    let o = rlua(&["run", path(&f)]);
    assert_eq!(o.status.code(), Some(0), "{}", s(&o.stderr));
    assert_eq!(s(&o.stdout), "0\ttrue\t0\n");
    let o = rlua(&["run", path(&f), "--", "a b", "", "\"q\""]);
    assert_eq!(o.status.code(), Some(0), "{}", s(&o.stderr));
    assert_eq!(s(&o.stdout), "3\ttrue\t3\ta b\t\t\"q\"\n");
}

#[test]
fn run_limits() {
    let f = file("spin.lua", "while true do end\n");
    let o = rlua(&["run", "--fuel", "100000", path(&f)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(s(&o.stderr).contains("ran too long"), "{}", s(&o.stderr));
    let o = rlua(&["run", "--fuel", "100000000000", "--time-ms", "50", path(&f)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(s(&o.stderr).contains("time limit"), "{}", s(&o.stderr));
    let f = file("hog.lua", "local t = {} for i = 1, 1e8 do t[i] = ('x'):rep(100) .. i end\n");
    let o = rlua(&["run", "--memory", "1000000", path(&f)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(s(&o.stderr).contains("too much memory"), "{}", s(&o.stderr));
}

#[test]
fn run_syntax_error_is_rendered() {
    let f = file("syn.rlua", "local x = = 1\n");
    let o = rlua(&["run", "--no-color", path(&f)]);
    assert_eq!(o.status.code(), Some(1));
    let e = s(&o.stderr);
    assert!(e.starts_with("error: unexpected symbol near '='"), "{e}");
    assert!(e.contains("1 | local x = = 1"), "{e}");
}

#[test]
fn fmt_check_and_write() {
    let src = "if x then\nprint(1)\nend\n";
    let f = file("fmt.lua", src);
    let o = rlua(&["fmt", path(&f)]);
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(s(&o.stdout), "if x then\n    print(1)\nend\n");
    assert_eq!(rlua(&["fmt", "--check", path(&f)]).status.code(), Some(1));
    assert_eq!(rlua(&["fmt", "--write", path(&f)]).status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(&f).unwrap_or_default(), "if x then\n    print(1)\nend\n");
    assert_eq!(rlua(&["fmt", "--check", path(&f)]).status.code(), Some(0));
}

/// A file `fmt` could not read stopped it there: the files after it were left alone.
#[test]
fn fmt_goes_on_past_an_unreadable_file() {
    let f = file("fmt2.lua", "do\nx()\nend\n");
    let o = rlua(&["fmt", "--write", "no/such/file.lua", path(&f)]);
    assert_eq!(o.status.code(), Some(2));
    assert!(s(&o.stderr).contains("cannot read no/such/file.lua"), "{}", s(&o.stderr));
    assert_eq!(std::fs::read_to_string(&f).unwrap_or_default(), "do\n    x()\nend\n");
}
