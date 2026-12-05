use std::process::Command;
use std::time::Duration;

use lspmux::config::{Config, Ctags, Language, ServerSpec};
use lspmux::rpc::{RequestId, Rpc};
use lspmux::stdio::{read_message, write_message};
use serde_json::{json, Value};
use tokio::io::{BufReader, DuplexStream};

fn fake() -> String {
    env!("CARGO_BIN_EXE_fake_upstream").to_string()
}

fn html_pair() -> Config {
    let fake = fake();
    Config {
        language: vec![Language {
            id: "html".into(),
            servers: Some(vec!["html".into(), "css".into()]),
            ..Default::default()
        }],
        server: vec![
            ServerSpec {
                name: "html".into(),
                argv: vec![
                    fake.clone(),
                    "--name".into(),
                    "html".into(),
                    "--formatting".into(),
                    "--diag".into(),
                    "bad-html".into(),
                    "--definition-uri".into(),
                    "file:///from/html".into(),
                ],
                initialization: Value::Null,
            },
            ServerSpec {
                name: "css".into(),
                argv: vec![
                    fake,
                    "--name".into(),
                    "css".into(),
                    "--diag".into(),
                    "bad-css".into(),
                    "--definition-uri".into(),
                    "file:///from/css".into(),
                ],
                initialization: Value::Null,
            },
        ],
        ..Default::default()
    }
}

struct Client {
    reader: BufReader<DuplexStream>,
    writer: DuplexStream,
}

impl Client {
    async fn send(&mut self, msg: &Rpc) {
        write_message(&mut self.writer, msg).await.unwrap();
    }

    async fn recv(&mut self) -> Rpc {
        tokio::time::timeout(Duration::from_secs(5), read_message(&mut self.reader))
            .await
            .expect("timeout")
            .unwrap()
            .expect("eof")
    }

    async fn recv_until<F: Fn(&Rpc) -> bool>(&mut self, pred: F) -> Rpc {
        loop {
            let msg = self.recv().await;
            if pred(&msg) {
                return msg;
            }
        }
    }
}

async fn start(config: Config) -> Client {
    let (client_w, mux_r) = tokio::io::duplex(64 * 1024);
    let (mux_w, client_r) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        lspmux::serve::run_with_io(config, BufReader::new(mux_r), mux_w)
            .await
            .unwrap();
    });
    Client {
        reader: BufReader::new(client_r),
        writer: client_w,
    }
}

async fn handshake(client: &mut Client) -> Value {
    client
        .send(&Rpc::request(
            RequestId::Number(1),
            "initialize",
            json!({
                "capabilities": {},
                "processId": null,
                "rootUri": null
            }),
        ))
        .await;
    let init = client
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    client.send(&Rpc::notify("initialized", json!({}))).await;
    client
        .send(&Rpc::notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": "file:///t.html",
                    "languageId": "html",
                    "version": 1,
                    "text": "<style></style>"
                }
            }),
        ))
        .await;
    init.result().cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn editor_config_registers_server() {
    let fake = fake();
    let mut c = start(Config::default()).await;
    c.send(&Rpc::request(
        RequestId::Number(1),
        "initialize",
        json!({
            "capabilities": {},
            "processId": null,
            "rootUri": null,
            "initializationOptions": {
                "config": {
                    "language": [{ "id": "html", "servers": ["html"] }],
                    "server": [{
                        "name": "html",
                        "argv": [fake, "--name", "html", "--definition-uri", "file:///from/editor"]
                    }]
                }
            }
        }),
    ))
    .await;
    c.recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    c.send(&Rpc::notify("initialized", json!({}))).await;
    c.send(&Rpc::notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": "file:///t.html",
                "languageId": "html",
                "version": 1,
                "text": "<x>"
            }
        }),
    ))
    .await;
    c.send(&Rpc::request(
        RequestId::Number(2),
        "textDocument/definition",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "position": { "line": 0, "character": 0 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(2)))
        .await;
    assert_eq!(
        resp.result().unwrap()[0]["uri"].as_str(),
        Some("file:///from/editor")
    );
}

#[tokio::test]
async fn initialize_answers_before_upstreams() {
    let mut c = start(html_pair()).await;
    let result = handshake(&mut c).await;
    assert_eq!(result["serverInfo"]["name"], "lspmux");
    assert_eq!(result["capabilities"]["textDocumentSync"]["change"], 2);
    assert!(result["capabilities"]["completionProvider"].is_object());
    assert!(result["capabilities"]["signatureHelpProvider"].is_object());
}

