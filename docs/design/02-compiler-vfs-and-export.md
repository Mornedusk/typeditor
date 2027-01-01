# 02 · 差异预览验证指南

工程快照、编译发布、资源生命周期与导出契约见[工程快照、编译与输出](./02-core-vfs-compiler-and-export.md)。

`typeditor_core::diff::frame_diff` 比较 Typst 排版后的基线文档与当前文档，返回 `FrameDiffPlan`。纵向计划以当前页为基准，依次记录未变区和 `PageBand::Change`。变化区包含可选的基线切片与当前切片，展示顺序为基线在前、当前在后。纯删除在相邻未变区的接缝处保留基线切片。`side_by_side` 记录并排页对与各自标记。两侧页码从 1 开始，字形、图像和图形的矩形采用各页左上角为原点的点单位坐标。

页级与页内匹配共用 250 毫秒的 Myers 搜索时限。跨页对齐保留因重分页而移动的未改内容。`SourceHunkRef` 提供文件路径及两侧 UTF-8 字节区间，变化区用实际排版项的源位置关联 `BandHunkLink`，由其文件路径、变更 ID 与当前版本的字节偏移提供跳转目标。

回归测试通过冻结 VFS 和独立覆盖层编译两个版本，使用随 Typst 提供的字体。测试检查中文模板和自动折行、公式分支与上限、表格和矩阵单元、SVG 替换与删除，以及重分页、增删页和空文档。运行 `cargo test --locked -p typeditor-core --all-features diff::frame_diff::tests`。
