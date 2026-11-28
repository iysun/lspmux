//! 进程内符号索引：ctags JSON 扫盘，缓存在用户目录，查询走内存。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::document::ident_at;

const CTAGS_EXCLUDES: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "dist",
    "build",
    "vendor",
    ".venv",
    "__pycache__",
    "elpa",
    ".direnv",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub line: u32,
    pub kind: String,
    pub signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct RootCache {
    mtimes: HashMap<String, u64>,
    entries: Vec<Entry>,
}

#[derive(Debug, Default)]
pub struct Index {
    workspace: PathBuf,
    cache_dir: PathBuf,
    by_name: HashMap<String, Vec<Entry>>,
    by_file: HashMap<PathBuf, Vec<Entry>>,
    indexed_roots: HashSet<PathBuf>,
}

impl Index {
    pub fn open(workspace: PathBuf) -> Self {
        let cache_dir = cache_dir_for(&workspace);
        let _ = fs::create_dir_all(&cache_dir);
        Self {
            workspace,
            cache_dir,
            ..Self::default()
        }
    }

    pub fn ensure_file(&mut self, path: &Path) {
        let Some(root) = content_root(path, &self.workspace) else {
            return;
        };
        self.ensure_root(&root);
    }

    pub fn refresh_file(&mut self, path: &Path) {
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        match run_ctags_files(canon.parent().unwrap_or(&canon), std::slice::from_ref(&canon)) {
            Ok(entries) => self.replace_file(&canon, entries),
            Err(err) => tracing::warn!(%err, path = %canon.display(), "ctags file"),
        }
        if let Some(root) = content_root(&canon, &self.workspace) {
            self.save_root(&root);
        }
    }

    fn ensure_root(&mut self, root: &Path) {
        if self.indexed_roots.contains(root) {
            return;
        }
        if self.load_root_if_fresh(root) {
            self.indexed_roots.insert(root.to_path_buf());
            tracing::info!(root = %root.display(), "loaded tag index from cache");
            return;
        }
        match run_ctags_root(root) {
            Ok(entries) => {
                let n = entries.len();
                self.ingest(entries);
                self.save_root(root);
                self.indexed_roots.insert(root.to_path_buf());
                tracing::info!(root = %root.display(), n, "built tag index");
            }
            Err(err) => tracing::warn!(%err, root = %root.display(), "ctags root"),
        }
    }

    fn load_root_if_fresh(&mut self, root: &Path) -> bool {
        let path = self.root_cache_path(root);
        let Ok(bytes) = fs::read(&path) else {
            return false;
        };
        let Ok(cache) = serde_json::from_slice::<RootCache>(&bytes) else {
            return false;
        };
        for (p, stamp) in &cache.mtimes {
            let Ok(meta) = fs::metadata(p) else {
                return false;
            };
            if file_mtime(&meta) != *stamp {
                return false;
            }
        }
        self.ingest(cache.entries);
        true
    }

    fn save_root(&self, root: &Path) {
        let mut cache = RootCache::default();
        for (path, entries) in &self.by_file {
            if !path.starts_with(root) {
                continue;
            }
            if let Ok(meta) = fs::metadata(path) {
                cache.mtimes.insert(path.to_string_lossy().into_owned(), file_mtime(&meta));
            }
            cache.entries.extend(entries.iter().cloned());
        }
        let path = self.root_cache_path(root);
        if let Ok(bytes) = serde_json::to_vec(&cache) {
            if let Err(err) = fs::write(&path, bytes) {
                tracing::warn!(%err, path = %path.display(), "write tag cache");
            }
        }
    }

    fn root_cache_path(&self, root: &Path) -> PathBuf {
        self.cache_dir.join(format!("{}.json", path_key(root)))
    }

    fn ingest(&mut self, entries: Vec<Entry>) {
        for e in entries {
            self.by_name
                .entry(e.name.to_ascii_lowercase())
                .or_default()
                .push(e.clone());
            self.by_file.entry(e.path.clone()).or_default().push(e);
        }
    }

