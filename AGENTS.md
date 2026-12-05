# lspmux — AI Agent 指引

本文件是本仓库的协作入口。行为以 [docs/design.md](./docs/design.md) 为准，需求编号以 [docs/requirements.md](./docs/requirements.md) 为准。没做的在 [TASKS.md](./TASKS.md)。用法在 [README.md](./README.md)。

## 这个项目是什么

给只能挂一个语言服务器的编辑器（Emacs `lspmux-client`）用的 stdio 多路复用器。对编辑器扮演单个 server，对上游扮演客户端。

现在做的：按 `languageId` 懒启动上游并合并结果；HTML 三路切分；进程内符号索引；`format` argv；`lspmux/*` 通知（请求-应答仍保留）；Windows 上把 shebang / `.cmd` 收成可执行文件。

不做：`install`、画界面、动态注册、在仓库里写 `tags` 文件。

实现语言是 Rust。

## 各文件写什么

| 文件 | 写什么 | 不写什么 |
|------|--------|----------|
| [docs/design.md](./docs/design.md) | 现在的行为：配置分层、启动、转发、索引、格式化、通知 | 安装步骤、每种语言的 toml 片段、里程碑叙事 |
| [README.md](./README.md) | 怎么安装、内置表、Emacs 与 toml 片段 | 合并表、索引布局、超时数字 |
| [docs/requirements.md](./docs/requirements.md) | 稳定的需求 ID | 操作说明 |
| [TASKS.md](./TASKS.md) | 未做的与已完成的里程碑 | 协议细节 |

改行为时先改 design.md 里对应的表，再改代码和测试。新的必须行为补一条需求 ID。不要在 README 里再写一套会过期的规则。

## 命令

```bash
cargo test
cargo build
cargo run -- serve --config /path/to/lspmux.toml   # 无子命令也是 serve
cargo install --path . --bin lspmux
```

stdout 只有 LSP 帧。日志：默认 `lspmux=info`，`-v` 或 `LSPMUX_LOG=debug` 走 stderr。

假上游只给测试用：`cargo run --bin fake_upstream -- --name html`。

Emacs 配置把本仓钉成 `vendor/lspmux` submodule。日常开发在本目录；推送 `main` 后到 emacs.d 里更新 submodule 再装一遍。

## 目录

```
src/main.rs              # clap：serve（默认）
src/lib.rs
src/rpc.rs               # JSON-RPC 信封
src/stdio.rs             # Content-Length 帧
src/config.rs            # 四层配置
src/argv.rs              # Windows：shebang / PATHEXT
src/document.rs          # 文档镜像、UTF-16 增量
src/embed.rs             # HTML 的 script / style 切分
src/merge.rs             # 多上游结果合并
src/route.rs             # 方法发给谁
src/upstream.rs          # 上游子进程
src/tags.rs              # 符号索引
src/format.rs            # format argv → TextEdit
src/serve.rs             # 对编辑器的会话
src/bin/fake_upstream.rs
emacs/lspmux-client.el   # 连接、文档同步、诊断、命令
emacs/lspmux-async.el    # Emacs 菜单。只发 lspmux/* 通知
tests/
docs/
```

## 硬约束

- 不要往 stdout 打日志。
- 不要实现 `install`，除非 TASKS 里那条打开了。上游用 PATH 或绝对路径。
- 内置表不写本机绝对路径。含路径的 argv 放用户配置；编辑器配置不要再传同名 `server`。
- 配了非空 `format` 就盖过上游 formatting。overlay 只写 `format` 时不要把 `servers` 清掉。
- 不要给工具链 sysroot / 依赖缓存建索引。自动索引默认关。
- 不要在仓库里写 `tags`，查询不要调用 `readtags`。
- Emacs 连接和文档同步只在 `emacs/lspmux-client.el`，补全菜单只在 `emacs/lspmux-async.el`。不依赖 eglot。
- 合并规则改之前先改 design.md 的表，再改 `merge.rs` / `route.rs`，并补测试。
- 帧和转发用 `cargo test` 与 `fake_upstream`。不要把开一个 Emacs 当默认验证。
