# 设计

lspmux 是一个进程，对编辑器扮演单个语言服务器，对上游扮演客户端。实现语言是 **Rust**。

当前落地的是 **T1：LSP 聚合**（替换 rass）。tags 与 install 仍是规格，代码未做。

编辑器只保留一条 stdio。stdout 上只有 LSP 消息（`Content-Length` 帧）。lspmux 自己的日志和上游的 stderr 都走 lspmux 的 stderr，不进 stdout。

```mermaid
flowchart LR
  editor["编辑器"] <-->|stdio| mux["lspmux"]
  mux --> up["上游语言服务器"]
  mux --> tags["落盘符号索引（T3）"]
  mux --> fmt["PATH formatter（stdin/stdout）"]
  mux --> pkg["安装目录里的可执行文件（T4）"]
```

## 要解决的事

Emacs 的 eglot 一个 buffer 只能连一个 server。现在的配置因此拆成三截：

- HTML 用 rass 把 vscode-html、vscode-css、typescript-language-server 收成一个进程。
- C/C++、Python、JS/TS 各挂各的 server。没有覆盖到的跳转/补全靠 citre 查 tags。eglot 会把头插 `eglot-xref-backend`，tags 还得在 hook 里抢回优先级。T3 把这一截收进 mux，卸掉 citre。
- server 二进制来自 scoop、pip、npm。rass 用 `CreateProcess` 拉子进程，解析不了 npm 的 `.cmd` 壳，HTML 预设才套了 `cmd /c`。

lspmux 把这三截收进同一个程序：转发、tags 源、安装。T1 只做转发。Neovim 的 mason 只对应第三截；这里的安装是子命令，下载进自有目录，转发时用登记好的 argv，不靠 `PATH`。

## 边界

lspmux 接管：

- 按配置拉起零个或多个上游，转发 LSP（按 `languageId` 第一次用到再启动）。
- 维护一份落盘的符号索引，查询时加载到内存，作为和上游并列的源（T3），不是语义空了才顶上。
- 按 `[[language]].format` 跑 PATH 上的 stdin/stdout 工具；配了就盖过上游自带的格式化（替换 Emacs apheleia）。
- 安装并记录第一版那几个 server 的启动 argv（T4）。

编辑器继续做：

- 选择哪个 buffer 连接 lspmux（eglot 的 `eglot-server-programs`）。
- 跳转 UI。definition 的位置列表由 Emacs 客户端在 `lspmux/definitionResult` 里跳转（`gd` / `M-.`）。多条用 `completing-read`，不再用 `citre-peek`，也不交给 xref。

Universal Ctags 是本机依赖，只在建索引 / 增量更新时调用。install 子命令不负责装 ctags。查询路径不调用 `ctags` 或 `readtags`。

## 命令

| 命令 | 作用 | 何时有 |
|---|---|---|
| `lspmux`、`lspmux serve` | 语言服务器，stdio。eglot 直接把这个 argv 配进 `eglot-server-programs` | T1 |
| `lspmux install [name...]` | 把注册表里的包装进安装目录 | T4 |

`serve` 不负责下载。二进制不在时，这一路上游视为没有；该语言若开了 tags，索引这一路照常。缺失写到 stderr。

## 配置

两份 TOML，字段相同。用户配置是主体；工作区根如果有 `lspmux.toml`，按 `languageId` 覆盖 `servers` 和 `tags`。没有用户文件时用内置语言表（C/Python/JS/HTML/CSS/Go/Rust 的 PATH argv）。

用户配置与安装目录：

- Windows：`%AppData%\lspmux\config\config.toml`，包放在 `%AppData%\lspmux\pkg\<name>\<version>\`
- 其它：`$XDG_CONFIG_HOME/lspmux`（缺省 `~/.config/lspmux`），包放在同目录的 `pkg/`

```toml
# languageId 与 LSP textDocument.languageId 一致，不写编辑器的 mode 名。
[[language]]
id = "c"
servers = ["clangd"]
tags = true            # 默认 true：LSP 和 tags 一起

[[language]]
id = "python"
servers = ["pyright"]
tags = false           # 只要 LSP

[[language]]
id = "makefile"
servers = []
tags = true            # 只要 tags

[[language]]
id = "shellscript"
servers = []
format = ["shfmt"]     # 配了就盖过 LSP 自带格式化；stdin/stdout

