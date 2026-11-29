//! `rlua`: check, run and format RemedyLua (`.rlua`) and Lua (`.lua`) files.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use remedy_lua::{Diagnostic, Error, Libs, Limits, Lua, Severity};

const USAGE: &str = "\
rlua - RemedyLua tools

USAGE:
    rlua check [--format human|json] [--no-color] <files>...
    rlua run [--fuel N] [--memory BYTES] [--time-ms N] [--no-color] <file> [-- args...]
    rlua fmt [--check | --write] <files>...
    rlua --version | --help

check   parse and type-check (annotations in .rlua files); exit 1 on errors
run     run a script under the sandbox limits (standard safe libraries + print)
fmt     re-indent source; prints it, or --write in place, or --check (exit 1 if not formatted)
";

/// Exit code: something to fix (errors, a failed script, unformatted files).
const FOUND: u8 = 1;
/// Exit code: bad usage or a file that cannot be read.
const USAGE_ERR: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => {
            eprint!("{USAGE}");
            return ExitCode::from(USAGE_ERR);
        }
    };
    let r = match cmd {
        "check" => check(rest),
        "run" => run(rest),
        "fmt" => fmt(rest),
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(0)
        }
        "-V" | "--version" => {
            println!("rlua {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        other => Err(format!("unknown command '{other}'")),
    };
    match r {
        Ok(code) => ExitCode::from(code),
        Err(msg) => {
            eprintln!("rlua: {msg}\n\n{USAGE}");
            ExitCode::from(USAGE_ERR)
        }
    }
}

/// Whether to color output: a terminal, and `NO_COLOR` not set.
fn color_default() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))
}

/// Takes the value after a flag.
fn value<'a>(flag: &str, it: &mut impl Iterator<Item = &'a String>) -> Result<&'a str, String> {
    it.next().map(String::as_str).ok_or_else(|| format!("{flag} needs a value"))
}

fn number<T: std::str::FromStr>(flag: &str, v: &str) -> Result<T, String> {
    v.replace('_', "").parse().map_err(|_| format!("{flag}: '{v}' is not a number"))
}

// ---- check ----

fn check(args: &[String]) -> Result<u8, String> {
    let mut json = false;
    let mut color = color_default();
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--format" => match value(a, &mut it)? {
                "json" => json = true,
                "human" => json = false,
                f => return Err(format!("unknown format '{f}' (human or json)")),
            },
            "--format=json" => json = true,
            "--format=human" => json = false,
            "--no-color" => color = false,
            "--color" => color = true,
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option '{f}'")),
            f => files.push(f),
        }
    }
    if files.is_empty() {
        return Err("check needs at least one file".into());
    }
    let mut out = std::io::stdout().lock();
    let (mut errors, mut warnings, mut unreadable) = (0usize, 0usize, false);
    for f in files {
        let src = match read(f) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("rlua: {e}");
                unreadable = true;
                continue;
            }
        };
        for d in remedy_lua::check(&src, f) {
            match d.severity {
                Severity::Error => errors += 1,
                _ => warnings += 1,
            }
            let text = if json {
                format!("{}\n", to_json(&d))
            } else if color {
                format!("{}\n", d.render_color(&src))
            } else {
                format!("{}\n", d.render(&src))
            };
            let _ = out.write_all(text.as_bytes());
        }
    }
    if !json && (errors > 0 || warnings > 0) {
        let plural = |n: usize, w: &str| if n == 1 { format!("{n} {w}") } else { format!("{n} {w}s") };
        let _ = writeln!(out, "{}, {}", plural(errors, "error"), plural(warnings, "warning"));
    }
    Ok(if unreadable {
        USAGE_ERR
    } else if errors > 0 {
        FOUND
    } else {
        0
    })
}

