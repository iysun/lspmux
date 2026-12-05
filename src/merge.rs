use serde_json::{json, Value};

use crate::rpc::Rpc;

#[derive(Debug, Clone)]
pub struct PayloadItem {
    pub server: String,
    pub payload: Value,
    pub is_error: bool,
}

pub fn merge_responses(method: &str, items: &[PayloadItem]) -> RpcMerge {
    if items.is_empty() {
        return RpcMerge::ok(empty_result(method));
    }
    if items.iter().all(|i| i.is_error) {
        return RpcMerge::err(items[0].payload.clone());
    }
    let ok: Vec<&PayloadItem> = items
        .iter()
        .filter(|i| !i.is_error && !payload_is_empty(&i.payload))
        .collect();
    if ok.is_empty() {
        let any_ok = items.iter().find(|i| !i.is_error);
        if let Some(item) = any_ok {
            return RpcMerge::ok(item.payload.clone());
        }
        return RpcMerge::ok(empty_result(method));
    }
    if ok.len() == 1 {
        return RpcMerge::ok(ok[0].payload.clone());
    }

    let payload = match method {
        "initialize" => merge_initialize(ok.as_slice()),
        "textDocument/definition"
        | "textDocument/typeDefinition"
        | "textDocument/implementation"
        | "textDocument/declaration"
        | "textDocument/references"
        | "textDocument/documentHighlight" => merge_locations(ok.as_slice()),
        "textDocument/hover" => merge_hovers(ok.as_slice()),
        "textDocument/completion" => merge_completions(ok.as_slice()),
        "textDocument/signatureHelp" => merge_signature_help(ok.as_slice()),
        "textDocument/codeAction"
        | "textDocument/codeLens"
        | "textDocument/inlayHint"
        | "textDocument/foldingRange"
        | "workspace/symbol" => concat_arrays(ok.as_slice()),
        "textDocument/documentSymbol" => first_non_empty_symbols(ok.as_slice()),
        "textDocument/semanticTokens/full" => ok[0].payload.clone(),
        "shutdown" => Value::Null,
        _ => ok[0].payload.clone(),
    };
    RpcMerge::ok(payload)
}

pub struct RpcMerge {
    pub payload: Value,
    pub is_error: bool,
}

impl RpcMerge {
    fn ok(payload: Value) -> Self {
        Self {
            payload,
            is_error: false,
        }
    }
    fn err(payload: Value) -> Self {
        Self {
            payload,
            is_error: true,
        }
    }

    pub fn into_rpc(self, id: crate::rpc::RequestId) -> Rpc {
        if self.is_error {
            Rpc::response_err(id, self.payload)
        } else {
            Rpc::response_ok(id, self.payload)
        }
    }
}

pub fn empty_result(method: &str) -> Value {
    match method {
        "textDocument/codeAction"
        | "textDocument/codeLens"
        | "textDocument/inlayHint"
        | "textDocument/foldingRange"
        | "workspace/symbol"
        | "textDocument/documentSymbol"
        | "textDocument/references"
        | "textDocument/documentHighlight" => json!([]),
        "textDocument/completion" => json!({ "isIncomplete": false, "items": [] }),
        _ => Value::Null,
    }
}

fn payload_is_empty(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => {
            if let Some(items) = o.get("items") {
                items.as_array().is_some_and(Vec::is_empty) && o.get("contents").is_none()
            } else if let Some(contents) = o.get("contents") {
                markup_is_empty(contents)
            } else if let Some(signatures) = o.get("signatures") {
                signatures.as_array().is_none_or(Vec::is_empty)
            } else {
                o.is_empty()
            }
        }
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

fn markup_is_empty(contents: &Value) -> bool {
    match contents {
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o
            .get("value")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty),
        _ => true,
    }
}

fn merge_initialize(items: &[&PayloadItem]) -> Value {
    let mut caps = json!({});
    let mut names = Vec::new();
    let mut versions = Vec::new();
    let mut sync_kinds = Vec::new();
    for item in items {
        if let Some(c) = item.payload.get("capabilities") {
            merge_caps(&mut caps, c);
        }
        if let Some(info) = item.payload.get("serverInfo") {
            if let Some(n) = info.get("name").and_then(Value::as_str) {
                names.push(n.to_string());
            }
            if let Some(v) = info.get("version").and_then(Value::as_str) {
                versions.push(v.to_string());
            }
        }
        sync_kinds.push(sync_kind(&item.payload));
    }
    let chosen = if sync_kinds.contains(&2) { 2 } else { 1 };
    match caps.get_mut("textDocumentSync") {
        Some(Value::Object(map)) => {
            map.insert("change".into(), json!(chosen));
            map.entry("openClose".to_string()).or_insert(json!(true));
        }
        Some(Value::Number(_)) | None => {
            caps["textDocumentSync"] = json!({ "openClose": true, "change": chosen });
        }
        _ => {}
    }
    let mut out = json!({ "capabilities": caps });
    if !names.is_empty() {
        out["serverInfo"] = json!({
            "name": format!("lspmux+{}", names.join("+")),
            "version": versions.join(","),
        });
    } else {
        out["serverInfo"] = json!({
            "name": "lspmux",
            "version": env!("CARGO_PKG_VERSION"),
        });
    }
    out
}