#[tokio::test]
async fn definitions_merge() {
    let mut c = start(html_pair()).await;
    handshake(&mut c).await;
    c.send(&Rpc::request(
        RequestId::Number(2),
        "textDocument/definition",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "position": { "line": 0, "character": 0 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(2)))
        .await;
    let uris: Vec<_> = resp
        .result()
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(|l| l.get("uri").and_then(Value::as_str))
        .collect();
    assert!(uris.contains(&"file:///from/html"), "{uris:?}");
    assert!(uris.contains(&"file:///from/css"), "{uris:?}");
}

#[tokio::test]
async fn completion_then_resolve_returns_to_origin() {
    let mut c = start(html_pair()).await;
    handshake(&mut c).await;
    c.send(&Rpc::request(
        RequestId::Number(3),
        "textDocument/completion",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "position": { "line": 0, "character": 0 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(3)))
        .await;
    let items = resp.result().unwrap()["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let html_item = items
        .iter()
        .find(|i| i["label"] == "html")
        .cloned()
        .unwrap();
    assert!(html_item["data"]["lspmux"]["id"].is_number());
    c.send(&Rpc::request(
        RequestId::Number(4),
        "completionItem/resolve",
        html_item,
    ))
    .await;
    let resolved = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(4)))
        .await;
    assert_eq!(resolved.result().unwrap()["documentation"], "html");
}

fn snippet_html() -> Config {
    let fake = fake();
    Config {
        language: vec![Language {
            id: "html".into(),
            servers: Some(vec!["html".into()]),
            ..Default::default()
        }],
        server: vec![ServerSpec {
            name: "html".into(),
            argv: vec![
                fake,
                "--name".into(),
                "html".into(),
                "--snippet".into(),
                "div>$1</div>".into(),
            ],
            initialization: Value::Null,
        }],
        ..Default::default()
    }
}

async fn handshake_caps(client: &mut Client, capabilities: Value) {
    client
        .send(&Rpc::request(
            RequestId::Number(1),
            "initialize",
            json!({
                "capabilities": capabilities,
                "processId": null,
                "rootUri": null
            }),
        ))
        .await;
    client
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    client.send(&Rpc::notify("initialized", json!({}))).await;
    client
        .send(&Rpc::notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": "file:///t.html",
                    "languageId": "html",
                    "version": 1,
                    "text": "<"
                }
            }),
        ))
        .await;
}

async fn one_completion(client: &mut Client) -> Value {
    client
        .send(&Rpc::request(
            RequestId::Number(3),
            "textDocument/completion",
            json!({
                "textDocument": { "uri": "file:///t.html" },
                "position": { "line": 0, "character": 1 }
            }),
        ))
        .await;
    let resp = client
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(3)))
        .await;
    resp.result().unwrap()["items"][0].clone()
}

#[tokio::test]
async fn snippets_are_flattened_when_editor_lacks_support() {
    let mut c = start(snippet_html()).await;
    handshake_caps(&mut c, json!({})).await;
    let item = one_completion(&mut c).await;
    assert_eq!(item["insertText"], "div></div>");
    assert_eq!(item["textEdit"]["newText"], "div></div>");
    assert_eq!(item["insertTextFormat"], 1);
}

#[tokio::test]
async fn snippets_pass_through_when_editor_supports_them() {
    let mut c = start(snippet_html()).await;
    handshake_caps(
        &mut c,
        json!({"textDocument": {"completion": {"completionItem": {"snippetSupport": true}}}}),
    )
    .await;
    let item = one_completion(&mut c).await;
    assert_eq!(item["insertText"], "div>$1</div>");
    assert_eq!(item["insertTextFormat"], 2);
}

#[tokio::test]
async fn formatting_goes_to_first_supporting() {
    let mut c = start(html_pair()).await;
    handshake(&mut c).await;
    c.send(&Rpc::request(
        RequestId::Number(5),
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "options": { "tabSize": 2, "insertSpaces": true }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(5)))
        .await;
    let edits = resp.result().unwrap().as_array().unwrap();
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0]["newText"], "/* html */");
}

