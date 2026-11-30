# lspmux

给只能挂一个语言服务器的编辑器用的 stdio 进程。它转发真正的语言服务器；后续会把 Universal Ctags 索引做成并列的源（可与 LSP 同开，也可只开一路），用来换掉 Emacs 的 citre，并把 server 装到自己的目录里。

实现语言：**Rust**。当前里程碑是 LSP 聚合，用来换掉 Emacs 里的 rass HTML 预设。规格见 [docs/design.md](docs/design.md)，需求见 [docs/requirements.md](docs/requirements.md)，任务见 [TASKS.md](TASKS.md)。给 agent 的入口是 [AGENTS.md](AGENTS.md)。

```bash
cargo install --path . --bin lspmux
# eglot 全部 mode 只连 lspmux（见 ~/.emacs.d 的 init-lsp.el）
# Emacs 配置把本仓钉在 vendor/lspmux submodule；那边 cargo install --path vendor/lspmux
```

Emacs 菜单在 [emacs/lspmux-async.el](emacs/lspmux-async.el)。`init-lsp.el` 从 submodule 加载它。进程仍由 eglot 拉起。

配置按这个顺序叠，后面的字段盖过前面的：

1. 编译进二进制的 `lspmux.default.toml`
2. `--config` / `LSPMUX_CONFIG`，否则是用户配置（Linux `~/.config/lspmux/config.toml`，Windows `%AppData%\lspmux\config\config.toml`）
3. 编辑器 `initialize` 里的 `initializationOptions.config`（结构与 toml 相同）
4. 工作区根的 `lspmux.toml`

同名 `[[server]]` 会整段换掉。只改 `initialization` 时要把 `argv` 一起写上。语言服务器和 `format` 的 argv 都按下面的规则启动。

## 非可执行程序怎么启动

`argv` 的第一个词是要找的程序名，后面是原样传过去的参数。Linux 上交给内核：`PATH` 里的脚本只要有执行位和 shebang（比如 `#!/usr/bin/env python3`），内核会自己换解释器。Windows 上 `CreateProcess` 只启动 `.exe` / `.com`，不看 `PATHEXT`，也不认 shebang。lspmux 在拉进程之前先把名字收成一个真正的可执行文件。

只搜 `PATH`，不搜当前目录。工程根里放一个同名 `.bat` 不会抢先运行。

查找分两步：

1. 每个 `PATH` 目录里先找**同名文件**（没有额外扩展名）。找到就用它，不再看 `.exe` / `.bat`。
2. 同名文件不存在时，再按 `PATHEXT` 的顺序补扩展名。只认 `.com`、`.exe`、`.bat`、`.cmd`。`.js`、`.ps1`、`.vbs` 会跳过。

找到之后：

| 文件 | 怎么拉 |
|---|---|
| `.exe`、`.com` | 直接 `CreateProcess` |
| `.bat`、`.cmd` | 把磁盘上的绝对路径交给 Rust 的 `Command`。标准库把它转成 `cmd.exe`，并按 `cmd` 的规则转义参数；转义不了就启动失败，不会把参数交给 shell 再解释一遍 |
| 无扩展名，第一行是 `#!` | 读 shebang，改去启动解释器，脚本路径作为参数。`#!/usr/bin/env python3` 会去 `PATH` 找 `python3`；Windows 上常常只有 `python.exe`，这时退回 `python`。`#!/usr/bin/env -S ...` 不支持 |
| 写了路径（含 `/` 或 `\`） | 不搜 `PATH`，就用这个文件。无扩展名时仍会试 `.exe` 等后缀 |

子进程带 `CREATE_NO_WINDOW`，不会弹出控制台。

因此 npm 的全局命令写成裸名字即可。`typescript-language-server` 在 Windows 上通常只有 `typescript-language-server.cmd`，第二步会找到它，再经 `cmd.exe` 跑起来。npm 的 `.cmd` 自己有 `@echo off`，标准输入输出仍是 LSP 消息。

`jdtls` 要避开同目录的 `jdtls.bat`：那个文件最后有 `pause`，拿来当语言服务器会停在等按键，回显还会写进标准输出。把发行包的 `bin` 放进 `PATH` 后，第一步会命中无扩展名的 `jdtls`（`#!/usr/bin/env python3`），不会去跑 `.bat`。也可以把脚本路径写进 argv，同样走 shebang：

