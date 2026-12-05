use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncWrite};
use tokio::sync::mpsc;

use crate::config::Config;
use crate::document::Document;
use crate::embed::{self, RegionKind};
use crate::merge::{
    empty_result, flatten_snippets, merge_responses, prefix_progress_token, split_progress_token,
    sync_kind, PayloadItem,
};
use crate::route::{cap_enabled, is_doc_sync, route_request, Route};
use crate::rpc::{RequestId, Rpc};
use crate::stdio::{read_message, write_message};
use crate::tags::{self, Index};
use crate::upstream::{self, Spawned, UpstreamEvent};

const INIT_TIMEOUT: Duration = Duration::from_secs(15);
const AGG_TIMEOUT: Duration = Duration::from_millis(3000);
const COMPLETE_BUDGET: Duration = Duration::from_millis(300);

enum Event {
    Editor(Rpc),
    EditorClosed,
    InitTimeout,
    AggTimeout(RequestId),
    FormatDone {
        id: RequestId,
        result: std::result::Result<Value, String>,
    },
    CompleteBudget(RequestId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AsyncKind {
    Complete,
    Hover,
    Definition,
    References,
    TypeDefinition,
    Implementation,
    Declaration,
    Resolve,
}

struct AsyncCall {
    tick: i64,
    kind: AsyncKind,
    prefix: String,
    origin: Option<String>,
}

struct Upstream {
    stdin: mpsc::UnboundedSender<Rpc>,
    caps: Value,
    sync_kind: i64,
    _child: tokio::process::Child,
}

struct Inflight {
    method: String,
    remaining: HashSet<String>,
    parts: Vec<PayloadItem>,
    tags: Option<Value>,
}

struct Session {
    config: Config,
    to_editor: mpsc::UnboundedSender<Rpc>,
    event_tx: mpsc::UnboundedSender<Event>,
    up_tx: mpsc::UnboundedSender<UpstreamEvent>,
    upstreams: HashMap<String, Upstream>,
    ready: bool,
    /// 编辑器自己的 initialize 有没有声明 snippetSupport。
    /// 转给上游时一律声明 true（vscode-html 否则不提供补全）；
    /// 编辑器没声明时，回包前把 snippet 收成纯文本。
    editor_snippets: bool,
    pending_init: HashSet<String>,
    init_params: Value,
    queued: VecDeque<Rpc>,
    documents: HashMap<String, Document>,
    /// uri → 上游名 → 该上游最近一次诊断。同一份 HTML 的 html/css/js 诊断要并成一次推送，
    /// 否则 eglot 只用最后一条，把前面的错误清掉。
    latest_diags: HashMap<String, HashMap<String, Vec<Value>>>,
    inflight: HashMap<RequestId, Inflight>,
    to_client_reqs: HashMap<RequestId, (String, RequestId)>,
    next_remap: i64,
    stash: HashMap<u64, (String, Value)>,
    next_stash: u64,
    commands: HashMap<String, String>,
    index: Option<Index>,
    auto_index: bool,
    next_async: i64,
    async_calls: HashMap<RequestId, AsyncCall>,
    /// 当前补全的内部请求 id。新 tick 到来时取消它。
    active_complete: Option<RequestId>,
}

pub async fn run(config: Config) -> Result<()> {
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    run_with_io(config, stdin, stdout).await
}

pub async fn run_with_io<R, W>(config: Config, mut reader: R, mut writer: W) -> Result<()>
where
    R: AsyncBufRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();
    let (to_editor, mut editor_out) = mpsc::unbounded_channel::<Rpc>();
    let (up_tx, mut up_rx) = mpsc::unbounded_channel::<UpstreamEvent>();

    tokio::spawn(async move {
        while let Some(msg) = editor_out.recv().await {
            if let Err(err) = write_message(&mut writer, &msg).await {
                tracing::error!(%err, "writing to editor");
                break;
            }
        }
    });

    let editor_events = event_tx.clone();
    tokio::spawn(async move {
        loop {
            match read_message(&mut reader).await {
                Ok(Some(msg)) => {
                    if editor_events.send(Event::Editor(msg)).is_err() {
                        break;
                    }
                }
                Ok(None) => {
                    let _ = editor_events.send(Event::EditorClosed);
                    break;
                }
                Err(err) => {
                    tracing::error!(%err, "reading from editor");
                    let _ = editor_events.send(Event::EditorClosed);
                    break;
                }
            }
        }
    });

    let mut session = Session {
        config,
        to_editor,
        event_tx,
        up_tx,
        upstreams: HashMap::new(),
        ready: false,
        editor_snippets: false,
        pending_init: HashSet::new(),
        init_params: json!({}),
        queued: VecDeque::new(),
        documents: HashMap::new(),
        latest_diags: HashMap::new(),
        inflight: HashMap::new(),
        to_client_reqs: HashMap::new(),
        next_remap: 1,
        stash: HashMap::new(),
        next_stash: 1,
        commands: HashMap::new(),
        index: None,
        auto_index: false,
        next_async: 1,
        async_calls: HashMap::new(),
        active_complete: None,
    };

    loop {
        tokio::select! {
            ev = event_rx.recv() => {
                match ev {
                    None | Some(Event::EditorClosed) => {
                        session.kill_all();
                        break;
                    }
                    Some(Event::Editor(msg)) => session.on_editor(msg),
                    Some(Event::InitTimeout) => session.on_init_timeout(),
                    Some(Event::AggTimeout(id)) => session.on_agg_timeout(id),
                    Some(Event::CompleteBudget(id)) => session.on_complete_budget(id),
                    Some(Event::FormatDone { id, result }) => session.on_format_done(id, result),
                }
            }
            up = up_rx.recv() => {
                match up {
                    None => {}
                    Some(UpstreamEvent::Closed { name }) => {
                        tracing::warn!(server = %name, "upstream closed");
                        session.on_upstream_closed(&name);
                    }
                    Some(UpstreamEvent::Message { name, msg }) => {
                        session.on_upstream(&name, msg);
                    }
                }
            }
        }
    }
    Ok(())
}

impl Session {
    fn on_editor(&mut self, msg: Rpc) {
        if msg.method() != Some("initialize") {
            if !self.ready {
                self.queued.push_back(msg);
                return;
            }
            if let Some(lang) = self.language_of(&msg) {
                self.start_language(&lang);
            }
            if !self.pending_init.is_empty() {
                self.queued.push_back(msg);
                return;
            }
        }
        if msg.is_request() {
            let id = msg.id().expect("request id");
            let method = msg.method().unwrap_or("").to_string();
            self.on_editor_request(id, method, msg.params());
        } else if msg.is_notification() {
            self.on_editor_notification(msg.method().unwrap_or(""), msg.params());
        } else if msg.is_response() {
            if let Some(id) = msg.id() {
                self.on_editor_response(id, msg);
            }
        }
    }

