# 动画列表布局排查

范围：核心库的 `animated_list` 和 `animated_uniform_list`，以及后者使用的 `uniform_list` 布局。保留当前行动画的时间、曲线和回调约定。没有用户侧的精确截图或触发序列，因此以挂载真实元素后可断言的布局与滚动行为为准，不把下列复现等同于应用中的所有视觉异常。

## `animated_uniform_list`：代表行宽度

- **复现：** 把等高虚拟列表放进 140px 的 flex 槽位，两侧各有 10px 内边距。8 行均为 `w_full()`、宽高比 2:1，应为 120×60px。含新增回归的原实现通过了视口大小断言，但内容高度为 `0px`，不是 `480px`。首帧不需要滚动或启动动画。
- **根因与修复：** 代表行以 `MaxContent` 测量，无法在这一步解析 `w_full()`；实际行却使用扣除边框和内边距后的确定宽度。对 `FitList` 采用同一确定宽度；保留横向不受约束列表的固有宽度测量，以及 `Infer` 的独立布局阶段测量。
- **专项：** `cargo test -p hgpui --lib --locked --offline rows_measure_at_their_padded_flex_width -- --test-threads=1`。修改后通过，测试同时检查内容高度和两行间距。

## 其他首轮复现

| 问题 | 原实现实际值 → 预期值 | 定向回归 |
|---|---|---|
| 不等高列表滚动被行位移动画抵消 | 滚轮移动 −25px 后，行 y `50px → 25px` | `scrolling_moves_the_rows_immediately` |
| 退出行参与滚动范围 | 只剩 30px 内容、视口 60px，滚轮仍使存活行到 y `10px → 20px` | `an_absolute_exit_does_not_extend_the_scroll_range` |
| 等高列表按整个窗口追踪，并重复计算尾部余量 | 短视口最多追踪到 key `21 → 2` | `tracking_uses_the_list_viewport_including_partially_visible_rows` |
| 插入后把旧内容高度除以新数量，误判为行高变化 | 顶部插入后滚动偏移 `−20px → −40px` | `inserting_a_row_above_keeps_the_scrolled_row_in_place` |
| 等高列表退出层未被列表视口裁剪 | 裁剪为整个 300×400px 窗口，应为 `(16,16)` 开始的 268×168px 列表内容区 | `an_exit_uses_the_same_rectangular_clip_as_live_rows` |
| `.overflow_x_scroll()` 没有接到真正滚动的等高列表，填充行也不能随滚动重排 | `(横向可滚距离, 填充行宽)` 为 `(0,120)px → (180,300)px` | `wide_rows_can_scroll_horizontally` |
| 横向滚动后，等高退出行丢失原位置和宽度 | 退出首帧为 `x=10px, width=120px`，上一帧可见行为 `x=−70px, width=300px` | 同一横向滚动回归中的移除阶段 |

## 修复与验证

- 不等高列表分开处理布局目标和实际滚动偏移。退出层继续沿原有绘制路径和裁剪绘制，但滚动范围只统计存活行；未改普通 `Div` 的行为。
- 等高列表将代表行宽度、渲染行宽度、行数和视口分别与实际布局数据对齐。行数与总高度取同一帧，用实际视口和部分可见行计算追踪范围；退出层沿用列表内容区的裁剪，横向滚动时也保留移除前记录的横向位置和宽度。
- 排除项：以列表自身 `.text_size(30px)` 计算行高的挂载测试，未改文字继承即通过。没有添加与本次复现无关的文字样式修补。
- Windows：`CARGO_INCREMENTAL=0 cargo test -p hgpui --lib --locked --offline -- --test-threads=1`，521 通过、7 忽略、0 失败，包含新增的真实元素挂载回归。`cargo check --workspace --all-targets --locked --offline` 和 `git diff --check` 通过。未运行 IshiTone 实机界面。
