//! Diagnostics for people: rustc-style rendering with the source line and an underline,
//! and the hints [`crate::check`] adds to the common mistakes. Presentation only: Lua's
//! own messages (`Diagnostic::lua_message`, `load`'s errors) are unchanged.

use std::fmt::Write as _;

use crate::diag::{Diagnostic, Pos, Severity};

/// Display columns a tab takes.
const TAB: usize = 4;
/// Lines of a long span shown at its start and at its end.
const SPAN_HEAD: u32 = 3;
const SPAN_TAIL: u32 = 2;
/// Display columns of a source line shown at most (a window around the span past this).
const MAX_WIDTH: usize = 120;
/// Columns kept before the span when a long line is cut.
const LEAD: usize = 40;

/// The escapes of one style: (start, end).
#[derive(Clone, Copy)]
struct Style {
    on: &'static str,
    off: &'static str,
}

const PLAIN: Style = Style { on: "", off: "" };

struct Palette {
    error: Style,
    warning: Style,
    bold: Style,
    gutter: Style,
    help: Style,
}

const NO_COLOR: Palette = Palette { error: PLAIN, warning: PLAIN, bold: PLAIN, gutter: PLAIN, help: PLAIN };

const ANSI: Palette = Palette {
    error: Style { on: "\x1b[1;31m", off: "\x1b[0m" },
    warning: Style { on: "\x1b[1;33m", off: "\x1b[0m" },
    bold: Style { on: "\x1b[1m", off: "\x1b[0m" },
    gutter: Style { on: "\x1b[1;34m", off: "\x1b[0m" },
    help: Style { on: "\x1b[1;36m", off: "\x1b[0m" },
};

impl Diagnostic {
    /// The diagnostic as a person reads it, rustc style, without color:
    ///
    /// ```text
    /// error: local 'x': expected number, got "a"
    ///  --> t.rlua:1:7
    ///   |
    /// 1 | local x: number = 'a'
    ///   |       ^
    ///   = help: ...
    /// ```
    ///
    /// `source` is the text the diagnostic is about (lines past its end are left out).
    /// Tabs are expanded, bytes that are not UTF-8 shown as `�`, and very long lines cut
    /// to a window around the span.
    pub fn render(&self, source: &[u8]) -> String {
        render(self, source, &NO_COLOR)
    }

    /// [`Diagnostic::render`] with ANSI color escapes, for a terminal.
    pub fn render_color(&self, source: &[u8]) -> String {
        render(self, source, &ANSI)
    }
}

