# lspmux

给只能挂一个语言服务器的编辑器用的 stdio 进程。它转发真正的语言服务器；后续会把 Universal Ctags 索引做成并列的源（可与 LSP 同开，也可只开一路），用来换掉 Emacs 的 citre，并把 server 装到自己的目录里。

实现语言：**Rust**。当前里程碑是 LSP 聚合，用来换掉 Emacs 里的 rass HTML 预设。规格见 [docs/design.md](docs/design.md)，需求见 [docs/requirements.md](docs/requirements.md)，任务见 [TASKS.md](TASKS.md)。给 agent 的入口是 [AGENTS.md](AGENTS.md)。

```bash
cargo install --path . --bin lspmux
# eglot 全部 mode 只连 lspmux（见 ~/.emacs.d 的 init-lsp.el）
# Emacs 配置把本仓钉在 vendor/lspmux submodule；那边 cargo install --path vendor/lspmux
```

Emacs 菜单在 [emacs/lspmux-async.el](emacs/lspmux-async.el)。`init-lsp.el` 从 submodule 加载它。进程仍由 eglot 拉起。

配置（没有文件时内置 HTML 三条）：

- Linux：`~/.config/lspmux/config.toml`
- Windows：`%AppData%\lspmux\config.toml`
- 工作区根可选 `lspmux.toml`，按 `languageId` 覆盖

```toml
[[language]]
id = "html"
servers = ["vscode-html", "vscode-css", "typescript"]

[[server]]
name = "vscode-html"
argv = ["vscode-html-language-server", "--stdio"]

[[server]]
name = "vscode-css"
argv = ["vscode-css-language-server", "--stdio"]

[[server]]
name = "typescript"
argv = ["typescript-language-server", "--stdio"]
```

`html` 会把 `<script>` 切成 JavaScript 发给 typescript，`<style>` 切成 CSS 发给 vscode-css。区域外换成空格、换行保留，行列号与原文一致。vscode-html 仍看整份 HTML。

`format` 是 stdin/stdout 的 PATH argv。配了就盖过该语言上游自带的格式化（typescript 做跳转，prettier 做 `SPC f`）。未配才走 LSP。内置只有 `shellscript` / `sh` → `shfmt`。

stdout 只有 LSP 消息。日志：`LSPMUX_LOG=debug` 或 `lspmux serve -v`。

许可证还没定。