```toml
[[server]]
name = "jdtls"
argv = ["D:/Dev/jdtls/bin/jdtls", "--java-executable", "D:/Scoop/apps/temurin25-jdk/current/bin/java.exe"]
```

`--java-executable` 是 `jdtls` 自己的参数，用来指定跑语言服务器的 JDK，和项目编译用的 `java` 可以不是同一个。

## Emacs 里怎么配

eglot 拉起的进程始终是 `lspmux`。`eglot-server-programs` 只负责连上它；语言表和 argv 写在 `iys/lspmux-config`。连接时 `iys/lspmux-contact` 把它放进 `initializationOptions.config`，和 `autoIndex` 一起送出。`nil` 表示不送，只用内置表。

plist 由 Emacs 编成 JSON：关键字去掉冒号变成字段名，向量变成数组，`t` 变成 `true`。空的服务器列表写 `[]`，不要写 `nil`。改完要 `M-x eglot-reconnect`（或重启 Emacs）；这项只在 `initialize` 时读一次。

JavaScript、TypeScript、C/C++、Python、Go、Rust、CSS、HTML 都在内置表里，不写进 `iys/lspmux-config` 也会拉对应的服务器。只有要改 argv 或换掉某一路时才覆盖。`jdtls` 不在内置表里。含本机 JDK 路径的 argv 放用户配置（Windows `%AppData%\lspmux\config\config.toml`），不要放进 Emacs：编辑器配置在用户配置之后，同名 `server` 会整段盖掉 toml。

把本仓当 Emacs 配置的 submodule 用时，`user-lisp/init-lsp.el` 里是：

```elisp
(setq iys/lspmux-config
      '(:language [(:id "java" :servers ["jdtls"])
                   (:id "shellscript" :servers [] :format ["shfmt"])
                   (:id "sh" :servers [] :format ["shfmt"])]))
```

这里没有写 `html` 和 `javascript`。没出现的 id 继续用内置的三路上游和 `typescript-language-server`。`setq` 会换掉整个变量，java 和 shell 要留在同一份表里。要改某个已经内置的服务器，把同名 `:server` 整段写上，含 `:argv`。jdtls 的 argv 例子见下面的 Java 一节，写进用户配置，不写进这份 `setq`。

没写进 `:language` 的 id 继续用内置表。工作区根的 `lspmux.toml` 在这份 Emacs 配置之后再叠一次，可以只改某一个工程。

内置表里，除 `html` 外都是一对一：一个 language id、一条 argv。`html` 固定三路上游，并带上下面的 `provideFormatter`。没有「不拉服务器、只跑格式化」的语言。

| language id | argv |
|---|---|
| `c`，`cpp` | `clangd` |
| `python` | `pyright-langserver --stdio` |
| `javascript`，`typescript`，`typescriptreact` | `typescript-language-server --stdio` |
| `css` | `vscode-css-language-server --stdio`（`provideFormatter`） |
| `html` | `vscode-html`、`vscode-css`、`typescript` |
| `go`，`go.mod`，`go.work` | `gopls` |
| `rust` | `rust-analyzer` |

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

Java 不在内置表里。启动脚本是 shebang，还要单独的 JDK，参数跟机器走。含绝对路径时写用户配置（Windows `%AppData%\lspmux\config\config.toml`），不要在编辑器配置里再传同名 `server`：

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

Shell 不拉语言服务器，只用 `format`。`format` 是 stdin 进、stdout 出的 PATH argv，配了就盖过该语言上游自己的格式化。`servers = []` 表示不拉 LSP。eglot 的 `sh-mode` 默认 language id 是 `sh`，显式设成 `shellscript` 时要两条都写。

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