/// One diagnostic as a JSON object (one line).
fn to_json(d: &Diagnostic) -> String {
    let sev = match d.severity {
        Severity::Error => "error",
        _ => "warning",
    };
    let hints: Vec<String> = d.hints.iter().map(|h| json_str(h)).collect();
    format!(
        "{{\"file\":{},\"severity\":\"{sev}\",\"line\":{},\"col\":{},\"end_line\":{},\"end_col\":{},\"message\":{},\"hints\":[{}]}}",
        json_str(&d.chunk),
        d.pos.line,
        d.pos.col,
        d.end.line,
        d.end.col,
        json_str(&d.message),
        hints.join(",")
    )
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

// ---- run ----

fn run(args: &[String]) -> Result<u8, String> {
    let mut limits = Limits::default();
    let mut time = None;
    let mut color = std::env::var_os("NO_COLOR").is_none() && std::io::stderr().is_terminal();
    let mut file = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--fuel" => limits = limits.fuel(number(a, value(a, &mut it)?)?),
            "--memory" => limits = limits.memory(number(a, value(a, &mut it)?)?),
            "--time-ms" => time = Some(Duration::from_millis(number(a, value(a, &mut it)?)?)),
            "--no-color" => color = false,
            "--" => break,
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option '{f}'")),
            f if file.is_none() => file = Some(f),
            f => return Err(format!("run takes one file (got '{f}' too)")),
        }
    }
    let file = file.ok_or("run needs a file")?;
    let src = read(file)?;
    let script_args: Vec<String> = it.cloned().collect();

    let mut lua = Lua::new(limits, Libs::STANDARD);
    lua.set_print(|s| {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(s.as_bytes());
        let _ = o.flush();
    });
    if let Some(t) = time {
        let start = Instant::now();
        lua.set_time_limit(Some((Arc::new(move || start.elapsed()), t)));
    }
    if !script_args.is_empty() {
        // `arg`, as the `lua` command gives it: the script at 0, its arguments from 1.
        let mut s = String::from("arg = {[0] = ");
        s.push_str(&lua_str(file));
        for a in &script_args {
            s.push_str(", ");
            s.push_str(&lua_str(a));
        }
        s.push('}');
        if let Err(e) = lua.exec(s, "=arg") {
            return Err(format!("cannot set arg: {e}"));
        }
    }
    // `@name`, as the `lua` command names a file's chunk: messages read `name:line:`.
    match lua.exec(&src, &format!("@{file}")) {
        Ok(_) => Ok(0),
        Err(Error::Syntax(d)) => {
            // `check` gives the same error with its hints.
            let d = remedy_lua::check(&src, file).into_iter().find(|c| c.message == d.message).unwrap_or(d);
            eprint!("{}", if color { d.render_color(&src) } else { d.render(&src) });
            Ok(FOUND)
        }
        Err(Error::Runtime { message, traceback }) => {
            eprintln!("rlua: {message}");
            if !traceback.is_empty() {
                eprintln!("{traceback}");
            }
            Ok(FOUND)
        }
        Err(e) => {
            eprintln!("rlua: {e}");
            Ok(FOUND)
        }
    }
}

/// `s` as a Lua string literal.
fn lua_str(s: &str) -> String {
    let mut o = String::from("\"");
    for b in s.bytes() {
        match b {
            b'"' | b'\\' => {
                o.push('\\');
                o.push(b as char);
            }
            0x20..=0x7e => o.push(b as char),
            b => o.push_str(&format!("\\{b:03}")),
        }
    }
    o.push('"');
    o
}

// ---- fmt ----

fn fmt(args: &[String]) -> Result<u8, String> {
    let (mut check, mut write) = (false, false);
    let mut files = Vec::new();
    for a in args {
        match a.as_str() {
            "--check" => check = true,
            "--write" | "-w" => write = true,
            f if f.starts_with('-') && f.len() > 1 => return Err(format!("unknown option '{f}'")),
            f => files.push(f),
        }
    }
    if check && write {
        return Err("--check and --write do not go together".into());
    }
    if files.is_empty() {
        return Err("fmt needs at least one file".into());
    }
    let mut code = 0;
    for f in files {
        let bytes = read(f)?;
        let Ok(src) = String::from_utf8(bytes) else {
            eprintln!("rlua: {f}: not UTF-8, left as is");
            code = FOUND;
            continue;
        };
        match remedy_lua::format(&src, f) {
            Err(d) => {
                eprint!("{}", d.render(src.as_bytes()));
                code = FOUND;
            }
            Ok(out) if check => {
                if out != src {
                    println!("{f}: not formatted");
                    code = FOUND;
                }
            }
            Ok(out) if write => {
                if out != src {
                    std::fs::write(f, out).map_err(|e| format!("cannot write {f}: {e}"))?;
                }
            }
            Ok(out) => print!("{out}"),
        }
    }
    Ok(code)
}
