# lspmux — AI Agent 指引

本文件是本仓库的协作入口。改代码前先读它和 [TASKS.md](./TASKS.md)；协议细节以 [docs/design.md](./docs/design.md) 为准，范围以 [docs/requirements.md](./docs/requirements.md) 为准。

## 这个项目是什么

给只能挂一个语言服务器的编辑器（Emacs eglot）用的 **stdio LSP 多路复用器**。对编辑器扮演单个 server，对上游扮演客户端。

当前里程碑：**stdio LSP 聚合 + tags 索引 + argv 格式化**。Emacs 里所有 eglot 语言都只连 lspmux；按 `languageId` 懒启动上游。tags 是进程内引擎（缓存目录落盘）。没有 LSP 的语言（如 shell）用 `format` argv。`install` 还没做。

**T5**（异步推送）已接到 `lspmux/*` 通知。旧的请求-应答补全还在。行为以 `docs/requirements.md` 和 `docs/design.md` 的 T5 节为准。

实现语言是 **Rust**（不是设计初稿里的 Go）。

## 先读这些

| 文件 | 用途 |
|------|------|
| [TASKS.md](./TASKS.md) | 当前任务、完成定义、下一步。动手前看「进行中」 |
| [docs/requirements.md](./docs/requirements.md) | 需求 ID（MUST/SHOULD）。新行为先补需求再写代码 |
| [docs/design.md](./docs/design.md) | 协议、合并规则、生命周期、非目标 |
| [README.md](./README.md) | 给人看的用法 |

跨项目记忆（决策/踩坑）写在 **agent-workspace** 的 `memory: lspmux` issue 评论里，然后 `scripts/memory_sync.py`。不要在本仓库发明第二套记忆库，也不要手改枢纽里生成的 `memory/`、`projects/INDEX.md`。

## 命令

```bash
cargo test
cargo build
cargo run -- serve --config /path/to/lspmux.toml   # 默认无子命令也是 serve
```

stdout **只有** LSP `Content-Length` 帧。日志走 stderr。可用 `LSPMUX_LOG=debug` 或 `-v`。

假上游（集成测试用，不要当产品命令）：

```bash
cargo run --bin fake_upstream -- --name html
```

装到 PATH（eglot 用）：

```bash
cargo install --path . --bin lspmux
```

Emacs 配置（`~/.emacs.d`）把本仓钉成 `vendor/lspmux` submodule。日常开发仍在本目录；推送 `main` 后到 emacs.d 里 `git submodule update --remote vendor/lspmux` 再装一遍。

## 目录

```
src/main.rs              # clap：serve（默认）
src/lib.rs               # 库入口
src/rpc.rs               # JSON-RPC 信封、请求 id
src/stdio.rs             # Content-Length 帧
src/config.rs            # TOML：languageId → argv
src/document.rs          # 文档文本镜像、增量应用（UTF-16）
src/embed.rs             # HTML 的 script / style 切分
src/merge.rs             # 多上游结果合并
src/route.rs             # 方法 → 发给谁
src/upstream.rs          # 子进程
src/tags.rs              # 符号索引（ctags JSON → 缓存目录 → 内存查询）
src/format.rs            # 非 LSP formatter：stdin/stdout argv → TextEdit
src/serve.rs             # 对编辑器的会话
src/bin/fake_upstream.rs # 测试用假 LSP
emacs/lspmux-async.el    # Emacs 菜单。只发 lspmux/* 通知；进程仍由 eglot 拉起
tests/                   # 集成测试（假上游，不启动 Emacs）
docs/                    # 需求与设计
```

## 硬约束

- **不要往 stdout 打日志**。破坏 LSP 帧 = eglot 挂死。日志走 stderr：默认 `lspmux=info`，`-v` 或 `LSPMUX_LOG=debug`。
- 第一版 **不实现** `install`。配置里的 server 名对应 `argv`，用 PATH 或绝对路径拉起。T3 tags 已接入：进程内引擎，缓存目录落盘，不写仓库 `tags` 文件，查询不调用 `readtags`。**不要给工具链 sysroot / 依赖缓存自动建 tags**。自动索引默认关，编辑器传 `initializationOptions.autoIndex` 或发 `lspmux/index`。非 LSP 格式化是 `[[language]].format` argv（不是假 LSP 上游）；**配了就盖过上游 formatting**。overlay 只改 `format` 时不要把 `servers` 清掉。
- 替换 rass 就必须转发 **completion**（含 `completionItem/resolve` 回原上游）。这是相对初稿「第一版不做补全」的明确偏离，见需求 REQ-COMPLETION。
- 合并规则改之前先改 `docs/design.md` 对应表，再改 `merge.rs` / `route.rs`，并补测试。
- Emacs 客户端是 `emacs/lspmux-async.el`。`~/.emacs.d` 只加载它，并让 eglot 的 `eglot-server-programs` 全部指向 `lspmux`。不要在 emacs 配置里再写一份菜单。
- 不要把本机绝对路径写进默认配置；测试里用 `CARGO_BIN_EXE_*`。

## 怎么改

1. 看 `TASKS.md` 当前条是否还开着；做完勾掉，新范围另开一条。
2. 行为变化：`docs/requirements.md` 加/改 ID，设计表同步。
3. 帧与合并用单元测试；转发用 `tests/` + `fake_upstream`。不要把「开一个 Emacs」当默认验证。
4. 真正接 eglot 是手工冒烟：HTML 文件能拿到 html/css/js 的诊断和跳转。记到 TASKS 的冒烟栏，不要假装自动化已经覆盖。
