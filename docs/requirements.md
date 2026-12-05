# 需求

编号稳定。废弃的条目保留 ID，标明替代项。与 [design.md](./design.md) 冲突时先改文档再改代码。

已实现的行为按设计文档。没做的只有文末那一节。

## 进程与转发

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-MUX | MUST | lspmux 对编辑器是单个 stdio LSP server，对上游是 LSP 客户端。 |
| REQ-STDOUT | MUST | stdout 只有 `Content-Length` LSP 帧。自身日志和上游 stderr 走 stderr。 |
| REQ-CLI-SERVE | MUST | `lspmux` 与 `lspmux serve` 都进入语言服务器。`--config` / `LSPMUX_CONFIG` 可指定 TOML，用来代替用户配置。工作区 `lspmux.toml` 仍后盖过。 |
| REQ-LAZY | MUST | 按 `languageId` 第一次需要时再启动对应上游。打开 HTML 不得拉起 clangd / gopls。上游 `initialize` 超过 15 秒没回来则丢掉这一路。 |
| REQ-PATH-ARGV | MUST | 不下载语言服务器。argv 按 PATH 或绝对路径拉起。拉起失败则跳过该上游，其余继续，原因写 stderr。 |
| REQ-WINDOWS | MUST | Windows 拉起前把 argv 收成可执行文件：同名文件优先于按扩展名查找；扩展名只认 `.com` / `.exe` / `.bat` / `.cmd`；`.bat` / `.cmd` 交给标准库转成 `cmd.exe`；无扩展名的 shebang 改去启动解释器，`python3` 可以退回 `python`。不搜当前目录。子进程带 `CREATE_NO_WINDOW`。Linux 交给内核，这一层是恒等。 |
| REQ-SYNC | MUST | 对编辑器声明增量同步，自留文档文本。各上游按其 `textDocumentSync` 收 Full 或 Incremental。HTML 切出来的两路 `didChange` 始终整篇替换。 |
| REQ-COMPLETION | MUST | 转发 `textDocument/completion` 与 `completionItem/resolve`。resolve 回到产生该 item 的上游。转给上游的 initialize 固定声明 `snippetSupport`。编辑器自己没声明时，把 snippet 收成纯文本再回给编辑器。 |
| REQ-COMPLETION-EXTRA | MUST | 补全项里的 `additionalTextEdits` 原样转给编辑器。`command` 带 `lspmuxServer` 标记；编辑器执行时把标记发回，mux 剥掉后只发给产生该 item 的上游。编辑器接受候选时先落主插入和附加编辑，再发 `didChange`，最后异步执行 `command`。 |
| REQ-COMPLETION-SORT | MUST | 多上游补全按 `sortText` 稳定排序；缺少 `sortText` 时用 `label`。单上游保持服务端顺序。 |
| REQ-EMBED | MUST | `languageId` 为 `html` 时，`<script>`（无 type、module、javascript、ecmascript、babel）切成 JavaScript 发给名为 `typescript` 的上游，`<style>` 切成 CSS 发给名为 `vscode-css` 的上游。区域外换成空格、换行保留，URI 和行列号不变。`vscode-html` 收到原文。`application/json` 等不切。带 `position` 的请求按光标所在区域过滤这三路。 |
| REQ-MERGE | MUST | 多上游结果按设计里的表合并：定义类去重、补全和 codeAction 拼接、formatting 和 rename 只走第一个。同一 URI 的 `publishDiagnostics` 按上游保留最近一次，合并后再转给编辑器，并带上上游名。 |
| REQ-CANCEL | MUST | `$/cancelRequest` 只发给已经收到原请求的上游。 |
| REQ-PROGRESS | SHOULD | 上游进度 token 加上游名前缀再给编辑器。 |
| REQ-DIAG-PUSH | MUST | 转给上游的 initialize 去掉 `textDocument.diagnostic`。mux 不向编辑器公布 pull diagnostics。 |
| REQ-SIGNATURE | MUST | 合成能力公布 `signatureHelpProvider`。`textDocument/signatureHelp` 发给声明了该能力的全部上游，取第一个非空结果；多上游上限 3 秒。 |
| REQ-TESTS | MUST | 帧、合并、转发、配置叠层、Windows 启动解析有自动测试。转发测试用假上游，不依赖本机语言服务器，不启动 Emacs。 |
| REQ-CLIENT | MUST | Emacs 客户端直接拉起 `lspmux`，不依赖 eglot。连接按项目根复用；菜单在 `emacs/lspmux-async.el`，连接、文档同步和诊断在 `emacs/lspmux-client.el`。 |
| REQ-CLIENT-SYNC | MUST | 客户端发 `initialize` / `initialized`，之后按 `didOpen` / `didChange` / `didSave` / `didClose` 同步。`didChange` 用 UTF-16 增量范围。 |
| REQ-CLIENT-REQUESTS | MUST | 客户端回答 `workspace/configuration`（未配置的 section 回 `{}` 而不是 null）、`workspace/applyEdit`、`workspace/workspaceFolders`；未知服务器请求回空。 |
| REQ-CLIENT-EDIT | MUST | rename、code action、formatting、rangeFormatting 和服务器发来的 WorkspaceEdit 都由客户端应用；文本编辑按倒序落点。 |
| REQ-CLIENT-DIAG | MUST | `publishDiagnostics` 按 URI 存在 workspace 里，交给 flymake；诊断不阻塞按键。 |
| REQ-CLIENT-FEATURES | MUST | Emacs 客户端提供 xref backend、imenu、document highlight、inlay hints、code lens、semantic tokens、folding range。lspmux 把对应请求路由到声明了能力的上游；多路上游的 inlay / code lens / folding 结果拼接。 |
| REQ-CLIENT-IDLE | SHOULD | 最后一个 buffer 关闭后，按 `lspmux-client-autoshutdown-delay` 空闲计时；到点仍空闲则关闭该项目的 lspmux 连接。 |
| REQ-EGLOT | — | 废弃，由 REQ-CLIENT 替代。 |
| REQ-DIAG-NAV | SHOULD | Emacs 提供 flymake 诊断的下一条、上一条、列表包装命令；诊断来源仍是 `publishDiagnostics`。 |

