//! 进程内符号索引：ctags JSON 扫盘，缓存在用户目录，查询走内存。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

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
    lsp_exts: HashSet<String>,
    lsp_filenames: HashSet<String>,
}

impl Index {
    pub fn skip_lsp_sources(&mut self, exts: HashSet<String>, filenames: HashSet<String>) {
        self.lsp_exts = exts;
        self.lsp_filenames = filenames;
    }

    fn is_lsp_source(&self, path: &Path) -> bool {
        if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
            if self.lsp_filenames.contains(&name.to_ascii_lowercase()) {
                return true;
            }
        }
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| self.lsp_exts.contains(&ext.to_ascii_lowercase()))
    }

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
        if is_library_path(path) {
            tracing::debug!(path = %path.display(), "skip tags index for library path");
            return;
        }
        let Some(root) = content_root(path, &self.workspace) else {
            return;
        };
        if is_library_path(&root) {
            tracing::debug!(root = %root.display(), "skip tags index for library root");
            return;
        }
        self.ensure_root(&root);
    }

    /// 只加载已有缓存，不跑 ctags。`autoIndex` 为假时 didOpen 走这条。
    /// 缓存过期也加载；之后 didSave 会按文件增量更新。
    pub fn hydrate_file(&mut self, path: &Path) {
        let Some(root) = content_root(path, &self.workspace) else {
            return;
        };
        if self.indexed_roots.contains(&root) {
            return;
        }
        if self.load_root(&root) {
            tracing::info!(root = %root.display(), "loaded tag index from cache");
            self.indexed_roots.insert(root);
        }
    }

    /// 编辑器显式请求：给这个文件所在 content root 重新生成索引。
    pub fn index_now(&mut self, path: &Path) -> anyhow::Result<PathBuf> {
        let root = content_root(path, &self.workspace)
            .ok_or_else(|| anyhow::anyhow!("file is outside the workspace"))?;
        self.indexed_roots.remove(&root);
        self.rebuild_root(&root)?;
        Ok(root)
    }

    pub fn refresh_file(&mut self, path: &Path) {
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let Some(root) = content_root(&canon, &self.workspace) else {
            return;
        };
        if !self.indexed_roots.contains(&root) {
            return;
        }
        match run_ctags_files(
            canon.parent().unwrap_or(&canon),
            std::slice::from_ref(&canon),
        ) {
            Ok(entries) => self.replace_file(&canon, entries),
            Err(err) => tracing::warn!(%err, path = %canon.display(), "ctags file"),
        }
        self.save_root(&root);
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
        if let Err(err) = self.rebuild_root(root) {
            tracing::warn!(%err, root = %root.display(), "ctags root");
        }
    }

    fn rebuild_root(&mut self, root: &Path) -> anyhow::Result<()> {
        let entries = run_ctags_root(root)?;
        self.clear_root(root);
        let n = entries.len();
        self.ingest(entries);
        self.save_root(root);
        self.indexed_roots.insert(root.to_path_buf());
        tracing::info!(root = %root.display(), n, "built tag index");
        Ok(())
    }

    fn load_root(&mut self, root: &Path) -> bool {
        let path = self.root_cache_path(root);
        let Ok(bytes) = fs::read(&path) else {
            return false;
        };
        let Ok(cache) = serde_json::from_slice::<RootCache>(&bytes) else {
            return false;
        };
        self.ingest(cache.entries);
        true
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

    fn clear_root(&mut self, root: &Path) {
        let files: Vec<PathBuf> = self
            .by_file
            .keys()
            .filter(|path| path.starts_with(root))
            .cloned()
            .collect();
        for path in files {
            self.remove_file(&path);
        }
    }

    fn save_root(&self, root: &Path) {
        let mut cache = RootCache::default();
        for (path, entries) in &self.by_file {
            if !path.starts_with(root) {
                continue;
            }
            if let Ok(meta) = fs::metadata(path) {
                cache
                    .mtimes
                    .insert(path.to_string_lossy().into_owned(), file_mtime(&meta));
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
            if self.is_lsp_source(&e.path) {
                continue;
            }
            self.by_name
                .entry(e.name.to_ascii_lowercase())
                .or_default()
                .push(e.clone());
            self.by_file.entry(e.path.clone()).or_default().push(e);
        }
    }

    fn replace_file(&mut self, path: &Path, entries: Vec<Entry>) {
        self.remove_file(path);
        self.ingest(entries);
    }

    fn remove_file(&mut self, path: &Path) {
        if let Some(old) = self.by_file.remove(path) {
            for e in old {
                if let Some(list) = self.by_name.get_mut(&e.name.to_ascii_lowercase()) {
                    list.retain(|x| x.path != e.path || x.line != e.line || x.name != e.name);
                }
            }
        }
    }

    pub fn definition(&self, name: &str) -> Value {
        let locs: Vec<Value> = self.lookup(name).iter().map(|e| e.location()).collect();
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
            "sortText": format!("~{}", self.name),
            "lspmuxSource": "ctags"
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
    // 上游 URI 用正斜杠。留下反斜杠的话，同一行对不上，定义会多出一条。
    let s = path.to_string_lossy().replace('\\', "/");
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest);
    // `file:///D:/a.sh` 去掉 scheme 后是 `/D:/a.sh`。这个字符串当 cwd
    // 传给 CreateProcess 会失败，格式化进程起不来。
    #[cfg(windows)]
    let decoded = strip_drive_slash(decoded);
    let path = PathBuf::from(decoded);
    (!path.as_os_str().is_empty()).then_some(path)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).expect("two hex bytes");
            out.push(u8::from_str_radix(hex, 16).expect("hex digit"));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out)
        .unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
}