#[tokio::test]
async fn diagnostics_keep_source_per_upstream() {
    let mut c = start(html_pair()).await;
    handshake(&mut c).await;
    let mut sources = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while sources != ["css", "html"] && tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_secs(2), c.recv())
            .await
            .expect("diag timeout");
        if msg.method() == Some("textDocument/publishDiagnostics") {
            sources = msg.params()["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|d| d["source"].as_str().map(str::to_string))
                .collect();
            sources.sort();
        }
    }
    assert_eq!(sources, ["css", "html"]);
}

fn ctags_available() -> bool {
    Command::new("ctags")
        .arg("--output-format=json")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success() || !o.stdout.is_empty() || !o.stderr.is_empty())
}

#[tokio::test]
async fn tags_only_definition_and_completion() {
    if !ctags_available() {
        eprintln!("skip tags_only_definition_and_completion: no universal-ctags");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("widget.c");
    std::fs::write(&src, "int widget_fn(void) { return 1; }\n").unwrap();
    let uri = format!("file://{}", src.display());
    let root = format!("file://{}", dir.path().display());
    let cfg = Config {
        language: vec![Language {
            id: "c".into(),
            servers: Some(vec![]),
            tags: Some(true),
            ..Default::default()
        }],
        ctags: Ctags {
            enable: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut c = start(cfg).await;
    c.send(&Rpc::request(
        RequestId::Number(1),
        "initialize",
        json!({
            "capabilities": {},
            "processId": null,
            "rootUri": root,
            "initializationOptions": { "autoIndex": true }
        }),
    ))
    .await;
    c.recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    c.send(&Rpc::notify("initialized", json!({}))).await;
    c.send(&Rpc::notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": uri,
                "languageId": "c",
                "version": 1,
                "text": "int widget_fn(void) { return 1; }\n"
            }
        }),
    ))
    .await;
    c.send(&Rpc::request(
        RequestId::Number(2),
        "textDocument/definition",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 6 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(2)))
        .await;
    let arr = resp.result().and_then(Value::as_array).unwrap();
    assert!(!arr.is_empty(), "{resp:?}");
    assert_eq!(arr[0]["range"]["start"]["line"], 0);

    c.send(&Rpc::request(
        RequestId::Number(3),
        "textDocument/completion",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 8 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(3)))
        .await;
    let labels: Vec<_> = resp.result().unwrap()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.iter().any(|l| *l == "widget_fn"), "{labels:?}");
}

#[tokio::test]
async fn tags_index_request_without_autoindex() {
    if !ctags_available() {
        eprintln!("skip tags_index_request_without_autoindex: no universal-ctags");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("widget.c");
    std::fs::write(&src, "int widget_fn(void) { return 1; }\n").unwrap();
    let uri = format!("file://{}", src.display());
    let root = format!("file://{}", dir.path().display());
    let cfg = Config {
        language: vec![Language {
            id: "c".into(),
            servers: Some(vec![]),
            tags: Some(true),
            ..Default::default()
        }],
        ctags: Ctags {
            enable: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut c = start(cfg).await;
    c.send(&Rpc::request(
        RequestId::Number(1),
        "initialize",
        json!({
            "capabilities": {},
            "processId": null,
            "rootUri": root
        }),
    ))
    .await;
    c.recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    c.send(&Rpc::notify("initialized", json!({}))).await;
    c.send(&Rpc::notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": uri,
                "languageId": "c",
                "version": 1,
                "text": "int widget_fn(void) { return 1; }\n"
            }
        }),
    ))
    .await;
    c.send(&Rpc::request(
        RequestId::Number(2),
        "textDocument/definition",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 6 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(2)))
        .await;
    let before = resp.result();
    assert!(
        before.is_none()
            || before == Some(&Value::Null)
            || before
                .and_then(Value::as_array)
                .is_some_and(|a| a.is_empty()),
        "{resp:?}"
    );

    c.send(&Rpc::request(
        RequestId::Number(3),
        "lspmux/index",
        json!({ "uri": uri }),
    ))
    .await;
    let indexed = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(3)))
        .await;
    assert!(indexed.error().is_none(), "{indexed:?}");

    c.send(&Rpc::request(
        RequestId::Number(4),
        "textDocument/definition",
        json!({
            "textDocument": { "uri": uri },
            "position": { "line": 0, "character": 6 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(4)))
        .await;
    let arr = resp.result().and_then(Value::as_array).unwrap();
    assert!(!arr.is_empty(), "{resp:?}");

    let new_text = "int other_fn(void) { return 2; }\n";
    std::fs::write(&src, new_text).unwrap();
    c.send(&Rpc::notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [{ "text": new_text }]
        }),
    ))
    .await;
    c.send(&Rpc::notify(
        "textDocument/didSave",
        json!({ "textDocument": { "uri": uri } }),
    ))
    .await;
    c.send(&Rpc::request(
        RequestId::Number(5),
        "workspace/symbol",
        json!({ "query": "other_fn" }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(5)))
        .await;
    assert!(
        !resp.result().and_then(Value::as_array).unwrap().is_empty(),
        "{resp:?}"
    );
    c.send(&Rpc::request(
        RequestId::Number(6),
        "workspace/symbol",
        json!({ "query": "widget_fn" }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(6)))
        .await;
    assert!(
        resp.result().and_then(Value::as_array).unwrap().is_empty(),
        "{resp:?}"
    );
}

fn fake_formatter() -> String {
    env!("CARGO_BIN_EXE_fake_formatter").to_string()
}

async fn handshake_lang(client: &mut Client, language_id: &str, uri: &str, text: &str) {
    client
        .send(&Rpc::request(
            RequestId::Number(1),
            "initialize",
            json!({
                "capabilities": {},
                "processId": null,
                "rootUri": null
            }),
        ))
        .await;
    client
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(1)))
        .await;
    client.send(&Rpc::notify("initialized", json!({}))).await;
    client
        .send(&Rpc::notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language_id,
                    "version": 1,
                    "text": text
                }
            }),
        ))
        .await;
}

