# sync_server

`sync_server` 是一个独立部署的轻量同步服务，默认使用 `SQLite` 作为数据库，同时提供：

- 同步服务 API
- 用户自助界面
- 管理界面

## 当前定位

`sync_server/web` 当前定位为**最小管理面 + 用户自助控制台**，而不是通用 BI/运营后台。

本轮优化后的约束如下：

- 优先保证登录、账号信息、同步配置、同步项列表/详情、管理员总览可用
- Web 端服务于 `sync_server` 核心同步能力，不承担独立站点式扩展
- 新页面应围绕“同步状态管理”展开，避免无边界地扩展成泛后台框架

## 技术栈

- 后端：Node.js + Fastify + better-sqlite3 + TypeScript
- 前端：Vue 3 + Vite + TypeScript + Tailwind CSS
- 存储：SQLite

## 目录结构

```text
sync_server/
├── server/        # API 服务
├── web/           # Vue 最小管理面与用户自助控制台
├── data/          # SQLite 数据文件
├── .env.example   # 环境变量示例
└── package.json   # 独立项目工作区入口
```

## 主要能力

- 账号注册/登录
- Bearer Token 会话
- 用户同步密钥配置管理
- 同步数据增量读取、创建、更新、软删除
- 用户自助页面
- 管理员账号管理与同步数据清理

## Web 端范围

当前 Web 端默认维护以下页面：

- 登录 / 注册
- 用户同步概览
- 同步项列表
- 同步项详情
- 账号设置
- 管理员总览

非目标范围：

- 通用仪表盘
- 营销/品牌官网
- 无关同步主链路的可视化模块

## 快速开始

### 1. 安装依赖

```bash
cd sync_server
npm install
```

### 2. 配置环境变量

```bash
cp .env.example .env
```

首次启动时会自动创建管理员账号：

- `SYNC_SERVER_ADMIN_EMAIL`
- `SYNC_SERVER_ADMIN_PASSWORD`

### 3. 开发模式

```bash
npm run dev
```

默认地址：

- 统一入口：`http://localhost:8787`

说明：

- 开发模式下默认只启动一个端口：`8787`
- Fastify 会以内嵌 Vite middleware 的方式提供前端页面、静态资源和 HMR
- API 和 Web 因此共用同一个监听端口
- 默认 `npm run dev` 使用稳定单次启动，不会因为启动异常进入自动重启循环

如果你需要后端代码变更时自动重启，可以额外执行：

```bash
npm run dev:watch --workspace server
```

如果你只想单独调试前端，也可以额外执行：

```bash
npm run dev:web
```

这时独立的 Vite 地址是：

- `http://localhost:5173`

### 4. 生产构建

```bash
npm run build
npm run start
```

生产模式下，后端会优先尝试托管 `web/dist` 中的前端静态文件。

## 默认数据库

默认数据库路径：

```text
./data/sync_server.db
```

可以通过 `SYNC_SERVER_DB_PATH` 覆盖。

## 主要 API

- `GET /health`
- `POST /api/v1/auth/register`
- `POST /api/v1/auth/login`
- `GET /api/v1/auth/me`
- `POST /api/v1/auth/logout`
- `GET /api/v1/sync/config`
- `PUT /api/v1/sync/config`
- `GET /api/v1/sync/items`
- `POST /api/v1/sync/items`
- `PUT /api/v1/sync/items/:id`
- `DELETE /api/v1/sync/items/:id`
- `GET /api/v1/admin/overview`
- `GET /api/v1/admin/users`
- `PATCH /api/v1/admin/users/:id`
- `DELETE /api/v1/admin/users/:id/data`

## 独立部署说明

`sync_server` 不加入当前仓库的 Rust workspace。

它是一个独立的 Node 项目，可以单独：

- 安装依赖
- 构建
- 运行
- 部署到服务器或容器

## 当前默认模型

- 一个账号对应一套云端同步状态
- 同步密钥与账号解耦
- 默认不做设备授权

## 后续可扩展方向

- 邮件验证码
- 找回密码
- 操作审计
- 更细粒度的同步管理

## 同步分页与资源限制（2026-12）

先部署服务端，再升级桌面/Web 客户端。新客户端请求 `GET /api/v1/sync/items?limit=100`，响应 `{data,nextCursor}`，将不透明游标作为下一次 `cursor`。limit 范围 1–500；单页完整 JSON 记录预算 4 MiB（含转义和 metadata），必要时少于 limit。返回 null 表示末页。服务端以 `(updated_at,id)` 排序，并在事务快照中验证用户修订号；翻页期间有数据写入会返回 409，客户端清空已收集结果后最多重启两次整次同步，禁止提交部分列表。未分页旧客户端超过条数/字节预算返回 413，不能静默截断。

默认配额及环境变量：`SYNC_SERVER_MAX_ITEM_BYTES=524288`、`SYNC_SERVER_MAX_USER_BYTES=104857600`、`SYNC_SERVER_MAX_USER_ITEMS=10000`。配额统计与写入使用同一立即事务。软删除记录仍占用配额（需保留删除同步信息）；已有超额记录可缩减。请求仍受 Fastify 的 1 MiB body 上限约束。

`SYNC_SERVER_TRUSTED_PROXIES` 为逗号分隔可信代理 IP/CIDR，默认不信任转发头；仅填写真正受控的反向代理地址。认证按 IP 每分钟10次、规范化账号每分钟20次；同步每用户每分钟600次。限流器最多存10000个活跃 key，容量满后拒绝新 key，过期回收。当前限流是单进程的，多副本部署需共享限流存储。

会话清理最多每分钟执行一次，last_used_at 写入最多每分钟一次；每次请求仍核对撤销、过期和账号状态。备份数据库后运行服务，迁移007自动加入分页索引与修订号触发器。回滚服务版本时可保留该兼容schema，勿手工删除触发器中的表。