[[server]]
name = "clangd"
argv = ["clangd"]

[ctags]
enable = true          # 总闸。false 时所有 language 都不读索引
symbol_timeout = "300ms"
```

每个 `[[language]]` 三路独立：`servers` 空 = 不拉 LSP；`tags = false` 或不在表里 = 不查索引；`format` 省略或 `[]` = 没有 argv 格式化。省略 `tags` 等于 `true`。未出现在表里的 `languageId` 没有上游，也不查 tags、不跑 formatter。`[ctags].enable = false` 盖过所有 `tags = true`。

`format` 不是 LSP 上游：mux 把文档全文写进 stdin，读 stdout 当新文本，回一条覆盖全文件的 `TextEdit`（`rangeFormatting` 同样整篇替换，不切片段）。argv 里的 `$FILE` 换成文档路径；工作目录是文件所在目录（prettier / shfmt 的配置文件靠这个）。缺二进制或非 0 退出回错误，不装成空编辑。**配了非空 `format` 就盖过上游的 formatting**（typescript-language-server / vscode-html 仍做跳转和诊断，但 `SPC f` 走 prettier / oxfmt / shfmt）。未配才走 `servers` 里第一个声明了 `documentFormattingProvider` 的。overlay 只写 `format` 时不要改 `servers`。

用户配置示例（不进内置表，本机没有 prettier 时不要写）：

```toml
[[language]]
id = "javascript"
format = ["prettier", "--stdin-filepath", "$FILE"]

[[language]]
id = "typescript"
format = ["prettier", "--stdin-filepath", "$FILE"]