#[tokio::test]
async fn argv_formatter_when_no_lsp() {
    let cfg = Config {
        language: vec![Language {
            id: "shellscript".into(),
            servers: Some(vec![]),
            tags: Some(false),
            format: Some(vec![fake_formatter()]),
        }],
        ..Default::default()
    };
    let mut c = start(cfg).await;
    handshake_lang(&mut c, "shellscript", "file:///t.sh", "messy()\n").await;
    c.send(&Rpc::request(
        RequestId::Number(5),
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": "file:///t.sh" },
            "options": { "tabSize": 2, "insertSpaces": true }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(5)))
        .await;
    let edits = resp.result().unwrap().as_array().unwrap();
    assert_eq!(edits.len(), 1, "{resp:?}");
    assert_eq!(edits[0]["newText"], "tidy()\n");
}

#[tokio::test]
async fn argv_formatter_beats_lsp() {
    let mut cfg = html_pair();
    cfg.language[0].format = Some(vec![fake_formatter()]);
    let mut c = start(cfg).await;
    handshake(&mut c).await;
    c.send(&Rpc::notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": "file:///t.html", "version": 2 },
            "contentChanges": [{ "text": "messy html" }]
        }),
    ))
    .await;
    c.send(&Rpc::request(
        RequestId::Number(5),
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "options": { "tabSize": 2, "insertSpaces": true }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(5)))
        .await;
    let edits = resp.result().unwrap().as_array().unwrap();
    assert_eq!(edits[0]["newText"], "tidy html", "{resp:?}");
}

#[tokio::test]
async fn missing_formatter_returns_error() {
    let cfg = Config {
        language: vec![Language {
            id: "shellscript".into(),
            servers: Some(vec![]),
            tags: Some(false),
            format: Some(vec!["lspmux-no-such-formatter".into()]),
        }],
        ..Default::default()
    };
    let mut c = start(cfg).await;
    handshake_lang(&mut c, "shellscript", "file:///t.sh", "echo\n").await;
    c.send(&Rpc::request(
        RequestId::Number(5),
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": "file:///t.sh" },
            "options": { "tabSize": 2, "insertSpaces": true }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(5)))
        .await;
    assert!(resp.error().is_some(), "{resp:?}");
}

