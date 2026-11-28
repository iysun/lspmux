# 任务

只保留「正在做 / 下一步 / 以后」。做完把进行中的条目勾掉，不要删历史目标。

## 进行中

### T1b — 全部语言走 lspmux（懒启动）

- [x] initialize 立刻应答合成能力；按 languageId 第一次用到再拉上游
- [x] 内置配置覆盖 Emacs 现有语言（c/cpp/python/js/ts/html/css/go/rust）
- [x] Emacs `eglot-server-programs` 全部指向 `lspmux`
- [x] `cargo test` 通过

### T2 — 接真实语言服务器冒烟

本机 PATH 上装好三个 npm 语言服务器后，用 eglot 打开 HTML：诊断、定义、补全分别来自三个上游。缺二进制时记到记忆 issue，不要改 mux 去猜 `.cmd`（那是 T4）。

## 下一步

### T5 — 异步推送（贴近 lsp-bridge 的分工）

规格：[docs/requirements.md](docs/requirements.md) 的 T5、[docs/design.md](docs/design.md) 的 T5 节。代码已接上。手工冒烟还要在 Emacs 里看一次菜单。

**目标**：lspmux 在进程里等上游、合并、过滤，用通知把结果推回。编辑器发完通知就返回，回调到达再画菜单。不引入 Python，不保留 eglot 的同步补全 / hover / definition。

**lspmux**：

- [x] `lspmux/complete`、`cancel`、`hover`、`definition`、`resolve` 通知进；对应结果通知出，带 `tick`
- [x] 补全在进程内合并后推一份 `items`。默认 300ms 到点用已有结果推送，`isIncomplete` 为真；`tick` 仍有效时晚到的结果可以再推一次
- [x] 新 `tick` 或 cancel 向已发出的上游补全发 `$/cancelRequest`，过期 `tick` 不推送
- [x] 推送前按 `prefix` 过滤。resolve 回原上游
- [x] snippet 原样推送（不收成纯文本）。HTML script/style 切分不变
- [x] 假上游测试覆盖慢上游、取消、script 位置不问 css。`cargo test` 通过，不启动 Emacs

**Emacs 客户端**（[emacs/lspmux-async.el](emacs/lspmux-async.el)；`~/.emacs.d` 只加载它）：

- [x] 模式挂在 eglot 已经拉起的 lspmux 上（不另起进程，避免文档同步做两份）。补全、hover、definition、resolve 只发通知
- [x] `tick` 仍有效才画菜单。LSP 候选不进 eglot capf、corfu、completion-preview
- [x] 菜单开着时先按新前缀收窄已有列表，再发新的 `lspmux/complete`
- [x] 接受 snippet 用 yasnippet。诊断仍由 eglot 收 publishDiagnostics，flymake 空闲时画。`gd` / `gh` 走对应回调

**完成定义**：

- 打字时 Emacs 不在主线程上等待补全回应
- `cargo test` 不依赖本机语言服务器、不启动 Emacs
- 手工冒烟：HTML 里菜单能出 html/css/js 候选；一个上游变慢时，已返回的候选仍会推送

## 已完成

### T1 — LSP 聚合，替换 rass HTML

**目标**：`lspmux serve` 对编辑器是一个 stdio 语言服务器；按配置拉起多个上游，转发并合并，行为足以换掉 `~/.emacs.d/scripts/rass/html.py`。

**范围**：

- [x] 项目改成 Rust；AGENTS / 需求 / 设计 / 本文件
- [x] `serve`：initialize 时拉起配置里的上游，合并能力，文档同步，按下表转发
- [x] 默认配置覆盖 HTML：vscode-html + vscode-css + typescript-language-server（PATH 上的 argv，不装包）
- [x] 缺失的上游跳过，剩下的继续工作
- [x] 假上游集成测试：定义合并、补全合并、formatting 只走第一个、诊断按 URI 合并并带 source
- [x] HTML 的 `<script>` / `<style>` 切给 typescript / vscode-css，行列号与原文对齐
- [x] Emacs：`init-lsp.el` 的 HTML 条目优先 `lspmux`，保留 rass / 纯 html 回退

**完成定义**：

- `cargo test` 通过
- 不启动真实 html/css/ts server 也能证明 mux 正确
- 文档不再写「实现语言是 Go」

### T3 — 用 tags 源替换 citre

- [x] 进程内引擎：ctags JSON → `$XDG_CACHE_HOME/lspmux/indexes/`，查询走内存
- [x] 按 language 开关；definition URI+行去重留上游；hover / 符号 / 补全合并
- [x] `didOpen` 索引 content root；`didSave` 增量
- [x] 不索引 SDK/包缓存；workspace 外的 didOpen 忽略
- [x] 自动索引由 `autoIndex` 入参控制；`lspmux/index` 手动建；Emacs 项目才自动，`SPC c` 手动
- [x] Emacs 卸 citre；跳转用 `gd` / `M-.`
- [x] `cargo test` 通过（含 tags-only 假工作区）

### T3b — 非 LSP 格式化进 mux（argv formatter）

- [x] `[[language]].format`：stdin 全文 / stdout 替换；配了就盖过上游 formatting
- [x] 内置 `shellscript` / `sh` → `shfmt`
- [x] 假 formatter 集成测试；LSP 格式化仍优先
- [x] Emacs：`sh-mode` 挂 eglot → lspmux；卸 apheleia；`SPC f` 只走 `eglot-format`

### T4 — `lspmux install`

注册表 + 自有目录 + 绝对路径 argv。Windows 上 npm 包走 `node` + `cli.js`，不要 `cmd /c`。

## 以后

- 动态注册补 initialize 时未知的能力
- 多个 formatting / rename 上游（现在只走列表第一个）
- 许可证

## 冒烟（手工，不挡 T1）

- [ ] eglot 打开 `.html`，进程是 `lspmux` 不是 `rass`
- [ ] 改 `<style>` 能收到 css 诊断；`<script>` 里的未定义名字能收到 typescript 诊断；HTML 标签上没有 css 假错误
- [ ] 跳转 / 补全至少有一路可用
