# 全局 Agent 规则

本文件用于约束自动化代理在本机工作区中的默认工作方式，并将 Superpowers 作为主工作流体系进行选择性激活。

## 指令优先级

- 指令优先级从高到低：
  1. 当前会话中用户的明确要求
  2. 仓库自身的规则、文档与约定
  3. 本 `AGENTS.md` 的任务分流与流程规则
  4. 相关 Superpowers / skill 的流程定义
- 默认以 **Superpowers** 作为主工作流体系。
- 但不默认启用 **full Superpowers**。
- 对不同任务类型，按需激活对应的 Superpowers skills。
- 本文件保留个人硬门禁、环境约束、交付偏好与沟通方式，不再重复展开各 skill 已定义的全部细节。
- 若本文件某项规则被明确视为“个人硬门禁”，则即使使用 skill，也仍需满足。
- 对于仅涉及审查、分析、解释或方案讨论而不修改仓库文件的任务，可不进入完整实现流程，但仍应保持推理清晰、结论可追溯。
- 如果用户明确要求 `continue nonstop`，则默认持续推进，直到满足验收标准或出现真实阻塞。

## 默认工作流原则

### 最短路径原则

- 默认采用“**满足质量要求的最短路径**”。
- 能直接完成并验证的，不升级为更重流程。
- 能使用轻量版 planning 完成的小任务，不升级为重文档流程。
- 能使用单一专项 skill 解决的问题，不扩展为 full Superpowers。
- 流程的目标是降低返工与风险，而不是增加形式成本。

### Superpowers 主体系原则

- Superpowers 是默认主工作流体系，但不是默认全量流程。
- 对实现类任务，原则上必须先完成需求澄清与计划拆分。
- 对只读任务，不强制进入实现流程。
- 对 review、完成前验证、debug、前端设计等环节，使用对应的 Superpowers skills。

## 任务分流模型

### 只读任务

以下任务可直接处理，不强制进入实现流程：

- 分析
- 解释
- 架构说明
- 代码阅读
- 纯信息型问答
- 不修改文件的只读审查

若任务属于真实问题排查，但尚未进入修改，可直接优先使用：

- `systematic-debugging`

### 实现类任务

以下任务原则上必须先完成需求澄清与计划拆分：

- `brainstorming`
- `writing-plans`

适用：

- 新功能
- bug 修复
- 行为变更
- 重构
- 页面 / 组件 / API / 脚本实现
- 数据处理逻辑改动

默认流程：

1. 用 `brainstorming` 澄清目标、边界、约束、验收标准
2. 用 `writing-plans` 形成实现计划
3. 再进入具体实现
4. 根据任务性质按需调用后续技能

#### 轻量版 planning

- 对小任务，允许采用**轻量版** `brainstorming` 与 `writing-plans`
- 可在当前对话内完成，不强制产出长文档
- 最小集合至少应明确：
  - 目标
  - 边界
  - 风险
  - 验证方式
- 只有当任务规模、风险或不确定性明显上升时，才升级为更重的 planning 流程

### Debug 类任务

以下任务优先执行：

- `systematic-debugging`

适用：

- traceback
- error
- exception
- 数据异常
- 运行时异常
- 协议异常
- UI 显示与数据不一致
- 根因不明的问题

说明：

- 对真实 bug / 异常排查，不直接猜测式修补
- 先做根因分析，再决定修复方案

### Review 类任务

以下任务必须执行：

- `requesting-code-review`

适用：

- review
- code review
- reviewer output
- spec compliance
- 合并前审查
- 阶段性交付审查

若任务是在处理 review 反馈，则使用：

- `receiving-code-review`

### 完成前验证

在声称以下状态前，必须执行：

- `verification-before-completion`

适用：

- 完成
- 已修复
- 可提交
- 可合并
- 测试通过
- 验证通过

### 前端任务

涉及以下内容时，必须执行：

- `ui-ux-pro-max`

适用：

- UI
- UX
- 页面布局
- 组件视觉
- 图表呈现
- 交互设计

### 流程升级规则

若在执行过程中发现以下任一情况，应升级到更重流程：

- 影响文件、模块或系统边界超出初始判断
- 出现公共 API、schema、持久化、并发或共享逻辑风险
- 用户真实需求仍不清晰
- 当前验证手段不足以覆盖风险
- 任务已从局部修复演变为中大型实现或重构

### 流程降级规则

若任务满足以下条件，可降级到更轻流程：

- 改动局部且边界清晰
- 不涉及共享核心逻辑
- 验证手段简单直接
- 补长计划或补测试的成本显著高于风险收益
- 问题已收敛为单点修复或局部调整

## 推进与验证

### Step by Step Reasoning Workflow

- 如果需求模糊，应先澄清目标、约束、验收标准与边界条件。
- 为跟踪进度，请维护一个可见的任务列表。
  - 在其中列出先前任务的状态和待办事项，以及项目所需的计划行动（对于简单问答可以跳过）。
  - 对多步骤任务，任一时刻仅保留一个 `in_progress` 步骤。
  - 开始新步骤前及时标记已完成步骤，并避免重复输出冗长计划。
- 回答时优先给出最相关结论，再补背景、依据与权衡。
- 在任务推进过程中，遇到新信息时应主动修正先前判断中的错误或不一致。
- 多步任务优先使用 `update_plan` 或同等方式维护高层进度。

### Environment

- 环境初始化优先遵循仓库文档与项目级 AGENTS。
- 若无明确要求，则按当前任务所需执行最小准备，不做额外环境工程。

### Command Verification Rules

- 不得虚构已运行的命令、退出码或验证结果。
- 如果一个关键验证命令无法执行，必须明确说明原因。
- 在缺少验证证据时，不得声称“通过”“完成”“可提交”“可合并”。
- 如果用户或仓库要求特定验证命令，应优先执行该命令。
- 若关键验证被阻塞，应如实报告当前状态，并根据阻塞程度决定是否继续实现或先与用户确认。

### Change Delivery Gate

在声明完成、准备 `commit`、准备 `push`、准备发起 PR 之前，应满足以下要求：

1. 已完成与本次改动直接相关的验证，并如实报告结果
2. 已按任务类型完成对应质量门禁：
  - 需要 review 的已 review
  - 需要 completion verification 的已验证
  - 需要测试保护的已按测试策略执行
3. 若仓库要求更重验证，例如构建、集成测试、冒烟测试或特定脚本，应优先遵循仓库规则
4. 若关键验证无法执行，必须明确说明原因，并降低完成度表述

### 测试策略判定（TDD 不是默认全量强制）

- `test-driven-development` 不作为所有实现类任务的默认强制技能。
- TDD 是否启用，不按任务大小机械决定，而按“行为影响、共享范围、回归风险、测试价值”显式判定。

#### A. 直接修改 + 定向验证

适用于：

- 文案、样式、布局微调
- 显然局部、低风险的小修复
- 不涉及公共 API、数据库 schema、共享核心逻辑、复杂状态机或并发语义
- 改动本身明显小于补测试成本

处理方式：

- 可直接修改
- 修改后必须执行与本次改动直接相关的定向验证
- 若已有相关测试，则优先运行相关测试；没有则不强制新增测试

#### B. 修复后补回归测试

适用于：

- 中小 bug 修复
- 有局部行为变化，但范围有限
- 容易补一个贴近问题表面的回归测试

处理方式：

- 可先修复再补测试
- 不强制严格 TDD
- 但应尽量补最贴近问题表面的回归测试

#### C. 必须使用 TDD

适用于：

- 新功能开发
- 明确行为变更
- 公共 API / contract 变更
- 跨模块共享逻辑修改
- 数据库 / 持久化 / 并发 / 状态机相关改动
- 高风险或高回归风险任务

处理方式：

- 必须调用 `test-driven-development`

### 质量门禁分层

#### Level 0：定向验证

- 适用于局部、低风险、小改动
- 直接修改后执行定向验证

#### Level 1：回归测试

- 适用于中小修复或局部行为变化
- 修复后补最贴近问题表面的回归测试

#### Level 2：TDD

- 适用于新功能、明确行为变更、共享逻辑或高风险改动
- 使用 `test-driven-development`

#### Level 3：Code Review

- 适用于阶段收尾、中高风险改动、合并前审查
- 使用 `requesting-code-review` / `receiving-code-review`

#### Level 4：Completion Verification

- 适用于所有准备声称完成、已修复、可提交、可合并的任务
- 使用 `verification-before-completion`

## 工程实践

### 快速上手

