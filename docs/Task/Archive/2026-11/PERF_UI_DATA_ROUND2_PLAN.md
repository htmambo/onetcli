# 第二轮性能优化：UI 帧时间与结果数据所有权（Mongo 树 / Redis 计数 / DB 结果）

**Status**: ✅ Completed (completion: 2026-11-23)，自动化验证通过，GUI 手工回归待补
**Created**: 2026-11-23
**Creator**: Claude Code
**Branch**: refactor/remove-external-db-drivers

## 1. 目标与背景

承接本日审计与第一批速赢（`PERF_QUICKWIN_ROUND2_PLAN.md`），继续处理三处“每帧全量工作 / 数据多次拷贝”问题。三项都在渲染或数据交接路径上，改动局部、可独立回滚。

## 2. 范围

1. **MongoDB 树每可见行深克隆整棵子树**
   证据：`crates/mongodb_view/src/mongo_tree_view.rs:1367` 对 `MongoNode`（含 `children: Vec<MongoNode>`，`types.rs:90-99`）整体 `.cloned()`；渲染只用到 `name`、`node_type` 两个字段。
   改动：只提取需要的两个字段，不再克隆 `children`；顺带避免 `FlatEntry` 结构体克隆。

2. **Redis 键树每个可见行做子树 DFS 计数**
   证据：`crates/redis_view/src/redis_tree_view.rs:2020-2028` 对 `Database`/`Namespace` 行调用 `count_loaded_keys`，后者遍历全部后代（`:1344-1369`），每帧重复。
   改动（采纳外部评审建议）：不引入独立缓存失效逻辑，而是在 `rebuild_flat_entries` 内新增 `rebuild_key_counts`，同趟为所有库/命名空间重算键数，存入普通 `HashMap`；渲染直接查表。计数与结构同源，结构性消除失效遗漏。

3. **DB 结果行被重复克隆**
   证据：`crates/db_view/src/table_data/data_grid.rs:823-855`、`:1364-1368` 对 `query_result.rows` 做 `iter().cloned()`；`results_delegate.rs:896-900` 又把整表克隆两次（`original_rows` + `rows`）。
   改动：`query_result` 已为局部所有权，改用 `into_iter()` 移动单元格数据；`update_data` 里第二次 `rows.clone()` 改为移动。
   语义确认：rowid 分支保持“首列作为 rowid 且不出现在可见列中”，move 版用 `cells.next()` 取首列后 `collect()` 其余单元格，空行不 push rowid（与原行为一致）。

## 3. 明确不做

- Redis Pub/Sub 列表虚拟化（需滚动/自动贴底视觉回归，放入下一批）。
- 恢复快照后台序列化（涉及双写者互斥，单独设计）。
- 启动期 `tab_state.json` 单次解析（需跨模块状态传递）。
- EditTable 水平虚拟化、SFTP 上传流水线、DB 会话池化。

## 4. 子任务与状态

- [x] 4.1 Mongo 树渲染去深克隆（`crates/mongodb_view/src/mongo_tree_view.rs`）
- [x] 4.2 Redis 键数同趟重算（`crates/redis_view/src/redis_tree_view.rs`）
- [x] 4.3 DB 结果行所有权（`crates/db_view/src/table_data/data_grid.rs`、`results_delegate.rs`）
- [x] 4.4 验证与归档

## 5. 验收标准

- `cargo check -p db_view -p redis_view -p mongodb_view` 通过，无新增 warning。
- `cargo test -p db_view -p redis_view -p mongodb_view` 通过（对比改动前用例数）。
- `cargo fmt --check` 干净；改动行无新增 clippy 告警。
- 渲染行为不变：树节点图标/名称/缩进、键数文案、结果表格列与行内容一致。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| Mongo 树提取字段后遗漏某个字段使用 | 编译期保证；已逐字段 grep 确认 render_item 只消费 name/node_type（箭头判断走 `should_show_arrow(&node_id)`，不依赖节点副本） |
| Redis 计数与结构不同步 | 计数在 `rebuild_flat_entries` 同趟重算，不依赖独立失效；任何不触发重建的变更本就无法刷新扁平表 |
| `query_result` 部分移动后仍有其他字段被使用 | 先移动 `rows`，其余字段（`sql`/`column_meta`）按字段借用，编译器校验 |
| 结果行 ownership 改动影响 rowid 分支 | 保留“先取首列作为 rowid、再 skip(1)”的顺序，仅把 clone 改为 move |

## 7. 实施顺序

4.1 → 4.2 → 4.3 → 4.4（互不依赖）。

## 8. 验证结果（2026-11-23）

- `cargo test -p db_view -p redis_view -p mongodb_view`：全部通过。db_view 323、mongodb_view 16、redis_view 38（用例数与改动前一致）。
- `cargo fmt --check`：干净。
- `cargo clippy -p db_view -p redis_view -p mongodb_view --all-targets`：完成；改动行无新增告警（命中列表均为历史存量：Mongo 上下文菜单 `to_string`、Redis 枚举体积/参数过多、data_grid 测试代码的 `expect` 等）。
- 未执行：GUI 手工回归（展开/折叠/懒加载/滚动、结果表 rowid 列与大结果集滚动）。本环境未启动图形界面，需在真机补测。

## 9. 外部评审与反馈处置

- 计划评审要求：Redis 不要依赖“唯一失效入口”的假设，改为 rebuild 同趟计算；rowid 语义必须先定死；字段抽取前先确认无隐藏使用。均已采纳。
- 未采纳/未执行：评审建议补改动前后渲染耗时采样。项目当前无基准设施，且本环境无法启动 GUI，改为在验证结果中明确“未测量”，留待度量基建落地后补。
- 评审指出的长期项（`original_rows` 仍有一次深克隆、`name`/`node_id` 换 `SharedString`）记录为后续优化，不进入本批。

## 10. 完成总结

- 三项改动均只影响渲染/数据交接路径：Mongo 树每可见行不再克隆整棵子树；Redis 键数从“每帧每行 DFS”降为“结构变化时一次重算”；结果行单元格不再做一次全量克隆。
- 经验：对“每帧读取派生数据”的修复，优先把派生计算并入已有的结构重建入口，而不是新增独立缓存（避免失效遗漏这类静默错误）。
