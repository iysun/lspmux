# 设计

lspmux 是一个进程，对编辑器扮演单个语言服务器，对上游扮演客户端。实现语言是 **Rust**。

当前落地的是 **T1：LSP 聚合**（替换 rass）。tags 与 install 仍是规格，代码未做。

编辑器只保留一条 stdio。stdout 上只有 LSP 消息（`Content-Length` 帧）。lspmux 自己的日志和上游的 stderr 都走 lspmux 的 stderr，不进 stdout。

```mermaid
flowchart LR
  editor["编辑器"] <-->|stdio| mux["lspmux"]
  mux --> up["上游语言服务器"]
  mux --> tags["tags 内存索引（T3）"]
  mux --> pkg["安装目录里的可执行文件（T4）"]
```

## 要解决的事

Emacs 的 eglot 一个 buffer 只能连一个 server。现在的配置因此拆成三截：

- HTML 用 rass 把 vscode-html、vscode-css、typescript-language-server 收成一个进程。
- C/C++、Python、JS/TS 各挂各的 server。没有覆盖到的跳转靠 citre 查 tags。eglot 启动后会把头插 `eglot-xref-backend`，tags 回退还得在 hook 里抢回优先级。
- server 二进制来自 scoop、pip、npm。rass 用 `CreateProcess` 拉子进程，解析不了 npm 的 `.cmd` 壳，HTML 预设才套了 `cmd /c`。

lspmux 把这三截收进同一个程序：转发、tags 补位、安装。T1 只做转发。Neovim 的 mason 只对应第三截；这里的安装是子命令，下载进自有目录，转发时用登记好的 argv，不靠 `PATH`。

## 边界

lspmux 接管：

- 按配置拉起零个或多个上游，转发 LSP（按 `languageId` 第一次用到再启动）。
- 读工作区根的 `tags`，在约定的方法上补位（T3）。
- 安装并记录第一版那几个 server 的启动 argv（T4）。

编辑器继续做：

- 选择哪个 buffer 连接 lspmux（eglot 的 `eglot-server-programs`）。
- peek。协议里的 definition 返回位置列表，窗口不是 server 的事。
- 本地 tags 补全可以仍走 citre。T1 转发上游补全；不把 tags 并进补全。

Universal Ctags 是本机依赖。`lspmux tags` 调用 `PATH` 上的 `ctags` 来生成或更新索引。install 子命令不负责装 ctags。

查询路径上不调用 `ctags`。启动（以及 `tags` 文件变化）时把文件读进内存，按符号名分组。

## 命令

| 命令 | 作用 | 何时有 |
|---|---|---|
| `lspmux`、`lspmux serve` | 语言服务器，stdio。eglot 直接把这个 argv 配进 `eglot-server-programs` | T1 |
| `lspmux install [name...]` | 把注册表里的包装进安装目录 | T4 |
| `lspmux tags` | 在当前目录调 Universal Ctags，写出或更新 `./tags` | T3 |

`serve` 不负责下载。二进制不在时，这一路上游视为没有，T3 的 tags 补位仍然工作，缺失写到 stderr。

## 配置

两份 TOML，字段相同。用户配置是主体；工作区根如果有 `lspmux.toml`，按 `languageId` 覆盖服务器列表。没有用户文件时用内置语言表（C/Python/JS/HTML/CSS/Go/Rust 的 PATH argv）。

用户配置与安装目录：

- Windows：`%AppData%\lspmux\config.toml`，包放在 `%AppData%\lspmux\pkg\<name>\<version>\`
- 其它：`$XDG_CONFIG_HOME/lspmux`（缺省 `~/.config/lspmux`），包放在同目录的 `pkg/`

```toml
# languageId 与 LSP textDocument.languageId 一致，不写编辑器的 mode 名。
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