fn render(d: &Diagnostic, source: &[u8], p: &Palette) -> String {
    let (label, sev) = match d.severity {
        Severity::Error => ("error", p.error),
        _ => ("warning", p.warning),
    };
    let mut out = String::new();
    let _ = writeln!(out, "{}{label}{}{}: {}{}", sev.on, sev.off, p.bold.on, d.message, p.bold.off);

    let lines: Vec<&[u8]> = source.split(|&b| b == b'\n').map(trim_cr).collect();
    let line_count = u32::try_from(lines.len()).unwrap_or(u32::MAX);
    let first = d.pos.line.max(1);
    let last = d.end.line.max(first);
    let shown: Vec<u32> = if last - first < SPAN_HEAD + SPAN_TAIL {
        (first..=last).collect()
    } else {
        (first..first + SPAN_HEAD).chain(last + 1 - SPAN_TAIL..=last).collect()
    };
    let shown: Vec<u32> = shown.into_iter().filter(|&l| l <= line_count).collect();
    let width = shown.last().map_or(1, |l| l.to_string().len());
    let pad = " ".repeat(width);

    let _ = writeln!(out, "{pad}{}-->{} {}:{}:{}", p.gutter.on, p.gutter.off, d.chunk, d.pos.line, d.pos.col);
    if !shown.is_empty() {
        let _ = writeln!(out, "{pad} {}|{}", p.gutter.on, p.gutter.off);
    }
    let mut prev = None;
    for &l in &shown {
        if prev.is_some_and(|p: u32| l > p + 1) {
            let _ = writeln!(out, "{}...{}", p.gutter.on, p.gutter.off);
        }
        prev = Some(l);
        let text = lines.get(l as usize - 1).copied().unwrap_or_default();
        let cells = cells(text);
        // The span's bytes on this line (0-based, end exclusive).
        let a = if l == first { d.pos.col.saturating_sub(1) as usize } else { 0 };
        let b = if l == last {
            let e = d.end.col.saturating_sub(1) as usize;
            if l == first { e.max(a) } else { e }
        } else {
            text.len()
        };
        let (ca, cb) = (column(&cells, a), column(&cells, b));
        let cb = if cb <= ca { ca + 1 } else { cb };
        // The window shown: the whole line, or a cut around the span's start.
        let (w0, w1) = if cells.len() <= MAX_WIDTH {
            (0, cells.len())
        } else {
            let w0 = ca.saturating_sub(LEAD).min(cells.len().saturating_sub(MAX_WIDTH));
            (w0, (w0 + MAX_WIDTH).min(cells.len()))
        };
        let pre = if w0 > 0 { "..." } else { "" };
        let post = if w1 < cells.len() { "..." } else { "" };
        let body: String = cells.get(w0..w1).unwrap_or_default().iter().map(|c| c.0).collect();
        let _ =
            writeln!(out, "{}{:>width$} |{} {pre}{}{post}", p.gutter.on, l, p.gutter.off, body.trim_end());
        // The underline, clipped to the window (a span past the cut points at its edge).
        let ua = ca.clamp(w0, w1);
        let ub = cb.clamp(w0, w1 + 1).max(ua + 1);
        let lead = " ".repeat(ua - w0 + pre.len());
        let marks = "^".repeat(ub - ua);
        let _ = writeln!(out, "{pad} {}|{} {lead}{}{marks}{}", p.gutter.on, p.gutter.off, sev.on, sev.off);
    }
    for h in &d.hints {
        let _ = writeln!(out, "{pad} {}={} {}help{}: {h}", p.gutter.on, p.gutter.off, p.help.on, p.help.off);
    }
    out
}

fn trim_cr(l: &[u8]) -> &[u8] {
    l.strip_suffix(b"\r").unwrap_or(l)
}

/// A line as display cells: each one column, with the byte it starts at.
fn cells(text: &[u8]) -> Vec<(char, usize)> {
    let mut out = Vec::with_capacity(text.len());
    let mut at = 0usize;
    for chunk in text.utf8_chunks() {
        for (i, c) in chunk.valid().char_indices() {
            let b = at + i;
            match c {
                '\t' => out.extend(std::iter::repeat_n((' ', b), TAB)),
                c if c.is_control() => out.push(('\u{FFFD}', b)),
                c => out.push((c, b)),
            }
        }
        at += chunk.valid().len();
        for k in 0..chunk.invalid().len() {
            out.push(('\u{FFFD}', at + k));
        }
        at += chunk.invalid().len();
    }
    out
}

/// The display column of byte `b` (past the end: one column per byte more).
fn column(cells: &[(char, usize)], b: usize) -> usize {
    match cells.iter().position(|&(_, at)| at >= b) {
        Some(i) => i,
        None => {
            let past = cells.last().map_or(b, |&(_, at)| b.saturating_sub(at + 1));
            cells.len() + past.min(1)
        }
    }
}

// ---- hints ----

/// Lua's global functions and libraries, for "did you mean".
const GLOBALS: &[&str] = &[
    "assert",
    "collectgarbage",
    "coroutine",
    "debug",
    "dofile",
    "error",
    "getmetatable",
    "io",
    "ipairs",
    "load",
    "loadfile",
    "math",
    "next",
    "os",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "require",
    "select",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "utf8",
    "xpcall",
];

/// The built-in type names of annotations.
const TYPES: &[&str] = &[
    "any", "nil", "boolean", "number", "integer", "string", "table", "function", "thread", "userdata",
    "never", "unknown",
];

