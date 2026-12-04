# HyperGPUI

本项目是 [hgpui](https://github.com/gpui-ce/gpui-ce)(Zed [GPUI](https://gpui.rs) 的社区 fork)的独立 fork。

能跑能用就是好库。

Hgpui 面向原生桌面应用（Windows、macOS、Linux、FreeBSD）。不支持把 Hgpui 应用编译成 WebAssembly 后嵌入网页；这不限制桌面应用使用原生 WebView 显示网页。Android 暂未支持。

## 接班与继续工作

续做性能/内存审计、缓存预算或资源清理之前，请先读 [统一交接与状态账本](docs/performance-memory-handoff.md)，再核对当前 Git 状态。G09 与前四阶段本机核验已经完成，后续优化不自动推进。11 月 24–28 日的复测与强化见 [成果验收记录](docs/acceptance-2026-11-24-to-28.md)。

Grid 的使用与迁移见 [接口说明](docs/taffy-style-parity.md)。