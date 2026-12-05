# lspmux

给只能挂一个语言服务器的编辑器用的 stdio 进程。它按 `languageId` 转发上游，并带进程内符号索引和 `format` argv。实现语言是 Rust。

行为见 [docs/design.md](docs/design.md)。本文件只写怎么安装、内置表里有什么、配置片段怎么写。启动进程和合并规则以设计文档为准，这里不另写一套。

```bash
cargo install --path . --bin lspmux
# Emacs 客户端直接拉起 lspmux（见 ~/.emacs.d 的 init-lsp.el）
# Emacs 配置把本仓钉在 vendor/lspmux submodule；那边 cargo install --path vendor/lspmux
```

Emacs 客户端在 [emacs/lspmux-client.el](emacs/lspmux-client.el)：自己管连接、文档同步、诊断和命令，不依赖 eglot。补全菜单在 [emacs/lspmux-async.el](emacs/lspmux-async.el)。

配置按这个顺序叠，后面的字段盖过前面的：

1. 编译进二进制的 `lspmux.default.toml`
2. `--config` / `LSPMUX_CONFIG`，否则是用户配置（Linux `~/.config/lspmux/config.toml`，Windows `%AppData%\lspmux\config\config.toml`）
3. 编辑器 `initialize` 里的 `initializationOptions.config`（结构与 toml 相同）
4. 工作区根的 `lspmux.toml`

同名 `[[server]]` 会整段换掉。只改 `initialization` 时要把 `argv` 一起写上。程序怎么被拉起来见设计文档的「启动进程」。写配置时只要记住：

- npm 的全局命令写裸名字。Windows 上通常只有 `.cmd`，会被收成 `cmd.exe` 来跑。
- 不搜当前目录。工程根里的同名 `.bat` 不会抢先运行。
- `jdtls` 用发行包里无扩展名的脚本（`#!/usr/bin/env python3`），不要用同目录的 `jdtls.bat`（末尾有 `pause`）。`--java-executable` 指向跑语言服务器的 JDK，和项目编译用的 `java` 可以不是同一个。含这条绝对路径的 argv 放用户配置，见下面的 Java 一节。

## Emacs 里怎么配

`lspmux-client` 按项目根直接拉起 `lspmux`。要叠上去的语言表写在 `iys/lspmux-config`，加载 `init-lsp.el` 时复制到 `lspmux-client-config`，再放进 `initializationOptions.config`，和 `autoIndex` 一起送出。`nil` 表示不送，只用内置表和用户配置。

plist 由 Emacs 编成 JSON：关键字去掉冒号变成字段名，向量变成数组，`t` 变成 `true`。空的服务器列表写 `[]`，不要写 `nil`。改完要 `M-x lspmux-client-reconnect`（或重启 Emacs）；这项只在 `initialize` 时读一次。

补全用 `C-M-i`，菜单默认不选中候选：`C-n` / `C-p` 选，`RET` 接受，未选中时 `RET` 换行，`TAB` 接受第一条。`gd` / `M-.` 定义，`gD` 类型定义，`gR` / `M-?` 引用，`C-c l a` code action，`C-c l R` rename，`C-c l f` / `F` 格式化，`C-c l n` / `p` / `l` 诊断跳转和列表。`C-c l h`、`I`、`L`、`S`、`T` 分别开关 document highlight、inlay hints、code lens、semantic tokens、folding；`C-c l TAB` 折叠光标所在范围。最后一个 buffer 关闭后，项目连接空闲 60 秒自动关闭，`lspmux-client-autoshutdown-delay` 可调。

JavaScript、TypeScript、C/C++、Python、Go、Rust、CSS、HTML 都在内置表里，不写进 `iys/lspmux-config` 也会拉对应的服务器。只有要改 argv 或换掉某一路时才覆盖。`jdtls` 不在内置表里，也不要写进 Emacs。Emacs 配置会在多台机器之间同步；声明 `servers = ["jdtls"]` 会让这门语言被当成有服务器，没装 `jdtls` 的机器既不拉上游也不查 ctags。语言绑定和 argv 一起放用户配置，见下面的 Java 一节。

把本仓当 Emacs 配置的 submodule 用时，`iys/lspmux-config` 保持 `nil`。Emacs 只决定哪些 mode 连上 `lspmux`，不叠语言表。

没写进某一层 `:language` 的 id 继续用内置表。工作区根的 `lspmux.toml` 在编辑器配置之后再叠一次，可以只改某一个工程。

内置表里，会拉 LSP 的语言除 `html` 外都是一对一。`html` 固定三路上游，并带下面的 `provideFormatter`。`sh` / `shellscript` 不拉服务器，格式化走 `shfmt`。