    fn on_editor_request(&mut self, id: RequestId, method: String, mut params: Value) {
        tracing::debug!(%method, %id, "editor request");
        match method.as_str() {
            "initialize" => {
                self.begin_initialize(id, params);
                return;
            }
            "shutdown" => {
                let names: Vec<_> = self.upstreams.keys().cloned().collect();
                if names.is_empty() {
                    self.to_editor.send(Rpc::response_ok(id, Value::Null)).ok();
                } else {
                    self.dispatch(id, method, params, names, None);
                }
                return;
            }
            "completionItem/resolve" | "codeAction/resolve" => {
                if let Some((server, orig)) = self.take_stash(&params) {
                    if !orig.is_null() {
                        params["data"] = orig;
                    } else {
                        params.as_object_mut().map(|o| o.remove("data"));
                    }
                    strip_editor_marker(&mut params);
                    self.dispatch(id, method, params, vec![server], None);
                    return;
                }
            }
            "workspace/executeCommand" => {
                let origin = params
                    .get("lspmuxServer")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(obj) = params.as_object_mut() {
                    obj.remove("lspmuxServer");
                }
                if let Some(server) = origin {
                    if self.upstreams.contains_key(&server) {
                        self.dispatch(id, method, params, vec![server], None);
                        return;
                    }
                }
                if let Some(cmd) = params.get("command").and_then(Value::as_str) {
                    if let Some(server) = self.commands.get(cmd).cloned() {
                        self.dispatch(id, method, params, vec![server], None);
                        return;
                    }
                }
            }
            "lspmux/index" => {
                self.on_index_request(id, &params);
                return;
            }
            _ => {}
        }
        if matches!(
            method.as_str(),
            "textDocument/formatting" | "textDocument/rangeFormatting"
        ) && self.try_argv_format(id.clone(), &params)
        {
            return;
        }
        let tags = self.tags_result(&method, &params);
        let names = self.route_names(&method, &params);
        if names.is_empty() {
            if let Some(tags) = tags {
                self.reply_merged(id, &method, &[], Some(&tags));
            } else {
                self.to_editor
                    .send(Rpc::response_ok(id, empty_result(&method)))
                    .ok();
            }
            return;
        }
        self.dispatch(id, method, params, names, tags);
    }

    fn on_editor_notification(&mut self, method: &str, params: Value) {
        tracing::debug!(method, "editor note");
        match method {
            "exit" => {
                for name in self.upstreams.keys().cloned().collect::<Vec<_>>() {
                    self.send_up(&name, Rpc::notify("exit", Value::Null));
                }
                self.kill_all();
            }
            "initialized" => {}
            "$/cancelRequest" => {
                if let Some(id) = params.get("id").and_then(RequestId::from_value) {
                    self.cancel_inflight(&id);
                }
            }
            "lspmux/complete" => self.on_async_complete(params),
            "lspmux/cancel" => self.on_async_cancel(params),
            "lspmux/hover" => self.on_async_nav(AsyncKind::Hover, "textDocument/hover", params),
            "lspmux/definition" => {
                self.on_async_nav(AsyncKind::Definition, "textDocument/definition", params);
            }
            "lspmux/references" => {
                self.on_async_nav(AsyncKind::References, "textDocument/references", params);
            }
            "lspmux/typeDefinition" => {
                self.on_async_nav(
                    AsyncKind::TypeDefinition,
                    "textDocument/typeDefinition",
                    params,
                );
            }
            "lspmux/implementation" => {
                self.on_async_nav(
                    AsyncKind::Implementation,
                    "textDocument/implementation",
                    params,
                );
            }
            "lspmux/declaration" => {
                self.on_async_nav(AsyncKind::Declaration, "textDocument/declaration", params);
            }
            "lspmux/resolve" => self.on_async_resolve(params),
            "window/workDoneProgress/cancel" => {
                if let Some(token) = params.get("token").and_then(Value::as_str) {
                    if let Some((server, rest)) = split_progress_token(token) {
                        let mut p = params.clone();
                        p["token"] = json!(rest);
                        self.send_up(server, Rpc::notify(method, p));
                    }
                }
            }
            m if is_doc_sync(m) => self.on_doc_sync(m, params),
            _ => {
                for name in self.upstreams.keys().cloned().collect::<Vec<_>>() {
                    self.send_up(&name, Rpc::notify(method, params.clone()));
                }
            }
        }
    }

