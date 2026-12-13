//! The formatter: re-indents source by its block structure, keeping every token and
//! comment as written. Lines inside long strings and long comments are left untouched.

use crate::Dialect;
use crate::diag::Diagnostic;
use crate::lexer::{Lexer, Tok, Token};

/// For each line: (starts inside a token or long comment, ends inside one).
///
/// From the tokens' spans (S5C-FRONT-4): scanning the text for quotes again missed a
/// backtick string's raw line breaks, so lines inside one were re-indented and the
/// string changed. Only the gaps between tokens are scanned, for long comments.
fn multiline_spans(src: &[u8], toks: &[Token]) -> Vec<(bool, bool)> {
    // Whether each line break lies inside a token or a long comment.
    let mut inside = Vec::new();
    let at = |i: usize| src.get(i).copied().unwrap_or(0);
    // Marks the line breaks in `a..b` as inside (`b` is past the last byte).
    let mark = |a: usize, b: usize, inside_now: bool, inside: &mut Vec<bool>| {
        for &c in src.get(a..b).unwrap_or_default() {
            if c == b'\n' {
                inside.push(inside_now);
            }
        }
    };
    let mut i = 0;
    for t in toks {
        let (a, b) = (t.span.0.max(i), t.span.1.max(t.span.0).max(i));
        // The gap before the token: blanks and comments.
        while i < a {
            if at(i) == b'-' && at(i + 1) == b'-' {
                let mut j = i + 2;
                if at(j) == b'[' {
                    let mut k = j + 1;
                    while at(k) == b'=' {
                        k += 1;
                    }
                    if at(k) == b'[' {
                        // A long comment: up to its closing bracket of the same level.
                        let level = k - j - 1;
                        let mut end = k + 1;
                        while end < a {
                            if at(end) == b']' {
                                let mut e = end + 1;
                                while at(e) == b'=' {
                                    e += 1;
                                }
                                if e - end - 1 == level && at(e) == b']' {
                                    end = e + 1;
                                    break;
                                }
                            }
                            end += 1;
                        }
                        let end = end.min(a);
                        mark(i, end, true, &mut inside);
                        i = end;
                        continue;
                    }
                }
                while j < a && at(j) != b'\n' {
                    j += 1;
                }
                i = j;
                continue;
            }
            if at(i) == b'\n' {
                inside.push(false);
            }
            i += 1;
        }
        mark(a, b, true, &mut inside);
        i = b;
    }
    mark(i, src.len(), false, &mut inside);
    let mut out = Vec::with_capacity(inside.len() + 1);
    let mut starts = false;
    for ends in inside.iter().copied().chain(std::iter::once(false)) {
        out.push((starts, ends));
        starts = ends;
    }
    out
}

/// Whether a `.rlua` `function` keyword between `prev` and `next` is the type `function`
/// (after `:`, `|` or `->`, or in a type list or alias) rather than a function.
fn function_type(prev: Option<&Tok>, next: Option<&Tok>) -> bool {
    match prev {
        Some(Tok::Colon | Tok::Pipe | Tok::Arrow) => true,
        // `f(a, function() end)` and `x = function() end` are functions; `(T, function)`,
        // `{function}` and `type F = function` are types.
        Some(Tok::Assign | Tok::LParen | Tok::LBrace | Tok::LBracket | Tok::Comma) => {
            !matches!(next, Some(Tok::LParen))
        }
        _ => false,
    }
}

/// What Lua skips between tokens on a line.
const BLANKS: &[char] = &[' ', '\t', '\x0b', '\x0c'];

