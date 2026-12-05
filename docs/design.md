# 设计

lspmux 是一个进程。对编辑器它是单个 stdio 语言服务器，对上游它是客户端。实现语言是 Rust。

编辑器一个 buffer 只能挂一个 server。lspmux 占住这一条连接，按 `languageId` 懒启动零个或多个上游，把结果合并后再交回编辑器。符号索引和 argv 格式化是另外两路来源，和上游并列，不靠再起一个语言服务器。

Emacs 侧是 [emacs/lspmux-client.el](../emacs/lspmux-client.el)：自己拉起 lspmux、管连接和文档同步、收诊断，再交给 flymake。补全、hover、定义、引用等走 [emacs/lspmux-async.el](../emacs/lspmux-async.el) 的通知。

本文只写**现在的行为**。配置怎么写见 [README.md](../README.md)。需求编号见 [requirements.md](./requirements.md)。还没做的见 [TASKS.md](../TASKS.md)。

stdout 上只有 LSP 的 `Content-Length` 帧。自身日志和上游的 stderr 都走 lspmux 的 stderr。

```mermaid
flowchart LR
  editor["编辑器"] <-->|stdio| mux["lspmux"]
  mux --> up["上游语言服务器"]
  mux --> tags["符号索引"]
  mux --> fmt["format argv"]
```

## 现在做什么

- 按配置拉起上游，转发 LSP，多路结果按下面的表合并。某 `languageId` 第一次用到才启动。
- `html` 固定三路上游，并把 `<script>` / `<style>` 切成独立文档。
- 进程内符号索引（Universal Ctags 只在建索引和增量时调用）。一个语言只走一条：`servers` 非空走上游，否则走索引。
- `format` argv：stdin 进全文，stdout 出结果。配了就盖过该语言上游自己的格式化。
- 两条补全/跳转链路都在：标准请求-应答，以及 `lspmux/*` 通知。Emacs 菜单走通知，避免在主线程上等待。
- 补全项保留 `additionalTextEdits` 和 `command`；`command` 另加 `lspmuxServer` 标记。多上游补全按 `sortText` 排，没有 `sortText` 时用 `label`。编辑器负责落编辑和执行 command。
- signature help 走标准 LSP 请求，合成能力里公布；Emacs 客户端用异步 eldoc 显示。
- Windows 上把 argv 收成 `CreateProcess` 能启动的程序（PATHEXT、shebang）。Linux 交给内核。

## 不做什么

- `lspmux install`。上游由 PATH 或绝对路径拉起，本程序不下载。
- 画菜单、行内灰字、peek 窗口。界面在编辑器。
- 动态注册上游在 initialize 之后才声明的能力。
- 在项目仓库里写或读 `tags` 文件。没有 `lspmux tags` 子命令。
- 多个 formatting 或 rename 上游。这两类只走列表里的第一个。
- Copilot / TabNine 一类非 LSP 补全。

## 配置

四层，后面的盖过前面的：

1. 编译进二进制的 `lspmux.default.toml`
2. `--config` / `LSPMUX_CONFIG`，否则是用户配置（Linux `$XDG_CONFIG_HOME/lspmux/config.toml`，缺省 `~/.config/lspmux/config.toml`；Windows `%AppData%\lspmux\config\config.toml`）
3. 编辑器 `initialize` 的 `initializationOptions.config`（JSON，字段与 toml 相同）
4. 工作区根的 `lspmux.toml`

同名 `[[server]]` 整段替换，只改 `initialization` 时必须把 `argv` 一起写上。`[[language]]` 只替换出现了的字段：没写 `servers` 就不改服务器列表，没写 `format` 就不改格式化。

| 字段 | 含义 |
|---|---|
| `servers` 省略 | 叠配置时不改这一项。内置表里每个语言都写了 |
| `servers = []` | 不拉 LSP |
| `servers = ["名", ...]` | 这些名字对应 `[[server]]`。一个语言多条就是 HTML 那种聚合 |
| `tags` 省略 | 没有服务器时查索引。有服务器时这条不起作用 |
| `tags = false` | 没有服务器也不查索引 |
| `format` 省略 | 不改。内置表里只有 `sh` / `shellscript` 配了 `shfmt` |
| `format = []` | 关掉 argv 格式化 |
| `format = ["shfmt", ...]` | 非空则 formatting 走这个 argv |
| 表里没有的 `languageId` | 不拉上游，查索引，不跑 formatter |
| `[ctags].enable = false` | 总闸，所有语言都不读索引 |
| `[ctags].autoIndex` | 默认关。为真时 `didOpen` 建索引 |

