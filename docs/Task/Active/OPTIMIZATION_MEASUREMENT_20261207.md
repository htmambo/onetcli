# 性能与资源验收方法

本轮先验证复杂度与资源上限，尚无同机 release 构建的前后 GUI 延迟/RSS 对照；不据此报告启动或交互提速百分比。

| 场景 | 已实现的约束 | 自动验证 |
| --- | --- | --- |
| SQLite 并发 | 全局最多 4 条，UI 预留 1、worker 最多 3；worker 借用最长 5s | pool_tests：并发、超时、唤醒、回滚失败、重建 |
| 终端恢复 | 正常恢复只访问所需尾行；兼容显式 from_line | 100001 行历史取 200 行，访问 200 行；真实 alacritty 回归 |
| 同步列表 | 默认 100、最大 500，完整 JSON 记录页预算 4 MiB | HTTP 测试含同时间戳、删除、超大旧 metadata、409 重启 |
| PG 结果 | 只转换/保留 N 行，继续 drain 捕获错误 | 流尾错误、0、N、无界导出；不承诺服务器或网络只读 N+1 |
| 表格快照 | 未修改行共享 Arc，编辑行 copy-on-write | 快照隔离及内存指针复用 |
| AI 历史 | 初次 100 条，按需前页；稳定身份/版本缓存 | 分页、取消/完成竞态、工具消息协议、缓存失效 |
| 更新文件 | SHA 固定 64 KiB 缓冲、包 2 GiB、metadata 2 MiB | 分块哈希、篡改、超限和严格签名假 HTTP |
| 日志 | 8 MiB × 4 文件，Unix 0600；驱动 SQL 目标硬过滤 | 轮转、旧权限收紧、tracing/log 桥接隐私 |

## 统一采样

使用空闲机器、固定 release 构建、同一数据集与设置；冷启动、热启动分组，不把编译时间混入运行时间。测试数据置于隔离配置目录，不运行生产写入压测。

```bash
python3 scripts/performance-baseline.py --runs 20 \
  --output target/tmp/optimization-20261207/scenario.json -- <场景命令及参数>
```

脚本输出每轮耗时、退出码、日志、median/p95 与平台信息；失败即停止。至少 20 轮才初步观察 p95，资源限制用例以断言为准。已有 sync-baseline.json 的三轮测试与 Cargo 构建并行，CPU/磁盘竞争明显，仅证明脚本能重复执行，不能作为优化前后对照。

## GUI 与实服务采样

1. 冷启动：启用 `RUST_LOG=startup_timing=info`，收集七阶段 `stage_ms/total_ms`。`root-view-ready` 表示根视图构建完毕，不等于首帧呈现；首帧需平台 Instruments/渲染追踪补测。每组记录 OS、CPU、内存、构建 hash、配置条数和是否清理缓存。
2. AI：固定 1k/10k 历史消息和合成 SSE 速率，测首次显示、上一页加载及连续输入时帧耗时 p95；检查取消后立即重发、切换会话期间响应完成。用 Instruments Time Profiler/Allocations 记录主线程和峰值内存。
3. 终端：固定 100k 行历史、200 行快照，分别在 ASCII/CJK、wrap、高亮场景采样；报告访问行数和耗时，避免只测空屏。
4. 数据库：隔离 PostgreSQL/MySQL/SQLite 各准备 100k 行，执行同语义 SELECT/CTE/大字段查询；记录首行/完成耗时、RSS 峰值、保留行数、truncated 和失败行为。PG drain 仍可能受大结果网络耗时影响。
5. 同步：固定 1k/10k 条、每条 1/64/512 KiB，记录单页/全量 p50/p95、响应 bytes、服务 RSS、SQLite WAL 大小；交错更新必须 409 后完整重启或显式失败。单进程限流不能替代多实例共享限流。
6. 主题：连续写同一主题 20 次，确认最终内容生效、150ms 去抖、无效/无变化文件不造成持续刷新；切换主题期间检查观察器清理。

尚未执行这些 GUI、真实数据库负载、Windows/Linux 安装实机步骤。验收数据应补充进最终报告后再设性能回归阈值。