/// Adds hints to `diags` (from `check` on `source`).
pub(crate) fn add_hints(diags: &mut [Diagnostic], source: &[u8]) {
    let mut idents: Option<Vec<String>> = None;
    for d in diags.iter_mut() {
        let hints = hints_for(d, source, &mut idents);
        d.hints.extend(hints);
    }
}

fn hints_for(d: &Diagnostic, source: &[u8], idents: &mut Option<Vec<String>>) -> Vec<String> {
    let m = d.message.as_str();
    let mut out = Vec::new();
    // Type mismatches: `<place>: expected <T>, got <S>`.
    if let Some((_, rest)) = m.split_once(": expected ")
        && let Some((want, got)) = rest.split_once(", got ")
    {
        let is_str = |t: &str| t == "string" || t.starts_with('"');
        let is_num = |t: &str| t == "number" || t == "integer" || t.parse::<f64>().is_ok();
        if (want == "number" || want == "integer") && is_str(got) {
            out.push(
                "convert the string with `tonumber(...)` (it gives nil when the text is not a number)".into(),
            );
        } else if want == "string" && is_num(got) {
            out.push(
                "convert the number with `tostring(...)`, or interpolate it in a backtick string (`{...}`)"
                    .into(),
            );
        } else if want == "integer" && got == "number" {
            out.push("`/` and `^` always give a float: use `//` or `math.floor(...)` for an integer".into());
        } else if got == "nil" && !want.ends_with('?') {
            out.push(format!("if the value may be missing, make the type optional: `{want}?`"));
        }
    }
    if let Some(name) = quoted_after(m, "unknown type '") {
        let mut cands: Vec<String> = TYPES.iter().map(|s| (*s).to_owned()).collect();
        cands.extend(type_names(source));
        if let Some(s) = closest(name, cands.iter().map(String::as_str)) {
            out.push(format!("did you mean `{s}`?"));
        }
    }
    if let Some(name) = quoted_after(m, "no field '") {
        // The fields of the shown record type: `{a: T, b: U}`.
        let shown = m.rsplit_once(" in ").map_or("", |x| x.1);
        let fields = record_fields(shown);
        if let Some(s) = closest(name, fields.iter().map(String::as_str)) {
            out.push(format!("did you mean `{s}`?"));
        }
    }
    for key in ["global '", "local '"] {
        if let Some(name) = quoted_after(m, key) {
            let ids = idents.get_or_insert_with(|| identifiers(source));
            let cands = ids.iter().map(String::as_str).chain(GLOBALS.iter().copied());
            if let Some(s) = closest(name, cands) {
                out.push(format!("did you mean `{s}`?"));
            }
        }
    }
    // Syntax: an unclosed block (C Lua's `'end' expected (to close 'x' at line n)`).
    if let Some(rest) = m.split_once("(to close '").map(|x| x.1)
        && let Some((kw, rest)) = rest.split_once("' at line ")
    {
        let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let closer = m.split('\'').nth(1).unwrap_or("end");
        let line = n.parse::<usize>().ok().and_then(|n| source.split(|&b| b == b'\n').nth(n.wrapping_sub(1)));
        match line {
            Some(l) => out.push(format!(
                "the '{kw}' at {}:{n} (`{}`) needs a matching '{closer}'",
                d.chunk,
                short(String::from_utf8_lossy(trim_cr(l)).trim())
            )),
            None => out.push(format!("the '{kw}' at line {n} needs a matching '{closer}'")),
        }
    } else if m.ends_with("expected near <eof>") || m.ends_with("expected near '<eof>'") {
        out.push("the file ends inside a block or expression: is an `end` or `)` missing?".into());
    }
    if m.contains("unexpected symbol near '+='") || m.contains("near '+='") && d.chunk.ends_with(".lua") {
        out.push("compound assignment (`+=`) is RemedyLua: name the file `.rlua`".into());
    }
    out
}

fn short(s: &str) -> String {
    if s.chars().count() > 60 {
        format!("{}...", s.chars().take(60).collect::<String>())
    } else {
        s.to_owned()
    }
}

/// The text between `key` and the next `'` in `m`.
fn quoted_after<'m>(m: &'m str, key: &str) -> Option<&'m str> {
    let rest = m.split_once(key)?.1;
    Some(rest.split_once('\'')?.0)
}

