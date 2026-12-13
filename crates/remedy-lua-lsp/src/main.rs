//! `rlua-lsp`: a minimal language server for RemedyLua over stdio (JSON-RPC with
//! `Content-Length` framing). Diagnostics from `remedy_lua::check` on open and change
//! (full sync), hover from `remedy_lua::type_at`, whole-document formatting from
//! `remedy_lua::format`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};

use remedy_lua::{Diagnostic, Pos, Severity};
use serde_json::{Value, json};

/// The largest message accepted (bytes).
const MAX_MESSAGE: usize = 64 << 20;

fn main() {
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let code = serve(&mut input, &mut out);
    std::process::exit(code);
}

/// Serves until `exit` (or the end of input): the process's exit code.
fn serve(input: &mut impl BufRead, out: &mut impl Write) -> i32 {
    let mut server = Server::default();
    loop {
        let msg = match read_message(input) {
            Ok(Some(m)) => m,
            Ok(None) => return 1,
            Err(e) => {
                eprintln!("rlua-lsp: {e}");
                return 1;
            }
        };
        let msg: Value = match serde_json::from_slice(&msg) {
            Ok(v) => v,
            Err(e) => {
                send(
                    out,
                    &json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}}),
                );
                continue;
            }
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        if method == "exit" {
            return if server.shut_down { 0 } else { 1 };
        }
        for reply in server.handle(&msg) {
            send(out, &reply);
        }
    }
}

/// Reads one framed message: `None` at the end of input.
fn read_message(input: &mut impl BufRead) -> Result<Option<Vec<u8>>, String> {
    let mut len = None;
    loop {
        let mut line = String::new();
        let n = input.read_line(&mut line).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if len.is_some() {
                break;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            len = Some(v.trim().parse::<usize>().map_err(|_| format!("bad Content-Length '{}'", v.trim()))?);
        }
    }
    let len = len.unwrap_or(0);
    if len > MAX_MESSAGE {
        return Err(format!("message of {len} bytes is too large"));
    }
    let mut body = vec![0u8; len];
    input.read_exact(&mut body).map_err(|e| format!("read: {e}"))?;
    Ok(Some(body))
}

fn send(out: &mut impl Write, v: &Value) {
    let body = v.to_string();
    let _ = write!(out, "Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = out.flush();
}

#[derive(Default)]
struct Server {
    docs: HashMap<String, String>,
    initialized: bool,
    shut_down: bool,
}

impl Server {
    /// The replies and notifications for one message.
    fn handle(&mut self, msg: &Value) -> Vec<Value> {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id.clone(), "result": result});
        let error = |code: i32, message: String| {
            vec![json!({"jsonrpc": "2.0", "id": id.clone(), "error": {"code": code, "message": message}})]
        };
        // Before `initialize` a request is an error and a notification is dropped; after
        // `shutdown`, every request is an error (the protocol's lifecycle).
        if method != "initialize" && !self.initialized {
            return if id.is_some() { error(-32002, "server not initialized".into()) } else { Vec::new() };
        }
        if self.shut_down && id.is_some() {
            return error(-32600, format!("{method} after shutdown"));
        }
        match method {
            "initialize" if self.initialized => error(-32600, "initialize sent twice".into()),
            "initialize" => {
                self.initialized = true;
                vec![reply(json!({
                    "capabilities": {
                        "textDocumentSync": {"openClose": true, "change": 1},
                        "hoverProvider": true,
                        "documentFormattingProvider": true,
                        "positionEncoding": "utf-16",
                    },
                    "serverInfo": {"name": "rlua-lsp", "version": env!("CARGO_PKG_VERSION")},
                }))]
            }
            "shutdown" => {
                self.shut_down = true;
                vec![reply(Value::Null)]
            }
            "textDocument/didOpen" => {
                let uri = str_at(&params, &["textDocument", "uri"]);
                let text = str_at(&params, &["textDocument", "text"]);
                self.docs.insert(uri.to_owned(), text.to_owned());
                vec![self.publish(uri)]
            }
            "textDocument/didChange" => {
                let uri = str_at(&params, &["textDocument", "uri"]).to_owned();
                // Full sync: the last change holds the whole text.
                let text = params
                    .get("contentChanges")
                    .and_then(Value::as_array)
                    .and_then(|c| c.last())
                    .and_then(|c| c.get("text"))
                    .and_then(Value::as_str);
                match text {
                    Some(t) => {
                        self.docs.insert(uri.clone(), t.to_owned());
                        vec![self.publish(&uri)]
                    }
                    None => Vec::new(),
                }
            }
            "textDocument/didClose" => {
                let uri = str_at(&params, &["textDocument", "uri"]);
                self.docs.remove(uri);
                vec![json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                    "params": {"uri": uri, "diagnostics": []}})]
            }
            "textDocument/hover" => vec![reply(self.hover(&params))],
            "textDocument/formatting" => vec![reply(self.formatting(&params))],
            _ if id.is_some() && !method.is_empty() => error(-32601, format!("method not found: {method}")),
            _ => Vec::new(),
        }
    }

    fn publish(&self, uri: &str) -> Value {
        let text = self.docs.get(uri).map_or("", String::as_str);
        let name = chunk_name(uri);
        let lines = split_lines(text);
        let diags: Vec<Value> =
            remedy_lua::check(text.as_bytes(), &name).iter().map(|d| to_lsp(d, &lines)).collect();
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diags}})
    }

    /// One edit replacing the whole document with its formatted text: none when it is
    /// formatted already, `null` when it does not parse (its diagnostics say why).
    fn formatting(&self, params: &Value) -> Value {
        let uri = str_at(params, &["textDocument", "uri"]);
        let Some(text) = self.docs.get(uri) else { return Value::Null };
        match remedy_lua::format(text, &chunk_name(uri)) {
            Ok(out) if out == *text => json!([]),
            Ok(out) => {
                let last = text.rsplit('\n').next().unwrap_or("");
                let end = json!({"line": text.matches('\n').count(), "character": utf16_len(last)});
                json!([{"range": {"start": {"line": 0, "character": 0}, "end": end}, "newText": out}])
            }
            Err(_) => Value::Null,
        }
    }

    fn hover(&self, params: &Value) -> Value {
        let uri = str_at(params, &["textDocument", "uri"]);
        let Some(text) = self.docs.get(uri) else { return Value::Null };
        let line = params.pointer("/position/line").and_then(Value::as_u64).unwrap_or(0);
        let ch = params.pointer("/position/character").and_then(Value::as_u64).unwrap_or(0);
        let Some(pos) = from_lsp(text, line, ch) else { return Value::Null };
        match remedy_lua::type_at(text.as_bytes(), &chunk_name(uri), pos) {
            Some((name, ty)) => {
                json!({"contents": {"kind": "markdown", "value": format!("```rlua\n{name}: {ty}\n```")}})
            }
            None => Value::Null,
        }
    }
}