pub(crate) fn format(source: &str, name: &str, dialect: Dialect) -> Result<String, Diagnostic> {
    // It must parse: formatting broken code would only move the breakage.
    crate::parser::parse_within(source.as_bytes(), name, dialect, crate::parser::host_memory(source.len()))?;
    let toks = Lexer::new(source.as_bytes(), name, dialect).tokens()?;
    let spans = multiline_spans(source.as_bytes(), &toks);
    let lines: Vec<&str> = source.split('\n').collect();
    // Each line's indent level and the level it starts at (lines without tokens: `None`).
    // The blocks a line opens and leaves open indent the lines after it by one level, not
    // one level each: `pcall(function()` indents its body once, and `end)` is back out.
    let mut indent_at: Vec<Option<(usize, usize)>> = vec![None; lines.len() + 1];
    // The open blocks, each with whether it indents.
    let mut open: Vec<bool> = Vec::new();
    let mut level = 0usize;
    // The fewest blocks open on the current line, and whether its first tokens all close.
    let (mut low, mut leading) = (0usize, false);
    let mut line = 0u32;
    let mut prev: Option<&Tok> = None;
    for (i, t) in toks.iter().enumerate() {
        if t.pos.line != line {
            // The innermost block the line before opened and left open indents, so its
            // closing keyword leads its line back out (`end)`, `end, 2)`, `}, mt)`).
            if open.len() > low
                && let Some(f) = open.last_mut()
            {
                *f = true;
                level += 1;
            }
            line = t.pos.line;
            low = open.len();
            leading = true;
            if let Some(l) = indent_at.get_mut(line as usize) {
                *l = Some((level, level));
            }
        }
        let closes =
            matches!(t.tok, Tok::End | Tok::Until | Tok::RBrace | Tok::RParen | Tok::RBracket | Tok::Elseif);
        if closes {
            if open.pop() == Some(true) {
                level -= 1;
            }
            low = low.min(open.len());
        }
        if leading {
            let at = match t.tok {
                _ if closes => Some(level),
                // `else` closes and opens again: its own line one level out.
                Tok::Else => Some(level - usize::from(open.last() == Some(&true))),
                _ => None,
            };
            match (at, indent_at.get_mut(line as usize)) {
                (Some(at), Some(Some((ind, _)))) => *ind = (*ind).min(at),
                (None, _) => leading = false,
                _ => {}
            }
        }
        let opens = match t.tok {
            Tok::Do | Tok::Then | Tok::Repeat | Tok::LBrace | Tok::LParen | Tok::LBracket => true,
            // In `.rlua`, `function` is also a type (`local f: function = print`), which
            // opens nothing.
            Tok::Function => {
                dialect != Dialect::RemedyLua || !function_type(prev, toks.get(i + 1).map(|n| &n.tok))
            }
            _ => false,
        };
        if opens {
            open.push(false);
        }
        prev = Some(&t.tok);
    }
    // Lines without tokens (comments) take the level the next line of code starts at.
    let mut next_known = 0;
    let mut depth_at = vec![0usize; indent_at.len()];
    for (d, l) in depth_at.iter_mut().zip(&indent_at).rev() {
        *d = match l {
            Some((ind, start)) => {
                next_known = *start;
                *ind
            }
            None => next_known,
        };
    }
    // The output is bounded like the parse (S6-FRONT-2): four spaces a level on every
    // line made `"do\n" * n .. "end\n" * n` (112 KB at n = 16,000) a 1 GB result.
    let room = crate::parser::host_memory(source.len());
    let mut out = String::with_capacity(source.len());
    for (i, line) in lines.iter().enumerate() {
        let lno = i + 1;
        let (starts_inside, ends_inside) = spans.get(i).copied().unwrap_or((false, false));
        // The `\r` of a `\r\n` goes, unless it is inside a token or another `\r` comes
        // before it (`\r\r\n` is two line breaks, `\r\n` one).
        let line = match line.strip_suffix('\r') {
            Some(l) if !ends_inside && !l.ends_with('\r') => l,
            _ => line,
        };
        if i > 0 {
            out.push('\n');
        }
        if starts_inside {
            out.push_str(line);
            continue;
        }
        // Only blanks (S5C-FRONT-11): a lone `\r` is a line break to Lua, which `str::trim`
        // removed, moving the lines after it up. Nor the blanks that keep a `\r` from the
        // `\n` beside it: `\n\r` and `\r\n` are one line break, not two.
        let mut trimmed = line.trim_start_matches(BLANKS);
        if trimmed.starts_with('\r') {
            trimmed = line;
        }
        if !ends_inside && !trimmed.trim_end_matches(BLANKS).ends_with('\r') {
            trimmed = trimmed.trim_end_matches(BLANKS);
        }
        if trimmed.is_empty() {
            continue;
        }
        let indent = depth_at.get(lno).copied().unwrap_or(0).saturating_mul(4);
        if out.len().saturating_add(indent).saturating_add(trimmed.len()) > room {
            let pos = crate::diag::Pos { line: u32::try_from(lno).unwrap_or(u32::MAX), col: 1 };
            return Err(Diagnostic::error(name, pos, "not enough memory"));
        }
        out.extend(std::iter::repeat_n("    ", indent / 4));
        out.push_str(trimmed);
    }
    Ok(out)
}