/// The field names of a record type as shown: `{a: T, b: U}` (top level only).
fn record_fields(shown: &str) -> Vec<String> {
    let Some(inner) = shown.trim().strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let mut parts = Vec::new();
    for (i, c) in inner.char_indices() {
        match c {
            '{' | '(' | '<' | '[' => depth += 1,
            '}' | ')' | '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(inner.get(start..i).unwrap_or(""));
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(inner.get(start..).unwrap_or(""));
    for p in parts {
        if let Some((n, _)) = p.split_once(':') {
            let n = n.trim();
            if is_ident(n) {
                out.push(n.to_owned());
            }
        }
    }
    out
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

/// The identifiers written in `source` (each once; strings and comments included, which
/// only widens the candidates). At most 10,000.
fn identifiers(source: &[u8]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < source.len() && out.len() < 10_000 {
        let c = source.get(i).copied().unwrap_or(0);
        if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while source.get(i).is_some_and(|&c| c.is_ascii_alphanumeric() || c == b'_') {
                i += 1;
            }
            let w = String::from_utf8_lossy(source.get(s..i).unwrap_or_default()).into_owned();
            if w.len() <= 64 && seen.insert(w.clone()) {
                out.push(w);
            }
        } else {
            i += 1;
        }
    }
    out
}

/// The names `type X` defines in `source`.
fn type_names(source: &[u8]) -> Vec<String> {
    let ids: Vec<&[u8]> =
        source.split(|c| !(c.is_ascii_alphanumeric() || *c == b'_')).filter(|w| !w.is_empty()).collect();
    ids.windows(2)
        .filter_map(|w| match w {
            [a, b] if *a == b"type" => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        })
        .take(1000)
        .collect()
}

/// The candidate nearest `name` by edit distance, when near enough to be a typo.
fn closest<'c>(name: &str, cands: impl Iterator<Item = &'c str>) -> Option<&'c str> {
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    let max = match name.chars().count() {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    };
    let mut best: Option<(usize, &str)> = None;
    for c in cands {
        if c == name || c.len() > 64 {
            continue;
        }
        let dist = edit_distance(name, c);
        if dist <= max && best.is_none_or(|(b, _)| dist < b) {
            best = Some((dist, c));
        }
    }
    best.map(|b| b.1)
}

/// Levenshtein distance with adjacent transpositions counted as one edit.
fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let w = b.len() + 1;
    let mut d = vec![0usize; (a.len() + 1) * w];
    let at = |i: usize, j: usize| i * w + j;
    for i in 0..=a.len() {
        if let Some(x) = d.get_mut(at(i, 0)) {
            *x = i;
        }
    }
    for j in 0..=b.len() {
        if let Some(x) = d.get_mut(at(0, j)) {
            *x = j;
        }
    }
    let get = |d: &Vec<usize>, i: usize, j: usize| d.get(at(i, j)).copied().unwrap_or(usize::MAX / 2);
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let (ca, cb) = (a.get(i - 1), b.get(j - 1));
            let cost = usize::from(ca != cb);
            let mut v = (get(&d, i - 1, j) + 1).min(get(&d, i, j - 1) + 1).min(get(&d, i - 1, j - 1) + cost);
            if i > 1 && j > 1 && ca == b.get(j - 2) && a.get(i - 2) == cb {
                v = v.min(get(&d, i - 2, j - 2) + 1);
            }
            if let Some(x) = d.get_mut(at(i, j)) {
                *x = v;
            }
        }
    }
    get(&d, a.len(), b.len())
}