[ctags]
enable = true
file = "tags"          # 相对工作区根
symbol_timeout = "300ms"
```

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
| documentSymbol | 全部。任一上游返回非空就用上游的（有层级优先）；都空再用 tags（T3） |
| codeAction、completion | 全部，列表接在一起 |
| completionItem/resolve、codeAction/resolve | 只发给产生该 item 的上游（item.`data` 里带 lspmux 标记） |
| 带 `position` 的请求（仅 `html`） | 光标在 script 里去掉 `vscode-css`，在 style 里去掉 `typescript`，其余位置这两路都去掉。其它名字的上游不过滤 |
| formatting、rangeFormatting、rename | 只发给 `servers` 里第一个声明了该能力的。HTML 因此把 `vscode-html` 放在第一位。vscode-html / vscode-css 的 `initialization.provideFormatter` 必须为 true，否则它们不声明格式化，请求会落到 typescript。typescript 打开的是切出来的 JS，整篇替换会把 HTML 缓冲区写成那份空白文档 |
| workspace/symbol | T1：全部上游拼接。T3：tags 索引加上游 |
| 其它请求 | 第一个上游 |

definition / hover / references 的合并键是 URI + 范围。hover 在协议里只能回一个对象：多路上游的内容用 markdown 拼在一起。`workspace/symbol` 的合并键是名字 + URI + 行。补全 `isIncomplete` 取或。

## tags 什么时候出结果

T3。tags 是补位，不跟语义结果并成一次跳转。同名符号会有一堆命中，ctags 没有类型作用域，并进去会让一次跳转同时出现精确位置和一堆同名定义。

| 方法 | 规则 |
|---|---|
| definition | 用上游位置。上游全空、报错、超时，或该语言没有上游时，改用 tags。只返回一路 |
| hover | 用上游内容。上游全空时，用 tags 的 kind 和 signature |
| documentSymbol | 见上一节。tags 这一路是扁平的 `SymbolInformation` |
| workspace/symbol | 先取 tags 里对得上查询串的项，再把上游在 `symbol_timeout` 内返回的、合并键没见过的项接在后面。超时就带着已经拿到的结果返回 |
| references、formatting、rename、codeAction、诊断 | 只有上游。没有上游就空 |
| completion | 只走上游（T1 已做）。不并 tags |

tags 的位置经常只有行号和 ex pattern。列号在那一行里再搜符号；pattern 行则先在文件里找回那一行。找不到列时用 0。

一次 definition 命中多个 tags 项时，全部作为 `Location[]` 返回，由编辑器列出来。这就是 peek 的数据来源。

## 索引

T3。路径：工作区根 + 配置里的 `ctags.file`。格式 Universal Ctags。启动时读完，mtime 变化时整表换掉。

## 安装

T4。注册表随程序走。第一版包名：`clangd`、`pyright`、`typescript`、`vscode-html`、`vscode-css`（后两个共用一份 npm 包）。argv 是绝对路径，npm 包走 `node` + 真实 `cli.js`，不经过 `.cmd`。Windows 拉起带 `CREATE_NO_WINDOW`。

## T1 范围

做：

- `serve`：拉起配置里的上游、文档同步、上表里的转发（含 completion）、HTML 的 script/style 切分、诊断按 URI 合并后转发、取消和进度 token。
- 配置：内置 HTML 默认 + 用户 TOML + 可选工作区覆盖。
- 假上游测试；Emacs HTML 条目优先 lspmux。

不做：tags、install、懒启动、peek 界面、自定义 LSP 方法。

citre 可以从跳转链里拿掉的条件仍是 T3 的事。补全在 T1 已走上游，citre 的补全源可以留着当并集。

## 实现之后怎么接 Emacs

改 `user-lisp/init-lsp.el` 的 `eglot-server-programs`，所有托管 mode 只指向 `lspmux`。

`languageId` 沿用 eglot 现在的映射：`html`（以及以后的 `c`、`cpp`、`python`、`javascript`、`typescript`、`typescriptreact`）。

这些在 T1 只动 HTML 那一行。

## Rust 的目录

见 [AGENTS.md](../AGENTS.md)。帧读写、切分和合并规则用夹具测试，不启动 Emacs。上游用 `fake_upstream` 测转发。真正接 eglot 是手工冒烟：打开 HTML 时 vscode-html 收到原文，css / typescript 收到切出来的文档，`<script>` 里的未定义名字能出现在诊断里。

## 已知取舍

- 对编辑器的 initialize 用合成能力，上游按语言懒启动。打开 HTML 不会拉 clangd。
- formatting 和 rename 在多上游时只走列表里第一个声明了该能力的。`<script>` 里的名字因此不会交给 typescript 格式化或重命名。诊断、补全、跳转会问到它。
- `workspace/symbol` 的上游部分有超时（T3 与 tags 一起收紧）；T1 用通用聚合超时（3s），超时带着已经拿到的结果返回。
- 补全 item 的 `data` 会被包一层 lspmux 标记，好把 resolve 送回原上游。
