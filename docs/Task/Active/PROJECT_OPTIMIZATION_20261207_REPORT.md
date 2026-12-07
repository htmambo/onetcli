# 项目优化实施与验证报告

日期：2026-12-07。基线：`118beae3`，分支：`refactor/remove-external-db-drivers`。

本轮 T1–T6 代码实施、独立审查整改与自动验证已完成。最终 Rust 工作区测试退出 0：1986 passed、0 failed、7 ignored；Clippy 编译及改动行门禁通过，新增未跟踪文件也已单独检查，无诊断。验收后用户明确授权分批提交、推送全部变更，交付目标为 `origin/refactor/remove-external-db-drivers`，未部署。

实施范围、依赖与回滚见 [实施计划](PROJECT_OPTIMIZATION_20261207_PLAN.md)。本报告的自动验证不替代真实 GUI、数据库负载及发布环境验收。

## 分批提交记录

| 批次 | 提交 | 范围 |
| --- | --- | --- |
| 1 | `ae56826a` | 同步一致性分页、事务配额、请求边界及兼容依赖更新 |
| 2 | `f44ec038` | 有界存储池、AI 后台持久化及提供商设置 |
| 3 | `5feb7b2f` | 数据库结果内存与敏感日志治理 |
| 4 | `d11a6197` | 终端恢复、主题后台加载与启动计时 |
| 5 | `578b75ed` | 发布签名、有界更新校验与部署说明 |
| 6 | `f5c6be92` | 依赖更新、文件门禁与性能采样工具 |
| 7 | 本报告所在文档提交 | 实施计划、验证报告、任务索引及项目经验 |

提交前对照最终验证文件 SHA256 清单：产品代码无后续变化，仅更新排查和交付文档；重新执行 fmt、diff 与差异 Clippy 门禁均通过。Cargo 共享依赖按日志测试和更新签名两个功能批次拆分暂存。推送采用普通 fast-forward 更新，远端同步结果在交付回复中核对。

## 检查发现与落地结果

| 批次 | 问题与实施结果 | 可核对的资源或行为约束 |
| --- | --- | --- |
| T1 同步服务 | 全量列表、并发配额竞争、代理身份及错误泄露：实现分页、事务配额、可信代理、双维限流和统一错误响应 | 默认 100／最多 500 条一页，完整 JSON 记录预算 4 MiB；默认单项密文 512 KiB、用户密文 100 MiB／10000 条，metadata 另设字段长度上限 |
| T2 存储与 AI | UI 内同步 I/O、连接增长、历史重复解析及保存竞态：后台执行、连接池、历史分页、增量流式与缓存；设置写入也下沉后台 | 全局 4 条连接：UI 预留 1、后台 3；后台借用最长 5 秒；首载 100 条消息，历史缓存 256 项 |
| T3 数据库与日志 | PG 全量物化、结果深拷贝、SQL 泄露及日志增长：有界转换、共享行快照、写时复制、应用脱敏与依赖日志过滤 | 只保留 N 行；日志 8 MiB × 4 文件，Unix 0600；原始诊断仍可在界面查看 |
| T4 终端与主题 | 终端恢复全历史扫描、主题同步读取和重复刷新：尾部采集、后台读取解析、事件去抖与启动计时 | 100001 行历史取 200 行时仅访问 200 行；主题 150ms 去抖，增加 7 阶段启动观测 |
| T5 更新安全 | 全量哈希内存与缺少发布者认证能力：后台流式 SHA、Ed25519 清单、严格验证、私有临时目录及安装前复验 | 哈希缓冲 64 KiB；包上限 2 GiB、元数据 2 MiB；Unix 临时目录创建时显式 0700 |
| T6 工程维护 | 依赖更新覆盖不足、macOS shell 门禁兼容与测量缺口：Dependabot、Bash 3.2 门禁、脚本自测与机器可读采样 | Cargo、两个 npm 项目及 Actions 纳入更新；行数门禁 0 超限，产出 median/p95 采样工具 |

