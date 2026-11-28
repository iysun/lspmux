# 需求

编号稳定，废弃时标明 `STATUS: 废弃` 并指向替代项。实现以 MUST 为准；与 [design.md](./design.md) 冲突时先改文档再改代码。

状态：`T1` = 当前已落地的里程碑（替换 rass）。`T5` 的 lspmux 通知与 Emacs 菜单已实现；旧的请求-应答补全仍保留，给还没切菜单的编辑器。未标里程碑的是后续。

## 产品

| ID | 级别 | 里程碑 | 陈述 |
|----|------|--------|------|
| REQ-MUX | MUST | T1 | lspmux 对编辑器是单个 stdio LSP server，对上游是 LSP 客户端。 |
| REQ-STDOUT | MUST | T1 | stdout 只有 `Content-Length` LSP 帧。自身日志和上游 stderr 走 stderr。 |
| REQ-HTML | MUST | T1 | 默认配置把 `html` 接到 vscode-html、vscode-css、typescript 三条 argv。 |
| REQ-PATH-ARGV | MUST | T1 | T1 不安装语言服务器。配置里的 argv 按 PATH / 绝对路径拉起。拉起失败则跳过该上游，其余继续。 |
| REQ-CONFIG | MUST | T1 | 用户 TOML（XDG/`%AppData%`）为主体；工作区根 `lspmux.toml` 按 `languageId` 覆盖 `servers`（以及 T3 的 `tags`）。无配置文件时用内置语言表（C/Python/JS/HTML/CSS/Go/Rust）。 |
| REQ-COMPLETION | MUST | T1 | 转发 `textDocument/completion` 与 `completionItem/resolve`。resolve 必须回到产生该 item 的上游。转给上游的 initialize 固定声明 `snippetSupport`（vscode-html 否则不公布 completionProvider）。编辑器自己没声明时，把 snippet 收成纯文本再回给编辑器。 |
| REQ-EMBED | MUST | T1 | `languageId` 为 `html` 时，`<script>`（无 type、module、javascript、ecmascript、babel）切成 JavaScript 发给名为 `typescript` 的上游，`<style>` 切成 CSS 发给名为 `vscode-css` 的上游。区域外换成空格、换行保留，URI 和行列号不变。`vscode-html` 收到原文。`application/json` 等不切。带 `position` 的请求按光标所在区域过滤这三路。 |
| REQ-MERGE | MUST | T1 | 多上游结果按设计表合并：定义类去重、补全/codeAction 拼接、formatting/rename 只走第一个。同一 URI 的 `publishDiagnostics` 按上游保留最近一次，合并后再转给编辑器，并带上上游名。 |
| REQ-SYNC | MUST | T1 | 对编辑器声明增量同步，自留文档文本。各上游按其 `textDocumentSync` 收 Full 或 Incremental。REQ-EMBED 切出来的两路例外，`didChange` 始终整篇替换。 |
| REQ-CANCEL | MUST | T1 | `$/cancelRequest` 只发给已经收到原请求的上游。 |
| REQ-PROGRESS | SHOULD | T1 | 上游进度 token 加上游名前缀再给编辑器，避免碰撞。 |
| REQ-WINDOWS | SHOULD | T1 | Windows 拉起子进程带 `CREATE_NO_WINDOW`（Linux 无操作）。 |
| REQ-NO-TAGS | MUST | T1 | T1 不建索引、不调 ctags、不提供 `tags` 子命令。 |
| REQ-NO-INSTALL | MUST | T1 | T1 不提供 `install` 子命令，不下载 npm/GitHub 包。 |
| REQ-CLI-SERVE | MUST | T1 | `lspmux` 与 `lspmux serve` 都进入语言服务器。`--config` / `LSPMUX_CONFIG` 可指定 TOML。 |
| REQ-TESTS | MUST | T1 | 帧、合并、转发有自动测试；转发测试用假上游，不依赖本机语言服务器、不启动 Emacs。 |
| REQ-EGLOT | MUST | T1 | Emacs 所有 eglot 托管 mode 只连 `lspmux`。 |
| REQ-LAZY | MUST | T1 | 按 `languageId` 第一次需要时再启动对应上游。打开 HTML 不得拉起 clangd/gopls。 |

## 后续（T3/T4）

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-TAGS | MUST | 替换 Emacs 的 citre。tags 是进程内引擎（不拉 ctags-lsp 子进程），与上游按 `[[language]]` 独立开关。索引只落在用户缓存目录，不在仓库写 `tags` 文件，也没有 `tags` 子命令。范围是 eglot 的 workspace（通常为 git 根）；workspace 下若套多个仓，按嵌套根切 content root，第一次 didOpen 再索引，不扫未打开的兄弟仓。**不索引 SDK / 包缓存**：工具链 sysroot 和依赖缓存布局；跳进库源码只走上游 LSP。**自动索引默认关**，由 `initializationOptions.autoIndex` 或 `lspmux/index` 打开。启动时加载到内存，过期文件才跑 Universal Ctags；`didSave` 按文件增量写回磁盘和内存。查询不调用 `ctags` / `readtags`。两个都开时 definition 按 URI+行去重并保留上游精确位置，hover / documentSymbol / workspace-symbol / completion 合并（补全 tags 项按 label 去重接在后面）。诊断、references 不走 tags。 |
| REQ-INSTALL | MUST | `lspmux install` 把注册表里的包装进自有目录，转发用绝对路径 argv。 |
| REQ-FORMAT-ARGV | MUST | `[[language]].format` 是 PATH argv（stdin = 文档全文，stdout = 格式化结果）。配了非空 `format` 时，`textDocument/formatting` 与 `rangeFormatting` 走 argv，不走上游。未配才走声明了 formatting 的第一个上游。缺二进制或非 0 退出则回 LSP 错误。不把 formatter 包成 LSP 子进程。 |