/// The place `pos` as a byte offset in `source`, if it is inside it (for tools).
#[allow(dead_code)]
pub(crate) fn offset(source: &[u8], pos: Pos) -> Option<usize> {
    let mut line = 1u32;
    let mut start = 0usize;
    for (i, &b) in source.iter().enumerate() {
        if line == pos.line {
            break;
        }
        if b == b'\n' {
            line += 1;
            start = i + 1;
        }
    }
    (line == pos.line).then(|| start + pos.col.saturating_sub(1) as usize).filter(|&o| o <= source.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diag(src: &str, name: &str) -> Vec<Diagnostic> {
        crate::check(src.as_bytes(), name)
    }

    #[test]
    fn renders_underline_and_hint() {
        let src = "local count: number = \"5\"\n";
        let d = diag(src, "t.rlua");
        let r = d.first().map(|d| d.render(src.as_bytes())).unwrap_or_default();
        assert!(r.starts_with("error: local 'count': expected number, got \"5\"\n"), "{r}");
        assert!(r.contains(" --> t.rlua:1:"), "{r}");
        assert!(r.contains("1 | local count: number = \"5\""), "{r}");
        assert!(r.contains("^"), "{r}");
        assert!(r.contains("help: convert the string with `tonumber(...)`"), "{r}");
        let c = d.first().map(|d| d.render_color(src.as_bytes())).unwrap_or_default();
        assert!(c.contains("\x1b[1;31merror"), "{c}");
    }

    #[test]
    fn did_you_mean() {
        assert!(closest("nmber", TYPES.iter().copied()) == Some("number"));
        assert!(closest("totl", ["total", "x"].into_iter()) == Some("total"));
        assert!(closest("ab", ["ac"].into_iter()).is_none());
        let d = diag("local y: nmber = 3\n", "t.rlua");
        assert!(d.iter().any(|d| d.hints.iter().any(|h| h == "did you mean `number`?")), "{d:?}");
        let d = diag("local t: {name: string} = {name = 'a'}\nprint(t.nmae)\n", "t.rlua");
        assert!(d.iter().any(|d| d.hints.iter().any(|h| h == "did you mean `name`?")), "{d:?}");
    }

    #[test]
    fn missing_end_points_at_opener() {
        let src = "local function f()\n  if true then\n    print(1)\nend\n";
        let d = diag(src, "t.lua");
        let h = d.first().map(|d| d.hints.join("\n")).unwrap_or_default();
        assert!(h.contains("'function' at t.lua:1 (`local function f()`) needs a matching 'end'"), "{d:?}");
    }

    #[test]
    fn odd_input_never_panics() {
        let long = format!("local x: number = {}'a'\n", "1 + ".repeat(200));
        let srcs: Vec<Vec<u8>> = vec![
            b"\tlocal\tx: number = 'a'".to_vec(),
            b"local x: number = '\xff\xfe'\r\n".to_vec(),
            long.into_bytes(),
            Vec::new(),
        ];
        for s in &srcs {
            for d in crate::check(s, "t.rlua") {
                let r = d.render(s);
                assert!(r.contains("-->"), "{r}");
            }
        }
        // Positions past the text, and spans over many lines.
        let mut d = Diagnostic::error("x.rlua", Pos { line: 9, col: 99 }, "m");
        assert!(d.render(b"a\nb").contains("x.rlua:9:99"));
        d = Diagnostic::error("x.rlua", Pos { line: 1, col: 3 }, "m").to(Pos { line: 8, col: 2 });
        let src = b"a\tbc\n2\n3\n4\n5\n6\n7\n8x\n";
        let r = d.render(src);
        assert!(r.contains("...") && r.contains("8 | 8x"), "{r}");
        d = Diagnostic::error("x.rlua", Pos { line: 1, col: 500 }, "m").to(Pos { line: 1, col: 510 });
        let line = "y".repeat(1000);
        let r = d.render(line.as_bytes());
        assert!(r.contains("...") && r.lines().all(|l| l.len() < 200), "{r}");
    }

    #[test]
    fn tab_alignment() {
        let d = Diagnostic::error("x.rlua", Pos { line: 1, col: 2 }, "m").to(Pos { line: 1, col: 3 });
        let r = d.render(b"\tab");
        assert!(r.contains("1 |     ab\n  |     ^\n"), "{r}");
    }

    #[test]
    fn offsets() {
        assert_eq!(offset(b"ab\ncd", Pos { line: 2, col: 2 }), Some(4));
        assert_eq!(offset(b"ab", Pos { line: 3, col: 1 }), None);
    }
}