#[cfg(windows)]
fn strip_drive_slash(path: String) -> String {
    let b = path.as_bytes();
    if b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        path[1..].to_string()
    } else {
        path
    }
}

pub fn content_root(file: &Path, workspace: &Path) -> Option<PathBuf> {
    if !file.starts_with(workspace) && file != workspace {
        return None;
    }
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
        None
    }
}

/// 对标 CLion 的 Library Files：落在工具链 sysroot / 依赖缓存里，或路径是那种缓存的固定布局。
pub(crate) fn is_library_path(path: &Path) -> bool {
    is_library_path_with(path, toolchain_roots())
}

pub(crate) fn is_library_path_with(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| path.starts_with(root)) || has_library_layout(path)
}

fn toolchain_roots() -> &'static [PathBuf] {
    static ROOTS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    ROOTS.get_or_init(discover_toolchain_roots)
}

fn discover_toolchain_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.as_os_str().is_empty() {
            return;
        }
        if roots.iter().any(|r| p.starts_with(r)) {
            return;
        }
        roots.retain(|r| !r.starts_with(&p));
        roots.push(p);
    };

    if let Ok(v) = std::env::var("RUSTUP_HOME") {
        add(PathBuf::from(v));
    } else if let Some(home) = home_dir() {
        add(home.join(".rustup"));
    }
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".cargo")));
    if let Some(cargo) = cargo_home {
        add(cargo.join("registry"));
        add(cargo.join("git"));
    }
    if let Ok(v) = std::env::var("GOROOT") {
        add(PathBuf::from(v));
    }
    if let Ok(v) = std::env::var("GOMODCACHE") {
        add(PathBuf::from(v));
    }
    if let Ok(v) = std::env::var("GOPATH") {
        for p in std::env::split_paths(&v) {
            add(p.join("pkg").join("mod"));
        }
    } else if let Some(home) = home_dir() {
        add(home.join("go").join("pkg").join("mod"));
    }

    if let Some(sysroot) = probe_stdout("rustc", &["--print", "sysroot"]) {
        add(PathBuf::from(sysroot));
    }
    if let Some(json) = probe_stdout("go", &["env", "-json", "GOROOT", "GOMODCACHE", "GOPATH"]) {
        add_go_env(&mut add, &json);
    }

    #[cfg(unix)]
    {
        add(PathBuf::from("/usr/include"));
        add(PathBuf::from("/usr/local/include"));
    }

    tracing::debug!(?roots, "tag library roots");
    roots
}

fn add_go_env(add: &mut impl FnMut(PathBuf), json: &str) {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return;
    };
    for key in ["GOROOT", "GOMODCACHE"] {
        if let Some(s) = v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
            add(PathBuf::from(s));
        }
    }
    if let Some(gp) = v.get("GOPATH").and_then(Value::as_str) {
        for p in std::env::split_paths(gp) {
            add(p.join("pkg").join("mod"));
        }
    }
}

fn probe_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let s = s.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
}