    fn on_doc_sync(&mut self, method: &str, params: Value) {
        match method {
            "textDocument/didOpen" => {
                if let Some(doc) = Document::open(&params) {
                    let lang = doc.language_id.clone();
                    let uri = doc.uri.clone();
                    if self.config.tags_enabled_for(&lang) {
                        if let Some(path) = tags::uri_to_path(&uri) {
                            if let Some(idx) = &mut self.index {
                                if self.auto_index {
                                    idx.ensure_file(&path);
                                } else {
                                    idx.hydrate_file(&path);
                                }
                            }
                        }
                    }
                    self.documents.insert(uri.clone(), doc);
                    self.fanout_doc(method, &params, &lang, Some(&uri));
                }
            }
            "textDocument/didChange" => {
                if let Some(uri) = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                {
                    if let Some(doc) = self.documents.get_mut(&uri) {
                        doc.apply_did_change(&params);
                    }
                    let lang = self
                        .documents
                        .get(&uri)
                        .map(|d| d.language_id.clone())
                        .unwrap_or_default();
                    self.fanout_doc(method, &params, &lang, Some(&uri));
                }
            }
            "textDocument/didClose" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let lang = uri
                    .as_deref()
                    .and_then(|u| self.documents.get(u).map(|d| d.language_id.clone()))
                    .unwrap_or_default();
                if let Some(u) = &uri {
                    self.documents.remove(u);
                    self.latest_diags.remove(u);
                }
                self.fanout_doc(method, &params, &lang, uri.as_deref());
            }
            "textDocument/didSave" => {
                if let Some(text) = params.get("text").and_then(Value::as_str) {
                    if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) {
                        if let Some(doc) = self.documents.get_mut(uri) {
                            doc.text = text.to_string();
                        }
                    }
                }
                let uri = params.pointer("/textDocument/uri").and_then(Value::as_str);
                let lang = uri
                    .and_then(|u| self.documents.get(u).map(|d| d.language_id.clone()))
                    .unwrap_or_default();
                if self.config.tags_enabled_for(&lang) {
                    if let Some(path) = uri.and_then(tags::uri_to_path) {
                        if let Some(idx) = &mut self.index {
                            idx.refresh_file(&path);
                        }
                    }
                }
                self.fanout_doc(method, &params, &lang, uri);
            }
            _ => {}
        }
    }

    fn fanout_doc(&self, method: &str, params: &Value, language_id: &str, uri: Option<&str>) {
        let names: Vec<String> = self
            .config
            .servers_for(language_id)
            .iter()
            .map(|s| s.name.clone())
            .filter(|n| self.upstreams.contains_key(n))
            .collect();
        for name in names {
            let mut p = params.clone();
            if let Some((lang, text)) = self.embedded_view(&name, language_id, uri) {
                rewrite_embedded(method, &mut p, &lang, &text);
            } else if method == "textDocument/didChange" {
                if let Some(up) = self.upstreams.get(&name) {
                    if up.sync_kind != 2 {
                        if let Some(uri) = uri {
                            if let Some(doc) = self.documents.get(uri) {
                                p = json!({
                                    "textDocument": {
                                        "uri": doc.uri,
                                        "version": doc.version,
                                    },
                                    "contentChanges": [{ "text": doc.text }],
                                });
                            }
                        }
                    }
                }
            }
            self.send_up(&name, Rpc::notify(method, p));
        }
    }

    /// HTML 打开时，css / typescript 收到的是切出来的文档，语言编号也改掉。
    /// 区域外是空格，行列号和编辑器里的 HTML 一致。
    fn embedded_view(
        &self,
        server: &str,
        language_id: &str,
        uri: Option<&str>,
    ) -> Option<(String, String)> {
        if language_id != "html" {
            return None;
        }
        let kind = match server {
            "vscode-css" => RegionKind::Css,
            "typescript" => RegionKind::Javascript,
            _ => return None,
        };
        let doc = self.documents.get(uri?)?;
        let lang = match kind {
            RegionKind::Css => "css",
            RegionKind::Javascript => "javascript",
            RegionKind::Html => "html",
        };
        Some((lang.to_string(), embed::embedded_text(&doc.text, kind)))
    }

    fn language_of(&self, msg: &Rpc) -> Option<String> {
        let params = msg.params();
        if msg.method() == Some("textDocument/didOpen") {
            return params
                .pointer("/textDocument/languageId")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
        params
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .and_then(|uri| self.documents.get(uri).map(|d| d.language_id.clone()))
    }

    fn start_language(&mut self, language_id: &str) {
        let specs: Vec<(String, Vec<String>, Value)> = self
            .config
            .servers_for(language_id)
            .into_iter()
            .map(|s| (s.name.clone(), s.argv.clone(), s.initialization.clone()))
            .collect();
        let mut spawned = false;
        for (name, argv, initialization) in specs {
            if self.upstreams.contains_key(&name) || self.pending_init.contains(&name) {
                continue;
            }
            match upstream::spawn(name.clone(), &argv, self.up_tx.clone()) {
                Ok(Spawned { name, stdin, child }) => {
                    self.send_raw(
                        &stdin,
                        Rpc::request(
                            RequestId::String("lspmux-init".into()),
                            "initialize",
                            self.init_params_for(&initialization),
                        ),
                    );
                    self.pending_init.insert(name.clone());
                    self.upstreams.insert(
                        name,
                        Upstream {
                            stdin,
                            caps: json!({}),
                            sync_kind: 1,
                            _child: child,
                        },
                    );
                    spawned = true;
                }
                Err(err) => tracing::warn!(%err, "skipping upstream"),
            }
        }
        if spawned {
            let tx = self.event_tx.clone();
            tokio::spawn(async move {
                tokio::time::sleep(INIT_TIMEOUT).await;
                let _ = tx.send(Event::InitTimeout);
            });
        }
    }

    fn begin_initialize(&mut self, id: RequestId, params: Value) {
        // 编辑器配置先叠上，工作区 lspmux.toml 后盖过。
        if let Some(raw) = params.pointer("/initializationOptions/config") {
            if !raw.is_null() {
                match crate::config::Config::from_value(raw) {
                    Ok(extra) => self.config.overlay(extra),
                    Err(err) => tracing::warn!(%err, "editor config"),
                }
            }
        }
        if let Some(root) = workspace_root(&params) {
            self.config.overlay_workspace(&root);
            if self.config.ctags.enable {
                let mut idx = Index::open(root);
                let (exts, names) = self.config.lsp_path_markers();
                idx.skip_lsp_sources(exts, names);
                self.index = Some(idx);
            }
        }
        self.auto_index = params
            .pointer("/initializationOptions/autoIndex")
            .and_then(Value::as_bool)
            .unwrap_or(self.config.ctags.auto_index);
        self.editor_snippets = params
            .pointer("/capabilities/textDocument/completion/completionItem/snippetSupport")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.init_params = prepare_init_params(&params);
        self.ready = true;
        self.to_editor
            .send(Rpc::response_ok(id, synthetic_initialize()))
            .ok();
        self.flush_queued();
    }

    fn on_index_request(&mut self, id: RequestId, params: &Value) {
        let Some(idx) = self.index.as_mut() else {
            self.to_editor
                .send(Rpc::response_err(
                    id,
                    json!({ "code": -32603, "message": "tags indexing is disabled" }),
                ))
                .ok();
            return;
        };
        let uri = params
            .get("uri")
            .and_then(Value::as_str)
            .or_else(|| params.pointer("/textDocument/uri").and_then(Value::as_str));
        let Some(path) = uri.and_then(tags::uri_to_path) else {
            self.to_editor
                .send(Rpc::response_err(
                    id,
                    json!({ "code": -32602, "message": "lspmux/index needs uri" }),
                ))
                .ok();
            return;
        };
        match idx.index_now(&path) {
            Ok(root) => {
                tracing::info!(root = %root.display(), "indexed on request");
                self.to_editor
                    .send(Rpc::response_ok(
                        id,
                        json!({ "root": root.to_string_lossy() }),
                    ))
                    .ok();
            }
            Err(err) => {
                self.to_editor
                    .send(Rpc::response_err(
                        id,
                        json!({ "code": -32603, "message": err.to_string() }),
                    ))
                    .ok();
            }
        }
    }

    fn try_argv_format(&mut self, id: RequestId, params: &Value) -> bool {
        let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
            return false;
        };
        let Some(doc) = self.documents.get(uri) else {
            return false;
        };
        let Some(argv) = self.config.format_argv(&doc.language_id) else {
            return false;
        };
        let argv = argv.to_vec();
        let text = doc.text.clone();
        let file = tags::uri_to_path(uri);
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = match crate::format::run(&argv, &text, file.as_deref()).await {
                Ok(formatted) => Ok(crate::format::whole_file_edits(&text, &formatted)),
                Err(err) => Err(format!("[lspmux] {err:#}")),
            };
            let _ = tx.send(Event::FormatDone { id, result });
        });
        true
    }

    fn on_format_done(&mut self, id: RequestId, result: std::result::Result<Value, String>) {
        match result {
            Ok(edits) => {
                self.to_editor.send(Rpc::response_ok(id, edits)).ok();
            }
            Err(message) => {
                self.to_editor
                    .send(Rpc::response_err(
                        id,
                        json!({ "code": -32603, "message": message }),
                    ))
                    .ok();
            }
        }
    }

    fn flush_queued(&mut self) {
        let queued: Vec<_> = self.queued.drain(..).collect();
        for msg in queued {
            if msg.method() == Some("initialized") {
                continue;
            }
            self.on_editor(msg);
        }
    }

    fn on_upstream_initialized(&mut self, name: &str, msg: &Rpc) {
        let language_ids: Vec<String> = self
            .config
            .language
            .iter()
            .filter(|language| {
                language
                    .servers
                    .as_ref()
                    .is_some_and(|servers| servers.iter().any(|s| s == name))
            })
            .map(|language| language.id.clone())
            .collect();
        let to_editor = self.to_editor.clone();
        if let Some(up) = self.upstreams.get_mut(name) {
            let payload = msg.payload();
            if !msg.is_error() {
                up.caps = payload
                    .get("capabilities")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                up.sync_kind = sync_kind(&payload);
                if let Some(cmds) = payload
                    .pointer("/capabilities/executeCommandProvider/commands")
                    .and_then(Value::as_array)
                {
                    for c in cmds {
                        if let Some(s) = c.as_str() {
                            self.commands.insert(s.to_string(), name.to_string());
                        }
                    }
                }
                to_editor
                    .send(Rpc::notify(
                        "lspmux/upstreamCapabilities",
                        json!({
                            "server": name,
                            "languageIds": language_ids,
                            "capabilities": up.caps.clone(),
                        }),
                    ))
                    .ok();
                self.send_up(name, Rpc::notify("initialized", json!({})));
            }
        }
        self.pending_init.remove(name);
        if self.pending_init.is_empty() {
            self.flush_queued();
        }
    }

    fn on_init_timeout(&mut self) {
        if self.pending_init.is_empty() {
            return;
        }
        tracing::warn!(
            missing = ?self.pending_init,
            "upstream initialize timed out; dropping remaining"
        );
        let missing: Vec<_> = self.pending_init.drain().collect();
        for name in missing {
            self.upstreams.remove(&name);
        }
        self.flush_queued();
    }

    fn on_upstream(&mut self, name: &str, msg: Rpc) {
        if msg.is_response() {
            let Some(id) = msg.id() else { return };
            if self.pending_init.contains(name) {
                self.on_upstream_initialized(name, &msg);
                return;
            }

            let method = match self.inflight.get(&id) {
                Some(inf) => inf.method.clone(),
                None => {
                    tracing::debug!(%id, server = %name, "dropping unknown/tardy response");
                    return;
                }
            };
            let mut payload = msg.payload();
            if !msg.is_error() {
                self.tag_origin(name, &method, &mut payload);
            }
            let Some(inf) = self.inflight.get_mut(&id) else {
                return;
            };
            inf.parts.push(PayloadItem {
                server: name.to_string(),
                payload,
                is_error: msg.is_error(),
            });
            inf.remaining.remove(name);
            if inf.remaining.is_empty() {
                self.finish_inflight(id);
            }
            return;
        }

        if msg.is_request() {
            let orig = msg.id().expect("server request id");
            let remapped = RequestId::String(format!("mux-{}", self.next_remap));
            self.next_remap += 1;
            self.to_client_reqs
                .insert(remapped.clone(), (name.to_string(), orig));
            let mut out = msg.clone();
            if msg.method() == Some("window/workDoneProgress/create") {
                let mut params = msg.params();
                prefix_progress_token(name, &mut params);
                out = Rpc::request(remapped, msg.method().unwrap_or(""), params);
            } else {
                out = out.with_id(remapped);
            }
            self.to_editor.send(out).ok();
            return;
        }

        if msg.is_notification() {
            let method = msg.method().unwrap_or("");
            let mut params = msg.params();
            match method {
                "textDocument/publishDiagnostics" => {
                    self.note_diagnostics(&name, &mut params);
                    return;
                }
                "$/progress" => prefix_progress_token(name, &mut params),
                _ => {}
            }
            self.to_editor.send(Rpc::notify(method, params)).ok();
        }
    }

    fn on_editor_response(&mut self, id: RequestId, msg: Rpc) {
        if let Some((server, orig)) = self.to_client_reqs.remove(&id) {
            self.send_up(&server, msg.with_id(orig));
        }
    }

    fn on_agg_timeout(&mut self, id: RequestId) {
        if self.async_calls.contains_key(&id) {
            self.abandon_async(id, false);
            return;
        }
        let Some(inf) = self.inflight.remove(&id) else {
            return;
        };
        tracing::debug!(%id, method = %inf.method, "aggregation timeout");
        self.reply_merged(id, &inf.method, &inf.parts, inf.tags.as_ref());
    }

    fn on_complete_budget(&mut self, id: RequestId) {
        if self.active_complete.as_ref() != Some(&id) {
            return;
        }
        let Some(inf) = self.inflight.get(&id) else {
            return;
        };
        if inf.remaining.is_empty() {
            return;
        }
        let method = inf.method.clone();
        let parts = inf.parts.clone();
        let tags = inf.tags.clone();
        // 到点先推已有项，留下还没回的上游。晚到且 tick 仍有效时再推一次。
        self.push_async(&id, &method, &parts, tags.as_ref(), true);
    }

    fn on_upstream_closed(&mut self, name: &str) {
        self.upstreams.remove(name);
        if self.pending_init.remove(name) && self.pending_init.is_empty() {
            self.flush_queued();
        }
        let timed_out: Vec<_> = self
            .inflight
            .iter()
            .filter_map(|(id, inf)| {
                if inf.remaining.contains(name) {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();
        for id in timed_out {
            if let Some(inf) = self.inflight.get_mut(&id) {
                inf.remaining.remove(name);
                if inf.remaining.is_empty() {
                    self.finish_inflight(id);
                }
            }
        }
    }

    fn dispatch(
        &mut self,
        id: RequestId,
        method: String,
        params: Value,
        names: Vec<String>,
        tags: Option<Value>,
    ) {
        let remaining: HashSet<String> = names.iter().cloned().collect();
        self.inflight.insert(
            id.clone(),
            Inflight {
                method: method.clone(),
                remaining,
                parts: Vec::new(),
                tags,
            },
        );
        if names.len() > 1 {
            let tx = self.event_tx.clone();
            let timeout_id = id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(AGG_TIMEOUT).await;
                let _ = tx.send(Event::AggTimeout(timeout_id));
            });
        }
        for name in &names {
            self.send_up(name, Rpc::request(id.clone(), &method, params.clone()));
        }
    }

    fn route_names(&self, method: &str, params: &Value) -> Vec<String> {
        let candidates = self.candidates(params);
        let live: Vec<String> = candidates
            .into_iter()
            .filter(|n| self.upstreams.contains_key(n))
            .collect();
        match route_request(method) {
            Route::All => live,
            Route::First => live.into_iter().take(1).collect(),
            Route::AllSupporting(cap) => live
                .into_iter()
                .filter(|n| {
                    self.upstreams
                        .get(n)
                        .is_some_and(|u| cap_enabled(&u.caps, cap))
                })
                .collect(),
            Route::FirstSupporting(cap) => live
                .into_iter()
                .find(|n| {
                    self.upstreams
                        .get(n)
                        .is_some_and(|u| cap_enabled(&u.caps, cap))
                })
                .into_iter()
                .collect(),
        }
    }

    fn candidates(&self, params: &Value) -> Vec<String> {
        if let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) {
            if let Some(doc) = self.documents.get(uri) {
                let mut names: Vec<String> = self
                    .config
                    .servers_for(&doc.language_id)
                    .iter()
                    .map(|s| s.name.clone())
                    .collect();
                if doc.language_id == "html" {
                    if let Some(kind) = position_kind(params, &doc.text) {
                        names.retain(|name| embed::server_covers(name, kind));
                    }
                }
                return names;
            }
        }
        self.config
            .unique_servers()
            .iter()
            .map(|s| s.name.clone())
            .collect()
    }

    fn note_diagnostics(&mut self, server: &str, params: &mut Value) {
        let Some(uri) = params
            .get("uri")
            .and_then(Value::as_str)
            .map(str::to_string)
        else {
            self.to_editor
                .send(Rpc::notify(
                    "textDocument/publishDiagnostics",
                    params.clone(),
                ))
                .ok();
            return;
        };
        let diags = params
            .get_mut("diagnostics")
            .and_then(Value::as_array_mut)
            .map(std::mem::take)
            .unwrap_or_default();
        let mut tagged = Vec::with_capacity(diags.len());
        for mut diag in diags {
            if let Some(obj) = diag.as_object_mut() {
                obj.insert("source".into(), json!(server));
            }
            tagged.push(diag);
        }
        let by_server = self.latest_diags.entry(uri.clone()).or_default();
        by_server.insert(server.to_string(), tagged);
        let mut merged = Vec::new();
        for items in by_server.values() {
            merged.extend(items.clone());
        }
        params["diagnostics"] = Value::Array(merged);
        self.to_editor
            .send(Rpc::notify(
                "textDocument/publishDiagnostics",
                params.clone(),
            ))
            .ok();
    }

    fn tag_origin(&mut self, server: &str, method: &str, payload: &mut Value) {
        let items: Option<&mut Vec<Value>> = match method {
            "textDocument/completion" => {
                if payload.is_array() {
                    payload.as_array_mut()
                } else {
                    payload.get_mut("items").and_then(Value::as_array_mut)
                }
            }
            "textDocument/codeAction" => payload.as_array_mut(),
            _ => None,
        };
        let Some(items) = items else { return };
        for item in items.iter_mut() {
            let orig = item.get("data").cloned().unwrap_or(Value::Null);
            let stash_id = self.next_stash;
            self.next_stash += 1;
            self.stash.insert(stash_id, (server.to_string(), orig));
            item["data"] = json!({ "lspmux": { "id": stash_id } });
            if matches!(
                method,
                "textDocument/completion" | "textDocument/codeAction"
            ) {
                if let Some(command) = item.get_mut("command").and_then(Value::as_object_mut) {
                    command.insert("lspmuxServer".into(), json!(server));
                }
            }
        }
    }

    fn take_stash(&self, params: &Value) -> Option<(String, Value)> {
        let id = params.pointer("/data/lspmux/id")?.as_u64()?;
        self.stash.get(&id).cloned()
    }

    fn send_up(&self, name: &str, msg: Rpc) {
        if let Some(up) = self.upstreams.get(name) {
            self.send_raw(&up.stdin, msg);
        }
    }

    fn send_raw(&self, stdin: &mpsc::UnboundedSender<Rpc>, msg: Rpc) {
        if stdin.send(msg).is_err() {
            tracing::warn!("upstream stdin closed");
        }
    }

    fn kill_all(&mut self) {
        self.upstreams.clear();
    }

    fn init_params_for(&self, initialization: &Value) -> Value {
        let mut params = self.init_params.clone();
        let Some(extra) = initialization.as_object() else {
            return params;
        };
        if extra.is_empty() {
            return params;
        }
        let opts = params.setdefault_object("initializationOptions");
        if let Some(obj) = opts.as_object_mut() {
            for (key, value) in extra {
                obj.insert(key.clone(), value.clone());
            }
        }
        params
    }

    fn on_async_complete(&mut self, params: Value) {
        let tick = params.get("tick").and_then(Value::as_i64).unwrap_or(0);
        let prefix = params
            .get("prefix")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let lsp = lsp_position_params(&params);
        self.cancel_active_complete();
        self.begin_async(
            AsyncKind::Complete,
            tick,
            prefix,
            "textDocument/completion",
            lsp,
            None,
        );
    }

    fn on_async_cancel(&mut self, params: Value) {
        let tick = params.get("tick").and_then(Value::as_i64);
        let Some(id) = self.active_complete.clone() else {
            return;
        };
        let current = self.async_calls.get(&id).map(|c| c.tick);
        if tick.is_none() || tick == current {
            self.cancel_active_complete();
        }
    }

    fn on_async_nav(&mut self, kind: AsyncKind, method: &str, params: Value) {
        let tick = params.get("tick").and_then(Value::as_i64).unwrap_or(0);
        let lsp = lsp_position_params(&params);
        self.begin_async(kind, tick, String::new(), method, lsp, None);
    }

    fn on_async_resolve(&mut self, params: Value) {
        let tick = params.get("tick").and_then(Value::as_i64).unwrap_or(0);
        let Some(mut item) = params.get("item").cloned() else {
            self.notify_resolve(tick, Value::Null);
            return;
        };
        let Some((server, orig)) = self.take_stash(&item) else {
            self.notify_resolve(tick, Value::Null);
            return;
        };
        if orig.is_null() {
            item.as_object_mut().map(|o| o.remove("data"));
        } else {
            item["data"] = orig;
        }
        strip_editor_marker(&mut item);
        self.begin_async(
            AsyncKind::Resolve,
            tick,
            String::new(),
            "completionItem/resolve",
            item,
            Some(vec![server]),
        );
    }

    fn begin_async(
        &mut self,
        kind: AsyncKind,
        tick: i64,
        prefix: String,
        method: &str,
        params: Value,
        names: Option<Vec<String>>,
    ) {
        let tags = self.tags_result(method, &params);
        let names = names.unwrap_or_else(|| self.route_names(method, &params));
        let id = RequestId::String(format!("lspmux-async-{}", self.next_async));
        self.next_async += 1;
        let origin = (kind == AsyncKind::Resolve)
            .then(|| names.first().cloned())
            .flatten();
        self.async_calls.insert(
            id.clone(),
            AsyncCall {
                tick,
                kind,
                prefix,
                origin,
            },
        );
        if kind == AsyncKind::Complete {
            self.active_complete = Some(id.clone());
        }
        if names.is_empty() {
            self.push_async(&id, method, &[], tags.as_ref(), false);
            self.async_calls.remove(&id);
            if self.active_complete.as_ref() == Some(&id) {
                self.active_complete = None;
            }
            return;
        }
        self.inflight.insert(
            id.clone(),
            Inflight {
                method: method.to_string(),
                remaining: names.iter().cloned().collect(),
                parts: Vec::new(),
                tags,
            },
        );
        let tx = self.event_tx.clone();
        let timeout_id = id.clone();
        if kind == AsyncKind::Complete {
            tokio::spawn(async move {
                tokio::time::sleep(COMPLETE_BUDGET).await;
                let _ = tx.send(Event::CompleteBudget(timeout_id));
            });
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(AGG_TIMEOUT).await;
                let _ = tx.send(Event::AggTimeout(timeout_id));
            });
        }
        for name in &names {
            self.send_up(name, Rpc::request(id.clone(), method, params.clone()));
        }
    }

    fn cancel_active_complete(&mut self) {
        let Some(id) = self.active_complete.take() else {
            return;
        };
        self.async_calls.remove(&id);
        self.cancel_inflight(&id);
    }

    fn cancel_inflight(&mut self, id: &RequestId) {
        let Some(inf) = self.inflight.remove(id) else {
            return;
        };
        let msg = Rpc::notify("$/cancelRequest", json!({ "id": id.to_value() }));
        for name in inf.remaining {
            self.send_up(&name, msg.clone());
        }
    }

    fn finish_inflight(&mut self, id: RequestId) {
        let Some(inf) = self.inflight.remove(&id) else {
            return;
        };
        if self.async_calls.contains_key(&id) {
            self.push_async(&id, &inf.method, &inf.parts, inf.tags.as_ref(), false);
            self.async_calls.remove(&id);
            if self.active_complete.as_ref() == Some(&id) {
                self.active_complete = None;
            }
        } else {
            self.reply_merged(id, &inf.method, &inf.parts, inf.tags.as_ref());
        }
    }

    /// 超时放弃还没回来的上游。补全不走这里，补全到点只推局部、请求留着。
    fn abandon_async(&mut self, id: RequestId, force_incomplete: bool) {
        let Some(inf) = self.inflight.remove(&id) else {
            self.async_calls.remove(&id);
            return;
        };
        self.push_async(
            &id,
            &inf.method,
            &inf.parts,
            inf.tags.as_ref(),
            force_incomplete,
        );
        self.async_calls.remove(&id);
        if self.active_complete.as_ref() == Some(&id) {
            self.active_complete = None;
        }
        let msg = Rpc::notify("$/cancelRequest", json!({ "id": id.to_value() }));
        for name in inf.remaining {
            self.send_up(&name, msg.clone());
        }
    }

    fn push_async(
        &mut self,
        id: &RequestId,
        method: &str,
        parts: &[PayloadItem],
        tags: Option<&Value>,
        force_incomplete: bool,
    ) {
        let (tick, kind, prefix, origin) = {
            let Some(call) = self.async_calls.get(id) else {
                return;
            };
            if call.kind == AsyncKind::Complete && self.active_complete.as_ref() != Some(id) {
                return;
            }
            (
                call.tick,
                call.kind,
                call.prefix.clone(),
                call.origin.clone(),
            )
        };
        let mut payload = {
            let mut merged = merge_responses(method, parts);
            if let Some(tags) = tags {
                merged.payload = tags::fold_tags(method, merged.payload, tags);
            }
            merged.payload
        };
        if kind == AsyncKind::Resolve {
            if let (Some(origin), Some(command)) = (
                origin.as_ref(),
                payload.get_mut("command").and_then(Value::as_object_mut),
            ) {
                command.insert("lspmuxServer".into(), json!(origin));
            }
        }
        let note = match kind {
            AsyncKind::Complete => {
                if force_incomplete {
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert("isIncomplete".into(), json!(true));
                    }
                }
                filter_prefix(&mut payload, &prefix);
                let incomplete = payload
                    .get("isIncomplete")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let items = payload.get("items").cloned().unwrap_or_else(|| json!([]));
                Rpc::notify(
                    "lspmux/completion",
                    json!({
                        "tick": tick,
                        "isIncomplete": incomplete,
                        "items": items,
                    }),
                )
            }
            AsyncKind::Hover => {
                let contents = payload.get("contents").cloned().unwrap_or(Value::Null);
                Rpc::notify(
                    "lspmux/hoverResult",
                    json!({ "tick": tick, "contents": contents }),
                )
            }
            AsyncKind::Definition
            | AsyncKind::References
            | AsyncKind::TypeDefinition
            | AsyncKind::Implementation
            | AsyncKind::Declaration => {
                let locations = match &payload {
                    Value::Array(_) => payload,
                    Value::Object(_) => json!([payload]),
                    _ => json!([]),
                };
                let method = match kind {
                    AsyncKind::Definition => "lspmux/definitionResult",
                    AsyncKind::References => "lspmux/referencesResult",
                    AsyncKind::TypeDefinition => "lspmux/typeDefinitionResult",
                    AsyncKind::Implementation => "lspmux/implementationResult",
                    AsyncKind::Declaration => "lspmux/declarationResult",
                    _ => unreachable!(),
                };
                Rpc::notify(method, json!({ "tick": tick, "locations": locations }))
            }
            AsyncKind::Resolve => Rpc::notify(
                "lspmux/resolveResult",
                json!({ "tick": tick, "item": payload }),
            ),
        };
        self.to_editor.send(note).ok();
    }

    fn notify_resolve(&self, tick: i64, item: Value) {
        self.to_editor
            .send(Rpc::notify(
                "lspmux/resolveResult",
                json!({ "tick": tick, "item": item }),
            ))
            .ok();
    }

    fn reply_merged(
        &self,
        id: RequestId,
        method: &str,
        parts: &[PayloadItem],
        tags: Option<&Value>,
    ) {
        let mut merged = merge_responses(method, parts);
        if let Some(tags) = tags {
            merged.payload = tags::fold_tags(method, merged.payload, tags);
        }
        if !self.editor_snippets
            && matches!(method, "textDocument/completion" | "completionItem/resolve")
        {
            flatten_snippets(&mut merged.payload);
        }
        self.to_editor.send(merged.into_rpc(id)).ok();
    }

    fn tags_result(&self, method: &str, params: &Value) -> Option<Value> {
        let idx = self.index.as_ref()?;
        let lang = params
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)
            .and_then(|uri| self.documents.get(uri).map(|d| d.language_id.as_str()));
        match method {
            "textDocument/definition"
            | "textDocument/hover"
            | "textDocument/documentSymbol"
            | "textDocument/completion" => {
                let lang = lang?;
                if !self.config.tags_enabled_for(lang) {
                    return None;
                }
            }
            "workspace/symbol" => {
                if !self.config.ctags.enable {
                    return None;
                }
            }
            _ => return None,
        }
        match method {
            "textDocument/definition" | "textDocument/hover" | "textDocument/completion" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)?;
                let doc = self.documents.get(uri)?;
                let partial = method == "textDocument/completion";
                let name = tags::query_ident(params, &doc.text, partial)?;
                let mut payload = if method == "textDocument/hover" {
                    idx.hover(&name)
                } else if method == "textDocument/completion" {
                    idx.completion(&name)
                } else {
                    idx.definition(&name)
                };
                if method == "textDocument/definition" {
                    if let Some(arr) = payload.as_array_mut() {
                        for loc in arr {
                            if loc.get("uri").and_then(Value::as_str) == Some(uri) {
                                tags::fill_column(loc, &doc.text, &name);
                            }
                        }
                    }
                }
                Some(payload)
            }
            "textDocument/documentSymbol" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)?;
                let path = tags::uri_to_path(uri)?;
                Some(idx.document_symbols(&path))
            }
            "workspace/symbol" => {
                let q = params.get("query").and_then(Value::as_str).unwrap_or("");
                Some(idx.workspace_symbols(q))
            }
            _ => None,
        }
    }
}