pub fn merge_caps(base: &mut Value, extra: &Value) {
    let Some(obj) = extra.as_object() else {
        return;
    };
    let dest = base.as_object_mut().expect("capabilities object");
    for (k, v) in obj {
        match dest.get(k) {
            None | Some(Value::Null) => {
                dest.insert(k.clone(), v.clone());
            }
            Some(Value::Bool(_)) if v.is_object() => {
                dest.insert(k.clone(), v.clone());
            }
            Some(Value::Object(_)) if v.is_object() && k != "semanticTokensProvider" => {
                merge_caps(dest.get_mut(k).expect("cap"), v);
            }
            _ => {}
        }
    }
}

pub fn sync_kind(init: &Value) -> i64 {
    match init.pointer("/capabilities/textDocumentSync") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(1),
        Some(Value::Object(o)) => o.get("change").and_then(Value::as_i64).unwrap_or(1),
        _ => 1,
    }
}

fn merge_locations(items: &[&PayloadItem]) -> Value {
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for item in items {
        for loc in locations_of(&item.payload) {
            let key = location_key(&loc);
            if !seen.iter().any(|k| k == &key) {
                seen.push(key);
                out.push(loc);
            }
        }
    }
    Value::Array(out)
}

fn locations_of(payload: &Value) -> Vec<Value> {
    match payload {
        Value::Null => Vec::new(),
        Value::Array(a) => a.clone(),
        Value::Object(_) => vec![payload.clone()],
        _ => Vec::new(),
    }
}