`initializationOptions.autoIndex` 与 `.config` 只给 mux。转给上游的 `initialize` 会删掉这两项。

内置表是一对一的 PATH argv，外加 `html` 三路（`vscode-html`、`vscode-css`、`typescript`，前两个带 `provideFormatter`），以及 `sh` / `shellscript`：`servers = []`，`format = ["shfmt"]`。没有 Java。含本机绝对路径的 argv（例如 jdtls 的 `--java-executable`）放用户配置，不要写进内置表，也不要在更靠后的一层再传同名 `server`。

`[[server]].initialization` 合并进该上游自己的 `initializationOptions`。

## 启动进程

`argv[0]` 是程序名，其余原样传给它。只搜 `PATH`，不搜当前目录，避免工程根里的同名 `.bat` 抢先运行。

Linux：内核执行。脚本有执行位和 shebang 即可。

Windows 上 `CreateProcess` 不查 `PATHEXT`，也不认 shebang。拉起前先收成可执行文件：

1. 每个 `PATH` 目录里先找同名文件（没有额外扩展名）。找到就用它。
2. 没有同名文件时，再按 `PATHEXT` 补扩展名。只认 `.com`、`.exe`、`.bat`、`.cmd`。`.js`、`.ps1`、`.vbs` 跳过。

| 找到的文件 | 怎么拉 |
|---|---|
| `.exe`、`.com` | 直接 `CreateProcess` |
| `.bat`、`.cmd` | 绝对路径交给 Rust `Command`，由标准库转成 `cmd.exe` 并转义。转义不了就失败 |
| 无扩展名，第一行是 `#!` | 改去启动解释器，脚本路径作为参数。`#!/usr/bin/env python3` 找不到 `python3` 时退回 `python`。`#!/usr/bin/env -S` 不支持。解释器链最多两层 |
| argv 里写了 `/` 或 `\` | 不搜 `PATH`。无扩展名时仍会试可启动的后缀 |

子进程带 `CREATE_NO_WINDOW`。

因此 npm 全局命令写成裸名字即可：Windows 上通常只有 `.cmd`，第二步会找到它。`jdtls.bat` 末尾有 `pause`，同名无扩展名脚本优先，不会去跑这个 bat。

格式化和索引要把 `file://` URI 收成路径。Windows 上 `file:///D:/a.sh` 去掉 scheme 后是 `/D:/a.sh`，不能当工作目录；盘符前的斜杠会去掉，`%20` 一类会解开。

## 生命周期

`initialize` 叠完配置后立刻用合成能力应答编辑器，不等上游。合成能力含 completion 的 triggerCharacters。上游的真实能力只用于内部路由。

某 `languageId` 第一次 `didOpen` 或第一次带该文档的请求时才拉上游，把存下的 `initialize` 转过去。拉起失败的那一路跳过，写 stderr，其余继续。上游 `initialize` 超过 15 秒还没回来就丢掉这一路，积压的请求继续。

对编辑器声明增量同步，自己留着文档全文。每个上游按其协商结果收 Full 或 Incremental。`didOpen` / `didChange` / `didClose` / `didSave` 发给该语言的全部上游。stdin 关闭，或 `shutdown` 之后的 `exit`，结束全部上游再退出。

转给上游的 `initialize` 固定声明 `completionItem.snippetSupport`（vscode-html 没有这项就不公布补全）。编辑器自己没声明 snippet 时，回给它的补全项把 `insertTextFormat: 2` 收成纯文本。声明了则原样转发。`lspmux/*` 那条链路视为编辑器会展开 snippet，不收成纯文本。

## 多个上游怎么发

| 方法 | 发给谁 |
|---|---|
| 文档同步 | 该语言的全部上游。`html` 见下一节 |
| definition、hover、references、documentHighlight、typeDefinition、implementation、declaration | 声明了对应能力的全部上游，结果合并 |
| signatureHelp | 声明了 `signatureHelpProvider` 的全部上游，取第一个非空结果 |
| documentSymbol | 全部上游。有层级的结果优先于扁平项。该语言没有服务器时才用索引 |
| codeAction、completion | 全部，列表接在一起。补全按 `sortText` 排，缺省用 `label` |
| inlayHint、codeLens、foldingRange | 声明了对应能力的全部上游，列表接在一起 |
| semanticTokens/full | 第一个声明了 `semanticTokensProvider` 的上游，不拼接 |
| completionItem/resolve、codeAction/resolve | 只发给产生该 item 的上游。`data` 里有 mux 标记，发出去之前剥掉 |
| formatting、rangeFormatting | 该语言 `format` 非空则跑 argv，不发给上游。否则发给 `servers` 里第一个声明了该能力的 |
| rename | 只发给 `servers` 里第一个声明了该能力的 |
| workspace/symbol | 全部上游，再接索引里没见过的项。等上游的上限是 `symbol_timeout`（默认 300ms） |
| 其它请求 | 第一个上游 |