| language id | argv |
|---|---|
| `c`，`cpp` | `clangd` |
| `python` | `pyright-langserver --stdio` |
| `javascript`，`typescript`，`typescriptreact` | `typescript-language-server --stdio` |
| `css` | `vscode-css-language-server --stdio`（`provideFormatter`） |
| `html` | `vscode-html`、`vscode-css`、`typescript` |
| `go`，`go.mod`，`go.work` | `gopls` |
| `rust` | `rust-analyzer` |
| `sh`，`shellscript` | 不拉服务器，`format = ["shfmt"]` |

下面是要自己写进用户配置、编辑器配置或工作区 `lspmux.toml` 的常用片段。内置已经有的，只在要改 argv 时再写。

C / C++：

```toml
[[language]]
id = "cpp"
servers = ["clangd"]

[[server]]
name = "clangd"
argv = ["clangd"]
```

Python：

```toml
[[language]]
id = "python"
servers = ["pyright"]

[[server]]
name = "pyright"
argv = ["pyright-langserver", "--stdio"]
```

JavaScript / TypeScript：

```toml
[[language]]
id = "typescript"
servers = ["typescript"]

[[server]]
name = "typescript"
argv = ["typescript-language-server", "--stdio"]
```

`javascript`、`typescriptreact` 同样指向 `typescript`。

Go：

```toml
[[language]]
id = "go"
servers = ["gopls"]

[[server]]
name = "gopls"
argv = ["gopls"]
```

`go.mod`、`go.work` 同样指向 `gopls`。

Rust：

```toml
[[language]]
id = "rust"
servers = ["rust-analyzer"]

[[server]]
name = "rust-analyzer"
argv = ["rust-analyzer"]
```

Java 不在内置表里，也不要写进会同步的编辑器配置。启动脚本是 shebang，还要单独的 JDK，参数跟机器走。要用的那台机器在用户配置里把语言和 argv 写在一起（Linux `~/.config/lspmux/config.toml`，Windows `%AppData%\lspmux\config\config.toml`）。只写 `[[server]]` 不会把 `java` 接上去；编辑器再补 `servers = ["jdtls"]` 则会在没装的机器上关掉 ctags：

```toml
[[language]]
id = "java"
servers = ["jdtls"]

[[server]]
name = "jdtls"
argv = ["jdtls", "--java-executable", "/path/to/java"]
```

启动脚本要求至少 JDK 21；更新的发行包可能要更高版本。`--java-executable` 用来指定跑语言服务器的 JDK，和项目编译用的 `java` 可以不是同一个。

CSS 的内置服务器已经带了 `provideFormatter`。要改启动参数时整段覆盖：

```toml
[[language]]
id = "css"
servers = ["vscode-css"]

[[server]]
name = "vscode-css"
argv = ["vscode-css-language-server", "--stdio"]
initialization = { provideFormatter = true }
```

HTML 在内置表里，一般不用再配。`<script>` 切成 JavaScript 发给 typescript，`<style>` 切成 CSS 发给 vscode-css，区域外换成空格、换行保留，行列号与原文一致。vscode-html 仍看整份 HTML。不设 `provideFormatter` 时它不声明格式化，请求会落到 typescript；typescript 打开的是切出来的 JS，整篇替换会把 HTML 缓冲区写成那份文档。要换掉某一路时，按同样的结构覆盖，例如只留 typescript：`servers = ["typescript"]`。内置内容是：

```toml
[[language]]
id = "html"
servers = ["vscode-html", "vscode-css", "typescript"]

[[server]]
name = "vscode-html"
argv = ["vscode-html-language-server", "--stdio"]
initialization = { provideFormatter = true }

[[server]]
name = "vscode-css"
argv = ["vscode-css-language-server", "--stdio"]
initialization = { provideFormatter = true }

[[server]]
name = "typescript"
argv = ["typescript-language-server", "--stdio"]
```

Shell 已在内置表里：不拉语言服务器，`SPC f` 走 `shfmt`。`format` 是 stdin 进、stdout 出的 PATH argv，配了就盖过该语言上游自己的格式化。`servers = []` 表示不拉 LSP。`lspmux-client` 把 `sh-mode` / `bash-ts-mode` 显式映射到 `shellscript`，所以两条都写了。要换格式化程序时再覆盖：

```toml
[[language]]
id = "sh"
servers = []
format = ["shfmt"]

[[language]]
id = "shellscript"
servers = []
format = ["shfmt"]
```

不用 Emacs 时，同一份内容写成 JSON，放在 `initializationOptions.config` 里。字段名与 toml 相同。

stdout 只有 LSP 消息。日志：`LSPMUX_LOG=debug` 或 `lspmux serve -v`。

许可证还没定。