fn location_key(v: &Value) -> String {
    let uri = v
        .get("uri")
        .or_else(|| v.get("targetUri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let range = v
        .get("range")
        .or_else(|| v.get("targetSelectionRange"))
        .cloned()
        .unwrap_or(Value::Null);
    format!("{uri}:{range}")
}

fn merge_hovers(items: &[&PayloadItem]) -> Value {
    let mut parts = Vec::new();
    let mut range = None;
    for item in items {
        if range.is_none() {
            range = item.payload.get("range").cloned();
        }
        if let Some(c) = item.payload.get("contents") {
            let text = markup_to_string(c);
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    if parts.is_empty() {
        return Value::Null;
    }
    let mut hover = json!({
        "contents": { "kind": "markdown", "value": parts.join("\n\n---\n\n") }
    });
    if let Some(r) = range {
        hover["range"] = r;
    }
    hover
}

fn markup_to_string(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(markup_to_string)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(o) => o
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

/// 编辑器没声明 snippetSupport 时，把补全里的 snippet 收成纯文本。
/// 接受 CompletionList、CompletionItem 数组，或单个 CompletionItem（resolve）。
pub fn flatten_snippets(payload: &mut Value) {
    if payload.get("items").is_some() {
        if let Some(items) = payload.get_mut("items").and_then(Value::as_array_mut) {
            for item in items {
                flatten_completion_item(item);
            }
        }
        return;
    }
    if let Some(items) = payload.as_array_mut() {
        for item in items {
            flatten_completion_item(item);
        }
        return;
    }
    flatten_completion_item(payload);
}

fn flatten_completion_item(item: &mut Value) {
    if item.get("insertTextFormat").and_then(Value::as_i64) != Some(2) {
        return;
    }
    rewrite_snippet_string(item.get_mut("insertText"));
    rewrite_snippet_string(item.pointer_mut("/textEdit/newText"));
    item["insertTextFormat"] = json!(1);
}

fn rewrite_snippet_string(slot: Option<&mut Value>) {
    let Some(Value::String(text)) = slot else {
        return;
    };
    let stripped = strip_snippet(&text.clone());
    *text = stripped;
}

/// LSP snippet（TextMate）收成插入后的纯文本。
/// `$n` / `${n}` 去掉，`${n:default}` 留下 default，`${n|a,b|}` 取第一项。
pub fn strip_snippet(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '\\' || next == '$' || next == '}' {
                out.push(next);
                i += 2;
                continue;
            }
        }
        if chars[i] == '$' {
            if i + 1 < chars.len() && chars[i + 1].is_ascii_digit() {
                i += 2;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(end) = matching_brace(&chars, i + 1) {
                    let inner: String = chars[i + 2..end].iter().collect();
                    out.push_str(&placeholder_text(&inner));
                    i = end + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn matching_brace(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0;
    let mut i = open;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if chars[i] == '{' {
            depth += 1;
        } else if chars[i] == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn placeholder_text(inner: &str) -> String {
    let rest = inner.trim_start_matches(|c: char| c.is_ascii_digit());
    let had_tabstop = rest.len() != inner.len();
    if !had_tabstop {
        if let Some((_, default)) = inner.split_once(':') {
            return strip_snippet(default);
        }
        return String::new();
    }
    match rest.chars().next() {
        Some(':') => strip_snippet(&rest[1..]),
        Some('|') => {
            let body = rest[1..].strip_suffix('|').unwrap_or(&rest[1..]);
            body.split(',').next().unwrap_or("").to_string()
        }
        _ => String::new(),
    }
}

fn merge_completions(items: &[&PayloadItem]) -> Value {
    let mut all = Vec::new();
    let mut incomplete = false;
    for item in items {
        let (list, inc) = normalize_completion(&item.payload);
        incomplete |= inc;
        all.extend(list);
    }
    // 多上游各自有序；sortText 是唯一能跨上游比较的键。
    all.sort_by(|a, b| completion_sort_key(a).cmp(completion_sort_key(b)));
    json!({ "isIncomplete": incomplete, "items": all })
}

fn completion_sort_key(item: &Value) -> &str {
    item.get("sortText")
        .and_then(Value::as_str)
        .or_else(|| item.get("label").and_then(Value::as_str))
        .unwrap_or("")
}

fn merge_signature_help(items: &[&PayloadItem]) -> Value {
    items
        .iter()
        .find(|item| {
            item.payload
                .get("signatures")
                .and_then(Value::as_array)
                .is_some_and(|signatures| !signatures.is_empty())
        })
        .map(|item| item.payload.clone())
        .unwrap_or(Value::Null)
}

fn normalize_completion(payload: &Value) -> (Vec<Value>, bool) {
    match payload {
        Value::Array(a) => (a.clone(), false),
        Value::Object(o) => (
            o.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            o.get("isIncomplete")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
        _ => (Vec::new(), false),
    }
}

fn concat_arrays(items: &[&PayloadItem]) -> Value {
    let mut all = Vec::new();
    for item in items {
        match &item.payload {
            Value::Array(a) => all.extend(a.clone()),
            Value::Null => {}
            other => all.push(other.clone()),
        }
    }
    Value::Array(all)
}

fn first_non_empty_symbols(items: &[&PayloadItem]) -> Value {
    let mut fallback = None;
    for item in items {
        match &item.payload {
            Value::Array(a) if !a.is_empty() => {
                let hierarchical = a.iter().any(|s| s.get("children").is_some());
                if hierarchical {
                    return item.payload.clone();
                }
                if fallback.is_none() {
                    fallback = Some(item.payload.clone());
                }
            }
            _ => {}
        }
    }
    fallback.unwrap_or_else(|| json!([]))
}

pub fn prefix_progress_token(server: &str, params: &mut Value) {
    match params.get_mut("token") {
        Some(Value::String(s)) => {
            *s = format!("{server}/{s}");
        }
        Some(Value::Number(n)) => {
            params["token"] = json!(format!("{server}/{n}"));
        }
        _ => {
            if let Some(Value::String(s)) = params.pointer_mut("/value/token") {
                *s = format!("{server}/{s}");
            }
        }
    }
}

pub fn split_progress_token(token: &str) -> Option<(&str, &str)> {
    token.split_once('/')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(server: &str, payload: Value) -> PayloadItem {
        PayloadItem {
            server: server.into(),
            payload,
            is_error: false,
        }
    }

    #[test]
    fn definitions_dedup() {
        let loc = json!({"uri": "file:///a.html", "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}}});
        let merged = merge_responses(
            "textDocument/definition",
            &[
                item("html", loc.clone()),
                item("css", loc.clone()),
                item(
                    "ts",
                    json!({"uri": "file:///a.html", "range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 1}}}),
                ),
            ],
        );
        assert_eq!(merged.payload.as_array().unwrap().len(), 2);
    }

    #[test]
    fn strip_snippet_tabstops() {
        assert_eq!(strip_snippet("div>$1</div>"), "div></div>");
        assert_eq!(strip_snippet("${1:Title}"), "Title");
        assert_eq!(strip_snippet("a${1:${2:x}}b"), "axb");
        assert_eq!(strip_snippet("${1|one,two|}"), "one");
        assert_eq!(strip_snippet("cost \\$5"), "cost $5");
        assert_eq!(strip_snippet("plain"), "plain");
    }

    #[test]
    fn flatten_snippet_items_and_resolve() {
        let mut list = json!({
            "isIncomplete": false,
            "items": [{
                "label": "div",
                "insertTextFormat": 2,
                "insertText": "div>$0</div>",
                "textEdit": { "newText": "${1:div}" }
            }, {
                "label": "span",
                "insertText": "span"
            }]
        });
        flatten_snippets(&mut list);
        assert_eq!(list["items"][0]["insertText"], "div></div>");
        assert_eq!(list["items"][0]["textEdit"]["newText"], "div");
        assert_eq!(list["items"][0]["insertTextFormat"], 1);
        assert_eq!(list["items"][1]["insertText"], "span");

        let mut item = json!({"label": "a", "insertTextFormat": 2, "insertText": "a$1"});
        flatten_snippets(&mut item);
        assert_eq!(item["insertText"], "a");
        assert_eq!(item["insertTextFormat"], 1);
    }

    #[test]
    fn completion_concat_or_incomplete() {
        let merged = merge_responses(
            "textDocument/completion",
            &[
                item(
                    "html",
                    json!({"isIncomplete": false, "items": [{"label": "div"}]}),
                ),
                item(
                    "css",
                    json!({"isIncomplete": true, "items": [{"label": "color"}]}),
                ),
            ],
        );
        assert_eq!(merged.payload["isIncomplete"], true);
        assert_eq!(merged.payload["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn completion_sorts_by_sort_text_and_keeps_extra_edits() {
        let range = json!({
            "start": {"line": 0, "character": 0},
            "end": {"line": 0, "character": 0}
        });
        let merged = merge_responses(
            "textDocument/completion",
            &[
                item(
                    "html",
                    json!({"items": [{
                        "label": "B",
                        "sortText": "b",
                        "additionalTextEdits": [{"range": range, "newText": "import b;"}],
                        "command": {"title": "resume", "command": "do.b"}
                    }]}),
                ),
                item("css", json!({"items": [{"label": "A", "sortText": "a"}]})),
                item("ts", json!({"items": [{"label": "alpha"}]})),
            ],
        );
        let labels: Vec<_> = merged.payload["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["A", "alpha", "B"]);
        let b = &merged.payload["items"][2];
        assert_eq!(b["additionalTextEdits"][0]["newText"], "import b;");
        assert_eq!(b["command"]["command"], "do.b");
    }

    #[test]
    fn feature_arrays_concatenate() {
        let merged = merge_responses(
            "textDocument/inlayHint",
            &[
                item(
                    "html",
                    json!([{"position": {"line": 0, "character": 0}, "label": "a"}]),
                ),
                item(
                    "css",
                    json!([{"position": {"line": 1, "character": 0}, "label": "b"}]),
                ),
            ],
        );
        assert_eq!(merged.payload.as_array().unwrap().len(), 2);
    }

    #[test]
    fn signature_help_takes_first_non_empty() {
        let merged = merge_responses(
            "textDocument/signatureHelp",
            &[
                item("html", json!({"signatures": []})),
                item("ts", json!({"signatures": [{"label": "fn(x)"}]})),
            ],
        );
        assert_eq!(merged.payload["signatures"][0]["label"], "fn(x)");
    }

    #[test]
    fn hover_joins_markdown() {
        let merged = merge_responses(
            "textDocument/hover",
            &[
                item(
                    "html",
                    json!({"contents": {"kind": "markdown", "value": "elem"}}),
                ),
                item("css", json!({"contents": "rule"})),
            ],
        );
        let value = merged.payload["contents"]["value"].as_str().unwrap();
        assert!(value.contains("elem"));
        assert!(value.contains("rule"));
    }

    #[test]
    fn all_errors_return_error() {
        let merged = merge_responses(
            "textDocument/hover",
            &[PayloadItem {
                server: "html".into(),
                payload: json!({"code": 1, "message": "nope"}),
                is_error: true,
            }],
        );
        assert!(merged.is_error);
    }
}
