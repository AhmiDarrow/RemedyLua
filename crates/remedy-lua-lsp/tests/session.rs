//! `rlua-lsp` end to end: scripted JSON-RPC sessions over the binary's stdio.
#![allow(clippy::panic, clippy::indexing_slicing, missing_docs)]

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn frame(v: &Value) -> Vec<u8> {
    let body = v.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

/// Runs a session: the messages the server sent, and its exit code.
fn session(msgs: &[Value]) -> (Vec<Value>, Option<i32>) {
    let mut child = match Command::new(env!("CARGO_BIN_EXE_rlua-lsp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => panic!("cannot run rlua-lsp: {e}"),
    };
    if let Some(mut stdin) = child.stdin.take() {
        for m in msgs {
            let _ = stdin.write_all(&frame(m));
        }
    }
    let out = match child.wait_with_output() {
        Ok(o) => o,
        Err(e) => panic!("rlua-lsp: {e}"),
    };
    let mut rest = out.stdout.as_slice();
    let mut replies = Vec::new();
    while !rest.is_empty() {
        let text = String::from_utf8_lossy(rest).into_owned();
        let Some(h) = text.find("\r\n\r\n") else { panic!("bad frame: {text}") };
        let len: usize = text[..h].trim_start_matches("Content-Length: ").parse().unwrap_or(0);
        let body = &rest[h + 4..h + 4 + len];
        replies.push(serde_json::from_slice(body).unwrap_or(Value::Null));
        rest = &rest[h + 4 + len..];
    }
    (replies, out.status.code())
}

fn init() -> Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}})
}

fn end() -> [Value; 2] {
    [json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}), json!({"jsonrpc": "2.0", "method": "exit"})]
}

fn open(uri: &str, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": {"textDocument": {"uri": uri, "languageId": "rlua", "version": 1, "text": text}}})
}

#[test]
fn lifecycle() {
    let (r, code) = session(&[
        init(),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        end()[0].clone(),
        end()[1].clone(),
    ]);
    assert_eq!(code, Some(0));
    assert_eq!(r.len(), 2, "{r:?}");
    assert_eq!(r[0]["id"], 1);
    assert_eq!(r[0]["result"]["capabilities"]["hoverProvider"], true);
    assert_eq!(r[0]["result"]["capabilities"]["textDocumentSync"]["change"], 1);
    assert_eq!(r[1], json!({"jsonrpc": "2.0", "id": 99, "result": null}));
    // `exit` without `shutdown` exits 1; so does the end of input.
    assert_eq!(session(&[init(), end()[1].clone()]).1, Some(1));
    assert_eq!(session(&[init()]).1, Some(1));
}

#[test]
fn diagnostics_on_open_change_close() {
    let uri = "file:///w/a.rlua";
    let [shutdown, exit] = end();
    let (r, code) = session(&[
        init(),
        open(uri, "local n: number = \"5\"\n"),
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": {"uri": uri, "version": 2},
            "contentChanges": [{"text": "local n: number = 5\n"}]}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": {"uri": uri, "version": 3},
            "contentChanges": [{"text": "local function f()\n"}]}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": uri}}}),
        shutdown,
        exit,
    ]);
    assert_eq!(code, Some(0));
    let pubs: Vec<&Value> = r.iter().filter(|m| m["method"] == "textDocument/publishDiagnostics").collect();
    assert_eq!(pubs.len(), 4, "{r:?}");
    let d = &pubs[0]["params"]["diagnostics"][0];
    assert_eq!(pubs[0]["params"]["uri"], uri);
    assert_eq!(d["severity"], 1);
    assert_eq!(d["source"], "rlua");
    assert_eq!(
        d["range"],
        json!({"start": {"line": 0, "character": 18}, "end": {"line": 0, "character": 21}})
    );
    let m = d["message"].as_str().unwrap_or("");
    assert!(
        m.starts_with("local 'n': expected number, got \"5\"\nhelp: convert the string with `tonumber"),
        "{m}"
    );
    assert_eq!(pubs[1]["params"]["diagnostics"], json!([]));
    let syn = pubs[2]["params"]["diagnostics"][0]["message"].as_str().unwrap_or("");
    assert!(
        syn.starts_with(
            "'end' expected (to close 'function' at line 1) near <eof>
help: the 'function' at a.rlua:1"
        ),
        "{syn}"
    );
    assert_eq!(pubs[3]["params"]["diagnostics"], json!([]));
}