    fn replace_file(&mut self, path: &Path, entries: Vec<Entry>) {
        if let Some(old) = self.by_file.remove(path) {
            for e in old {
                if let Some(list) = self.by_name.get_mut(&e.name.to_ascii_lowercase()) {
                    list.retain(|x| x.path != e.path || x.line != e.line || x.name != e.name);
                }
            }
        }
        self.ingest(entries);
    }

    pub fn definition(&self, name: &str) -> Value {
        let locs: Vec<Value> = self
            .lookup(name)
            .iter()
            .map(|e| e.location())
            .collect();
        if locs.is_empty() {
            Value::Null
        } else {
            Value::Array(locs)
        }
    }

    pub fn hover(&self, name: &str) -> Value {
        let hits = self.lookup(name);
        if hits.is_empty() {
            return Value::Null;
        }
        let mut parts = Vec::new();
        for e in hits {
            let mut line = format!("**{}** *{}*", e.name, e.kind);
            if let Some(sig) = &e.signature {
                line.push_str(&format!("\n\n`{sig}`"));
            }
            line.push_str(&format!("\n\n{}", e.path.display()));
            parts.push(line);
        }
        json!({
            "contents": { "kind": "markdown", "value": parts.join("\n\n---\n\n") }
        })
    }

    pub fn document_symbols(&self, path: &Path) -> Value {
        let Some(entries) = self.by_file.get(path) else {
            return json!([]);
        };
        Value::Array(entries.iter().map(|e| e.symbol_info()).collect())
    }

    pub fn workspace_symbols(&self, query: &str) -> Value {
        let q = query.to_ascii_lowercase();
        let mut out = Vec::new();
        for (name, entries) in &self.by_name {
            if q.is_empty() || name.contains(&q) {
                out.extend(entries.iter().map(|e| e.symbol_info()));
            }
        }
        Value::Array(out)
    }

    pub fn completion(&self, prefix: &str) -> Value {
        if prefix.is_empty() {
            return json!([]);
        }
        let p = prefix.to_ascii_lowercase();
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for (name, entries) in &self.by_name {
            if !name.starts_with(&p) {
                continue;
            }
            for e in entries {
                if !seen.insert(e.name.clone()) {
                    continue;
                }
                items.push(e.completion_item());
            }
        }
        json!({ "isIncomplete": false, "items": items })
    }

