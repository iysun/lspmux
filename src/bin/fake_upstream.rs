use clap::Parser;
use serde_json::{json, Value};
use tokio::io::BufReader;

use lspmux::rpc::Rpc;
use lspmux::stdio::{read_message, write_message};

#[derive(Parser)]
struct Args {
    #[arg(long)]
    name: String,
    #[arg(long)]
    hover: Option<String>,
    #[arg(long)]
    definition_uri: Option<String>,
    #[arg(long)]
    nav_uri: Option<String>,
    #[arg(long)]
    diag: Option<String>,
    #[arg(long)]
    label: Option<String>,
    /// 补全项用 snippet（insertTextFormat = 2）。用来测 mux 对无 snippet 编辑器的收口。
    #[arg(long)]
    snippet: Option<String>,
    #[arg(long)]
    sort_text: Option<String>,
    #[arg(long)]
    additional_edit: Option<String>,
    #[arg(long)]
    command: Option<String>,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    completion: bool,
    #[arg(long)]
    formatting: bool,
    #[arg(long, default_value_t = 2)]
    sync: i64,
    /// 只拖住补全回应，用来测异步聚合上限。
    #[arg(long, default_value_t = 0)]
    delay_ms: u64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let args = Args::parse();
    let mut stdin = BufReader::new(tokio::io::stdin());
    let mut stdout = tokio::io::stdout();
    loop {
        let Some(msg) = read_message(&mut stdin).await.expect("read") else {
            break;
        };
        if msg.is_request() {
            let id = msg.id().expect("id");
            let method = msg.method().unwrap_or("");
            let params = msg.params();
            let reply = match method {
                "initialize" => Rpc::response_ok(id, initialize_result(&args)),
                "shutdown" => Rpc::response_ok(id, Value::Null),
                "textDocument/hover" => Rpc::response_ok(
                    id,
                    json!({
                        "contents": {
                            "kind": "markdown",
                            "value": args.hover.clone().unwrap_or_else(|| args.name.clone()),
                        }
                    }),
                ),
                "textDocument/definition"
                | "textDocument/typeDefinition"
                | "textDocument/implementation"
                | "textDocument/declaration"
                | "textDocument/references" => {
                    let uri = args
                        .nav_uri
                        .clone()
                        .or_else(|| args.definition_uri.clone())
                        .unwrap_or_else(|| format!("file:///fake/{}", args.name));
                    Rpc::response_ok(
                        id,
                        json!([{
                            "uri": uri,
                            "range": {
                                "start": { "line": 0, "character": 0 },
                                "end": { "line": 0, "character": 1 }
                            }
                        }]),
                    )
                }
                "workspace/executeCommand" => Rpc::response_ok(
                    id,
                    json!({
                        "from": args.name,
                        "command": params.get("command").cloned().unwrap_or(Value::Null)
                    }),
                ),
                "textDocument/signatureHelp" => Rpc::response_ok(
                    id,
                    json!({
                        "signatures": [{
                            "label": format!("{}(x)", args.name),
                            "documentation": args.name,
                            "parameters": []
                        }],
                        "activeSignature": 0,
                        "activeParameter": 0
                    }),
                ),
                "textDocument/documentHighlight" => Rpc::response_ok(
                    id,
                    json!([{
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 5 }
                        }
                    }]),
                ),
                "textDocument/inlayHint" => Rpc::response_ok(
                    id,
                    json!([{
                        "position": { "line": 0, "character": 5 },
                        "label": format!(":{}", args.name),
                        "kind": 1,
                        "paddingLeft": true
                    }]),
                ),
                "textDocument/codeLens" => Rpc::response_ok(
                    id,
                    json!([{
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 5 }
                        },
                        "command": {
                            "title": format!("run {}", args.name),
                            "command": "fake.run"
                        }
                    }]),
                ),
                "textDocument/foldingRange" => {
                    Rpc::response_ok(id, json!([{ "startLine": 0, "endLine": 2 }]))
                }
                "textDocument/semanticTokens/full" => Rpc::response_ok(
                    id,
                    json!({
                        "resultId": "1",
                        "data": [0, 0, 5, 0, 0]
                    }),
                ),
                "textDocument/completion" if args.completion => {
                    if args.delay_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(args.delay_ms)).await;
                    }
                    let label = args.label.clone().unwrap_or_else(|| args.name.clone());
                    let mut item = json!({
                        "label": label,
                        "data": { "from": args.name }
                    });
                    if let Some(sort_text) = &args.sort_text {
                        item["sortText"] = json!(sort_text);
                    }
                    if let Some(text) = &args.additional_edit {
                        item["additionalTextEdits"] = json!([{
                            "range": {
                                "start": { "line": 0, "character": 0 },
                                "end": { "line": 0, "character": 0 }
                            },
                            "newText": text
                        }]);
                    }
                    if let Some(command) = &args.command {
                        item["command"] = json!({ "title": command, "command": command });
                    }
                    if let Some(snippet) = &args.snippet {
                        item["insertTextFormat"] = json!(2);
                        item["insertText"] = json!(snippet);
                        item["textEdit"] = json!({
                            "range": {
                                "start": { "line": 0, "character": 0 },
                                "end": { "line": 0, "character": 0 }
                            },
                            "newText": snippet
                        });
                    }
                    Rpc::response_ok(id, json!({ "isIncomplete": false, "items": [item] }))
                }
                "completionItem/resolve" => {
                    let mut item = params;
                    item["documentation"] = json!(args.name);
                    Rpc::response_ok(id, item)
                }
                "textDocument/formatting" if args.formatting => Rpc::response_ok(
                    id,
                    json!([{
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 0 }
                        },
                        "newText": format!("/* {} */", args.name)
                    }]),
                ),
                "textDocument/documentSymbol" => Rpc::response_ok(
                    id,
                    json!([{
                        "name": args.name,
                        "kind": 5,
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 1, "character": 0 }
                        },
                        "selectionRange": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 1 }
                        }
                    }]),
                ),
                _ => Rpc::response_ok(id, Value::Null),
            };
            write_message(&mut stdout, &reply).await.expect("write");
        } else if msg.method() == Some("textDocument/didOpen") {
            if let Some(diag) = &args.diag {
                let uri = msg
                    .params()
                    .pointer("/textDocument/uri")
                    .cloned()
                    .unwrap_or(json!("file:///fake"));
                write_message(
                    &mut stdout,
                    &Rpc::notify(
                        "textDocument/publishDiagnostics",
                        json!({
                            "uri": uri,
                            "diagnostics": [{
                                "range": {
                                    "start": { "line": 0, "character": 0 },
                                    "end": { "line": 0, "character": 1 }
                                },
                                "message": diag,
                                "severity": 2
                            }]
                        }),
                    ),
                )
                .await
                .expect("diag");
            }
        } else if msg.method() == Some("exit") {
            break;
        }
    }
}

fn initialize_result(args: &Args) -> Value {
    let mut caps = json!({
        "textDocumentSync": { "openClose": true, "change": args.sync },
        "hoverProvider": true,
        "definitionProvider": true,
        "typeDefinitionProvider": true,
        "implementationProvider": true,
        "declarationProvider": true,
        "referencesProvider": true,
        "signatureHelpProvider": { "triggerCharacters": ["(", ","] },
        "documentHighlightProvider": true,
        "inlayHintProvider": { "resolveProvider": false },
        "codeLensProvider": { "resolveProvider": false },
        "foldingRangeProvider": true,
        "semanticTokensProvider": {
            "legend": {
                "tokenTypes": ["function"],
                "tokenModifiers": []
            },
            "full": true
        },
        "documentSymbolProvider": true,
    });
    if args.completion {
        caps["completionProvider"] = json!({ "resolveProvider": true });
    }
    if args.formatting {
        caps["documentFormattingProvider"] = json!(true);
    }
    json!({
        "capabilities": caps,
        "serverInfo": { "name": args.name, "version": "0" }
    })
}