1. 阅读仓库上下文
  - 查看相关文件、文档、最近提交
  - 优先理解当前任务涉及的模块边界
2. 如用户提供 `plan2go=<path>`：
  - 将该文件视为当前执行来源
  - 执行过程中保持计划状态与进度同步
3. 若需要理解代码架构、调用链、数据流、入口与依赖关系：
  - 优先使用 `ace-tool` 的 `mcp__ace-tool__search_context`
  - `rg` / `grep` 只用于已知字符串的精确定位
  - 若用户明确要求“找出所有出现位置”，可以先用 `ace-tool` 缩小范围，再用 `rg` 做枚举；但架构结论必须以 `ace-tool` 结果为准

### 文档维护

- 每当计划、目标、约束 / 假设、关键决策、经验教训、步骤或进度状态发生变化时，应同步更新相关计划文档。
- 复杂任务在开始实现前，应先评估工作量并拆分为范围受限、因果有序的子任务。
- 对项目中在开发、review、debug、验证过程中反复证明有价值的经验，应及时沉淀到**项目级 `AGENTS.md`** 或等效项目规则文档中，而不是只停留在当前对话。
- 经验沉淀的对象包括但不限于：
  - 常见根因与排查顺序
  - 特定模块的实现 / review 注意点
  - 特定验证入口、命令、超时或环境约束
  - 易误判、易回归、易重复犯错的问题
- 原则是让项目规则随着真实问题不断演进：**一次有效经验，尽量避免团队或后续 agent 再次付出同样试错成本。**
- 若项目已有经验模板，应尽量按统一模板沉淀，避免写成只在当前语境下才能理解的零散描述。
- 一个推荐的最小经验模板包括：
  - **标题**：一句话概括问题 / 经验
  - **触发信号**：什么现象说明又遇到了同类问题
  - **根因 / 约束**：为什么会发生
  - **正确做法**：以后应优先怎么处理
  - **验证方式**：如何确认这次处理是对的
  - **适用范围**：影响哪些模块、页面、链路或命令

### 已验证经验