## 配置

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-CONFIG | MUST | 四层，后面盖过前面：内置表、用户配置（或 `--config`）、编辑器 `initializationOptions.config`、工作区 `lspmux.toml`。同名 `server` 整段替换。`language` 只替换出现了的字段。内置表是一对一 argv，外加 html 三路和这两路的 `provideFormatter`，以及 `sh` / `shellscript` 的 `shfmt`（不拉服务器）。Java 不在内置表里。未出现的 `languageId` 不拉上游、查索引、不跑 formatter。 |
| REQ-EDITOR-CONFIG | MUST | 编辑器配置是 JSON，字段与 toml 相同，在 `initialize` 时叠上。`initializationOptions` 里的 `autoIndex` 和 `config` 不得转给上游。 |
| REQ-NO-MACHINE-PATH | MUST | 内置表不写本机绝对路径。这种 argv 放用户配置。更靠后的一层不要再传同名 `server`，否则整段盖掉。 |

## 符号索引

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-TAGS | MUST | 进程内引擎，不拉 ctags-lsp。`servers` 非空的语言不查索引。没声明服务器的语言（表里没有，或 `servers = []`）只查索引；`tags = false` 可以再关掉。索引只在用户缓存目录，不在仓库写 `tags` 文件，也没有 `tags` 子命令。范围是 workspace；其下多个项目根按 content root 切，第一次需要时再索引。不索引工具链 sysroot、依赖缓存，以及已经声明了服务器的语言的源文件。自动索引默认关，只在 `initializationOptions.autoIndex` 或工作区 `[ctags] autoIndex` 为真时由 `didOpen` 建索引。查询不调用 `ctags` / `readtags`。`workspace/symbol` 先取上游，再接索引里其余语言的项。诊断、references、rename、codeAction 不走索引。 |
| REQ-TAGS-MANUAL | MUST | `autoIndex` 为假时，`didOpen` 只加载已有缓存，缓存过期也加载；之后 `didSave` 对已加载的 root 按文件增量更新。`lspmux/index` 总是重新生成该 content root，并清掉该根下的旧项。 |

`REQ-NO-TAGS` 废弃，由 REQ-TAGS 替代。

## 格式化

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-FORMAT-ARGV | MUST | `format` 是 argv：stdin 为文档全文，stdout 为格式化结果。非空时 `textDocument/formatting` 与 `rangeFormatting` 走 argv，不走上游。未配才走声明了 formatting 的第一个上游。`$FILE` 换成文档路径，工作目录是文件所在目录。Windows 上先把 `file://` URI 收成盘符路径。缺程序、启动失败或非 0 退出则回 LSP 错误。不把 formatter 包成 LSP 子进程。 |