## T5 — 异步推送

贴近 lsp-bridge 的分工，不是再做一个补全菜单库。lspmux 在进程里等上游、合并、过滤，做完用通知推给编辑器。编辑器发完通知就返回，只在回调里画菜单。T1 的请求-应答仍可用；T5 通知是 Emacs 菜单这条链路。

通用聚合超时（3 秒）继续用于其它多上游请求。补全单独计时。

| ID | 级别 | 里程碑 | 陈述 |
|----|------|--------|------|
| REQ-ASYNC-SPLIT | MUST | T5 | 补全、`completionItem/resolve`、hover、definition 由编辑器发通知、lspmux 再推通知。编辑器不得为这些结果调用会等待回应的 LSP request。文档同步仍用标准 `didOpen` / `didChange` / `didSave` / `didClose`。 |
| REQ-ASYNC-TICK | MUST | T5 | 上述通知带整数 `tick`。推送带回同一个 `tick`。编辑器只应用仍等于当前 `tick` 的推送。 |
| REQ-ASYNC-COMPLETE | MUST | T5 | `lspmux/complete` 在 lspmux 内向该位置相关的上游取补全并合并，再推一次 `lspmux/completion`（一份 `items`）。不把各上游的原始响应交给编辑器。合并规则与现有补全拼接相同（`isIncomplete` 取或）。 |
| REQ-ASYNC-BUDGET | MUST | T5 | 补全有单独的聚合上限，默认 300ms，短于通用 3 秒。到点用已经拿到的结果推送，并把 `isIncomplete` 设为真。上限内全部相关上游都已返回则立即推送。晚到且 `tick` 仍有效时可以再推一次同一 `tick` 的更新。 |
| REQ-ASYNC-CANCEL | MUST | T5 | 新的补全 `tick` 或 `lspmux/cancel` 取代旧 `tick` 时，向已经收到旧补全请求的上游发 `$/cancelRequest`。被取消的 `tick` 不再推送。 |
| REQ-ASYNC-FILTER | MUST | T5 | 推送前在 lspmux 内按 `prefix` 丢掉对不上的项。编辑器只对已经推送的列表做后续收窄。 |
| REQ-ASYNC-RESOLVE | MUST | T5 | `lspmux/resolve` 只发给产生该 item 的上游（`data` 里的 lspmux 标记），结果用 `lspmux/resolveResult` 推回。 |
| REQ-ASYNC-SNIPPET | MUST | T5 | 这条链路上编辑器具备 snippet。推送保留 `insertTextFormat: 2` 和 `textEdit`，不收成纯文本。展开由编辑器的 yasnippet 做。 |
| REQ-ASYNC-NAV | MUST | T5 | `lspmux/hover`、`lspmux/definition` 走同一套 `tick`。结果分别是 `lspmux/hoverResult`、`lspmux/definitionResult`。悬停多路内容仍拼成一份 markup。 |
| REQ-ASYNC-DIAG | MUST | T5 | `textDocument/publishDiagnostics` 仍按上游合并后推送。编辑器在空闲时交给 flymake，不在按键路径上等待诊断。 |
| REQ-ASYNC-EMBED | MUST | T5 | HTML 的 `<script>` / `<style>` 切分、区域外空格、行列号不变。这些在推送前完成，规则同 REQ-EMBED。 |
| REQ-ASYNC-MENU | MUST | T5 | 编辑器在 `lspmux/completion` 的 `tick` 仍有效时画出候选菜单。LSP 候选不走 eglot 的 `completion-at-point`，也不走 corfu / completion-preview 的同步 capf。lspmux 不画界面。 |
| REQ-ASYNC-NARROW | MUST | T5 | 菜单已经显示时用户继续输入：编辑器先用新前缀收窄手里的列表，并发送新的 `lspmux/complete`。 |
| REQ-ASYNC-TESTS | MUST | T5 | 假上游测试：慢上游时 300ms 量级就推送且 `isIncomplete` 为真；取消后的 `tick` 不再推送；HTML script 位置不会问 vscode-css。不启动 Emacs，不依赖本机语言服务器。 |

Emacs 客户端在 [emacs/lspmux-async.el](../emacs/lspmux-async.el)（菜单、按键、`gd` / `gh`、yasnippet）。Rust 进程不画界面。`~/.emacs.d` 只加载这份文件，并关掉同步补全。

## 非目标（现在）

- 单独的 peek 窗口（定义跳转由 Emacs 客户端处理 `lspmux/definitionResult`）。T5 以外不增加自定义 LSP 方法；T5 只增加上表那些 `lspmux/*` 通知，不做通用插件 API
- Copilot、TabNine、Codeium 以及其它非 LSP 补全后端
- lspmux 画候选菜单或行内灰字。LSP 候选不走行内灰字；本地词预览留在编辑器
- 在项目仓库生成或读取 `tags` 文件；没有 `lspmux tags` 子命令
- 安装 Node / ctags / 注册表以外的 server
- 把本仓库变成 mason 那种上百个包的市场