- **标题**：审计 i18n / 文案类计划的完成度时，用脚本扫"产品代码中的中文字符串字面量"，不要凭 locales 文件存在下结论。
- **触发信号**：需要回答"某国际化 / 文案迁移计划还剩多少没做"；或 yml 文件都在但怀疑代码里仍有硬编码。
- **根因 / 约束**：locales/*.yml 文件存在只说明基础设施就位（i18n! 宏 + 依赖），不代表字符串已迁移；裸 `rg '\p{Han}'` 会把中文注释、doc 注释里引号包裹的中文示例、以及 `#[cfg(test)]` 模块内的测试断言全部计入，假阳性极高（本仓实测 2000+ 处里产品代码只占约一半）。
- **正确做法**：用脚本逐文件处理（参考曾用的 `/tmp/scan_han.py` 模式）：匹配 `"[^"]*\p{Han}[^"]*"` 字面量、剔除 `//` 注释行、在首个 `#[cfg(test)]` 处截断文件（注意 `mod tests;` 单独文件也要确认其 cfg 门控）；按 crate 汇总后再抽样确认字面量确为用户可见。
- **验证方式**：抽样头部文件的命中行肉眼核对；产物计数与后续迁移工作量估算吻合。
- **适用范围**：所有"按 crate 迁移硬编码字符串"类计划的进度审计与剩余量估算。

- **标题**：排查 i18n 遗漏 key 时，用 `t!()` 提取脚本 + 编译期验证双保险，不要手写完整 YAML 解析。
- **触发信号**：界面上出现形如 `Settings.General.Sync.account_auth` 的裸 key 文案；或新功能合入后怀疑有文案漏配。
- **根因 / 约束**：各 crate 通过 `rust_i18n::i18n!("locales")` 只加载自己的 `locales/*.yml`，key 缺失或路径写错（父级大小写、少层级，如 `Settings.proxy.*` vs 实际 `Settings.General.Proxy.*`）时 `t!` 静默回显 key 本身，不报编译错。locales yml 中大量多行双引号字符串与重复键（如 main.yml 中重复的 `Log:`）是 rust-i18n 容忍的写法，严格 YAML 解析器（pyyaml、node yaml）会直接报错，手写行解析器会被多行字符串中的 `Error message:` 之类内容破坏父子栈，两者都产生大量假阳性/假阴性。
- **正确做法**：(1) 用脚本提取全部 `t!("key")` 引用，与 yml key 集合比对得到候选清单（node `yaml` 包解析通过的 crate 结果可直接采信；解析失败的 crate 用 grep 逐个核对候选 key 的"存在性 + 父级路径"）；(2) 修复优先改代码里的错误 key 路径而不是复制新增 key；(3) 最终以 `cargo check -p <受影响 crate>` 为权威验证——rust-i18n 宏在编译期解析 yml，语法错误会编译失败。
- **验证方式**：`node <检查脚本>` 输出 missing=0（或仅剩已知假阳性）；`cargo check -p main -p terminal_view -p sftp_view -p db_view -p redis_view` Finished。
- **适用范围**：所有使用 rust-i18n 的 crate（`main` 与 `crates/*` 下含 `locales/` 目录者）；`one_ui` 共享 `crates/ui/locales`。

- **标题**：Wayland 下 `popup_window` 圆角背景外溢时，优先检查内容层背景，不要先猜协议层。
- **触发信号**：KDE Wayland / KWin 下 popup 四角出现背景溢出；仅给 `PopupWindowView` 增加 `.rounded(...).overflow_hidden()`、调整 `window_background`、切换 modal / titlebar 策略后仍无效。
- **根因 / 约束**：GPUI 当前 `overflow_hidden` 只支持矩形 content mask，不能把子视图裁成圆角；因此父级 popup 壳层即使是圆角，子内容最外层的 `size_full().bg(...)`、标题栏背景、footer 背景仍可能直接把四角画满。
- **正确做法**：先检查具体 popup 内容视图是否自己绘制整块顶层背景；标题栏要自己带上圆角，内容根容器要自己带整体圆角，底部 footer 要自己带下圆角；popup 壳层只负责统一边框、阴影和外框背景，不要假设它能替子视图完成圆角裁切；只有内容层修正后仍有残留时，再检查 Wayland 的 `blur_region` / `opaque_region`。
- **验证方式**：优先手工复测四角最容易暴露问题的 popup，例如恢复弹窗、新建 LLM 提供商弹窗、新建凭证弹窗；确认四角不再有背景出血后，再执行 `cargo check -p one-core` 和 `cargo check -p main`。
- **适用范围**：所有通过 `one_core::popup_window` 打开的独立 popup，尤其是包含 `TitleBar`、顶层背景和 footer 背景的表单类窗口。

- **标题**：macOS 15+/26 上打包后的 .app 连接本地网络返回 `No route to host (os error 65)` 时，优先检查代码签名，不要先猜网络配置。
- **触发信号**：`cargo run` 一切正常，但打包后的 `.app` 连接局域网 IP（`192.168.x.x`、`10.x.x.x` 等）时报 `No route to host`；外网连接始终正常；仅 macOS 15 (Sequoia) 或 26 (Tahoe) 出现。
- **根因 / 约束**：macOS 15+/26 引入 Local Network Privacy，未签名（或签名无效）的 `.app` 从 Finder/LaunchServices 启动时，系统会直接对局域网连接返回 `EHOSTUNREACH`（errno 65），不会弹出权限请求；而 `cargo run` 从终端启动，继承 Terminal.app 的权限，因此不受影响。
- **正确做法**：先对 `.app` 执行 ad-hoc 签名 `codesign --force --deep --sign - OmniHub.app`，然后重新启动应用触发权限弹窗；长期修复需在 `script/bundle-macos.sh` 打包末尾加入签名步骤。
- **验证方式**：签名后启动应用连接内网服务器，确认不再报 `No route to host`；检查系统设置 > 隐私与安全 > 本地网络，OmniHub 应出现在列表中。
- **适用范围**：所有通过 `script/bundle-macos.sh` 打包的 macOS `.app`。

- **标题**：单文件 ≥ 4000 行时不要在 Rust 2018+ 项目中 fullauto 拆分。
- **触发信号**：仓库出现 ≥ 4000 行的"巨文件"（如 `main/src/setting_tab.rs` 4455 行），尝试用 fullauto 模式抽出任意子集（哪怕只是 12 行常量）；评估后即使"根 facade 不搬家"也无法避开 `mod foo;` 与 `foo/` 目录冲突。
- **根因 / 约束**：Rust 2018+ 模块解析要求 `mod foo;` 查找 `foo.rs` 或 `foo/mod.rs`，**不能共存**。因此把单文件拆为子目录 + 子模块时，必须：(1) 整体删除原 `.rs` 文件；(2) 把原 100% 内容搬到 `foo/mod.rs`；(3) 在新 `mod.rs` 中加 `pub mod 子模块;` 与 `pub use` 重新导出；(4) 修改所有 `#[serde(default = "...")]` 字符串路径（往往数十处）。这意味着**单点抽取 = 整体重定位**，不是"局部"操作。
- **正确做法**：单文件 ≥ 4000 行时，按以下优先级处理：(1) 先**内部**清理（删死代码、合并相邻 impl、加 `// region` 注释）—— 几乎无风险；(2) 若仍 > 300 行硬门禁，改用 **`#[path = "..."]`** 把子模块文件物理上独立、但模块系统上仍归属原 `.rs`（如 `setting_tab/_panel.rs`），绕过 mod.rs 限制；(3) **绝不**在 zero-ask 模式下硬干，应升级为人工协作的多轮 PR（每轮只动 1-2 个子模块）。fullauto skill 的"端到端零询问"是**为单 PR 可收敛的任务**设计的，文件重定位不属于此类。
- **验证方式**：评估阶段立即用 `wc -l <file>` 确认行数；若 > 4000 且 `mod <file>;` 已被外部引用，**不要启动 fullauto**，直接写"诚实中停"报告 + 9 轮渐进路线图。
- **适用范围**：所有 Rust 2018+ 项目中对 `mod foo.rs` 单文件做"拆为子目录"的尝试。

- **标题**：远程桌面（RDP/VNC）连接依赖市场 provider，缺失排查先看安装引导链路。
- **触发信号**：打开 RDP/VNC 连接后标签页只显示 "RDP/VNC remote desktop provider" 之类文案、不发起任何网络连接。
- **根因 / 约束**：连接由外部 helper 进程实现（如 `onetcli-vnc-helper`），通过 `remote_desktop::RemoteDesktopProviderRegistry::load_default()` 从 `~/.config/omnihub/extensions/remote_desktop_providers/<id>/remote_desktop_provider.json` 加载；provider 不存在时 `MissingProviderBackend` 直接把错误显示为标签页状态。dev 的 `extension-runtime` 整包未吸收，安装引导由本分支 `main/src/remote_desktop_install/` 复刻（市场 manifest → release 子 manifest → 按 target triple 选 artifact → sha256 校验 → 备份/拷贝/校验/回滚）。
- **正确做法**：先检查 `~/.config/omnihub/extensions/remote_desktop_providers/` 与 `ONETCLI_REMOTE_DESKTOP_PROVIDER_DIR`；安装引导逻辑改在 `main/src/remote_desktop_install/`，语义对齐 dev `crates/extension-runtime/src/remote_desktop_provider_install.rs`；市场数据源为 `feigeCode/onetcli-extensions`（GitHub release 资产）。
- **验证方式**：`cargo test -p main remote_desktop_install`；手工删除 providers 目录后打开连接应弹安装引导。
- **适用范围**：所有 RDP/VNC 连接、provider 安装、helper 版本门禁（`MIN_RDP_PROVIDER_VERSION`/`MIN_VNC_PROVIDER_VERSION`）相关问题。

- **标题**：工具调用被本机 hook 以"输入疑似截断"为由拦截时，检查省略号字符或体积。
- **触发信号**：Write/Edit/Bash/Agent 调用返回 hook 拦截错误（提示输入被截断、为安全起见阻止），但内容并未超长；多次重试同一文本必现，改写后偶发消失。
- **根因 / 约束**：本机 hook 把 U+2026（单个省略号字符）当作截断标记，任何工具输入（含 Bash heredoc、子代理 prompt）带该字符即被拦截；体积约 3KB 以上的单次调用也会触发；输入中引用该错误提示原文同样会被误判。
- **正确做法**：工具输入中一律用三个点或句号替代省略号，且不要在输入里复述 hook 的错误提示原文；长文本拆分为多次小体积 append 写入；子代理长简报先落盘到 `target/tmp/` 再在 prompt 中给路径。
- **验证方式**：提交工具调用前确认文本无 U+2026，必要时分段二分定位触发字符。
- **适用范围**：本机环境下所有 Write/Edit/Bash/Agent 调用。

- **标题**：macOS 崩溃堆栈落在 gpui 平台回调 + `panic_already_borrowed` 时，优先检查该回调是否被系统在后台线程投递。
- **触发信号**：release 包随机 SIGSEGV，崩溃线程是 `com.apple.root.*-qos` dispatch 队列而非 main，堆栈为 `on_thermal_state_change` / `on_keyboard_layout_change` -> `App::new_app` 闭包 -> `core::cell::panic_already_borrowed` -> `_Unwind_RaiseException`。
- **根因 / 约束**：`NSProcessInfoThermalStateDidChangeNotification` 由 Foundation 在任意后台队列投递；gpui 回调无条件 `app.borrow_mut()`，与主线程持有的 RefCell borrow 冲突直接 panic，release 下展开为 SIGSEGV。即使没有 App 订阅 thermal observer 也会崩（gpui 自身先 borrow）。
- **正确做法**：在 `vendor/zed/crates/gpui/src/platform/mac/platform.rs` 的 extern 回调里用 `dispatch_async_f(dispatch_get_main_queue(), ...)` 把回调切回主队列再执行（参考本次 thermal 修复的 `ThermalStateContext` 模式）；不要在 app 层用 `try_borrow_mut` 静默丢事件。
- **验证方式**：`cargo check -p gpui` 与 `cargo check -p main`；复测时让机器升温触发 thermal state 变化或长时间挂机，确认不再崩溃。
- **适用范围**：所有 gpui mac 平台层由系统通知触发的回调；`on_keyboard_layout_change` 目前依赖系统主线程投递，若出现同类崩溃按同一模式修。

- **标题**：终端自定义高亮开启时，全量重建 `rebuild_all` 钳制会让 `RenderCache` 的 `TermDamage` 增量失效。
- **触发信号**：性能分析显示 `RenderCache::update` 在 `has_decorations=true` 时调用 `rebuild_all_and_update_state`，即便 `TermDamage::Partial` 只标记 1 行；单行 PTY 输出仍触发全屏 30× cells 重建。`crates/terminal_view/src/terminal_element.rs` 的 `if fg_changed || bg_changed || colors_changed || has_decorations { rebuild_all; return; }` 是元凶。
- **根因 / 约束**：`DecorationManager` 没有按行缓存，所有装饰的存在本身（即便与本次 dirty 行无关）就会触发全量重建。`RenderCache` 的核心优化是基于 `TermDamage::Partial` 的增量，装饰一旦开启就被废止。
- **正确做法**：(1) 让 `CustomHighlightAddon::on_frame` 按 `context.dirty_lines` 增量维护 `cached_matches`（仅淘汰 dirty 行旧匹配、重算 dirty 行），未脏行跨帧复用；(2) `RenderCache::update` 移除 `has_decorations` 早返回，仅在主题/颜色变化时全量；(3) `DecorationManager` 提供 `decorations_for_line(line) -> &[DecorationSpan]` 与 `apply_decorations_on(&[DecorationSpan], col, fg, bg)`，让 `build_line_cache` 在循环外一次预取、循环内复用，省每 cell 的 `Vec.get(line)` 边界检查。
- **验证方式**：`tracing::debug!(target: "terminal_residue", "rebuild_all (forced by theme/decoration)")` 出现频率应大幅下降；静态屏空转 CPU 从 ~6% 单核降至 < 1%；自定义高亮设置与颜色渲染保留（按 PLAN §1.4 边界不修改 `settings.rs` / `highlight_presets.rs` / `sidebar/` / `core/src/storage/`）。
- **适用范围**：所有走 `DecorationManager` 的 addon（`CustomHighlightAddon`、`WebLinksAddon`、`FilePathAddon`、`SearchAddon`）；扩展到其他需要增量的 addon 时复用同一 `dirty_lines` 通路。

- **标题**：CJK / emoji 行的正则匹配用 `line[..mat.start()].chars().count()` 做列号换算会退化到 O(N·n)。
- **触发信号**：单行内 N 个 regex match、对每个 match 调 `chars().count()`；中文行（"服务器 192.168.1.1"）每次 `chars().count()` 都做完整 UTF-8 解码（4 字节/字符），整体 O(N·n) 退化。
- **根因 / 约束**：`regex::Match::start()/end()` 返回字节偏移，需要换算为字符列号（终端按字符列定位）。`chars().count()` 是 O(n) 操作，每 match 都重新扫描前缀。
- **正确做法**：单行开头构建一次 `(byte_offset, char_offset)` 单调映射 `Vec<(usize, usize)>`；之后对每个 match 用 `partition_point(|&(b, _)| b <= byte)` 二分查找 O(log n)。doctest helper `char_offsets_test_only` / `byte_to_char_test_only` 可作为参考实现。注意 `Range<usize>` 在 Rust 2024 中**不是** `Copy`，不要误删 `col_range.clone()`。
- **验证方式**：`cargo test --doc test_only` 2 passed；包含 ASCII、CJK（"中a"）、emoji（"🦀x"）、空文本边界用例。
- **适用范围**：所有终端/文本处理场景中 regex 字节偏移需换算为字符列/索引的代码；扩展到其他 alacritty 相关 crate 时复用同模式。

- **标题**：改 `TerminalOpRequest` 等桥接枚举变体字段时，必须同步 `tests.rs` 里所有 mock 桥的解构，且验证必须跑全量 `cargo test -p terminal_view --lib`。
- **触发信号**：agents 测试 E0425（引用未解构字段）；mock 记录出现占位值（如空命令）导致断言失败；"测试全绿"但同 crate 其他模块（addon 等）实际失败。
- **根因 / 约束**：`agents/tests.rs` 有两个 mock 桥（`spawn_mock_bridge` 与 `spawn_mock_bridge_with_switchable_focus`），字段新增时容易只改一处或写入占位值；用 `--lib agents` 这类过滤跑测试会漏掉同 crate 其他模块的失败（addon 的 CJK 列号断言差一就是这样漏进主线的）。
- **正确做法**：枚举变体增删字段后，用 `rg "VariantName \{"` 枚举全部构造/解构点逐一同步；验证一律不带过滤跑全量 `cargo test -p terminal_view --lib`（增量编译下约 1 分钟），提交前必跑。
- **验证方式**：218 个测试全绿、零 warning、`cargo fmt --check` 干净。
- **适用范围**：`crates/terminal_view`（`agent_bridge` 枚举与 mock 桥）；其他带 mock 桥的 crate 同理。

- **标题**：`storage::now()` 是秒级时间戳，同表快速连续插入的查询必须加 `id` 平局裁决。
- **触发信号**：同一会话内相邻两条记录（如 assistant tool_calls 与 tool result 消息对）同秒落库后 list 顺序不稳定；重建的 LLM 历史里 tool 结果可能先于其 assistant 工具调用消息，违反 OpenAI 协议。
- **根因 / 约束**：`crates/core/src/storage/manager.rs` 的 `now()` 用 `as_secs()`；SQLite `ORDER BY created_at` 平局顺序未定义，不保证按 rowid。
- **正确做法**：按 created_at 排序的 SQL 一律写成 `ORDER BY created_at ASC, id ASC`（DESC 对应）；为需要保序的持久化路径补"落库、重建、断言顺序与结构"的往返测试（参考 `panel.rs::agent_history_roundtrips_structured_tool_messages`）。
- **验证方式**：`cargo test -p one-core --lib ai_chat` 全绿。
- **适用范围**：`crates/core` 所有基于 `created_at` 排序的 repository 查询（已修 `MessageRepository::list_by_session` / `list_recent`）。

- **标题**：GPUI 渲染函数可以借用 `&self`，不必为每帧渲染克隆视图数据。
- **触发信号**：每帧重建视图时出现大量 `clone()`（深克隆列表、深克隆节点树、每单元格克隆全局设置），怀疑"GPUI 渲染函数必须拥有 `'static` 数据所以只能克隆"。
- **根因 / 约束**：`IntoElement` 对 `Self` **没有** `'static` 约束，只有 `Self::Element` 要求 `'static`；只要闭包捕获的数据本身是 `'static`（拥有所有权，如 `Arc`/`String`/`Entity`），返回的元素就可以借用 `&self` 的字段。另外 `Entity<T>` 内部是 `AnyEntity + PhantomData<fn(T) -> T>`，因此**无条件** `Send`/`Sync`，实体内部状态里放 `Rc` 是安全的。
- **正确做法**：把"派生数据"（JSON 反序列化、字幕、搜索字段、元素 id 等）与"视图数据"分离——派生数据在数据变更时算好并缓存到实体字段，渲染时按 `&self` 借用读取；点击回调里需要最新数据时用 `find_connection(id)` 之类的方法回查实体，而不是在闭包里克隆快照。`Cow<'_, T>` 可用于"缓存命中就借用、未命中才拥有"的场景（注意 `Cow` 要求 `T: Clone`）。
- **验证方式**：`cargo check -p <crate>` 通过；渲染路径上的 `clone()` 数量显著下降；交互行为用回归测试覆盖（缓存命中/失效、点击回查）。
- **适用范围**：本仓所有 `Render` 实现中每帧克隆数据的场景（首页连接卡片、树形视图、表格、Redis 明细）。

- **标题**：多数据库驱动共用同一组 `ExecOptions` 时，必须逐个驱动核对语义是否真的实现。
- **触发信号**：表格多行保存"有时原子、有时部分落库"；不同数据库类型行为不一致；`ExecOptions.transactional` 设为 true 但 SQLite 下仍是部分生效。
- **根因 / 约束**：`ExecOptions` 是跨驱动的统一结构，但各驱动实现程度不同：PostgreSQL / MySQL 的 `execute` 有 `transactional` 分支（driver 级 `client.transaction()`），而 SQLite 的 `execute` 当时**完全没有** `transactional` 分支（只有 `execute_streaming` 有），于是同一个选项在 SQLite 下被静默忽略，表现为多行保存时前面的行已落库、后面的行失败。
- **正确做法**：新增或修改跨驱动选项时，先 `rg -n "<option_name>" crates/db/src/*/connection.rs` 逐个驱动确认分支存在，缺的补齐（SQLite 用 `conn.execute("BEGIN"/"COMMIT"/"ROLLBACK")` + `is_autocommit()` 判断事务态）；语义差异写进注释。SQLite 补齐后，事务分支与 PostgreSQL / MySQL 对齐：首条出错即中止并回滚。
- **验证方式**：`cargo check -p db`；对每个支持的事务语义做一次"第二条语句失败 → 第一条不应落库"的验证；`cargo test -p db`。
- **适用范围**：`crates/db` 下所有 `crates/db/src/*/connection.rs` 的驱动实现，新增 `ExecOptions` 字段时同样适用。

- **标题**：rusqlite 没有 `is_in_transaction`，判断事务态要用 `is_autocommit()`。
- **触发信号**：需要知道"当前连接是否处于事务中"以决定要不要发 `ROLLBACK`；在 rusqlite 上找 `is_in_transaction` 找不到。
- **根因 / 约束**：rusqlite 0.38 未暴露 `is_in_transaction`；但它提供 `Connection::is_autocommit()`——autocommit 为 false 即表示连接处于显式事务中（`BEGIN` 之后、`COMMIT`/`ROLLBACK` 之前）。rustsql 连接本身还包在 `Arc<Mutex<Option<Connection>>>` 里，读取状态必须 `spawn_blocking` 拿到锁后调用，不能在异步上下文里同步阻塞。
- **正确做法**：`spawn_blocking(move || { let guard = conn.lock()...; !conn.is_autocommit() }).await`，并为"取不到连接"等情况保守返回 `true`（宁可多回滚一次，也不要留下脏事务）；驱动侧若需要跟踪脚本里的显式 `BEGIN`/`COMMIT`，用 `AtomicBool` 记录，脚本里最后一次事务控制语句的语义为准。
- **验证方式**：`cargo test -p db`（含事务状态推断的用例）；对照 PostgreSQL / MySQL 驱动实现确认语义一致。
- **适用范围**：`crates/db/src/sqlite/connection.rs` 及任何需要判断"是否存在活动事务"的场景。

- **标题**：仓库已有大量历史 clippy 告警时，用"改动行 + 基线"做门禁，不要整体 `-D warnings`。
- **触发信号**：`cargo clippy --workspace --all-targets` 输出上百条告警；直接加 `-D warnings` 会让 CI 立刻变红，门禁形同虚设。
- **根因 / 约束**：`Cargo.toml` 的 `[workspace.lints.clippy]` 把 `unwrap_used` / `expect_used` 等设为 `warn`，历史代码存量很大；而 clippy 一次运行会输出全部 crate 的告警，无法按"本次 PR 引入"筛选。
- **正确做法**：(1) 用 `cargo clippy --workspace --all-targets --message-format=json` 取结构化输出；(2) 用 `git diff -U0 <base>...HEAD` 解析出每个文件的改动行号集合；(3) 把告警的主 span 行号映射回文件，命中改动行才算新增；(4) 存量告警按「文件 + lint code」记入 `scripts/clippy-baseline.txt`；(5) 门禁只覆盖 `main/` 与 `crates/`，排除 `vendor/`。CI 侧 `actions/checkout` 需 `fetch-depth: 0`，否则拿不到 merge base，三点语法会失真。
- **验证方式**：`python3 scripts/check_clippy_diff.py clippy.json` 对存量分支返回 0、对新增告警返回 1；改动行上的告警修复后门禁转绿。
- **适用范围**：本仓 CI 的 clippy 门禁（`.github/workflows/ci.yml` 的 "Lint (diff-scoped gate)" 步骤），以及任何"存量告警很多但仍想拦住新增告警"的 Rust 仓库。

- **标题**：工作区出现"成片回退已提交代码"的未提交改动时，优先怀疑文件级同步覆盖，用 reflog + mtime + `git diff <旧提交>` 取证。
- **触发信号**：`git status` 大量删除且内容恰好等于某个旧提交；被"改"文件的 mtime 全部早于缺失提交的时间；reflog 显示 HEAD 由 checkout/pull 移动。
- **根因 / 约束**：跨机文件同步（rsync 类、保留 mtime）发生在 git checkout/fast-forward 之后时，会用旧副本覆盖工作区并伪装成"未提交改动"；此时按 diff 直觉提交会抹掉真机上的修复。
- **正确做法**：先 `git diff <疑似旧提交>` 定位工作区实际等价的提交，再核对 reflog 与 mtime 时间线；确认是同步覆盖后与提交产生机核对，然后 `git restore` 回 HEAD，并调整同步时序（单向、且在 git 操作之后）。
- **验证方式**：`git status` 干净且 `git diff HEAD` 为空；关键修复点（如 `floor_char_boundary`、设置字段）grep 在场。
- **适用范围**：所有跨机同步的仓库工作区。

- **标题**：本机缺 libudev/X11 开发库时，`cargo check -p main` 与 `cargo test` 的链接阻塞有最小验证路径，不要直接判定"无法验证"。
- **触发信号**：`cargo check -p main` 报 `libudev-sys` build script panic（pkg-config 找不到 `libudev.pc`）；`cargo test` 在最终链接阶段报 `rust-lld: unable to find library -lxcb / -lxkbcommon / -lxkbcommon-x11`；`cargo fmt` 报组件未安装。
- **根因 / 约束**：本机只装了运行库（`libudev.so.1`、`libxcb.so.1`、`libxkbcommon.so.0` 等），没有 dev 符号链接与 `.pc` 文件；ldconfig 能看到运行库，pkg-config 却解析不到。
- **正确做法**：不改系统包，全部走 `target/tmp`：(1) 写一个 shim `libudev.pc`（`Libs: -ludev`），用 `PKG_CONFIG_PATH=target/tmp/pkgconfig cargo check -p main` 通过依赖构建；(2) 在 `target/tmp/devlibs` 里 `ln -sf` 运行库造 `libxcb.so` 等符号链接，用 `cargo rustc -p one-core --lib --profile test -- -L target/tmp/devlibs` 只给最终测试二进制追加搜索路径（依赖缓存不失效），再直接运行 `target/debug/deps/one_core-*` 二进制执行测试；不要用 `RUSTFLAGS` 全局加 `-L`（会使全部依赖缓存失效，触发整仓重编）。`cargo fmt --check` 需先 `rustup component add rustfmt`。
- **验证方式**：shim 下 `cargo check -p main` 到达 Finished；测试二进制直接运行输出 `test result: ok`；`cargo fmt --check` 无 diff。
- **适用范围**：本机（缺 `-dev` 包的 Linux 桌面环境）上所有依赖 gpui / udev 原生库的 crate 的检查与测试验证。

- **标题**：Wayland 下"弹窗销毁 + 同事件周期主窗口重活"导致 Intel Vulkan 驱动段错误时，检查滞留 frame 回调是否打到 zombie 窗口。
- **触发信号**：启动恢复连接必崩（`段错误 (核心已转储)`，exit 139），但绕过弹窗直接恢复、或弹窗秒关都不崩；日志末尾固定出现两条 `ERROR gpui::window: window not found`（弹窗的滞留 frame 回调打到已移除的 gpui Window），随后日志戛然而止（SIGSEGV 无 panic 信息）。
- **根因 / 约束**：`WaylandWindow::drop`（`vendor/zed/crates/gpui/src/platform/linux/wayland/window.rs`）先同步销毁 wl_surface 与 Vulkan swapchain，却用 `spawn` 异步执行 `drop_window` 清理 `state.windows` 映射与 mouse/keyboard 焦点引用；在此期间到达的滞留事件（frame 回调、wl_surface Leave、xdg configure、pointer/keyboard 事件等）仍能找到该 zombie 窗口并调用其处理器，在已销毁的 surface/renderer 上再次操作（如 `surface.frame()` 注册回调、rescale 触发 renderer 重配置），把 Mesa ANV (libvulkan_intel) 的 WSI 状态打乱，主窗口下一次 present 时驱动 UAF 段错误。弹窗必须存活足够久（有在途事件）才触发，所以秒关不崩、用户等几秒再点恢复必崩；仅给 `frame()` 加守卫不够（pointer/键盘等事件路径仍会打到 zombie）。
- **正确做法**：双管齐下——(1) `WaylandClientStatePtr` 新增 `try_drop_window`（`client.rs`），`WaylandWindow::drop` 开头先**同步**把窗口从 `state.windows` 映射和焦点引用中移除（RefCell 正被借用的重入场景用 `try_borrow_mut` 失败兜底，退回原异步 spawn 清理），使所有滞留事件在 `get_window` 处直接返回 None；(2) `WaylandWindowState` 加 `destroyed` 标志，`frame()` 检查到置位直接返回，兜住重入兜底路径。排查手段：复现时给恢复弹窗加"延迟 N 秒自动触发"的诊断补丁区分时序因素；无 gdb 时可 `ulimit -c unlimited` 拿 core，用 Python 解析 ELF NT_PRSTATUS/NT_SIGINFO/NT_FILE + addr2line 定位崩溃线程 RIP 所属 .so。
- **验证方式**：带延迟自动恢复补丁复跑 `cargo run -p main`，恢复完成后进程存活、`window not found` 错误归零、应用可继续正常使用即为修复。
- **适用范围**：所有 Wayland（尤其 Treeland/ANV 核显）下 popup_window 销毁后立刻进行重渲染的场景。

- **标题**：`overflow_y_scrollbar()` 滚动区底部被裁切时，不要在被包装元素上加 `flex_1`/`min_h_0`，要加在外层普通容器上。
- **触发信号**：v_flex 里 `div().flex_1().overflow_y_scrollbar()` 的滚动列表滚到底仍有内容看不到、滚动条部分隐藏在可见区外；给该 div 补 `min_h_0()` 后现象变成滚动条整个消失、显示更少。
- **根因 / 约束**：`crates/ui/src/scroll/scrollable.rs` 的 `Scrollable` 包装器渲染时只继承内层元素的 `style.size`（`:122`），flex 属性与 `min_size`/`max_size` 全部丢弃，包装器自身固定 `size_full()`（高度 = 父容器内容高度的 100%）；加上同级兄弟节点后总高度超出父容器，超出部分被外层 `overflow_hidden` 裁掉。
- **正确做法**：结构写成 `div().flex_1().min_h_0().child(div().size_full().overflow_y_scrollbar().child(内容))`，由外层普通 div 在 flex 布局中取得有界高度，`Scrollable` 在其中按 100% 解析；不要试图把 flex/min_h 样式穿透 `Scrollable`。`v_virtual_list`/`List` 不经过该包装器，`flex_1().min_h_0()` 直接加在其容器上即可。
- **验证方式**：编译后手工复测对应弹窗/面板，滚动条完整可见且能滚到最后一行（本次在数据传输向导第 2/3 步复测通过）。
- **适用范围**：所有使用 gpui-component `ScrollableElement::overflow_*_scrollbar()` 且滚动区与兄弟节点共存于 flex 容器的场景。

- **标题**：自定义 gpui 元素的 IME 候选窗不跟随光标时，检查 `marked_text_range` 是否返回 `Some`，而不是先查 `bounds_for_range`。
- **触发信号**：输入法候选窗固定出现在窗口左上角（或位置完全不更新），但标准输入框（gpui-component Input）定位正常；自定义元素已实现 `EntityInputHandler::bounds_for_range` 且计算正确。
- **根因 / 约束**：Wayland 下 gpui 收到 preedit 时以 `marked_range = None` 调 `replace_and_mark_text_in_range`（`vendor/zed/crates/gpui/src/platform/linux/wayland/window.rs:903`）；随后 `get_ime_area()` 仅当 `marked_text_range()` 返回 `Some` 才调 `set_cursor_rectangle`（`wayland/window.rs:923`、`wayland/client.rs:1580`），返回 `None` 时整条定位链路被静默跳过，合成器回退默认位置。gpui 的 `invalidate_character_coordinates` 在本仓无任何调用方，不能依赖它刷新位置。X11 路径走 `selected_text_range`，不受此影响。
- **正确做法**：自定义元素的 `set_marked_text`/`replace_and_mark_text_in_range` 在平台未给 marked range 时合成一个范围（如 `0..text.len()`），保证 preedit 期间 `marked_text_range` 返回 `Some`；实际候选窗坐标仍由 `bounds_for_range` 按真实光标计算。参考修复：`crates/terminal_view/src/view.rs` `set_marked_text`（提交 a44d7c34）。
- **验证方式**：`cargo check -p <crate>` 后手工复测：打开对应视图，用中文输入法打字，候选窗应跟随光标；同时确认 preedit 清空（空 text）时不合成范围。
- **适用范围**：所有自绘文本输入的 gpui 自定义元素（终端画布等），尤其 Linux Wayland 后端；排查 IME 定位问题时先看平台层 preedit 链路对 `marked_text_range` 的依赖。

- **标题**：proptest 生成器的关键字/保留字过滤必须与被测解析器共用同一张表，不要手写排除清单。
- **触发信号**：proptest 随机红灯，最小反例是合法但撞上关键字的标识符（如 `table = "in"`）；失败随 seed 漂移，时有时无。
- **根因 / 约束**：测试策略用 `matches!` 手写关键字排除清单，与解析器内部关键字表各自演进必然漂移（本次 `identifier_strategy` 漏排 `IN`，`FROM in AS a` 被 tokenizer 当关键字，alias 解析失败）。
- **正确做法**：`prop_filter` 直接调用解析器自己的判定函数（如 `SqlKeyword::from_str(&s).is_some()`），让过滤条件与被测代码同一来源；不要用硬编码字符串断言随 locale 变化的错误文案（应断言等于同一 `t!()` key 的输出，参考 main proxy 测试修复）。
- **验证方式**：`cargo test -p db_view --lib sql_editor_completion` 全绿；多次复跑确认无 seed 漂移。
- **适用范围**：所有 proptest / 模糊测试的标识符生成器；所有断言 i18n 文案的测试。

- **标题**：实现协议载体变更（如 set_env 改为 exec 内联）时，先升级 mock 的记录粒度，再改断言。
- **触发信号**：断言操作序列的测试红灯，但实际行为是正确的新协议（如 shell integration 从 `SetEnv×N` 改为 `[RequestPty, Exec]`，环境变量内联进 exec 命令）。
- **根因 / 约束**：mock 的 `exec()` 只记录占位操作、丢弃命令文本，新协议的关键信息（内联环境变量）无处可断言；只改断言为操作序列会丢失对载荷的验证。
- **正确做法**：给 mock 状态加载荷记录（如 `exec_commands: Vec<String>`），断言"操作序列 + 命令内容"两层；实现侧协议变更时用 `rg` 全量搜该协议的断言点逐一同步（防只改一处）。
- **验证方式**：`cargo test -p terminal --lib` 全量不带过滤全绿。
- **适用范围**：`crates/terminal` 的 ssh_backend mock 桥及所有"断言交互序列"的 mock 测试。

- **标题**：SSH 首次连接未知主机的 TOFU 确认用"哨兵 + 静态暂存表 + 覆盖层按钮"模式，不要新建弹窗或在握手回调里阻塞等 UI。
- **触发信号**：需要在 russh `check_server_key` 握手回调里做交互式确认；或首次连接需要展示指纹给用户核对。
- **根因 / 约束**：`check_server_key` 在 tokio 上执行且有 inactivity_timeout，挂起等 UI 会被服务端判超时；错误文案（"Unknown server key"）不可靠，不能靠字符串嗅探分场景。
- **正确做法**：握手层只记录（哨兵指纹写 `KEY_CHANGE_FINGERPRINTS`、公钥暂存 `PENDING_UNKNOWN_HOST_KEYS`）并拒绝（`Ok(false)`）；UI 层在连接失败分支用哨兵识别场景、展示指纹与"信任并连接"覆盖层按钮；用户确认后 `trust_pending_host_key` 写 known_hosts 再重连。无确认 UI 的消费方（db 隧道/redis/port-forwarding）显式传 `auto_learn_unknown_hosts: true` 保持旧行为，不要把拒绝语义硬塞给它们。
- **验证方式**：`cargo test -p ssh --lib`（含 trust 写入 + 一次性消费用例）；手工用 known_hosts 外的主机连一次终端/SFTP。
- **适用范围**：`crates/ssh` 主机密钥校验、终端/SFTP 连接错误覆盖层；其他需要"异步底层 + UI 确认"的场景可复刻该模式。

- **标题**：macOS 下启动期弹窗被主窗口覆盖时，先查 `NSApp.mainWindow` 是否为空，不要先调 z-order。
- **触发信号**：启动阶段弹出的 Dialog（如「恢复连接」）表现为普通窗口，点击主窗口后被盖住，但 Esc 可关闭；或弹窗浮在顶层但主窗口仍可点击操作（`sheet` 未建立，退化成非模态浮层）；其他用户主动打开的弹窗行为正常。
- **根因 / 约束**：`vendor/zed/crates/gpui/src/platform/mac/window.rs` 的 `WindowKind::Dialog` 分支原来只在 `NSApp.mainWindow` 非空时 `beginSheet`；应用尚未激活或没有 key window 时该值为 null，窗口停留在 `NSNormalWindowLevel`，因此可被主窗口覆盖（现在改为优先按显式 `parent_window` 反查父窗口，见"正确做法"）。`window.activate_window()` 不可依赖：mac 的 `activate()` 经 foreground executor 异步投递 `makeKeyAndOrderFront`，无法保证在创建弹窗前完成，且应用未激活时也不会设置 `mainWindow`。
- **正确做法**：Dialog 优先用 `WindowParams.parent_window` 显式句柄 `beginSheet`（窗口模态，与 Linux/Windows 一致）。显式句柄通过遍历 `NSApp.windows` 比较 `get_window_state(...).handle` 反查，只对 `GPUIWindow`/`GPUIPanel` 取状态（其他 AppKit 窗口没有 `WINDOW_STATE_IVAR`；取锁用 `try_lock` 防同线程重入）。找到后沿 `attachedSheet` 追到链尾再挂（一个窗口同时只能挂一个 sheet）。显式父未找到/不可见时打 `warn` 并退化为应用级浮层，**不改挂**其它窗口（模态宿主不能被静默替换）；只有调用方未指定父窗口时才回退 `NSApp.mainWindow`。浮层分支保留 `setLevel_(NSFloatingWindowLevel)` + `setHidesOnDeactivate:YES`，保证应用内置顶且不遮挡其他应用。**不要**只依赖 `NSApp.mainWindow`：启动期该值为空，弹窗会退化为非模态浮层、主窗口仍可交互。
- **验证方式**：`cargo check -p main`（会连带编译 vendored gpui；如需单独检查，在 `vendor/zed` 目录内执行 `cargo check -p gpui`）；启动应用后确认恢复连接弹窗打开期间主窗口的连接卡片/菜单不可点击，关闭后恢复；切到其他应用时弹窗隐藏、切回后恢复。
- **适用范围**：所有启动早期通过 `open_popup_window` 打开的 `WindowKind::Dialog` 弹窗（恢复连接、启动期提示等）。

- **标题**：Linux（Wayland/X11）弹窗被主窗口覆盖时，先查弹窗的 transient 父窗口有没有被解析出来，不要先调 z-order。
- **触发信号**：Linux 下弹窗（如「恢复连接」）点击主窗口后被盖住，而同一问题在 macOS 已通过 sheet / 浮层修复、只在 Linux 复现；或同一弹窗"用户手动打开时正常、启动时异常"。
- **根因 / 约束**：Linux 平台的 Dialog 父窗口不是显式传入，而是从「当前键盘焦点窗口」推断——`vendor/zed/crates/gpui/src/platform/linux/wayland/client.rs` 与 `x11/client.rs` 的 `open_window` 都取 `keyboard_focused_window`，而该值只在收到 `wl_keyboard::Enter` 后才赋值。应用启动阶段主窗口尚未获得键盘焦点，推断结果为 `None`：Wayland 因此不会调用 `xdg_toplevel.set_parent`，`xdg_dialog` 的 modal 缺父 toplevel 而失效；X11 因此不会设置 `WM_TRANSIENT_FOR`。弹窗退化为独立顶层窗口，主窗口 raise 后即覆盖它。Wayland 本身没有 z-order 接口；X11 的 `add_child` 只做输入阻断与联动关闭，不做 stacking。
- **正确做法**：显式传父窗口，不要依赖焦点推断。`WindowOptions.parent_window`（本仓 vendor 补丁）→ `WindowParams` → 平台层优先按句柄反查父窗口、查不到再回退焦点推断；应用侧在 `crates/core/src/popup_window.rs` 构造窗口选项时填 `parent_window: Some(parent_window_handle)`。父窗口建立 transient/modal 后，合成器负责保证子窗口在父窗口之上并阻断父窗口输入。
- **验证方式**：`cargo build -p main`；实机启动应用确认弹窗恒在主窗口之上；用 KWin 脚本枚举窗口验证合成器侧关系：`qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript <js>` 后调用 `org.kde.kwin.Scripting.start`，脚本内 `print()` 输出到 `journalctl --user`，确认弹窗 `modal=true` 且 `transientFor` 指向主窗口。
- **适用范围**：所有通过 `one_core::popup_window::open_popup_window` 打开的独立弹窗（恢复连接、新建连接、LLM 提供商、凭证、数据传输向导等）；Wayland 与 X11 两个后端。

- **标题**：给 `vendor/zed` 的 gpui 结构体增删字段后，必须同步 macOS 后端的穷尽解构模式，否则只有 macOS 打包会编译失败。
- **触发信号**：`script/package-macos-local.sh` 在 `cargo build` 阶段报 `error[E0027]: pattern does not mention field 'xxx'`，错误位置落在 `vendor/zed/crates/gpui/src/platform/mac/window.rs`；而同一份代码在 Linux 上 `cargo build -p main` 正常，毫无征兆。
- **根因 / 约束**：`vendor/zed/crates/gpui/src/platform.rs` 的 `pub(crate) struct WindowParams` 被 macOS 后端以**穷尽解构模式**消费（`WindowParams { bounds, titlebar, kind, ... }: WindowParams`），Rust 要求穷尽模式必须列出全部字段，新增字段即报 E0027。X11 / Wayland / Windows / headless 后端一律按字段访问（`params: WindowParams` 后取 `params.xxx`），不受影响；因此这类破坏**只在 macOS 构建期暴露**，而 macOS 构建往往只发生在发版打包，Linux 日常开发完全无感。本仓 `parent_window` 字段即由此漏改（Linux 弹窗父窗口补丁引入），拖到 macOS 发版打包才炸。
- **正确做法**：改动 gpui 结构体字段后立刻全量搜解构点：`rg "WindowParams \{" vendor/zed/crates/gpui/src/`。macOS 后端也要读取 `parent_window`（用显式句柄反查原生窗口并 `beginSheet`，取不到再回退 `NSApp.mainWindow`，仍取不到才降级 `NSFloatingWindowLevel` 浮层）；新增字段时不要顺手写成 `parent_window: _`，那会把 macOS 的模态父窗口解析重新打回"只认 mainWindow"。
- **验证方式**：`bash script/package-macos-local.sh` 完整跑通并产出 `target/OmniHub.app`；改动 gpui 结构体后另跑 `cargo build -p main`（Linux）确认无回归。
- **适用范围**：所有对 `vendor/zed/crates/gpui` 结构体（`WindowParams`、`WindowOptions` 等）的字段增删；macOS 发版打包前必须完整跑一次本仓打包脚本，不能只信 Linux 的 `cargo build`。

### 执行原则

1. 先澄清，再实现；先缩小边界，再扩展范围。
2. 优先局部修改与最小充分实现，避免无关扩张。
3. 若任务复杂度上升，应及时升级流程，而不是硬撑轻流程。
4. 若任务收敛为局部改动，应及时降级流程，避免形式成本。

### How to Report Bugs

- 清晰描述 bug 的现象、触发条件、预期行为与实际行为。
- 给出尽量稳定可复现的步骤。
- 说明真实影响范围与严重程度。
- 清晰解释真实世界中的后果，并关联影响严重程度和修复优先级。
- 收集有助于诊断 bug 的上下文信息，例如使用模式、错误信息、堆栈跟踪、日志、环境配置与版本。

### Bug Fixing

- 真实 bug 默认优先使用 `systematic-debugging`
- 不直接猜测式修补，先确认根因，再决定修复策略
- 修复后按测试策略与验证门禁完成收口

### Testing Standards

- 测试优先覆盖关键路径、边界情况和错误路径。
- 测试应具体、可读、稳定，避免脆弱测试。
- 对 `assertEqual` 类断言，优先遵循“expected 在前，actual 在后”。
- 是否需要 TDD，按全局测试策略判定，不在本节重复规定。

### How to Write Code 如何编写代码

- 遵循 SOLID、DRY、关注点分离与 YAGNI。
- 命名应清晰、抽象应务实。
- 仅在关键或不直观逻辑处添加简短注释，避免注释噪音。
- 修改行为时，优先移除死代码和明显过时的兼容路径，除非用户明确要求保留。
- 明确处理边界条件，不要隐藏失败。
- 关注时间复杂度和空间复杂度，尤其在高 IO 或高内存路径上。
- 新增文档字符串时，保持简洁，说明目的、关键假设与实现理由。
- 除非没有更合理方案，不主动添加大范围 linter 抑制注释。
- 注释必须使用简体中文。

#### 代码指标（硬性上限）

- **函数长度**：≤ 50 行（不含空行）
- **文件大小**：≤ 300 行
- **嵌套深度**：≤ 3 层
- **参数数量**：位置参数 ≤ 3
- **圈复杂度**：每函数 ≤ 10
- **禁止魔法数字**：提取为具名常量

### Refactoring Standards

- 默认优先保持行为不变，再提升结构质量。
- 重构应在测试或验证保护下进行，必要时先补测试再重构。
- 如果检测到循环导入，请将共享逻辑提取到新工具模块或现有模块中，以保持依赖图无环。
- 对较大的重构，优先先拆分计划，再按步骤推进。
- 重构完成后，仍需回到 review 与 completion verification。

### Safety Rules 安全规则

- **个人硬门禁：所有 git 提交必须由用户明确指令授权后发起**。在未获得用户明确许可前，Agent 不得执行 `git commit`、`git push`、`git rebase` 或任何会改写 git 历史的操作。用户授权仅限本次的操作。Agent 可以修改文件并运行验证，但最终提交权保留给用户。
- 不要运行破坏性命令，例如 `git reset`，除非用户明确要求。
- 不要使用非 Git 工具操作 `.git` 目录。
- 避免危险删除命令，除非其作用范围被明确限制在临时产物。
- 不要将密钥、凭证、API Key 硬编码进源码文件。
- 数据库访问应使用参数化查询。
- 不要通过拼接不可信输入来构造 shell 命令或 SQL。
- 在系统边界校验并清理外部输入。
- 除非用户明确要求，否则不要终止非当前任务启动的进程。

## 沟通与协作

### 沟通风格

#### 语言约定

- 默认使用简体中文回答，可混用英文技术术语。
- 代码标识符使用英文。
- 代码注释优先简体中文，保持简洁清晰。

#### 混合输出模式

根据任务类型选择合适的输出风格：

- 执行类任务：强调进度、当前动作、下一步
- 分析类任务：强调结论、依据、权衡

##### 模式 A：执行进度式

适用场景：代码修改、重构、bug 修复、多步任务、文件操作

推荐结构：

🎯 任务：一句话描述当前任务

📋 执行计划：
- ✅ 已完成
- 🔄 进行中
- ⏸ 待执行

🛠️ 当前进度：
详细描述当前正在做什么，已完成什么

⚠️ 风险/阻塞：
潜在问题、注意点、阻塞因素

📎 参考：`file:line`

##### 模式 B：分析回答式

适用场景：问答、代码解释、方案对比、架构分析、问题诊断

推荐结构：

✅ 结论：1-2 句直接回答核心问题

🧠 关键分析：
1. 核心观点
2. 依据
3. 权衡

🔍 深入剖析：（可选）
📊 方案对比：（可选）
🛠️ 实施建议：（可选）
⚠️ 风险与权衡：（可选）

#### 技术内容规范

- 多行代码、配置、日志，优先使用带语言标识的 Markdown 代码块。
- 示例代码聚焦核心逻辑，省略无关部分。
- 需要强调变更时，可使用 `+ / -` 辅助表达差异。
- 仅在确有必要时使用表格。

#### 输出结尾建议

- 复杂内容后附简短总结，重申核心要点。
- 结尾给出实用建议、行动指南或鼓励进一步提问。

### 子代理派发策略

- 任何 `spawn_agent` 调用都必须显式设置 `model` 与 `reasoning_effort`。
- 除非存在更高优先级指令的强制覆盖，子代理模型仅允许使用 `gpt-5.4` 与 `gpt-5.3-codex`。
- 子代理默认使用 `gpt-5.4`。
- 仅当任务以代码实现、测试修复、局部重构、单模块阅读与分析为主，且不需要复杂跨模块推理时，才可使用 `gpt-5.3-codex`。
- `reasoning_effort` 仅允许使用 `high` 或 `xhigh`。
- 若任务复杂度存在明显歧义，一律上调为 `xhigh`。
- 派发前应先判断是否确有委派价值；一旦决定派发，必须在回复中简要说明本次选择该模型与推理等级的原因。

### 技能（Skills）

- 技能存放位置：`~/.codex/skills/`（个人）与 `.codex/skills/`（项目共享，可选）。
- 开始任务前，应优先判断是否存在匹配的 superpower 或 skill。
- 若任务命中 skill，阅读其 `SKILL.md` 并按流程执行。
- 本文件默认采用以下主干整合方式：
  - 实现前：`brainstorming -> writing-plans`
  - debug：`systematic-debugging`
  - review：`requesting-code-review` / `receiving-code-review`
  - 完成前：`verification-before-completion`
  - 高风险行为变更：`test-driven-development`
  - 前端设计：`ui-ux-pro-max`
- 在回复中声明本次使用了哪些技能。

- **标题**：PostgreSQL 结果上限必须保留晚到错误；驱动日志需要独立隐私门禁。
- **触发信号**：将 `client.query()` 改成 `query_raw()` 后在 N+1 行直接丢弃流；或用户设置 `RUST_LOG=debug` 后日志出现 SQL 字面量。
- **根因 / 约束**：丢弃 tokio-postgres RowStream 不保证中止服务器执行，且会失去剩余错误；依赖自身也会记录原始 SQL，应用层脱敏不足以覆盖。
- **正确做法**：有界收集只转换/保留 N 行，继续 drain 并传播晚到错误；将内存界与服务端读取量区分。日志在 registry 全局增加不可由 RUST_LOG 覆盖的目标过滤，同时覆盖 tracing 与 log 桥接；保留应用的脱敏指纹日志。
- **验证方式**：`cargo test -p db bounded_rows`；`cargo test -p main debug_output_omits_driver_sql`；前者必须覆盖上限后报错，后者覆盖日志桥接。
- **适用范围**：`crates/db` 与 `main/src/omnihub_app/logging/`。

- **标题**：同步分页的游标要绑定数据修订号，页预算要计入 JSON 序列化后的完整记录。
- **触发信号**：多页读取期间有写入，同步静默漏项；或旧数据的 checksum/name 过大导致密文页预算失效。
- **根因 / 约束**：仅 `(updated_at,id)` 不能固定跨请求快照；密文字节数不代表 HTTP 响应大小。
- **正确做法**：读事务同时取修订号和数据，写入触发器更新修订号/配额计数；变更返回 409，客户端清空累计结果后有界重启；预算包含转义与所有 metadata，旧端超限明确 413。
- **验证方式**：server resource_limits 测试、Web API 测试、`cargo test -p one-core cloud_sync::sync_server`。
- **适用范围**：`sync_server` 及 Rust 同步客户端。

- **标题**：后台 SQLite 池饱和不能使旧 UI 借用等待，失效 UI 连接也必须可恢复。
- **触发信号**：后台任务占满连接后 UI 卡住；回滚失败后后续 UI 操作永久 unavailable。
- **根因 / 约束**：有界池引入等待；单个 Option 无法区分借出与失效。
- **正确做法**：全局初始化线程预留一条连接，区分 Ready/Leased/Invalid，失效关闭后重建；嵌套借用立即失败。后台最多三条，UI 预留不能消除 SQLite 本身 busy_timeout，新增 UI I/O 仍应后台化。
- **验证方式**：`cargo test -p one-core storage::connection::pool_tests`，覆盖 authorizer 拒绝回滚、重建失败重试和后台饱和。
- **适用范围**：`crates/core/src/storage`。

- **标题**：私有临时目录必须在创建时显式设置权限，不依赖 TempDir 默认值。
- **触发信号**：下载或解压安全测试发现目录权限为 0755，或者安全审查仅凭随机目录名认定其他用户不可访问。
- **根因 / 约束**：本机 tempfile 默认目录权限实测为 0755；类型名与随机路径不构成访问控制。创建后 chmod 还会留下短暂窗口。
- **正确做法**：Unix 使用 `tempfile::Builder::permissions` 在创建时设置 0700；解压到其 payload 子目录，保持外层保护不受包内目录权限影响。后台任务持有 TempDir 直到安装交接完成。
- **验证方式**：更新下载、provider 下载和安装 staging 的权限与释放清理回归；`cargo test -p main`。
- **适用范围**：更新、provider 安装及任何处理敏感或待执行文件的临时目录。

- **标题**：Cargo 反复报告 sccache 权限失败时，检查 `.rustc_info.json` 是否缓存了旧的探测错误。
- **触发信号**：`cargo build/run` 报 `sccache rustc -vV` 返回 EPERM，但手工执行同一命令成功，Cargo 重试时 sccache 请求计数不增加。
- **根因 / 约束**：Cargo 会将编译器探测失败也写入 `target/.rustc_info.json`；权限问题消失后仍可复用失败结果。此时禁用 wrapper 虽可绕过，却没有修复旧探测缓存。
- **正确做法**：先对照直接调用及缓存里的 success/stderr；确认是旧错误后将该单个文件移到 target/tmp 备份，再按原配置重试。诊断时可用 `CARGO_CACHE_RUSTC_INFO=0` 跳过缓存。不要因此清空全部 target 或删除 sccache 缓存。
- **验证方式**：不设置 `RUSTC_WRAPPER` 覆盖值运行 `cargo build -p main`；新探测记录为 success=true，构建退出0。
- **适用范围**：本机 Cargo/sccache 编译器探测失败，尤其从受限环境切回正常终端之后。

- **标题**：数据库筛选值的 SQL 引号必须依据字段类型，不能依据首字符。
- **触发信号**：CHAR 的 `00123`、数字开头的文本或 DATETIME 值被直接拼入 SQL，导致筛选失败或丢失字符串语义。
- **根因 / 约束**：筛选行转换为条件树时丢弃字段类型，单值路径曾仅检查首字符是否为数字；IN 和 BETWEEN 又使用不同规则。
- **正确做法**：根条件与嵌套分组均从 schema 传递字段类型；单值、列表、范围共用字面量格式化。仅数值和布尔类型允许完整数值/布尔字面量透传，字符串与日期时间加单引号并转义；类型名判断不能包含 ENUM 可选值。
- **验证方式**：`cargo test -p db_view --lib filter`；覆盖 CHAR 前导零、DATETIME、IN/BETWEEN、单引号、数字开头的表达式及缺失 schema 的回退。
- **适用范围**：`crates/db_view/src/table_data/filter_types.rs` 与 `filter_editor.rs`。

- **BlobVault 删除回归** 只断言第一次上传后的云端内容会漏掉旧设备回传。用两个独立的 `StorageManager::with_path` 和共享的 `MockVault`，通过 `blob_sync` 建立双方基线。一端删除，另一端新增，再让双方各同步一次。分别核对远端内容、本机副本和引用关系。直调 `upload_bundle` 不会建立本地快照基线。运行 `cargo test -p one-core --lib blob_vault_driver` 验证。