fn named_pair(html_name: &str, css_name: &str, html_args: &[&str], css_args: &[&str]) -> Config {
    let fake = fake();
    let mut html_argv = vec![fake.clone(), "--name".into(), html_name.into()];
    html_argv.extend(html_args.iter().map(|s| (*s).to_string()));
    let mut css_argv = vec![fake, "--name".into(), css_name.into()];
    css_argv.extend(css_args.iter().map(|s| (*s).to_string()));
    Config {
        language: vec![Language {
            id: "html".into(),
            servers: Some(vec![html_name.into(), css_name.into()]),
            ..Default::default()
        }],
        server: vec![
            ServerSpec {
                name: html_name.into(),
                argv: html_argv,
                initialization: Value::Null,
            },
            ServerSpec {
                name: css_name.into(),
                argv: css_argv,
                initialization: Value::Null,
            },
        ],
        ..Default::default()
    }
}

fn item_labels(msg: &Rpc) -> Vec<String> {
    msg.params()["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| {
            item.get("label")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .collect()
}

async fn send_complete(c: &mut Client, tick: i64, prefix: &str, line: u64, character: u64) {
    c.send(&Rpc::notify(
        "lspmux/complete",
        json!({
            "uri": "file:///t.html",
            "position": { "line": line, "character": character },
            "tick": tick,
            "prefix": prefix
        }),
    ))
    .await;
}

#[tokio::test]
async fn async_completion_filters_prefix_and_keeps_snippet() {
    let mut c = start(named_pair("html", "css", &["--snippet", "html($1)"], &[])).await;
    handshake(&mut c).await;
    send_complete(&mut c, 7, "ht", 0, 0).await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/completion"))
        .await;
    assert_eq!(msg.params()["tick"], 7);
    assert_eq!(msg.params()["isIncomplete"], false);
    let labels = item_labels(&msg);
    assert_eq!(labels, vec!["html".to_string()], "{msg:?}");
    let item = &msg.params()["items"][0];
    assert_eq!(item["insertTextFormat"], 2, "{item}");
    assert_eq!(item["insertText"], "html($1)");
}

#[tokio::test]
async fn async_completion_budget_pushes_partial() {
    let mut c = start(named_pair("html", "css", &[], &["--delay-ms", "1500"])).await;
    handshake(&mut c).await;
    send_complete(&mut c, 3, "", 0, 0).await;
    let msg = tokio::time::timeout(
        Duration::from_millis(3000),
        c.recv_until(|m| m.method() == Some("lspmux/completion")),
    )
    .await
    .expect("completion budget");
    assert_eq!(msg.params()["tick"], 3);
    assert_eq!(msg.params()["isIncomplete"], true, "{msg:?}");
    assert_eq!(item_labels(&msg), vec!["html".to_string()], "{msg:?}");
}

#[tokio::test]
async fn async_cancel_does_not_push_tick() {
    let mut c = start(named_pair(
        "html",
        "css",
        &["--delay-ms", "1500"],
        &["--delay-ms", "1500"],
    ))
    .await;
    handshake(&mut c).await;
    send_complete(&mut c, 4, "", 0, 0).await;
    c.send(&Rpc::notify("lspmux/cancel", json!({ "tick": 4 })))
        .await;
    let saw = tokio::time::timeout(Duration::from_millis(700), async {
        loop {
            let msg = c.recv().await;
            if msg.method() == Some("lspmux/completion")
                && msg.params().get("tick").and_then(Value::as_i64) == Some(4)
            {
                return true;
            }
        }
    })
    .await;
    assert!(saw.is_err(), "cancelled tick was pushed: {saw:?}");
}

#[tokio::test]
async fn async_script_position_skips_vscode_css() {
    let mut c = start(named_pair("vscode-html", "vscode-css", &[], &[])).await;
    handshake(&mut c).await;
    let html =
        "<html>\n<script>\n  console.log(hello)\n</script>\n<style>\n  #a{}\n</style>\n</html>\n";
    c.send(&Rpc::notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": "file:///t.html",
                "languageId": "html",
                "version": 2,
                "text": html
            }
        }),
    ))
    .await;
    send_complete(&mut c, 9, "", 2, 4).await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/completion") && m.params()["tick"] == 9)
        .await;
    assert_eq!(
        item_labels(&msg),
        vec!["vscode-html".to_string()],
        "{msg:?}"
    );
}