/// 依赖缓存的目录形状，跟装在哪无关：crates.io 源码总是 `registry/src`，Go module 总是 `pkg/mod`。
pub(crate) fn has_library_layout(path: &Path) -> bool {
    let n = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    const LAYOUTS: &[&str] = &[
        "/rustlib/src/",
        "/registry/src/",
        "/git/checkouts/",
        "/pkg/mod/",
        "/site-packages/",
        "/dist-packages/",
        "/node_modules/",
    ];
    LAYOUTS.iter().any(|s| n.contains(s))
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

fn loc_uri(v: &Value) -> String {
    let raw = v
        .get("uri")
        .or_else(|| v.get("targetUri"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let uri = raw.replace('\\', "/");
    // Windows 上 `D:` 和 `d:` 是同一个文件，上游和索引经常各写一种。
    #[cfg(windows)]
    let uri = uri.to_ascii_lowercase();
    uri
}

fn loc_span(v: &Value) -> Option<(u64, u64)> {
    let mut start = None;
    let mut end = None;
    for (start_ptr, end_ptr) in [
        ("/range/start/line", "/range/end/line"),
        ("/targetRange/start/line", "/targetRange/end/line"),
        (
            "/targetSelectionRange/start/line",
            "/targetSelectionRange/end/line",
        ),
    ] {
        let Some(line) = v.pointer(start_ptr).and_then(Value::as_u64) else {
            continue;
        };
        start = Some(start.map_or(line, |cur: u64| cur.min(line)));
        let line_end = v.pointer(end_ptr).and_then(Value::as_u64).unwrap_or(line);
        end = Some(end.map_or(line_end, |cur: u64| cur.max(line_end)));
    }
    Some((start?, end?))
}

/// 索引往往指着名字所在行，上游范围可能从属性或文档注释开始。
/// 行号落在上游范围内，或起点只差一行，就当同一处。
fn same_symbol(upstream: &Value, tags: &Value) -> bool {
    if loc_uri(upstream) != loc_uri(tags) {
        return false;
    }
    let Some((us, ue)) = loc_span(upstream) else {
        return false;
    };
    let Some((ts, _)) = loc_span(tags) else {
        return false;
    };
    (us..=ue).contains(&ts) || ts.abs_diff(us) <= 1
}

fn fold_locations(upstream: Value, tags: &Value) -> Value {
    let mut out = match upstream {
        Value::Null => Vec::new(),
        Value::Array(a) => a,
        other => vec![other],
    };
    let upstream_len = out.len();
    let extras = match tags {
        Value::Array(a) => a.clone(),
        Value::Null => Vec::new(),
        other => vec![other.clone()],
    };
    for loc in extras {
        if out[..upstream_len]
            .iter()
            .any(|have| same_symbol(have, &loc))
        {
            continue;
        }
        let uri = loc_uri(&loc);
        let line = loc_span(&loc).map(|(start, _)| start);
        let dup = out[upstream_len..]
            .iter()
            .any(|have| loc_uri(have) == uri && loc_span(have).map(|(start, _)| start) == line);
        if !dup {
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
        Value::Array(a) => a
            .iter()
            .map(markup_to_string)
            .collect::<Vec<_>>()
            .join("\n"),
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
    for item in &mut items {
        if let Some(obj) = item.as_object_mut() {
            obj.entry("lspmuxSource").or_insert(json!("lsp"));
        }
    }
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
    for mut t in tag_items {
        let label = t
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if seen.insert(label) {
            if let Some(obj) = t.as_object_mut() {
                obj.insert("lspmuxSource".into(), json!("ctags"));
            }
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
    fn file_uri_posix_path() {
        let path = uri_to_path("file:///tmp/a.sh").unwrap();
        assert_eq!(path, PathBuf::from("/tmp/a.sh"));
    }

    #[cfg(windows)]
    #[test]
    fn file_uri_windows_drive() {
        let path = uri_to_path("file:///D:/UserData/Temp/a.sh").unwrap();
        assert_eq!(path, PathBuf::from(r"D:\UserData\Temp\a.sh"));
        let encoded = uri_to_path("file://localhost/D%3A/Program%20Files/a.sh").unwrap();
        assert_eq!(encoded, PathBuf::from(r"D:\Program Files\a.sh"));
        assert_eq!(uri_to_path("file:///t.sh").unwrap(), PathBuf::from("/t.sh"));
    }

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
    fn definition_tags_inside_upstream_range_dropped() {
        let lsp = json!([{
            "targetUri": "file:///a.rs",
            "targetRange": {
                "start": {"line": 10, "character": 0},
                "end": {"line": 40, "character": 1}
            },
            "targetSelectionRange": {
                "start": {"line": 14, "character": 7},
                "end": {"line": 14, "character": 10}
            }
        }]);
        let tags = json!([{
            "uri": "file:///a.rs",
            "range": {"start": {"line": 12, "character": 0}, "end": {"line": 12, "character": 0}}
        }, {
            "uri": "file:///a.rs",
            "range": {"start": {"line": 80, "character": 0}, "end": {"line": 80, "character": 0}}
        }]);
        let merged = fold_tags("textDocument/definition", lsp, &tags);
        let arr = merged.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["targetSelectionRange"]["start"]["line"], 14);
        assert_eq!(arr[1]["range"]["start"]["line"], 80);
    }

    #[test]
    fn definition_tags_one_line_off_dropped() {
        let lsp = json!([{
            "uri": "file:///D:/proj/a.rs",
            "range": {"start": {"line": 10, "character": 4}, "end": {"line": 10, "character": 7}}
        }]);
        let tags = json!([{
            "uri": "file:///D:\\proj\\a.rs",
            "range": {"start": {"line": 11, "character": 0}, "end": {"line": 11, "character": 0}}
        }]);
        let merged = fold_tags("textDocument/definition", lsp, &tags);
        let arr = merged.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["range"]["start"]["character"], 4);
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
        assert_eq!(merged["items"][0]["lspmuxSource"], "lsp");
        assert_eq!(merged["items"][1]["lspmuxSource"], "ctags");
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
    fn content_root_outside_workspace_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("proj");
        let lib = dir.path().join("std").join("src");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&lib).unwrap();
        let file = lib.join("macros.rs");
        fs::write(&file, "fn x() {}\n").unwrap();
        assert_eq!(content_root(&file, &ws), None);
    }

    #[test]
    fn library_layout_not_host_paths() {
        assert!(has_library_layout(Path::new(
            "/opt/x/lib/rustlib/src/rust/library/std/src/macros.rs"
        )));
        assert!(has_library_layout(Path::new(
            "/opt/cargo/registry/src/index.crates.io-hash/foo-1.0.0/src/lib.rs"
        )));
        assert!(has_library_layout(Path::new(
            "/opt/go/pkg/mod/github.com/foo@v1.0.0/bar.go"
        )));
        assert!(has_library_layout(Path::new(
            "/opt/py/lib/python3/dist-packages/requests/api.py"
        )));
        assert!(!has_library_layout(Path::new(
            "/home/eason/work/projects/lspmux/src/main.rs"
        )));
        assert!(!has_library_layout(Path::new("/home/eason/test/main.rs")));
    }

    #[test]
    fn library_path_uses_toolchain_roots() {
        let roots = [PathBuf::from("/opt/my-go")];
        assert!(is_library_path_with(
            Path::new("/opt/my-go/src/fmt/print.go"),
            &roots
        ));
        assert!(!is_library_path_with(
            Path::new("/opt/my-go-project/src/main.go"),
            &roots
        ));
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

    #[test]
    fn hydrate_loads_stale_cache_without_ctags() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("proj");
        fs::create_dir_all(&workspace).unwrap();
        let src = workspace.join("a.c");
        fs::write(&src, "int foo;\n").unwrap();
        let cache_dir = dir.path().join("cache");
        fs::create_dir_all(&cache_dir).unwrap();

        let mut idx = Index::open(workspace.clone());
        idx.cache_dir = cache_dir.clone();
        idx.ingest(vec![Entry {
            name: "foo".into(),
            path: src.clone(),
            line: 1,
            kind: "variable".into(),
            signature: None,
        }]);
        idx.save_root(&workspace);

        let cache_path = idx.root_cache_path(&workspace);
        let mut cache: RootCache = serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
        cache.mtimes.insert(src.to_string_lossy().into_owned(), 0);
        fs::write(&cache_path, serde_json::to_vec(&cache).unwrap()).unwrap();

        let mut loaded = Index::open(workspace);
        loaded.cache_dir = cache_dir;
        loaded.hydrate_file(&src);
        assert!(
            !loaded.definition("foo").is_null(),
            "stale cache should hydrate"
        );
    }

    #[test]
    fn clear_root_drops_only_that_root() {
        let mut idx = Index::default();
        let root = PathBuf::from("/proj");
        idx.ingest(vec![
            Entry {
                name: "foo".into(),
                path: PathBuf::from("/proj/a.c"),
                line: 1,
                kind: "variable".into(),
                signature: None,
            },
            Entry {
                name: "bar".into(),
                path: PathBuf::from("/other/b.c"),
                line: 1,
                kind: "variable".into(),
                signature: None,
            },
        ]);
        idx.clear_root(&root);
        assert!(idx.definition("foo").is_null());
        assert!(!idx.definition("bar").is_null());
    }

    #[test]
    fn lsp_sources_stay_out_of_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let mut idx = Index::open(dir.path().to_path_buf());
        idx.skip_lsp_sources(
            std::collections::HashSet::from(["rs".into()]),
            std::collections::HashSet::new(),
        );
        idx.ingest(vec![
            Entry {
                name: "foo".into(),
                path: PathBuf::from("/proj/a.rs"),
                line: 1,
                kind: "function".into(),
                signature: None,
            },
            Entry {
                name: "bar".into(),
                path: PathBuf::from("/proj/Makefile"),
                line: 1,
                kind: "target".into(),
                signature: None,
            },
        ]);
        assert!(idx.definition("foo").is_null());
        assert_eq!(idx.definition("bar")[0]["range"]["start"]["line"], 0);
    }
}
