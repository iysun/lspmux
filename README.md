# lspmux

给只能挂一个语言服务器的编辑器用的 stdio 进程。它转发真正的语言服务器，语义结果缺失时用 Universal Ctags 补位，并把要转发的 server 装到自己的目录里、按绝对路径拉起。

状态：**只有设计，没有代码。** 实现语言定为 Go。规格见 [docs/design.md](docs/design.md)。

第一版要换掉现在分开的三件事：

- 多路语言服务器的聚合（现在用 rass）
- tags 的跳转和全库符号（现在用 citre，和 eglot 的 xref 抢优先级）
- 语言服务器的安装（现在 scoop / pip / npm 各装各的，Windows 上 npm 的 `.cmd` 壳不能被直接 `CreateProcess`）

编辑器仍然只跟 lspmux 说话。peek 窗口、补全合并落地之前的本地 tags 补全，留在编辑器里。

许可证还没定。
