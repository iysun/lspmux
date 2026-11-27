# 设计

lspmux 是一个进程，对编辑器扮演单个语言服务器，对上游扮演客户端。实现语言是 Go。本文是规格；仓库里还没有代码。

编辑器只保留一条 stdio。stdout 上只有 LSP 消息（`Content-Length` 帧）。lspmux 自己的日志和上游的 stderr 都走 lspmux 的 stderr，不进 stdout。

```mermaid
flowchart LR
  editor["编辑器"] <-->|stdio| mux["lspmux"]
  mux --> up["上游语言服务器"]
  mux --> tags["tags 内存索引"]
  mux --> pkg["安装目录里的可执行文件"]
```

## 要解决的事

Emacs 的 eglot 一个 buffer 只能连一个 server。现在的配置因此拆成三截：

- HTML 用 rass 把 vscode-html、vscode-css、typescript-language-server 收成一个进程。
- C/C++、Python、JS/TS 各挂各的 server。没有覆盖到的跳转靠 citre 查 tags。eglot 启动后会把头插 `eglot-xref-backend`，tags 回退还得在 hook 里抢回优先级。
- server 二进制来自 scoop、pip、npm。rass 用 `CreateProcess` 拉子进程，解析不了 npm 的 `.cmd` 壳，HTML 预设才套了 `cmd /c`。

lspmux 把这三截收进同一个程序：转发、tags 补位、安装。Neovim 的 mason 只对应第三截；这里的安装是子命令，下载进自有目录，转发时用登记好的 argv，不靠 `PATH`。

## 边界

lspmux 接管：

- 按 `textDocument.languageId` 拉起零个或多个上游，转发 LSP。
- 读工作区根的 `tags`，在约定的方法上补位。
- 安装并记录第一版那几个 server 的启动 argv。

编辑器继续做：

- 选择哪个 buffer 连接 lspmux（eglot 的 `eglot-server-programs`）。
- peek。协议里的 definition 返回位置列表，窗口不是 server 的事。
- 补全合并做完之前，本地 tags 补全可以仍走 citre。第一版的 lspmux 不提供 completion。

Universal Ctags 是本机依赖。`lspmux tags` 调用 `PATH` 上的 `ctags` 来生成或更新索引。install 子命令不负责装 ctags。

查询路径上不调用 `ctags`。启动（以及 `tags` 文件变化）时把文件读进内存，按符号名分组。

## 命令

| 命令 | 作用 |
|---|---|
| `lspmux`、`lspmux serve` | 语言服务器，stdio。eglot 直接把这个 argv 配进 `eglot-server-programs` |
| `lspmux install [name...]` | 把注册表里的包装进安装目录。不带名字则装配置里引用到的全部包 |
| `lspmux tags` | 在当前目录调 Universal Ctags，写出或更新 `./tags` |

`serve` 不负责下载。二进制不在时，这一路上游视为没有，tags 补位仍然工作，缺失写到 stderr。

## 配置

两份 TOML，字段相同。用户配置是主体；工作区根如果有 `lspmux.toml`，按 `languageId` 覆盖服务器列表。

用户配置与安装目录：

- Windows：`%AppData%\lspmux\config.toml`，包放在 `%AppData%\lspmux\pkg\<name>\<version>\`
- 其它：`$XDG_CONFIG_HOME/lspmux`（缺省 `~/.config/lspmux`），包放在同目录的 `pkg/`

```toml
# languageId 与 LSP textDocument.languageId 一致，不写编辑器的 mode 名。
[[language]]
id = "cpp"
servers = ["clangd"]

[[language]]
id = "c"
servers = ["clangd"]

[[language]]
id = "python"
servers = ["pyright"]

[[language]]
id = "javascript"
servers = ["typescript"]

[[language]]
id = "typescript"
servers = ["typescript"]

[[language]]
id = "typescriptreact"
servers = ["typescript"]

[[language]]
id = "html"
servers = ["vscode-html", "vscode-css", "typescript"]