fn lsp_position_params(params: &Value) -> Value {
    let uri = params.get("uri").cloned().unwrap_or(Value::Null);
    let position = params
        .get("position")
        .cloned()
        .unwrap_or_else(|| json!({ "line": 0, "character": 0 }));
    let mut out = json!({
        "textDocument": { "uri": uri },
        "position": position,
    });
    if let Some(context) = params.get("context") {
        out["context"] = context.clone();
    }
    out
}

fn strip_editor_marker(item: &mut Value) {
    if let Some(obj) = item.as_object_mut() {
        obj.remove("lspmuxSource");
    }
    if let Some(command) = item.get_mut("command").and_then(Value::as_object_mut) {
        command.remove("lspmuxServer");
    }
}

fn filter_prefix(payload: &mut Value, prefix: &str) {
    if prefix.is_empty() {
        return;
    }
    let Some(items) = payload.get_mut("items").and_then(Value::as_array_mut) else {
        return;
    };
    let prefix = prefix.to_lowercase();
    items.retain(|item| {
        let text = item
            .get("filterText")
            .and_then(Value::as_str)
            .or_else(|| item.get("label").and_then(Value::as_str))
            .unwrap_or("");
        text.to_lowercase().starts_with(&prefix)
    });
}

fn position_kind(params: &Value, text: &str) -> Option<RegionKind> {
    let pos = params.get("position")?;
    let line = pos.get("line")?.as_u64()? as u32;
    let character = pos.get("character")?.as_u64()? as u32;
    Some(embed::region_at(text, line, character))
}