#[tokio::test]
async fn async_resolve_returns_to_origin() {
    let mut c = start(named_pair("html", "css", &["--command", "do.html"], &[])).await;
    handshake(&mut c).await;
    send_complete(&mut c, 1, "", 0, 0).await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/completion"))
        .await;
    let item = msg.params()["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "html")
        .cloned()
        .unwrap();
    c.send(&Rpc::notify(
        "lspmux/resolve",
        json!({ "tick": 11, "item": item }),
    ))
    .await;
    let resolved = c
        .recv_until(|m| m.method() == Some("lspmux/resolveResult"))
        .await;
    assert_eq!(resolved.params()["tick"], 11);
    assert_eq!(resolved.params()["item"]["documentation"], "html");
    assert_eq!(resolved.params()["item"]["command"]["lspmuxServer"], "html");
}

#[tokio::test]
async fn upstream_capabilities_notification() {
    let mut c = start(html_pair()).await;
    handshake(&mut c).await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/upstreamCapabilities"))
        .await;
    let params = msg.params();
    let languages: Vec<_> = params["languageIds"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(languages, ["html"]);
    assert!(msg.params()["capabilities"].is_object());
}

#[tokio::test]
async fn signature_help_takes_first_non_empty() {
    let mut c = start(snippet_html()).await;
    handshake(&mut c).await;
    c.send(&Rpc::request(
        RequestId::Number(21),
        "textDocument/signatureHelp",
        json!({
            "textDocument": { "uri": "file:///t.html" },
            "position": { "line": 0, "character": 0 }
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(21)))
        .await;
    assert_eq!(resp.result().unwrap()["signatures"][0]["label"], "html(x)");
}

#[tokio::test]
async fn async_references_returns_merged_locations() {
    let mut c = start(named_pair("html", "css", &[], &[])).await;
    handshake(&mut c).await;
    c.send(&Rpc::notify(
        "lspmux/references",
        json!({
            "uri": "file:///t.html",
            "position": { "line": 0, "character": 0 },
            "tick": 12,
            "context": { "includeDeclaration": true }
        }),
    ))
    .await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/referencesResult"))
        .await;
    assert_eq!(msg.params()["tick"], 12);
    let params = msg.params();
    let uris: Vec<_> = params["locations"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|loc| loc["uri"].as_str())
        .collect();
    assert!(uris.contains(&"file:///fake/html"), "{uris:?}");
    assert!(uris.contains(&"file:///fake/css"), "{uris:?}");
}

#[tokio::test]
async fn completion_sorts_and_keeps_extra_edits_over_async_path() {
    let mut c = start(named_pair(
        "html",
        "css",
        &[
            "--sort-text",
            "b",
            "--additional-edit",
            "import b;\n",
            "--command",
            "do.b",
        ],
        &["--sort-text", "a"],
    ))
    .await;
    handshake(&mut c).await;
    send_complete(&mut c, 13, "", 0, 0).await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/completion"))
        .await;
    assert_eq!(
        item_labels(&msg),
        vec!["css".to_string(), "html".to_string()]
    );
    let params = msg.params();
    let html = params["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["label"] == "html")
        .unwrap();
    assert_eq!(html["additionalTextEdits"][0]["newText"], "import b;\n");
    assert_eq!(html["command"]["command"], "do.b");
    assert_eq!(html["command"]["lspmuxServer"], "html");
}

#[tokio::test]
async fn execute_command_uses_completion_origin() {
    let mut c = start(named_pair("html", "css", &[], &[])).await;
    handshake(&mut c).await;
    c.send(&Rpc::request(
        RequestId::Number(22),
        "workspace/executeCommand",
        json!({
            "command": "do.x",
            "lspmuxServer": "css"
        }),
    ))
    .await;
    let resp = c
        .recv_until(|m| m.is_response() && m.id() == Some(RequestId::Number(22)))
        .await;
    assert_eq!(resp.result().unwrap()["from"], "css");
}

#[tokio::test]
async fn async_hover_merges_markup() {
    let mut c = start(named_pair(
        "html",
        "css",
        &["--hover", "from-html"],
        &["--hover", "from-css"],
    ))
    .await;
    handshake(&mut c).await;
    c.send(&Rpc::notify(
        "lspmux/hover",
        json!({
            "uri": "file:///t.html",
            "position": { "line": 0, "character": 0 },
            "tick": 5
        }),
    ))
    .await;
    let msg = c
        .recv_until(|m| m.method() == Some("lspmux/hoverResult"))
        .await;
    let value = msg.params()["contents"]["value"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(value.contains("from-html"), "{value}");
    assert!(value.contains("from-css"), "{value}");
}