[ctags]
enable = true
file = "tags"          # 相对工作区根
symbol_timeout = "300ms"
```

`servers` 里的名字是注册表的包名，不是 `PATH` 上的命令。一个 `languageId` 下列出多个，就是现在 rass 聚合 HTML 的那种接法。`symbol_timeout` 只限制向上游要 `workspace/symbol` 时等多久。

## 生命周期

`initialize` 里拿到 `workspaceFolders`（没有则用 `rootUri`）。此时不启动上游。响应里的能力分成两类：

- tags 能独立完成的：`textDocument/definition`、`textDocument/documentSymbol`、`textDocument/hover`、`workspace/symbol`。`ctags.enable = false` 时不声明这些，除非下面的转发清单已经盖住。
- 配置里至少有一个语义服务器时就声明、真正调用再懒启动的：definition、references、hover、documentSymbol、documentHighlight、formatting、rangeFormatting、rename、codeAction，以及 `textDocumentSync: Incremental`。

completion 第一版不声明。

上游的 `initialize` 在该 `languageId` 第一次 `didOpen` 时进行。回来的能力若编辑器支持动态注册，用 `client/registerCapability` 补上我们事先没声明的部分。编辑器不支持动态注册时，那些额外能力就没有；跳转、符号、诊断不依赖这件事。

lspmux 对编辑器使用 Incremental，自己留着文档文本。每个上游在它自己的 `initialize` 里协商同步方式，lspmux 把增量翻译成那个上游要的形态。

`didOpen` / `didChange` / `didClose` / `didSave` 发给这个 `languageId` 下的全部上游。stdin 关闭、或收到 `shutdown` + `exit` 时，结束全部上游再退出。

诊断只来自上游的 `textDocument/publishDiagnostics`，原样转给编辑器，`source` 保留上游的包名。tags 不产生诊断。

取消（`$/cancelRequest`）只转给已经收到原请求的上游。进度 token 在 lspmux 里加包名前缀再转给编辑器，避免两个上游撞 token。

## 多个上游怎么发

同一个 `languageId` 挂了多个上游时：

| 方法 | 发给谁 |
|---|---|
| 文档同步 | 全部 |
| definition、hover、references、documentHighlight | 全部，结果合并去重 |
| documentSymbol | 全部。任一上游返回非空就用上游的（有层级）；都空再用 tags 的扁平列表 |
| codeAction | 全部，列表接在一起 |
| formatting、rangeFormatting、rename | 只发给 `servers` 里的第一个。HTML 因此把 `vscode-html` 放在第一位 |
| workspace/symbol | tags 索引，加上全部上游 |

definition / hover / references 的合并键是 URI + 范围。`workspace/symbol` 的合并键是名字 + URI + 行。

## tags 什么时候出结果

tags 是补位，不跟语义结果并成一次跳转。同名符号会有一堆命中，ctags 没有类型作用域，并进去会让一次跳转同时出现精确位置和一堆同名定义。

| 方法 | 规则 |
|---|---|
| definition | 用上游位置。上游全空、报错、超时，或该语言没有上游时，改用 tags。只返回一路 |
| hover | 用上游内容。上游全空时，用 tags 的 kind 和 signature |
| documentSymbol | 见上一节。tags 这一路是扁平的 `SymbolInformation` |
| workspace/symbol | 先取 tags 里对得上查询串的项，再把上游在 `symbol_timeout` 内返回的、合并键没见过的项接在后面。超时就带着已经拿到的结果返回 |
| references、formatting、rename、codeAction、诊断 | 只有上游。没有上游就空 |
| completion | 第一版没有 |

tags 的位置经常只有行号和 ex pattern。列号在那一行里再搜符号；pattern 行则先在文件里找回那一行。找不到列时用 0。

一次 definition 命中多个 tags 项时，全部作为 `Location[]` 返回，由编辑器列出来。这就是 peek 的数据来源。

## 索引

- 路径：工作区根 + 配置里的 `ctags.file`，第一版就是 `tags`。
- 格式：Universal Ctags，扩展字段（kind、signature、scope、language）有则记下。
- 编码：UTF-8。
- 结构：符号名 → 条目列表。启动时读完，`tags` 的 mtime 变化时整表换掉。`didOpen` 时若 mtime 变了也换，避免漏掉一次监视事件。
- 大文件会占内存。第一版接受这件事，不改成每次调用 `readtags`。

`lspmux tags` 在工作区根执行 Universal Ctags，输出 `./tags`。具体参数实现时再定，要包含扩展字段，并且跳过依赖目录和仓库自己的 `pkg` 之类安装产物。生成期间 lspmux 的 serve 进程若在监视这个文件，写完再换索引。

## 安装

注册表随程序走（实现时写在 Go 代码里），第一版只有这些包：

| 包名 | 上游 | 来源 |
|---|---|---|
| `clangd` | clangd | clangd 的独立 GitHub release，不装整份 LLVM |
| `pyright` | pyright-langserver | npm 的 `pyright` |
| `typescript` | typescript-language-server | npm 的 `typescript-language-server` 和 `typescript` |
| `vscode-html` | vscode-html-language-server | npm 的 `vscode-langservers-extracted` |
| `vscode-css` | vscode-css-language-server | 同一个 npm 包，和 html 共用一份安装 |

每条记录的启动方式是 argv，不是命令名。路径相对该版本的安装目录，启动前收成绝对路径。npm 包的 argv 是 `node` 加上真实的 `cli.js` / `cli.mjs`，不经过 `.cmd`、`.ps1` 或 `cmd /c`。

Windows 上拉起子进程时带 `CREATE_NO_WINDOW`，避免闪出控制台。

`node` 本身第一版仍用本机的。注册表不负责装 Node。clangd 解压后的 `clangd.exe` 是完整 argv 的第 0 项，不依赖本机 LLVM。

版本写死在注册表里。`lspmux install` 把该版本下到 `pkg/<name>/<version>/`，已经有了就跳过。不做 mason 那种上百个包的清单，也不做自动升级。

## 第一版范围

做：

- `serve`：懒启动上游、文档同步、上表里的转发和 tags 补位、诊断原样转发、取消和进度 token。
- `install`：上表五个包名（html 与 css 共用一个 npm 包）。
- `tags`：调本机 `ctags` 写 `./tags`。
- 配置：用户 TOML + 可选的工作区覆盖。

不做：

- completion，以及任何「补全并集」。
- 用 tags 回答 references。
- tags 诊断、格式化、code action。
- peek 的界面。
- 自定义 LSP 方法。
- 动态注册之外的能力协商增强。多个上游的 formatting / rename 只走第一个，这个限制留到第一版之后。
- 安装 Node、Universal Ctags，或注册表以外的 server。

citre 可以从跳转链里拿掉的条件：没有上游时 definition 仍能跳，`workspace/symbol` 能搜到 tags，编辑器侧仍有 peek。三条里 peek 不在本仓库。补全还依赖 citre 的那段时间，citre 的补全源先留着。

## 实现之后怎么接 Emacs

改 `user-lisp/init-lsp.el` 的 `eglot-server-programs`，相关 mode 都指向 `lspmux`。HTML 不再走 `scripts/rass/html.py`。

`languageId` 沿用 eglot 现在的映射：`c`、`cpp`、`python`、`javascript`、`typescript`、`typescriptreact`、`html`。

`eglot-managed-mode-hook` 里把 `citre-xref-backend` 重新头插的那段，在 definition 补位可用之后删除。`SPC c` / `SPC u` 改成调用 `lspmux tags`。`SPC p` 改成一个很薄的命令：向 lspmux 要 definition 的位置列表，在原处预览。

这些都是实现完成之后的事。现在不动 Emacs 配置。

## Go 的目录

实现开始时再加 `go.mod`。预定划分：

```
cmd/lspmux/           # serve、install、tags 三个子命令
internal/stdio/       # Content-Length 帧
internal/serve/       # 对编辑器的会话、文档副本、能力声明
internal/upstream/    # 子进程、转发、取消、进度 token 前缀
internal/merge/       # 上一节的合并规则
internal/ctags/       # 解析与按名字的索引
internal/install/     # 注册表、下载、argv 展开
internal/config/      # 两份 TOML
```

帧读写和合并规则用夹具测试，不启动 Emacs。上游用一个假的 stdio server 来测转发。真正接 eglot 是实现后期的一次手工冒烟：打开 C 文件能到 clangd 的定义，关掉 clangd 能落到 tags，打开 HTML 时三个上游都收得到 `didOpen`。

## 已知取舍

- 懒启动意味着 `initialize` 的响应里还不知道 clangd 的真实能力。常见方法事先声明；其余靠动态注册。
- formatting 和 rename 在多上游时只走列表里的第一个。HTML 里嵌的 JS 不会被 typescript 那一路格式化或重命名。
- tags 索引是整表替换，文件大时占内存。
- `workspace/symbol` 的上游部分有超时，慢的上游会被丢掉，tags 结果还在。
- 第一版的注册表版本是写死的，升级就是改注册表再重新 `install`。