定义类 / references 按 URI + 范围去重。hover 只能回一个对象，多路内容用 markdown 拼在一起。`workspace/symbol` 按名字 + URI + 行去重。补全的 `isIncomplete` 取或。

除补全外，多上游请求的聚合上限是 3 秒，超时带着已经拿到的结果返回。

诊断只来自上游的 `textDocument/publishDiagnostics`。同一 URI 按上游保留最近一次，合并后再转给编辑器；`source` 为空则填上游名。tags 不产生诊断。转给上游的 `initialize` 去掉编辑器的 `textDocument.diagnostic`：mux 不向编辑器公布 pull diagnostics。上游若看到这项，会改发 `workspace/diagnostic/refresh`；客户端现在能接住这个请求，但诊断仍以 push 为准。

`$/cancelRequest` 只发给已经收到原请求的上游。进度 token 加上游名前缀再给编辑器，避免两路撞 token。

## HTML

`languageId` 为 `html` 时：

- `vscode-html` 收整篇原文。
- 名为 `typescript` 的上游收 `<script>` 切出来的 JavaScript。认无 type、`module`、`javascript`、`ecmascript`、`babel`。`application/json` 不切。
- 名为 `vscode-css` 的上游收 `<style>` 切出来的 CSS。
- 区域外换成空格，换行保留，URI 和行列号不用换算。这两路的 `didChange` 是整篇替换。

带 `position` 的请求：光标在 script 里去掉 `vscode-css`，在 style 里去掉 `typescript`，其余位置这两路都去掉。其它名字的上游不过滤。

`vscode-html` 不设 `provideFormatter` 时不声明格式化，请求会落到列表里后面的 typescript。typescript 打开的是切出来的 JS，整篇替换会把 HTML 写成那份文档。所以内置把 `provideFormatter` 打开，并且 formatting 在未配 `format` 时走第一个声明了该能力的上游。

## 格式化

`format` 不是 LSP 上游。mux 把文档全文写入 stdin，读 stdout，回一条覆盖全文件的 `TextEdit`。`rangeFormatting` 同样整篇替换。argv 里的 `$FILE` 换成文档路径，工作目录是文件所在目录。10 秒没结束视为超时。缺程序、启动失败或非 0 退出回 LSP 错误，不装成空编辑。

## 符号索引

进程内引擎，不拉 `ctags-lsp`。磁盘上的缓存是权威副本，查询走内存。

范围是 `initialize` 里的 workspace（`workspaceFolders`，没有则 `rootUri`）。workspace 里再套 `.git` / `Cargo.toml` / `go.mod` / `compile_commands.json` 时，这些嵌套根是 content root：某个根里第一次需要索引才扫它，没打开过的兄弟仓不扫。工具链 sysroot 和依赖缓存不索引；workspace 外的路径忽略。单仓多语言仍是一个 mux，ctags 一次扫这个仓。

落盘不进仓库：

- Linux：`$XDG_CACHE_HOME/lspmux/indexes/<工作区根哈希>/`
- Windows：`%LOCALAPPDATA%\lspmux\indexes/<哈希>/`

某个 content root 第一次需要时读进内存。缓存不存在或过期时，自动模式才跑 Universal Ctags 重建该 root；`didSave` 只对该文件跑 ctags。查询不调用 `ctags` 或 `readtags`。

自动索引默认关。`initializationOptions.autoIndex` 或工作区 `[ctags] autoIndex` 为真时，`didOpen` 建索引。为假时 `didOpen` 只加载已有缓存；缓存过期也加载，之后 `didSave` 继续按文件增量更新。手动请求是 `lspmux/index`，参数 `{ "uri": "file://..." }`；它总是重新生成该 content root，并清掉该根下的旧项。

| 方法 | 有服务器 | 没有服务器 |
|---|---|---|
| definition、hover、documentSymbol、completion | 只问上游 | 只查索引 |
| workspace/symbol | 问已启动的上游，再接索引里其余语言的项 | 只查索引 |
| references、rename、codeAction、诊断 | 上游；没有就空 | 空 |
| formatting | 有 `format` 走 argv，否则上游 | 有 `format` 走 argv，否则空 |

索引经常只有行号。列号在那一行里再搜符号名；找不到就用 0。

## 异步通知

标准的 `textDocument/completion` 等请求仍会等到合并结果。Emacs 不走这条，改发通知：等、合并、过滤都在 lspmux 里，编辑器发完就返回，推送到达再画界面。