#[test]
fn hover_shows_types() {
    let uri = "file:///w/h.rlua";
    let text = "local count: number = 1\nlocal s = `{count}`\nlocal total = count + 1\nprint(total)\n";
    let hover = |id: u32, line: u32, ch: u32| {
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/hover", "params": {
            "textDocument": {"uri": uri}, "position": {"line": line, "character": ch}}})
    };
    let [shutdown, exit] = end();
    let (r, _) = session(&[
        init(),
        open(uri, text),
        hover(10, 0, 8),  // the declaration of `count`
        hover(11, 2, 16), // `count` in an expression
        hover(12, 3, 7),  // `total`, inferred
        hover(13, 0, 0),  // `local`: nothing named
        json!({"jsonrpc": "2.0", "id": 14, "method": "textDocument/definition", "params": {}}),
        shutdown,
        exit,
    ]);
    let by_id = |id: u32| r.iter().find(|m| m["id"] == id).cloned().unwrap_or(Value::Null);
    assert_eq!(by_id(10)["result"]["contents"]["value"], "```rlua\ncount: number\n```", "{r:?}");
    assert_eq!(by_id(11)["result"]["contents"]["value"], "```rlua\ncount: number\n```", "{r:?}");
    let t = by_id(12)["result"]["contents"]["value"].as_str().unwrap_or("").to_owned();
    assert!(t.starts_with("```rlua\ntotal: "), "{r:?}");
    assert_eq!(by_id(13)["result"], Value::Null);
    assert_eq!(by_id(14)["error"]["code"], -32601);
}

#[test]
fn formatting_replaces_the_document() {
    let uri = "file:///w/f.lua";
    let text = "pcall(function()\nprint(\"é\")\nend)\nlocal x = 1";
    let fmt = |id: u32, uri: &str| {
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/formatting", "params": {
            "textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}}})
    };
    let [shutdown, exit] = end();
    let (r, _) = session(&[
        init(),
        open(uri, text),
        fmt(20, uri),
        open("file:///w/ok.lua", "do\n    x()\nend\n"),
        fmt(21, "file:///w/ok.lua"),
        open("file:///w/bad.lua", "do\nx(\n"),
        fmt(22, "file:///w/bad.lua"),
        fmt(23, "file:///w/never-opened.lua"),
        shutdown,
        exit,
    ]);
    let by_id = |id: u32| r.iter().find(|m| m["id"] == id).cloned().unwrap_or(Value::Null);
    assert_eq!(r[0]["result"]["capabilities"]["documentFormattingProvider"], true);
    assert_eq!(
        by_id(20)["result"],
        json!([{
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 3, "character": 11}},
            "newText": "pcall(function()\n    print(\"é\")\nend)\nlocal x = 1",
        }]),
        "{r:?}"
    );
    assert_eq!(by_id(21)["result"], json!([]), "{r:?}");
    assert_eq!(by_id(22)["result"], Value::Null, "{r:?}");
    assert!(by_id(22).get("error").is_none(), "{r:?}");
    assert_eq!(by_id(23)["result"], Value::Null, "{r:?}");
}

/// Requests before `initialize` and after `shutdown` are errors, as the protocol says;
/// notifications before `initialize` are dropped.
#[test]
fn lifecycle_errors() {
    let hover = json!({"jsonrpc": "2.0", "id": 5, "method": "textDocument/hover", "params": {
        "textDocument": {"uri": "file:///w/a.rlua"}, "position": {"line": 0, "character": 0}}});
    let [shutdown, exit] = end();
    let (r, code) = session(&[
        hover.clone(),
        open("file:///w/a.rlua", "local x: number = 's'\n"),
        init(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"capabilities": {}}}),
        shutdown,
        hover,
        exit,
    ]);
    assert_eq!(code, Some(0));
    assert_eq!(r.len(), 5, "{r:?}");
    assert_eq!(r[0]["id"], 5);
    assert_eq!(r[0]["error"]["code"], -32002);
    assert_eq!(r[1]["id"], 1);
    assert!(r[1]["result"]["capabilities"].is_object(), "{r:?}");
    assert_eq!(r[2]["id"], 2);
    assert_eq!(r[2]["error"]["code"], -32600);
    assert_eq!(r[3], json!({"jsonrpc": "2.0", "id": 99, "result": null}));
    assert_eq!(r[4]["id"], 5);
    assert_eq!(r[4]["error"]["code"], -32600);
}
