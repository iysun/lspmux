use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub language: Vec<Language>,
    #[serde(default)]
    pub server: Vec<ServerSpec>,
    #[serde(default)]
    pub ctags: Ctags,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Language {
    pub id: String,
    /// `None` = 省略（overlay 时不改）；`Some([])` = 不拉 LSP。
    #[serde(default)]
    pub servers: Option<Vec<String>>,
    /// 只对没有 `servers` 的语言有效。省略视同 `true`。有服务器的语言不查索引。
    #[serde(default)]
    pub tags: Option<bool>,
    /// PATH argv：stdin = 文档全文，stdout = 格式化结果。
    /// `None` = 省略（overlay 时不改）；`Some([])` = 关掉。
    #[serde(default)]
    pub format: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ServerSpec {
    pub name: String,
    pub argv: Vec<String>,
    /// 合并进该上游 initialize 的 initializationOptions。
    /// vscode-html / vscode-css 只有 `provideFormatter = true` 才声明格式化。
    #[serde(default)]
    pub initialization: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Ctags {
    #[serde(default = "default_true")]
    pub enable: bool,
    /// 打开文件时是否自动建索引。默认关；编辑器在 initialize 里传 `autoIndex`，或工作区 TOML 打开。
    #[serde(default, alias = "autoIndex")]
    pub auto_index: bool,
    #[serde(default = "default_tags_file")]
    pub file: String,
    #[serde(default = "default_symbol_timeout")]
    pub symbol_timeout: String,
}

fn default_true() -> bool {
    true
}

fn default_tags_file() -> String {
    "tags".into()
}

fn default_symbol_timeout() -> String {
    "300ms".into()
}

impl Default for Ctags {
    fn default() -> Self {
        Self {
            enable: true,
            auto_index: false,
            file: default_tags_file(),
            symbol_timeout: default_symbol_timeout(),
        }
    }
}

impl Config {
    pub fn builtin() -> Self {
        parse_toml(include_str!("../lspmux.default.toml")).expect("builtin config")
    }

    pub fn load(explicit: Option<&Path>, workspace_root: Option<&Path>) -> Result<Self> {
        let mut cfg = Self::builtin();
        if let Some(path) = explicit {
            if path.exists() {
                cfg.overlay(load_file(path)?);
            }
        } else if let Some(path) = user_config_path() {
            if path.exists() {
                cfg.overlay(load_file(&path)?);
            }
        }
        if let Some(root) = workspace_root {
            cfg.overlay_workspace(root);
        }
        Ok(cfg)
    }

    pub fn overlay_workspace(&mut self, root: &Path) {
        let ws = root.join("lspmux.toml");
        if !ws.exists() {
            return;
        }
        match load_file(&ws) {
            Ok(extra) => self.overlay(extra),
            Err(err) => tracing::warn!(%err, path = %ws.display(), "workspace config"),
        }
    }

    pub fn from_toml_str(s: &str) -> Result<Self> {
        parse_toml(s)
    }

    pub fn from_value(value: &Value) -> Result<Self> {
        serde_json::from_value(value.clone()).context("parsing editor config")
    }

    pub fn overlay(&mut self, other: Config) {
        for lang in other.language {
            if let Some(existing) = self.language.iter_mut().find(|l| l.id == lang.id) {
                if lang.servers.is_some() {
                    existing.servers = lang.servers;
                }
                if lang.tags.is_some() {
                    existing.tags = lang.tags;
                }
                if lang.format.is_some() {
                    existing.format = lang.format;
                }
            } else {
                self.language.push(lang);
            }
        }
        for spec in other.server {
            if let Some(existing) = self.server.iter_mut().find(|s| s.name == spec.name) {
                *existing = spec;
            } else {
                self.server.push(spec);
            }
        }
        if other.ctags.file != default_tags_file() || !other.ctags.enable {
            self.ctags.enable = other.ctags.enable;
            self.ctags.file = other.ctags.file;
            self.ctags.symbol_timeout = other.ctags.symbol_timeout;
        }
        if other.ctags.auto_index {
            self.ctags.auto_index = true;
        }
    }

    pub fn server(&self, name: &str) -> Option<&ServerSpec> {
        self.server.iter().find(|s| s.name == name)
    }

    pub fn unique_servers(&self) -> Vec<&ServerSpec> {
        let mut seen = HashMap::new();
        let mut out = Vec::new();
        for lang in &self.language {
            for name in lang.servers.iter().flatten() {
                if seen.insert(name.as_str(), ()).is_none() {
                    if let Some(spec) = self.server(name) {
                        out.push(spec);
                    }
                }
            }
        }
        out
    }

    pub fn servers_for(&self, language_id: &str) -> Vec<&ServerSpec> {
        let Some(lang) = self.language.iter().find(|l| l.id == language_id) else {
            return Vec::new();
        };
        lang.servers
            .iter()
            .flatten()
            .filter_map(|name| self.server(name))
            .collect()
    }

    pub fn format_argv(&self, language_id: &str) -> Option<&[String]> {
        let argv = self
            .language
            .iter()
            .find(|l| l.id == language_id)?
            .format
            .as_deref()?;
        if argv.is_empty() { None } else { Some(argv) }
    }

    pub fn uses_lsp(&self, language_id: &str) -> bool {
        self.language
            .iter()
            .find(|l| l.id == language_id)
            .and_then(|l| l.servers.as_ref())
            .is_some_and(|names| names.iter().any(|name| !name.is_empty()))
    }

    /// 声明了服务器的语言只走上游。没声明的（表里没有，或 `servers = []`）走索引。
    pub fn tags_enabled_for(&self, language_id: &str) -> bool {
        if !self.ctags.enable || self.uses_lsp(language_id) {
            return false;
        }
        self.language
            .iter()
            .find(|l| l.id == language_id)
            .map(|l| l.tags.unwrap_or(true))
            .unwrap_or(true)
    }

    /// ctags 会扫整个 content root。这些扩展名和文件名属于有服务器的语言，不进索引。
    pub fn lsp_path_markers(&self) -> (HashSet<String>, HashSet<String>) {
        let mut exts = HashSet::new();
        let mut names = HashSet::new();
        for lang in &self.language {
            if !self.uses_lsp(&lang.id) {
                continue;
            }
            let more: &[&str] = match lang.id.as_str() {
                "c" => &["c", "h"],
                "cpp" => &["cpp", "cc", "cxx", "hpp", "hh", "hxx", "h"],
                "python" => &["py", "pyi"],
                "javascript" => &["js", "jsx", "mjs", "cjs"],
                "typescript" => &["ts", "mts", "cts"],
                "typescriptreact" => &["tsx"],
                "html" => &["html", "htm"],
                "css" => &["css"],
                "go" => &["go"],
                "rust" => &["rs"],
                "java" => &["java"],
                "go.mod" => {
                    names.insert("go.mod".into());
                    &[]
                }
                "go.work" => {
                    names.insert("go.work".into());
                    &[]
                }
                _ => &[],
            };
            exts.extend(more.iter().map(|ext| (*ext).to_string()));
        }
        (exts, names)
    }

    pub fn language_ids_for_server(&self, name: &str) -> Vec<&str> {
        self.language
            .iter()
            .filter(|l| l.servers.iter().flatten().any(|s| s == name))
            .map(|l| l.id.as_str())
            .collect()
    }
}

fn parse_toml(s: &str) -> Result<Config> {
    toml::from_str(s).context("parsing lspmux.toml")
}

fn load_file(path: &Path) -> Result<Config> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse_toml(&text)
}

pub fn user_config_path() -> Option<PathBuf> {
    directories::ProjectDirs::from("", "", "lspmux").map(|d| d.config_dir().join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn editor_json_overlays_language() {
        let mut cfg = Config::builtin();
        let extra = Config::from_value(&json!({
            "language": [{ "id": "java", "servers": [] }],
            "server": [{ "name": "from-editor", "argv": ["from-editor"] }]
        }))
        .unwrap();
        cfg.overlay(extra);
        assert!(cfg.servers_for("java").is_empty());
        assert!(!cfg.uses_lsp("java"));
        assert!(cfg.tags_enabled_for("java"));
        assert_eq!(cfg.server("from-editor").unwrap().argv, ["from-editor"]);
    }

    #[test]
    fn builtin_is_one_server_per_language() {
        let cfg = Config::builtin();
        assert!(!cfg.language.is_empty());
        let html: Vec<_> = cfg
            .servers_for("html")
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(html, ["vscode-html", "vscode-css", "typescript"]);
        assert_eq!(
            cfg.server("vscode-html").unwrap().initialization["provideFormatter"],
            Value::Bool(true)
        );
        assert_eq!(
            cfg.server("vscode-css").unwrap().initialization["provideFormatter"],
            Value::Bool(true)
        );
        for lang in &cfg.language {
            if lang.id == "html" {
                continue;
            }
            if lang.id == "sh" || lang.id == "shellscript" {
                assert_eq!(lang.servers.as_deref(), Some([].as_slice()), "{}", lang.id);
                assert_eq!(
                    cfg.format_argv(&lang.id).map(<[String]>::to_vec),
                    Some(vec!["shfmt".into()]),
                    "{}",
                    lang.id
                );
                assert!(cfg.tags_enabled_for(&lang.id), "{}", lang.id);
                continue;
            }
            assert_eq!(lang.servers.as_ref().map(Vec::len), Some(1), "{}", lang.id);
            assert!(lang.format.is_none(), "{}", lang.id);
        }
        for spec in &cfg.server {
            if spec.name == "vscode-html" || spec.name == "vscode-css" {
                continue;
            }
            assert!(spec.initialization.is_null(), "{}", spec.name);
        }
        assert_eq!(cfg.servers_for("javascript")[0].name, "typescript");
        assert_eq!(cfg.servers_for("cpp")[0].name, "clangd");
        assert_eq!(cfg.servers_for("python")[0].name, "pyright");
        assert_eq!(cfg.servers_for("go")[0].name, "gopls");
        assert_eq!(cfg.servers_for("rust")[0].name, "rust-analyzer");
        assert!(!cfg.tags_enabled_for("rust"));
        assert!(cfg.tags_enabled_for("unknown"));
        assert!(cfg.servers_for("java").is_empty());
        let (exts, names) = cfg.lsp_path_markers();
        assert!(exts.contains("rs"));
        assert!(exts.contains("h"));
        assert!(names.contains("go.mod"));
        assert!(!exts.contains("sh"));
    }

    #[test]
    fn workspace_overrides_language_servers() {
        let mut cfg = Config::builtin();
        cfg.overlay(
            Config::from_toml_str(
                r#"
                [[language]]
                id = "html"
                servers = ["typescript"]
                "#,
            )
            .unwrap(),
        );
        let names: Vec<_> = cfg
            .servers_for("html")
            .iter()
            .map(|s| s.name.as_str())
            .collect();
        assert_eq!(names, ["typescript"]);
    }

    #[test]
    fn tags_switch_is_per_language() {
        let cfg = Config::from_toml_str(
            r#"
            [[language]]
            id = "c"
            servers = ["clangd"]
            tags = true

            [[language]]
            id = "python"
            servers = ["pyright"]
            tags = false

            [[language]]
            id = "makefile"
            servers = []
            tags = true

            [[server]]
            name = "clangd"
            argv = ["clangd"]

            [[server]]
            name = "pyright"
            argv = ["pyright-langserver", "--stdio"]
            "#,
        )
        .unwrap();
        assert!(cfg.uses_lsp("c"));
        assert!(!cfg.tags_enabled_for("c"));
        assert!(!cfg.tags_enabled_for("python"));
        assert!(!cfg.uses_lsp("makefile"));
        assert!(cfg.tags_enabled_for("makefile"));
        assert!(cfg.servers_for("makefile").is_empty());
        assert!(cfg.tags_enabled_for("unknown"));
    }

    #[test]
    fn ctags_enable_false_disables_all_languages() {
        let cfg = Config::from_toml_str(
            r#"
            [[language]]
            id = "c"
            servers = ["clangd"]
            tags = true

            [ctags]
            enable = false
            "#,
        )
        .unwrap();
        assert!(!cfg.tags_enabled_for("c"));
        assert!(!cfg.tags_enabled_for("unknown"));
    }

    #[test]
    fn format_overlay_empty_disables() {
        let mut cfg = Config::from_toml_str(
            r#"
            [[language]]
            id = "sh"
            format = ["shfmt"]

            [[language]]
            id = "shellscript"
            format = ["shfmt"]
            "#,
        )
        .unwrap();
        cfg.overlay(
            Config::from_toml_str(
                r#"
                [[language]]
                id = "shellscript"
                servers = []
                format = []
                "#,
            )
            .unwrap(),
        );
        assert_eq!(cfg.format_argv("shellscript"), None);
        assert_eq!(
            cfg.format_argv("sh").map(<[String]>::to_vec),
            Some(vec!["shfmt".into()])
        );
    }

    #[test]
    fn format_overlay_keeps_servers() {
        let mut cfg = Config::builtin();
        cfg.overlay(
            Config::from_toml_str(
                r#"
                [[language]]
                id = "javascript"
                format = ["prettier", "--stdin-filepath", "$FILE"]
                "#,
            )
            .unwrap(),
        );
        assert_eq!(cfg.servers_for("javascript")[0].name, "typescript");
        assert_eq!(
            cfg.format_argv("javascript").map(<[String]>::to_vec),
            Some(vec![
                "prettier".into(),
                "--stdin-filepath".into(),
                "$FILE".into()
            ])
        );
    }
}