fn str_at<'v>(v: &'v Value, path: &[&str]) -> &'v str {
    let mut cur = v;
    for k in path {
        match cur.get(k) {
            Some(n) => cur = n,
            None => return "",
        }
    }
    cur.as_str().unwrap_or("")
}

/// The chunk name for a document: its file name (whose extension picks the dialect).
fn chunk_name(uri: &str) -> String {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    let file = path.rsplit('/').next().unwrap_or(path);
    percent_decode(file)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%'
            && let Some(h) = b.get(i + 1..i + 3)
            && let Ok(h) = std::str::from_utf8(h)
            && let Ok(v) = u8::from_str_radix(h, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The lines of `text`, without their line breaks: split once, so that placing many
/// diagnostics does not walk the text again for each.
fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// Line `n` (from 1), or `""` past the end.
fn line_of<'t>(lines: &[&'t str], n: u32) -> &'t str {
    lines.get((n as usize).wrapping_sub(1)).copied().unwrap_or("")
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// An LSP position (0-based line, UTF-16 character) for byte column `pos` (from 1).
fn to_lsp_pos(lines: &[&str], pos: Pos) -> Value {
    let line = line_of(lines, pos.line);
    let byte = pos.col.saturating_sub(1) as usize;
    // The characters before the byte, then one unit per byte past the line's end.
    let units: usize = line.char_indices().take_while(|&(i, _)| i < byte).map(|(_, c)| c.len_utf16()).sum();
    let past = byte.saturating_sub(line.len());
    json!({"line": pos.line.saturating_sub(1), "character": units + past})
}

/// The byte position for an LSP position, when the line exists.
fn from_lsp(text: &str, line: u64, ch: u64) -> Option<Pos> {
    let n = u32::try_from(line).ok()?.checked_add(1)?;
    let lines = split_lines(text);
    if lines.len() < n as usize {
        return None;
    }
    let l = line_of(&lines, n);
    let mut units = 0u64;
    let mut byte = l.len();
    for (i, c) in l.char_indices() {
        if units >= ch {
            byte = i;
            break;
        }
        units += c.len_utf16() as u64;
    }
    Some(Pos { line: n, col: u32::try_from(byte).ok()?.checked_add(1)? })
}

fn to_lsp(d: &Diagnostic, lines: &[&str]) -> Value {
    let severity = match d.severity {
        Severity::Error => 1,
        _ => 2,
    };
    let mut message = d.message.clone();
    for h in &d.hints {
        message.push_str("\nhelp: ");
        message.push_str(h);
    }
    json!({
        "range": {"start": to_lsp_pos(lines, d.pos), "end": to_lsp_pos(lines, d.end.max(d.pos))},
        "severity": severity,
        "source": "rlua",
        "message": message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_round_trip_utf16() {
        let text = "local s = \"é😀\" x\n";
        // `x` is at byte 19 (0-based): `é` is 2 bytes / 1 unit, `😀` 4 bytes / 2 units.
        let p = Pos { line: 1, col: 20 };
        assert_eq!(to_lsp_pos(&split_lines(text), p), json!({"line": 0, "character": 16}));
        assert_eq!(from_lsp(text, 0, 16), Some(p));
        assert_eq!(from_lsp(text, 5, 0), None);
    }

    #[test]
    fn chunk_names() {
        assert_eq!(chunk_name("file:///c%3A/x/my%20file.rlua"), "my file.rlua");
        assert_eq!(chunk_name("untitled:Untitled-1"), "untitled:Untitled-1");
    }
}
