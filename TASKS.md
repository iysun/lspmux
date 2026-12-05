# 任务

现在的行为以 [docs/design.md](docs/design.md) 为准。这里只记还没做的，以及已经落地的里程碑。做完的不删。

## 未做

### T4 — `lspmux install`

注册表 + 自有目录 + 绝对路径 argv。Windows 上 npm 包走 `node` + `cli.js`。在此之前上游仍靠 PATH 或用户配置里的路径；`.cmd` 和 shebang 已经由启动解析处理，不靠这个子命令。

## 以后

- 动态注册：补 initialize 时上游还没声明的能力
- 多个 formatting / rename 上游（现在只走列表里第一个）
- 许可证

## 手工冒烟

不进 `cargo test`。本机 PATH 上有对应上游时，用 Emacs 看一次：

- [ ] HTML：诊断、定义、补全能分别来自 html / css / javascript
- [ ] `<style>` 有 css 诊断；`<script>` 里的未定义名字有 typescript 诊断；标签上没有 css 的假错误
- [ ] 打字时主线程不等待补全回应；一个上游变慢时，已返回的候选仍会推送
- [ ] 菜单打开时没有默认选中；直接 RET 是换行，C-n / C-p 选中后 RET 才接受
- [ ] 候选的文档面板跟随选中项刷新，M-d / M-j / M-k 可用

## 已完成

### T1 — LSP 聚合

`lspmux serve` 对编辑器是一个 stdio 语言服务器。默认接上 HTML 三路，`<script>` / `<style>` 切分，多路结果按表合并。假上游测试不启动 Emacs。

### T1b — 全部语言懒启动

initialize 立刻应答。内置表覆盖 c/cpp/python/js/ts/html/css/go/rust。Emacs 客户端只指向 `lspmux`（后来换成 `lspmux-client`）。

### T3 — 符号索引换掉 citre

进程内 ctags，缓存目录落盘，按语言开关，definition 按 URI+行去重留上游。不索引 SDK / 包缓存。自动索引默认关。Emacs 卸掉 citre。

### T3b — argv 格式化

`[[language]].format`：stdin 全文、stdout 替换，配了就盖过上游 formatting。`sh` / `shellscript` 的 `shfmt` 在内置表里，各台机器相同。Java 这种带本机路径的项不进内置表，也不进会同步的编辑器配置。

### T5 — 异步通知

`lspmux/complete`、`cancel`、`hover`、`definition`、`resolve` 进，对应结果通知出，带 `tick`。补全 300ms 到点推已有项。Emacs 客户端是 `emacs/lspmux-async.el`，现在挂在 `lspmux-client` 已经拉起的进程上。

### T6 — 补全项、文档、签名、导航

补全保留 `additionalTextEdits` 和 `command`，多上游按 `sortText` 排。菜单旁加文档面板，resolve 回来刷新。菜单默认不选中候选，`RET` 在未选中时换行、选中后才接受。合成能力公布 signature help，走客户端的异步 eldoc。新增 `lspmux/references`、`typeDefinition`、`implementation`、`declaration` 通知，Emacs 端接 xref 和跳转命令；诊断用 flymake 的 next/prev/list 包装。

### T8 — 自有 Emacs 客户端

`emacs/lspmux-client.el` 直接拉起 lspmux，管项目连接、initialize、文档增量同步、诊断、workspace 请求、rename / code action / formatting / WorkspaceEdit。另有 xref backend、imenu、document highlight、inlay hints、code lens、semantic tokens、folding range，以及空闲项目连接自动关闭。`lspmux-async.el` 不再依赖 eglot，改用 `lspmux-client` 的连接和通知。配置不再加载 eglot。

### T7 — tags 手动生成与缓存增量更新

`autoIndex` 默认关，Emacs 不再按项目自动传 true。`didOpen` 只加载已有缓存，过期也加载；`didSave` 继续按文件增量更新已加载的 root。`lspmux/index` 改为强制重建该 content root，并清掉旧项。

### 配置分层与 Windows 启动

四层配置：内置表、用户配置、编辑器 `initializationOptions.config`、工作区 toml。同名 server 整段替换。Java 不进内置表。Windows 按 shebang 和 PATHEXT 启动；`file:///D:/...` 收成盘符路径后再当格式化的工作目录。
