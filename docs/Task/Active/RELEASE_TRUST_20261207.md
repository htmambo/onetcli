# 发布签名与资源限制部署

更新包和远程桌面 provider 的 SHA256 均在后台以 64 KiB 缓冲区校验；包体硬上限 2 GiB，网络元数据上限 2 MiB。哈希不匹配禁止安装。SHA256 清单本身无法证明发布者身份。

## 启用签名

1. 在外部密钥管理环境生成并保管 Ed25519 私钥，不提交私钥、不写入客户端。
2. 用 `node scripts/sign-release.mjs <安装包> <product> <version> <target> <到期Unix秒> <外部私钥.pem>` 生成 `<安装包>.manifest.json`。文件已存在会报错，避免误覆盖。
3. product 为主程序 `omnihub` 或 `remote-desktop/rdp`、`remote-desktop/vnc`；target 必须是精确 target triple，version 使用 SemVer。
4. 把 sidecar 与安装包发布在同一 HTTPS 目录。工具输出的是公钥；构建客户端时设置 `OMNIHUB_RELEASE_PUBLIC_KEYS=<base64原始32字节公钥>`。多公钥使用逗号分隔，支持轮换期重叠。
5. 先发布签名包，再发布固定公钥的客户端。构建脚本跟踪公钥环境变量变化。固定公钥后，缺签、错签、过期、产品/平台/版本/hash 不一致均拒绝；主程序拒绝低于当前版本的更新。Provider 签名不得低于内置兼容版本下限。

未配置公钥的构建继续使用原 SHA256 模式。此次代码没有生产公钥，不能宣称已启用发布者认证。信任根需通过可信发行渠道交付；任意替换客户端二进制不在清单签名保证范围内。Provider 暂未实现跨卸载的单调版本持久记录，签名的旧兼容版本在有效期内仍可能被重放；发布时应使用短有效期。

## 回归与实机验收

`cargo test -p main update`、`cargo test -p main remote_desktop_install` 验证逻辑与假 HTTP 响应。真实发布演练需使用外部测试私钥完成 sidecar 下载、过期/篡改拒绝、镜像 hash 一致性和三平台安装；本地自动测试不能替代签名、公证或平台权限检查。

## 临时目录与安装交接

下载与解压分别使用私有随机 TempDir，解压内容位于其 payload 子目录，压缩包内权限不会改变外层保护。Unix 上外层为 0700，失败自动清理；安装后台任务真正开始时重新检查签名有效期。
Windows helper 成功启动后保留 staging，防止父进程退出提前删除 helper 或源文件。当前没有可靠的 helper 完成回执，此目录需由系统临时目录策略或用户后续清理；启动失败仍自动清理。三平台真实安装生命周期仍需发布演练验证。
