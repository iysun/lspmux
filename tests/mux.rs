use std::time::Duration;

use lspmux::config::{Config, Language, ServerSpec};
use lspmux::rpc::{RequestId, Rpc};
use lspmux::stdio::{read_message, write_message};
use serde_json::{Value, json};
use tokio::io::{BufReader, DuplexStream};

fn fake() -> String {
    env!("CARGO_BIN_EXE_fake_upstream").to_string()
}

fn html_pair() -> Config {
    let fake = fake();
    Config {
        language: vec![Language {
            id: "html".into(),
            servers: vec!["html".into(), "css".into()],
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
async fn initialize_merges_server_names() {
    let mut c = start(html_pair()).await;
    let result = handshake(&mut c).await;
    let name = result["serverInfo"]["name"].as_str().unwrap();
    assert!(name.contains("html"), "{name}");
    assert!(name.contains("css"), "{name}");
    assert_eq!(result["capabilities"]["textDocumentSync"]["change"], 2);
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
    while sources.len() < 2 && tokio::time::Instant::now() < deadline {
        let msg = tokio::time::timeout(Duration::from_secs(2), c.recv())
            .await
            .expect("diag timeout");
        if msg.method() == Some("textDocument/publishDiagnostics") {
            let src = msg.params()["diagnostics"][0]["source"]
                .as_str()
                .unwrap()
                .to_string();
            sources.push(src);
        }
    }
    sources.sort();
    assert_eq!(sources, ["css", "html"]);
}