同步游标绑定用户数据修订号，读取修订号与记录在同一事务完成；写入后旧游标返回 409。Rust 与 Web 客户端清空已收集结果后最多重启两次，防止静默遗漏。旧客户端超出响应预算明确返回 413。并发配额测试使用四个独立 Node 进程竞争同一 SQLite 库，确认不会突破限制。

AI 普通聊天与 Agent 的准备、完成保存均保持门禁直到真实后台任务结束，避免取消／导航后插入顺序颠倒。保存失败提示独立于历史列表，导航与重载后仍可见，显式关闭才清除。提供商设置的五类存储操作在后台执行，写入串行化并保留隐藏配置字段。

## 自动验证证据

原始日志位于 `target/tmp/optimization-20261207/`，该目录不纳入 Git，`cargo clean` 会删除它。下列命令均在项目根目录执行。

| 验证 | 最终结果 | 日志 |
| --- | --- | --- |
| `RUSTC_WRAPPER= cargo test --workspace --no-fail-fast` | exit 0；1986 passed、0 failed、7 ignored；44 个测试目标汇总 | `workspace-final.log`、`workspace-summary.json` |
| `RUSTC_WRAPPER= cargo clippy --workspace --all-targets --message-format=json` | exit 0；历史告警保留 | `clippy-final.json`、`clippy-final.log` |
| `CLIPPY_DIFF_BASE=118beae3 python3 scripts/check_clippy_diff.py target/tmp/optimization-20261207/clippy-final.json` | exit 0；改动行无新增告警；另查新文件无诊断 | `clippy-gate.log`、`clippy-new-files.log` |
| `cargo fmt --check`、`git diff --check` | 通过 | `fmt-final.log`、`diff-check-final.log` |
| `npm --prefix sync_server test --workspace server` | 26 passed，0 failed | `t1-tests.log` |
| `npm --prefix sync_server test --workspace web` | 16 passed，0 failed | `web-tests.log` |
| `npm --prefix sync_server run check`、`npm --prefix sync_server run build` | 通过；服务端最后新增测试后再次 check/build 通过 | `node-check.log`、`node-build.log`、`server-check-final.log`、`server-build-final.log` |
| `npm --prefix sync_server audit --omit=dev` | exit 0；0 vulnerabilities | `npm-audit-production.log` |
| `python3 scripts/test_check_file_lines.py`、`python3 scripts/test_check_clippy_diff.py` | 分别 1、9 项通过 | `file-lines-tests.log`、`clippy-script-tests.log` |
| `node --test scripts/test_sign_release.mjs` | 1 项通过，临时 Ed25519 密钥签名／验签 | `sign-script-tests.log` |
| `bash scripts/check-file-lines.sh`，使用 CI 同组 `MAX_FILE_LIMIT` 例外 | exit 0；0 文件超限 | `file-lines-final.log` |

工作区主要测试数：`one-core` 299、`db` 445（另有集成测试 3）、`db_view` 326、`main` 148、`terminal` 102、`terminal_view` 223（另有 doctest 2）、`gpui-component` 227。7 个 ignored 为原有 Docker 端到端测试 1 项和 one-core 文档示例 6 项，本轮未取消其标记。

macOS 系统代理两项测试曾在沙箱内因系统配置 API 返回空对象而失败；最终在沙箱外单独复测及全工作区测试均通过。构建时禁用本机不可用的 sccache wrapper，没有修改产品代理行为或关闭测试。

后续编译环境排查：权限恢复后，`cargo run` 仍报告 sccache EPERM 的直接原因是 `target/.rustc_info.json` 缓存了此前失败的 `rustc -vV` 结果。手工执行 wrapper 成功、Cargo 重试不增加 sccache 请求数；备份移走单个探测缓存后已重新生成 success=true 的记录，原 sccache 配置保留。无需清空编译缓存或永久禁用 wrapper。

修复后未设置任何 wrapper 覆盖值，`cargo build -p main` 退出0，耗时3分33秒；证据为 `target/tmp/optimization-20261207/sccache-build-fixed.log`。本次验证构建链路，未启动 GUI。