fn rewrite_embedded(method: &str, params: &mut Value, language_id: &str, text: &str) {
    match method {
        "textDocument/didOpen" => {
            if let Some(td) = params
                .get_mut("textDocument")
                .and_then(Value::as_object_mut)
            {
                td.insert("languageId".into(), json!(language_id));
                td.insert("text".into(), json!(text));
            }
        }
        "textDocument/didChange" => {
            params["contentChanges"] = json!([{ "text": text }]);
        }
        "textDocument/didSave" => {
            if params.get("text").is_some() {
                params["text"] = json!(text);
            }
        }
        _ => {}
    }
}

fn prepare_init_params(params: &Value) -> Value {
    let mut p = params.clone();
    if let Some(opts) = p.pointer_mut("/initializationOptions") {
        if let Some(obj) = opts.as_object_mut() {
            // 这两项是给 mux 的，留在这里会原样进上游的 initialize。
            obj.remove("autoIndex");
            obj.remove("config");
        }
    }
    // eglot 声明 textDocument.diagnostic（pull），但 lspmux 不对编辑器公布
    // diagnosticProvider，eglot 也就不会去拉。rust-analyzer 看到这项后改发
    // workspace/diagnostic/refresh，eglot 没有对应处理，诊断停在第一次推送。
    if let Some(td) = p.pointer_mut("/capabilities/textDocument") {
        if let Some(obj) = td.as_object_mut() {
            obj.remove("diagnostic");
        }
    }
    {
        // vscode-html 只有看到 snippetSupport 才声明 completionProvider。
        // 编辑器没声明时，回包在 reply_merged 里收成纯文本。
        let item = p
            .setdefault_object("capabilities")
            .setdefault_object("textDocument")
            .setdefault_object("completion")
            .setdefault_object("completionItem");
        if let Some(obj) = item.as_object_mut() {
            obj.insert("snippetSupport".into(), json!(true));
        }
    }
    {
        let general = p
            .setdefault_object("capabilities")
            .setdefault_object("general");
        if let Some(obj) = general.as_object_mut() {
            obj.insert("positionEncodings".into(), json!(["utf-16"]));
        }
    }
    p
}