## 异步通知

标准请求-应答保留，给不画菜单的编辑器。Emacs 的补全、悬停、定义、resolve 走通知。

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-ASYNC-SPLIT | MUST | 补全、resolve、hover、definition 由编辑器发通知，lspmux 再推通知。这条链路不得用会等待回应的 request。文档同步仍用标准 `didOpen` / `didChange` / `didSave` / `didClose`。 |
| REQ-ASYNC-TICK | MUST | 上述通知带整数 `tick`。推送带回同一个 `tick`。编辑器只应用仍等于当前 `tick` 的推送。 |
| REQ-ASYNC-COMPLETE | MUST | `lspmux/complete` 在进程内取该位置相关的上游并合并，再推 `lspmux/completion`。不把各上游的原始响应交给编辑器。`isIncomplete` 取或。 |
| REQ-ASYNC-BUDGET | MUST | 补全聚合上限默认 300ms。到点用已有结果推送，并把 `isIncomplete` 设为真。上限内都已返回则立即推送。晚到且 `tick` 仍有效时可以再推一次。其它多上游请求仍用 3 秒上限。 |
| REQ-ASYNC-CANCEL | MUST | 新的补全 `tick` 或 `lspmux/cancel` 取代旧 `tick` 时，向已经收到旧请求的上游发 `$/cancelRequest`。被取消的 `tick` 不再推送。 |
| REQ-ASYNC-FILTER | MUST | 推送前按 `prefix` 丢掉对不上的项。编辑器只对已经推送的列表做后续收窄。 |
| REQ-ASYNC-RESOLVE | MUST | `lspmux/resolve` 只发给产生该 item 的上游，结果用 `lspmux/resolveResult` 推回。 |
| REQ-ASYNC-SNIPPET | MUST | 这条链路保留 `insertTextFormat: 2`，不收成纯文本。展开由编辑器做。 |
| REQ-ASYNC-NAV | MUST | `lspmux/hover`、`lspmux/definition`、`lspmux/references`、`lspmux/typeDefinition`、`lspmux/implementation`、`lspmux/declaration` 走同一套 `tick`。结果是同名 `*Result`，位置列表为 `Location[]`。references 带 `context.includeDeclaration`。悬停多路仍拼成一份 markup。 |
| REQ-ASYNC-DOC | MUST | Emacs 菜单旁显示当前候选的 documentation 面板；resolve 回来时刷新，`M-d` 开关，`M-j` / `M-k` 滚动。没有图形界面时退回 `iys-notify`。 |
| REQ-ASYNC-DIAG | MUST | `publishDiagnostics` 仍按上游合并后推送。不在按键路径上等待诊断。 |
| REQ-ASYNC-EMBED | MUST | HTML 切分在组这些请求之前完成，规则同 REQ-EMBED。 |
| REQ-ASYNC-MENU | MUST | 编辑器在 `tick` 仍有效时画菜单。LSP 候选不走会阻塞的 `completion-at-point`。lspmux 不画界面。 |
| REQ-ASYNC-SELECT | MUST | 菜单打开时默认不选中候选。`C-n` / `C-p` 后才选中。未选中时 `RET` 走 mode 原本的换行绑定；选中后 `RET` 接受。`TAB` 接受当前候选，缺省接受第一条。 |
| REQ-ASYNC-NARROW | MUST | 菜单已经显示时继续输入：编辑器先收窄已有列表，并发送新的 `lspmux/complete`。 |
| REQ-ASYNC-TESTS | MUST | 假上游测试覆盖：慢上游在 300ms 量级推送且 `isIncomplete` 为真；取消后的 `tick` 不再推送；HTML script 位置不会问 vscode-css。不启动 Emacs。 |

## 未做

| ID | 级别 | 陈述 |
|----|------|------|
| REQ-INSTALL | MUST | `lspmux install` 把注册表里的包装进自有目录，转发用绝对路径 argv。现在没有这个子命令。 |

## 非目标

- 通用插件 API。自定义方法只有上表那些 `lspmux/*` 通知，外加请求 `lspmux/index`。
- 单独的 peek 窗口。
- Copilot、TabNine、Codeium 以及其它非 LSP 补全后端。
- lspmux 画菜单或行内灰字。
- 在项目仓库生成或读取 `tags` 文件。
- 变成上百个包的安装市场。安装语言服务器仍是使用方的事，直到 REQ-INSTALL 落地。