## 独立审查整改

实现与复审分工覆盖同步、更新信任、数据库日志、存储、AI 与设置；发现的问题已修复并补充回归：

- 同步 checksum／旧 metadata 可绕过页预算：增加字段长度限制，响应预算覆盖完整 JSON 和转义开销；真实数据库异常统一 500，不泄露 SQL／表名。
- PG 截断丢弃晚到错误、依赖 debug 日志泄露 SQL：保留 drain 和错误传播，增加不可被 RUST_LOG 覆盖的驱动／sqlparser 过滤，并验证 LogTracer 桥接。
- UI 预留连接回滚失败后永久不可用：区分借出与失效，支持关闭重建、失败重试，测试含 SQLite authorizer 拒绝回滚。
- AI 取消重发、完成持久化排序和导航后保存失败被吞：保持真实任务门禁、过期代次检查、历史重载与独立错误提示；最后 P2 已由原审查者只读确认关闭，AI 定向 37 项通过且纳入最终 workspace。
- 更新有效期只在发现时检查、临时目录保护不足：在安装后台闭包实际开始时复验有效期；下载和解压目录在创建时显式设置 0700。默认 TempDir 曾实测为 0755，已有失败测试与修复后的全量证据。

审查原始记录保留于同一日志目录：`t1-t5-review.md`、`t3-independent-review-ai-agent.md`、`t2-independent-review.md`、`foreground-pool-review.md`、`t2-completion-independent-review.md`。这些是当时的发现快照，最终闭环以本报告和最终测试日志为准。

## 剩余边界与后续实机验收

1. **发布信任尚需部署配置。** 代码支持固定 Ed25519 公钥；未提供生产密钥，因此默认仍为 SHA256 兼容模式，不能据此声称已启用发布者认证。按 [发布签名说明](RELEASE_TRUST_20261207.md) 先发布签名 sidecar，再发布带公钥客户端。Provider 只校验内置兼容版本下限，未实现跨卸载的单调版本记录，旧兼容签名在有效期内仍可能重放。
2. **真实性能尚未量化。** 本轮证明访问量、资源上限与回归行为，没有同机 release 前后 GUI 延迟、启动首帧、RSS 或真实 PostgreSQL 吞吐对照；不报告提速百分比。[性能验收方法](OPTIMIZATION_MEASUREMENT_20261207.md) 提供隔离数据、20 轮采样与 p95/RSS 操作方式。启动 `root-view-ready` 仅代表视图构建完成。
3. **PG 内存界不等于网络界。** 有上限查询仅保留／转换 N 行，继续 drain 以保证晚到错误可见；不可自动补 LIMIT 的查询仍可能传输大结果。无界导出保持原有语义。
4. **遗留 UI SQL 与跨入口并发。** UI 预留连接消除了后台池饱和等待，但遗留同步 SQLite 查询仍可等待 busy_timeout 5 秒。设置窗口写入已串行化，现有“清除默认＋保存”的多语句操作与云同步之间没有新增跨进程原子保证。
5. **依赖与平台限制。** 生产 Node audit 为 0；含开发依赖的 audit 剩余 1 项 esbuild 低危（[GHSA-g7r4-m6w7-qqqr](https://github.com/advisories/GHSA-g7r4-m6w7-qqqr)，Windows 开发服务器场景），tsx 所需版本范围阻止兼容升级，未强制跨 minor override。Rust 历史编译／Clippy 告警仍存在。
6. **安装生命周期与缓存。** Windows helper 成功启动后保留 staging，尚无完成回执，后续由系统临时目录策略或用户清理；真实三平台安装／签名／公证未运行。终端 generation 缓存因缺可靠失效源暂缓，保留已验证的尾部采集优化。

后续顺序：配置发布信任根并演练三平台安装；按测量文档完成隔离 GUI／数据库采样，再设置性能阈值；待 tsx 支持修复后的 esbuild 时升级并复跑 Node 全套验证。现有计划与交付文档保留在 Active 便于跟踪这些部署和实机项目。