[[language]]
id = "html"
format = ["prettier", "--stdin-filepath", "$FILE"]
```

`oxfmt --stdin-filepath $FILE` 同理。eslint 是 linter，`--fix --stdin` 能塞进这条 argv，但不是这个模型的首选。

T1 的 `servers` 是上面 `[[server]]` 的 `name`，argv 直接拉起。T4 起名字才指向注册表包；未展开的绝对路径规则不变。一个 `languageId` 下列出多个，就是现在 rass 聚合 HTML 的那种接法。`symbol_timeout` 只限制向上游要 `workspace/symbol` 时等多久（T3）。

## 生命周期

`initialize` 里拿到 `workspaceFolders`（没有则用 `rootUri`），叠工作区配置，立刻用合成能力应答编辑器。某 `languageId` 第一次 `didOpen`（或带该文档的请求）时才拉起对应上游，把存下的 `initialize` 转给它们；拉起失败或超时则丢掉这一路。

对编辑器使用 Incremental，自己留着文档文本。每个上游在它自己的 `initialize` 里协商同步方式，lspmux 把增量翻译成那个上游要的形态。

`didOpen` / `didChange` / `didClose` / `didSave` 发给该 `languageId` 下的全部上游。stdin 关闭、或收到 `shutdown` + `exit` 时，结束全部上游再退出。

`html` 会切分，和 vscode-html 的嵌入文档一样：`<script>`（含 `type="module"`）收成 JavaScript 发给 typescript，`<style>` 收成 CSS 发给 vscode-css，区域外换成空格、换行保留，所以行列号不用换算。vscode-html 仍收到整份 HTML。`application/json` 这类 script 不切进 JavaScript。光标在 script 里的请求只问 typescript 和 vscode-html，在 style 里只问 vscode-css 和 vscode-html，其余只问 vscode-html。同一 URI 上多个上游的 `publishDiagnostics` 合并成一次再给编辑器，避免后到的空列表把先到的错误清掉。

诊断只来自上游的 `textDocument/publishDiagnostics`。同一 URI 先按上游合并再转给编辑器；`source` 若空则填上游的名字。tags 不产生诊断。转给上游的 `initialize` 去掉编辑器的 `textDocument.diagnostic`：lspmux 不向编辑器公布 `diagnosticProvider`，编辑器不会 pull。上游若看到这项，会改发 `workspace/diagnostic/refresh` 而不再推送，eglot 没有这个请求的处理，打开文件之后的新错误就不再出现。

取消（`$/cancelRequest`）只转给已经收到原请求的上游。进度 token 在 lspmux 里加包名前缀再转给编辑器，避免两个上游撞 token。

对编辑器的能力是合成的（含 completion triggerCharacters）；上游真实能力只用于内部路由。动态注册补未知能力仍未做。

转给上游的 `initialize` 固定带上 `completionItem.snippetSupport`。vscode-html 没有这项就不声明 `completionProvider`，补全请求会被按能力滤掉。编辑器自己的 initialize 没声明 snippet 支持时，回给它的补全项（含 `completionItem/resolve`）把 `insertTextFormat: 2` 收成纯文本：`$n` / `${n}` 去掉，`${n:default}` 留下 default，`${n|a,b|}` 取第一项，然后把 format 改成 `1`。编辑器声明了支持则原样转发。

## 多个上游怎么发

同一个 `languageId` 挂了多个上游时：

| 方法 | 发给谁 |
|---|---|
| 文档同步 | 全部。`html` 时 `vscode-html` 收原文；名为 `vscode-css` 的上游收 `<style>` 切出来的 `css`；名为 `typescript` 的上游收 `<script>` 切出来的 `javascript`。区域外是空格，换行保留。这两路的 `didChange` 改成整篇替换 |
| definition、hover、references、documentHighlight、typeDefinition、implementation、declaration | 全部（声明了对应 capability 的），结果合并去重 |
| documentSymbol | 全部上游。有层级的结果优先于扁平 `SymbolInformation`。T3 若该语言开了 tags，再并上索引里的扁平项 |
| codeAction、completion | 全部，列表接在一起 |
| completionItem/resolve、codeAction/resolve | 只发给产生该 item 的上游（item.`data` 里带 lspmux 标记） |
| 带 `position` 的请求（仅 `html`） | 光标在 script 里去掉 `vscode-css`，在 style 里去掉 `typescript`，其余位置这两路都去掉。其它名字的上游不过滤 |
| formatting、rangeFormatting | 该语言配了 `format` 则跑 argv，不发给上游。未配才发给 `servers` 里第一个声明了该能力的。HTML 未配 formatter 时因此要把 `vscode-html` 放在第一位，且 `provideFormatter = true`，否则会落到 typescript，整篇替换会把 HTML 写成切出来的空白文档 |
| rename | 只发给 `servers` 里第一个声明了该能力的 |
| workspace/symbol | T1：全部上游拼接。T3：开了 tags 的语言把索引命中与上游拼在一起 |
| 其它请求 | 第一个上游 |

definition / hover / references 的合并键是 URI + 范围。hover 在协议里只能回一个对象：多路上游的内容用 markdown 拼在一起。`workspace/symbol` 的合并键是名字 + URI + 行。补全 `isIncomplete` 取或。

## tags 什么时候出结果

T3。tags 是和上游并列的源，不是补位。某 `languageId` 是否查索引只看上一节的开关，不看上游有没有返回。

| 方法 | 只 LSP | 只 tags | 两个都开 |
|---|---|---|---|
| definition、hover | 上游，合并去重 | 索引 | 上游与 tags 并在一起；definition 按 URI+行去重，冲突留上游 |
| documentSymbol | 上游（有层级优先） | 扁平 `SymbolInformation` | 上游非空则保留其形状，再接索引里合并键没见过的项 |
| workspace/symbol | 上游拼接 | 索引里对得上查询串的项 | 先上游（`symbol_timeout` 内），再接索引里没见过的项 |
| references、rename、codeAction、诊断 | 上游；没有上游就空 | 空 | 只有上游 |
| formatting、rangeFormatting | 有 `format` 则 argv，否则上游；都没有则空 | `format` argv；没有则空 | 有 `format` 则 argv，否则上游 |
| completion | 上游（T1 已做） | 索引（kind / signature 做 `detail`） | 上游与 tags 拼接，tags 项 `label` 去重后接在后面 |

两个都开时 **按 URI+行去重，冲突留上游的精确位置**，丢掉 tags 那条。tags 独有的符号（上游没报到的文件/名字）仍然留下。这不是「上游非空就丢掉全部 tags」，也不是把列号为 0 的 tags 命中和 LSP 的精确 range 当成两条。剩余多于一条时由编辑器列出 `Location[]`（peek 的数据）。

tags 的位置经常只有行号和 ex pattern。列号在那一行里再搜符号；pattern 行则先在文件里找回那一行。找不到列时用 0。

## 索引

T3。tags 是 **进程内引擎**，不是再拉一个 `ctags-lsp` 子进程。

对标 CLion / IntelliJ 的 stub index：**磁盘是权威缓存，内存是查询热路径**。不是 ctags-lsp 那种每次启动对工作区全量扫一遍只放 RAM。eglot 每个项目起一个 lspmux，全量扫会把打开项目变慢，重启也白干。

索引范围跟 eglot 的 workspace 走（`workspaceFolders` / `rootUri`），不是「Emacs 启动时的当前目录」。本机 `project.el` 默认是 **git 根**：`~/work/projects` 下每个仓各自一个 eglot、各自一个 lspmux、各自一份缓存。不同语言的兄弟仓互不扫描、符号也不会混在一个 `main` 里。这是主路径。

若某个 workspace 根下面还套着多个 `.git` / `Cargo.toml` / `go.mod` / `compile_commands.json`（把整个工作目录当成一个项目打开时）：

- 把这些嵌套根当成 **content root**（对标 CLion 的 module），不要对父目录整树 `ctags -R`。
- 某个 content root 里第一次 `didOpen` 才索引它；没打开过的兄弟仓不扫。
- 跨仓跳转只覆盖已经编入索引的那些仓。
- **何时自动索引由编辑器决定**，mux 不认 Emacs。`initialize.initializationOptions.autoIndex`（或工作区 `lspmux.toml` 的 `[ctags] autoIndex`）为真才在 didOpen 时建索引；否则只加载已有缓存。手动：请求 `lspmux/index`（`{ "uri": "file://..." }`）。Emacs 在 `.project` / `.git` / `project-list-file` 时传 `autoIndex: true`，`SPC c` 调 `lspmux/index`。
- **库 / SDK 不当自动索引的 content root**（对标 CLion 的 External Libraries）：工具链 sysroot + 依赖缓存布局。workspace 外的路径忽略。

单仓多语言（一个 git 里既有 Rust 又有 Python）：仍是一个 mux。LSP 按 `languageId` 懒启动；tags 索引是语言无关的，ctags 一次扫这个仓。

落盘位置在用户缓存目录，**不进仓库**（CLion 的索引在 IDE system/index，不在项目树里）：

- Linux：`$XDG_CACHE_HOME/lspmux/indexes/<工作区根哈希>/`
- Windows：`%LOCALAPPDATA%\lspmux\indexes\<哈希>\`

里面是 mux 自己的格式（JSONL 或等价），外加一份「路径 → mtime」清单。启动时读进内存，按符号名分组。清单显示某文件过期、或缓存不存在，才对该文件（或整库）跑 Universal Ctags（`--output-format=json`，`--fields=+nksS`），写回磁盘和内存。

`didSave`：只对该文件跑 ctags，替换内存和磁盘里属于它的项。

**不在项目仓库写 `tags` 文件**，也没有 `lspmux tags` 子命令。传统 tags 是 citre / Vim 的产物，mux 不生成、不读取。

查询不调用 `ctags` / `readtags`。

## 安装

T4。注册表随程序走。第一版包名：`clangd`、`pyright`、`typescript`、`vscode-html`、`vscode-css`（后两个共用一份 npm 包）。argv 是绝对路径，npm 包走 `node` + 真实 `cli.js`，不经过 `.cmd`。Windows 拉起带 `CREATE_NO_WINDOW`。

## T1 范围

做：

- `serve`：拉起配置里的上游、文档同步、上表里的转发（含 completion）、HTML 的 script/style 切分、诊断按 URI 合并后转发、取消和进度 token。
- 配置：内置 HTML 默认 + 用户 TOML + 可选工作区覆盖。
- 假上游测试；Emacs HTML 条目优先 lspmux。

不做：install、peek 界面、自定义 LSP 方法。

T3 的完成标准是 **换掉 citre**。eglot 只连 lspmux；跳转、hover、符号、补全都由 mux 的上游和/或缓存目录里的索引出。Emacs 侧卸掉 `citre` 包、xref 抢优先级、`citre-completion-at-point`，以及 `SPC c` / `SPC u` / `SPC p`。跳转用已有的 `gd` / `M-.`（xref）；多条时出 *xref*，不再单独做 peek。本机不再需要 `readtags`；`ctags` 只在建索引和增量时用，输出进缓存目录，不进仓库。

## 实现之后怎么接 Emacs

改 `user-lisp/init-lsp.el` 的 `eglot-server-programs`，所有托管 mode 只指向 `lspmux`。

`languageId` 沿用 eglot 现在的映射：`html`（以及以后的 `c`、`cpp`、`python`、`javascript`、`typescript`、`typescriptreact`）。

这些在 T1 只动 HTML 那一行。

## Rust 的目录

见 [AGENTS.md](../AGENTS.md)。帧读写、切分和合并规则用夹具测试，不启动 Emacs。上游用 `fake_upstream` 测转发。真正接 eglot 是手工冒烟：打开 HTML 时 vscode-html 收到原文，css / typescript 收到切出来的文档，`<script>` 里的未定义名字能出现在诊断里。

## 已知取舍

- 对编辑器的 initialize 用合成能力，上游按语言懒启动。打开 HTML 不会拉 clangd。
- formatting：配了 `[[language]].format` 就走 argv；否则多上游时只走列表里第一个声明了该能力的。rename 仍只走第一个。`<script>` 里的名字因此不会交给 typescript 重命名。诊断、补全、跳转会问到它。
- `workspace/symbol` 的上游部分有超时（T3 与 tags 一起收紧）；T1 用通用聚合超时（3s），超时带着已经拿到的结果返回。
- 补全 item 的 `data` 会被包一层 lspmux 标记，好把 resolve 送回原上游。

## T5 异步推送

请求-应答仍在：直接发 `textDocument/completion` 的编辑器还会等到合并结果。Emacs 菜单不走那条，改发下面的通知。

分工对齐 lsp-bridge：等待、合并、过滤在 lspmux 进程里；编辑器只发通知、在推送到达时画菜单。lspmux 不画界面。不做 Copilot / TabNine 那类非 LSP 后端。

文档同步继续用标准通知（`didOpen` / `didChange` / `didSave` / `didClose`）。下面这些改成双向通知，编辑器不得再用会等待回应的 request：

| 编辑器 → lspmux | lspmux → 编辑器 | 载荷 |
|---|---|---|
| `lspmux/complete` | `lspmux/completion` | 进：`uri`、`position`、`tick`、`prefix`。出：`tick`、`isIncomplete`、`items` |
| `lspmux/cancel` |  | `tick`。无推送 |
| `lspmux/hover` | `lspmux/hoverResult` | 进：`uri`、`position`、`tick`。出：`tick`、markup 或空 |
| `lspmux/definition` | `lspmux/definitionResult` | 进：`uri`、`position`、`tick`。出：`tick`、`Location[]` |
| `lspmux/resolve` | `lspmux/resolveResult` | 进：`tick`、`item`。出：`tick`、`item` 或空 |

`tick` 是编辑器递增的整数。推送带回同一个数。编辑器丢掉与当前 `tick` 不一致的推送。

补全仍按「多个上游怎么发」的表选择上游并拼接，`isIncomplete` 取或。另外：

- 聚合上限默认 **300ms**，不是通用的 3 秒。到点推送已有项，并强制 `isIncomplete: true`。相关上游都已返回则马上推。
- 晚到的上游若该 `tick` 仍是当前补全，可以再推一次同一 `tick`，带上合并后的新列表。
- 新 `tick` 或 `lspmux/cancel` 只取消已经发出的旧补全，规则同 `$/cancelRequest`。取消之后不再推那个 `tick`。
- 推送前用 `prefix` 丢掉对不上的项。菜单打开后的进一步收窄由编辑器对已收到的列表做。
- 这条链路认为编辑器支持 snippet：不把 `insertTextFormat: 2` 收成纯文本。`data` 上的 lspmux 标记保留，resolve 回原上游。

hover 多路内容仍拼成一份 markup。definition 仍按 URI + 范围去重。HTML 切分在组这些请求之前完成。

诊断继续用合并后的 `textDocument/publishDiagnostics`。编辑器在空闲时交给 flymake。

Emacs 客户端是 [emacs/lspmux-async.el](../emacs/lspmux-async.el)。收到有效 `lspmux/completion` 再画菜单。`~/.emacs.d` 的 `init-lsp.el` 加载它，并让 LSP 候选不走 eglot 的 capf、corfu、completion-preview。继续输入时先收窄当前列表再发新的 `lspmux/complete`。接受 snippet 用 yasnippet。`gd` / `gh` 发 `lspmux/definition` 与 `lspmux/hover`，在对应推送里跳转或展示。进程本身不画界面。