    fn lookup(&self, name: &str) -> &[Entry] {
        self.by_name
            .get(&name.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

impl Entry {
    fn location(&self) -> Value {
        let line = self.line.saturating_sub(1);
        let col = 0;
        json!({
            "uri": path_to_uri(&self.path),
            "range": {
                "start": { "line": line, "character": col },
                "end": { "line": line, "character": col }
            }
        })
    }

    fn symbol_info(&self) -> Value {
        let loc = self.location();
        json!({
            "name": self.name,
            "kind": symbol_kind(&self.kind),
            "location": loc,
            "containerName": self.signature
        })
    }

    fn completion_item(&self) -> Value {
        json!({
            "label": self.name,
            "kind": completion_kind(&self.kind),
            "detail": self.signature.clone().unwrap_or_else(|| self.kind.clone()),
            "sortText": format!("~{}", self.name)
        })
    }
}

pub fn query_ident(params: &Value, text: &str, partial: bool) -> Option<String> {
    let pos = params.get("position")?;
    let line = pos.get("line")?.as_u64()? as u32;
    let character = pos.get("character")?.as_u64()? as u32;
    ident_at(text, line, character, partial)
}

pub fn fill_column(loc: &mut Value, text: &str, name: &str) {
    let Some(line) = loc
        .pointer("/range/start/line")
        .and_then(Value::as_u64)
        .map(|n| n as u32)
    else {
        return;
    };
    let Some(src_line) = text.lines().nth(line as usize) else {
        return;
    };
    if let Some(byte) = src_line.find(name) {
        let col = src_line[..byte].encode_utf16().count() as u64;
        let end = col + name.encode_utf16().count() as u64;
        loc["range"]["start"]["character"] = json!(col);
        loc["range"]["end"]["character"] = json!(end);
    }
}

pub fn path_to_uri(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    Some(PathBuf::from(rest))
}

pub fn content_root(file: &Path, workspace: &Path) -> Option<PathBuf> {
    let start = if file.is_dir() {
        file
    } else {
        file.parent().unwrap_or(file)
    };
    let mut cur = start;
    loop {
        if is_project_marker(cur) {
            return Some(cur.to_path_buf());
        }
        if cur == workspace {
            return Some(workspace.to_path_buf());
        }
        match cur.parent() {
            Some(parent) if parent.starts_with(workspace) || parent == workspace => {
                cur = parent;
            }
            _ => break,
        }
    }
    if start.starts_with(workspace) {
        Some(workspace.to_path_buf())
    } else {
        Some(start.to_path_buf())
    }
}

fn is_project_marker(dir: &Path) -> bool {
    dir.join(".git").exists()
        || dir.join("Cargo.toml").is_file()
        || dir.join("go.mod").is_file()
        || dir.join("compile_commands.json").is_file()
        || dir.join("pyproject.toml").is_file()
}

fn cache_dir_for(workspace: &Path) -> PathBuf {
    let base = directories::ProjectDirs::from("", "", "lspmux")
        .map(|d| d.cache_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".lspmux-cache"));
    base.join("indexes").join(path_key(workspace))
}

fn path_key(path: &Path) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.to_string_lossy().hash(&mut h);
    format!("{:016x}", h.finish())
}

fn file_mtime(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn run_ctags_root(root: &Path) -> anyhow::Result<Vec<Entry>> {
    let mut cmd = ctags_cmd(root);
    cmd.arg("-R");
    for ex in CTAGS_EXCLUDES {
        cmd.arg(format!("--exclude={ex}"));
    }
    collect_ctags(&mut cmd, root)
}

fn run_ctags_files(cwd: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<Entry>> {
    let mut cmd = ctags_cmd(cwd);
    for f in files {
        cmd.arg(f);
    }
    collect_ctags(&mut cmd, cwd)
}

fn ctags_cmd(cwd: &Path) -> Command {
    let mut cmd = Command::new("ctags");
    cmd.current_dir(cwd)
        .arg("--output-format=json")
        .arg("--fields=+nksS")
        .arg("-f")
        .arg("-");
    cmd
}

fn collect_ctags(cmd: &mut Command, root: &Path) -> anyhow::Result<Vec<Entry>> {
    let out = cmd.output()?;
    if !out.status.success() {
        anyhow::bail!(
            "ctags exited {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    parse_ctags_json(&String::from_utf8_lossy(&out.stdout), root)
}

pub fn parse_ctags_json(stdout: &str, root: &Path) -> anyhow::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if v.get("_type").and_then(Value::as_str) != Some("tag") {
            continue;
        }
        let Some(name) = v.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(rel) = v.get("path").and_then(Value::as_str) else {
            continue;
        };
        let line_no = v.get("line").and_then(Value::as_u64).unwrap_or(1) as u32;
        let kind = v
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let signature = v
            .get("signature")
            .and_then(Value::as_str)
            .map(str::to_string);
        let mut path = PathBuf::from(rel);
        if path.is_relative() {
            path = root.join(path);
        }
        entries.push(Entry {
            name: name.to_string(),
            path,
            line: line_no,
            kind,
            signature,
        });
    }
    Ok(entries)
}

fn symbol_kind(kind: &str) -> i64 {
    match kind {
        "function" | "func" => 12,
        "method" | "member" => 6,
        "class" => 5,
        "struct" => 23,
        "enum" => 10,
        "enumerator" | "enumConstant" => 22,
        "interface" | "trait" => 11,
        "module" | "namespace" | "package" => 9,
        "field" | "property" | "memberVariable" => 8,
        "constant" | "const" | "define" | "macro" => 14,
        "typedef" | "type" => 26,
        _ => 13,
    }
}

fn completion_kind(kind: &str) -> i64 {
    match kind {
        "function" | "func" => 3,
        "method" | "member" => 2,
        "class" => 7,
        "struct" => 22,
        "enum" => 13,
        "field" | "property" => 5,
        "variable" | "var" | "local" => 6,
        "constant" | "const" | "define" | "macro" => 21,
        "module" | "namespace" | "package" => 9,
        _ => 1,
    }
}

/// 把 tags 结果叠进已经合并过的上游 payload。
pub fn fold_tags(method: &str, upstream: Value, tags: &Value) -> Value {
    match method {
        "textDocument/definition" => fold_locations(upstream, tags),
        "textDocument/hover" => fold_hover(upstream, tags),
        "textDocument/documentSymbol" => fold_symbols(upstream, tags),
        "workspace/symbol" => fold_workspace_symbols(upstream, tags),
        "textDocument/completion" => fold_completion(upstream, tags),
        _ => upstream,
    }
}

fn loc_line_key(v: &Value) -> String {
    let uri = v
        .get("uri")
        .or_else(|| v.get("targetUri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let line = v
        .pointer("/range/start/line")
        .or_else(|| v.pointer("/targetSelectionRange/start/line"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    format!("{uri}:{line}")
}

fn fold_locations(upstream: Value, tags: &Value) -> Value {
    let mut out = match upstream {
        Value::Null => Vec::new(),
        Value::Array(a) => a,
        other => vec![other],
    };
    let mut seen: HashSet<String> = out.iter().map(loc_line_key).collect();
    let extras = match tags {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    };
    for loc in extras {
        let key = loc_line_key(&loc);
        if seen.insert(key) {
            out.push(loc);
        }
    }
    if out.is_empty() {
        Value::Null
    } else {
        Value::Array(out)
    }
}

fn fold_hover(upstream: Value, tags: &Value) -> Value {
    if tags.is_null() {
        return upstream;
    }
    if upstream.is_null() {
        return tags.clone();
    }
    let mut parts = Vec::new();
    if let Some(c) = upstream.get("contents") {
        let t = markup_to_string(c);
        if !t.is_empty() {
            parts.push(t);
        }
    }
    if let Some(c) = tags.get("contents") {
        let t = markup_to_string(c);
        if !t.is_empty() {
            parts.push(t);
        }
    }
    if parts.is_empty() {
        return upstream;
    }
    let mut hover = json!({
        "contents": { "kind": "markdown", "value": parts.join("\n\n---\n\n") }
    });
    if let Some(r) = upstream.get("range") {
        hover["range"] = r.clone();
    }
    hover
}

fn markup_to_string(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Object(o) => o
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Value::Array(a) => a.iter().map(markup_to_string).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn symbol_merge_key(v: &Value) -> String {
    let name = v.get("name").and_then(Value::as_str).unwrap_or("");
    let uri = v
        .pointer("/location/uri")
        .or_else(|| v.get("uri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let line = v
        .pointer("/location/range/start/line")
        .or_else(|| v.pointer("/range/start/line"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    format!("{name}:{uri}:{line}")
}

fn collect_symbol_keys(v: &Value, out: &mut HashSet<String>) {
    match v {
        Value::Array(a) => {
            for s in a {
                collect_symbol_keys(s, out);
            }
        }
        Value::Object(_) => {
            out.insert(symbol_merge_key(v));
            if let Some(ch) = v.get("children") {
                collect_symbol_keys(ch, out);
            }
        }
        _ => {}
    }
}

fn fold_symbols(upstream: Value, tags: &Value) -> Value {
    let tags_arr = tags.as_array().cloned().unwrap_or_default();
    if tags_arr.is_empty() {
        return upstream;
    }
    match &upstream {
        Value::Array(a) if a.is_empty() => Value::Array(tags_arr),
        Value::Array(a) if a.iter().any(|s| s.get("children").is_some()) => {
            // LSP DocumentSymbol[] 不能和扁平 SymbolInformation 混在一个数组里。
            upstream
        }
        Value::Array(a) => {
            let mut seen = HashSet::new();
            collect_symbol_keys(&upstream, &mut seen);
            let mut out = a.clone();
            for t in tags_arr {
                if seen.insert(symbol_merge_key(&t)) {
                    out.push(t);
                }
            }
            Value::Array(out)
        }
        _ => {
            if upstream.is_null() {
                Value::Array(tags_arr)
            } else {
                upstream
            }
        }
    }
}

fn fold_workspace_symbols(upstream: Value, tags: &Value) -> Value {
    let mut out = match upstream {
        Value::Array(a) => a,
        Value::Null => Vec::new(),
        other => vec![other],
    };
    let mut seen = HashSet::new();
    for s in &out {
        seen.insert(symbol_merge_key(s));
    }
    if let Some(arr) = tags.as_array() {
        for t in arr {
            if seen.insert(symbol_merge_key(t)) {
                out.push(t.clone());
            }
        }
    }
    Value::Array(out)
}

fn fold_completion(upstream: Value, tags: &Value) -> Value {
    let (mut items, incomplete) = match &upstream {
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
    };
    let mut seen: HashSet<String> = items
        .iter()
        .filter_map(|i| i.get("label").and_then(Value::as_str).map(str::to_string))
        .collect();
    let tag_items = match tags {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    for t in tag_items {
        let label = t
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if seen.insert(label) {
            items.push(t);
        }
    }
    json!({ "isIncomplete": incomplete, "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn parse_json_lines() {
        let json = r#"
{"_type":"ptag","name":"JSON_OUTPUT_VERSION"}
{"_type":"tag","name":"foo","path":"a.c","line":4,"kind":"function","signature":"(int x)"}
"#;
        let entries = parse_ctags_json(json, Path::new("/proj")).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "foo");
        assert_eq!(entries[0].path, PathBuf::from("/proj/a.c"));
        assert_eq!(entries[0].line, 4);
    }

    #[test]
    fn definition_line_dedup_keeps_upstream() {
        let lsp = json!([{
            "uri": "file:///a.c",
            "range": {"start": {"line": 3, "character": 5}, "end": {"line": 3, "character": 8}}
        }]);
        let tags = json!([{
            "uri": "file:///a.c",
            "range": {"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 0}}
        }, {
            "uri": "file:///b.c",
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}}
        }]);
        let merged = fold_tags("textDocument/definition", lsp, &tags);
        let arr = merged.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["range"]["start"]["character"], 5);
        assert_eq!(arr[1]["uri"], "file:///b.c");
    }

    #[test]
    fn completion_tags_after_upstream_labels() {
        let lsp = json!({"isIncomplete": false, "items": [{"label": "foo"}]});
        let tags = json!({"items": [{"label": "foo"}, {"label": "foobar"}]});
        let merged = fold_tags("textDocument/completion", lsp, &tags);
        let labels: Vec<_> = merged["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, ["foo", "foobar"]);
    }

    #[test]
    fn content_root_stops_at_git() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let nested = repo.join("src");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(repo.join(".git")).unwrap();
        let file = nested.join("a.c");
        fs::write(&file, "int a;\n").unwrap();
        let root = content_root(&file, dir.path()).unwrap();
        assert_eq!(root, repo);
    }

    #[test]
    fn index_queries_ingested_json() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.c");
        let mut f = fs::File::create(&src).unwrap();
        writeln!(f, "int foo(void) {{ return 1; }}").unwrap();
        let mut idx = Index::open(dir.path().to_path_buf());
        idx.ingest(
            parse_ctags_json(
                r#"{"_type":"tag","name":"foo","path":"a.c","line":1,"kind":"function","signature":"(void)"}"#,
                dir.path(),
            )
            .unwrap(),
        );
        let def = idx.definition("foo");
        assert_eq!(def[0]["range"]["start"]["line"], 0);
        let hover = idx.hover("foo");
        assert!(hover["contents"]["value"].as_str().unwrap().contains("foo"));
        let comps = idx.completion("fo");
        assert_eq!(comps["items"][0]["label"], "foo");
    }
}