| 编辑器 → lspmux | lspmux → 编辑器 | 载荷 |
|---|---|---|
| `lspmux/complete` | `lspmux/completion` | 进：`uri`、`position`、`tick`、`prefix`。出：`tick`、`isIncomplete`、`items` |
| `lspmux/cancel` | | `tick`。无推送 |
| `lspmux/hover` | `lspmux/hoverResult` | 进：`uri`、`position`、`tick`。出：`tick`、markup 或空 |
| `lspmux/definition` | `lspmux/definitionResult` | 进：`uri`、`position`、`tick`。出：`tick`、`Location[]` |
| `lspmux/references` | `lspmux/referencesResult` | 进：`uri`、`position`、`tick`、`context`。出：`tick`、`Location[]` |
| `lspmux/typeDefinition` | `lspmux/typeDefinitionResult` | 同 definition |
| `lspmux/implementation` | `lspmux/implementationResult` | 同 definition |
| `lspmux/declaration` | `lspmux/declarationResult` | 同 definition |
| `lspmux/resolve` | `lspmux/resolveResult` | 进：`tick`、`item`。出：`tick`、`item` 或空 |

`tick` 由编辑器递增。推送带回同一个数；对不上当前 `tick` 的推送由编辑器丢掉。

Emacs 菜单打开时没有默认选中项。`C-n` / `C-p` 才选中候选；未选中时 `RET` 按该 mode 原本的绑定换行，选中后 `RET` 接受。`TAB` 接受当前候选，没有选中时接受第一条。

补全的聚合上限是 300ms。到点用已有项推送，并强制 `isIncomplete: true`。相关上游都已返回则马上推。晚到且这个 `tick` 仍是当前补全时，可以再推一次同一 `tick`。新 `tick` 或 `lspmux/cancel` 取消已经发出的旧补全，被取消的 `tick` 不再推送。推送前按 `prefix` 丢掉对不上的项；菜单打开之后的进一步收窄由编辑器对自己手里的列表做。

文档同步仍是标准的 `didOpen` / `didChange` / `didSave` / `didClose`。诊断仍是合并后的 `publishDiagnostics`。

补全项带 `lspmuxSource`：`lsp` 或 `ctags`。Emacs 菜单在名字左侧画对应图标。转给上游的 resolve 会去掉这个字段。

补全项里的 `additionalTextEdits` 原样保留。`command` 也保留，但加一个 mux 用的 `lspmuxServer` 标记，执行时剥掉并回到产生该 item 的上游。Emacs 接受候选时，把 `additionalTextEdits` 和主插入放在同一个 undo 组里，全部落完后发 `didChange`，再执行 `command`。`command` 用异步 `workspace/executeCommand`，不占 Emacs 主线程。resolve 回来的 item 若没有这个标记，mux 按发起 resolve 的上游补回。

Emacs 客户端是 [emacs/lspmux-async.el](../emacs/lspmux-async.el)。进程不画界面。客户端在菜单旁开文档面板；resolve 回来的 documentation 填进去，`M-d` 开关，`M-j` / `M-k` 滚动。没有图形界面时退回 `iys-notify`。

## 和编辑器的边界

lspmux 选择上游、合并、索引、格式化。编辑器选择哪个 buffer 连上这个进程，以及怎么画菜单、怎么跳转。

Emacs 客户端直接拉起 `lspmux`，不再经过 eglot。连接按项目根复用；`initialize` 后由客户端发 `didOpen` / `didChange` / `didSave` / `didClose`，并处理 `workspace/configuration`、`workspace/applyEdit`、`workspace/workspaceFolders` 等服务器请求。诊断存到 workspace，再交给 flymake。

上游 `initialize` 完成后，mux 发 `lspmux/upstreamCapabilities`，带 `server`、`languageIds` 和能力。客户端用它拿 semantic tokens legend，也会在能力到达后补发对应请求。xref、imenu、document highlight、inlay hints、code lens、semantic tokens、folding range 都在客户端；最后一个 buffer 关闭后，连接按空闲时间自动关闭。

Emacs 的导航入口：`gd` / `M-.` 定义，`gD` 类型定义，`gR` / `M-?` 引用，`C-c l t` 类型定义，`C-c l i` 实现，`C-c l c` 声明。引用结果交给 xref 列表。诊断由 flymake 管，`C-c l n` / `p` / `l` 是跳转和列表的包装。signature help 由客户端的异步 eldoc 请求，`C-c l s` 可手动刷新。`C-c l a` code action，`C-c l R` rename，`C-c l f` / `F` 格式化 buffer / region。