trait Setteable {
    fn setdefault_object(&mut self, key: &str) -> &mut Value;
}

impl Setteable for Value {
    fn setdefault_object(&mut self, key: &str) -> &mut Value {
        if !self.is_object() {
            *self = json!({});
        }
        let obj = self.as_object_mut().expect("object");
        obj.entry(key).or_insert_with(|| json!({}));
        if !obj[key].is_object() {
            obj.insert(key.to_string(), json!({}));
        }
        &mut obj[key]
    }
}

fn workspace_root(params: &Value) -> Option<PathBuf> {
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        if let Some(uri) = folders
            .first()
            .and_then(|f| f.get("uri"))
            .and_then(Value::as_str)
        {
            if let Some(p) = tags::uri_to_path(uri) {
                return Some(p);
            }
        }
    }
    if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
        if let Some(p) = tags::uri_to_path(uri) {
            return Some(p);
        }
    }
    params
        .get("rootPath")
        .and_then(Value::as_str)
        .map(PathBuf::from)
}

fn synthetic_initialize() -> Value {
    json!({
        "capabilities": {
            "positionEncoding": "utf-16",
            "textDocumentSync": { "openClose": true, "change": 2 },
            "hoverProvider": true,
            "definitionProvider": true,
            "typeDefinitionProvider": true,
            "implementationProvider": true,
            "declarationProvider": true,
            "referencesProvider": true,
            "signatureHelpProvider": {
                "triggerCharacters": ["(", ","]
            },
            "documentSymbolProvider": true,
            "documentHighlightProvider": true,
            "codeActionProvider": true,
            "codeLensProvider": { "resolveProvider": false },
            "inlayHintProvider": { "resolveProvider": false },
            "foldingRangeProvider": true,
            "documentFormattingProvider": true,
            "documentRangeFormattingProvider": true,
            "renameProvider": true,
            "completionProvider": {
                "resolveProvider": true,
                "triggerCharacters": [".", "<", "\"", "'", "/", ">", "-", ":", "@", " "]
            },
            "workspaceSymbolProvider": true
        },
        "serverInfo": {
            "name": "lspmux",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}
