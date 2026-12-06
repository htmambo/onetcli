use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::{Mutex, watch};
// 用 tokio 的 Instant 记录探活时间：elapsed() 感知运行时虚拟时钟，
// #[tokio::test(start_paused = true)] 的测试可以瞬时跨过节流窗口。
use tokio::time::Instant;

use crate::{RusshChannel, RusshClient, ShellIntegrationSetup, SshClient, SshConnectConfig};

/// 缓存命中时探活节流窗口：距离上次成功 ping 小于该值跳过 ping。
const PING_THROTTLE: Duration = Duration::from_secs(5);

#[async_trait]
trait SharedSessionClient: Send + Sync {
    fn is_connected(&self) -> bool;
    async fn ping(&self) -> Result<()>;
    async fn disconnect(&mut self) -> Result<()>;
}

#[async_trait]
trait SharedSessionConnector<C>: Send + Sync {
    async fn connect(&self, config: SshConnectConfig) -> Result<C>;
}

/// 一次进行中连接的共享结果。
///
/// 用 `watch` 而非 `Notify` 的原因：`notify_waiters()` 只唤醒**已注册**的等待者，
/// "克隆 Notify" 与 "notified().await 首次 poll 注册" 之间存在注册窗口——连接恰好在
/// 窗口内完成时，等待者将永远错过通知且再无人补发（挂死）。`watch` 以版本号比较，
/// `changed()` 先查版本再挂起，任何时刻订阅都能看到最终结果，注册窗口不存在。
enum ConnectOutcome<C> {
    /// 连接仍在进行。
    Pending,
    /// 连接成功，所有等待者共享同一个 client。
    Connected(Arc<Mutex<C>>),
    /// 连接失败，所有等待者共享同一条错误。
    Failed(Arc<str>),
}

struct SessionState<C> {
    client: Option<Arc<Mutex<C>>>,
    /// 与 `client` 同生命周期的 shell integration 结果缓存。`invalidate`/`disconnect` 会一并清空。
    shell_integration: Option<ShellIntegrationSetup>,
    /// 进行中的连接：等待者 clone receiver 共享其结果。
    connecting: Option<watch::Receiver<ConnectOutcome<C>>>,
    /// 池代数。`disconnect`/`invalidate` 递增；进行中的 connect 完成时代数不一致
    /// 说明结果已过期，不能写回，且新连接必须被关闭（防泄漏活连接）。
    generation: u64,
    /// 最后一次 ping 探活成功时间。节流用，避免 terminal 每次 write 都触发 ping。
    last_ping: Option<Instant>,
}

impl<C> Default for SessionState<C> {
    fn default() -> Self {
        Self {
            client: None,
            shell_integration: None,
            connecting: None,
            generation: 0,
            last_ping: None,
        }
    }
}

struct SessionPool<C, K> {
    config: SshConnectConfig,
    connector: K,
    state: Mutex<SessionState<C>>,
}

impl<C, K> SessionPool<C, K>
where
    C: SharedSessionClient + 'static,
    K: SharedSessionConnector<C> + 'static,
{
    fn new(config: SshConnectConfig, connector: K) -> Self {
        Self {
            config,
            connector,
            state: Mutex::new(SessionState::default()),
        }
    }

    /// 获取一个"活着"的 client。命中缓存会做节流 ping 验真；失败或未命中走 connect 分支，
    /// 在 connect 期间**不持有 state 锁**，并发等待者通过 watch channel 共享同一次连接结果。
    async fn client(&self) -> Result<Arc<Mutex<C>>> {
        loop {
            // Phase 1: 检查缓存与并发连接状态，尽快释放锁。
            let outcome = {
                let mut state = self.state.lock().await;

                if let Some(client) = state.client.clone() {
                    // client 本身的 is_connected 是本地判定，ping 才是真实探活。
                    let recently_pinged = state
                        .last_ping
                        .map(|t| t.elapsed() < PING_THROTTLE)
                        .unwrap_or(false);
                    Phase1::Inspect {
                        client,
                        recently_pinged,
                    }
                } else if let Some(rx) = state.connecting.clone() {
                    if rx.has_changed().is_err() {
                        // 发起者的 connect 协程已被取消（sender 已 drop，channel 关闭）。
                        // 清理陈旧占位后，接管者**同样登记新的共享结果占位**——与下方
                        // else 分支同路径。若接管者不登记占位（tx: None 旧方案），
                        // 并发的第二个调用者会看到 connecting == None 而再发起一次
                        // connect：single-flight 被破坏，且先完成者写回时会清掉后者的
                        // 占位并覆盖其 client，把后者的连接变成脱离池生命周期的孤儿。
                        let (tx, rx) = watch::channel(ConnectOutcome::Pending);
                        state.connecting = Some(rx);
                        Phase1::StartConnect {
                            tx,
                            generation: state.generation,
                        }
                    } else {
                        Phase1::Wait(rx)
                    }
                } else {
                    let (tx, rx) = watch::channel(ConnectOutcome::Pending);
                    state.connecting = Some(rx);
                    Phase1::StartConnect {
                        tx,
                        generation: state.generation,
                    }
                }
            };

            match outcome {
                Phase1::Inspect {
                    client,
                    recently_pinged,
                } => {
                    // 本地状态检查便宜，先做。
                    let connected = client.lock().await.is_connected();
                    if !connected {
                        self.clear_dead_client(&client).await;
                        continue;
                    }

                    if recently_pinged {
                        return Ok(client);
                    }

                    // ping 带 3s 超时（RusshClient::ping 内实现），不持 state 锁。
                    let ping_ok = client.lock().await.ping().await.is_ok();
                    if ping_ok {
                        let mut state = self.state.lock().await;
                        if let Some(current) = &state.client {
                            if Arc::ptr_eq(current, &client) {
                                state.last_ping = Some(Instant::now());
                            }
                        }
                        return Ok(client);
                    }

                    self.clear_dead_client(&client).await;
                    // 落到下轮循环重连。
                }
                Phase1::Wait(mut rx) => {
                    // 等待共享结果。
                    // 关键：不能用 `has_changed()` 作为循环判据——发起者发送结果后
                    // 会 drop tx（channel 关闭），而 tokio watch 对已关闭 channel 的
                    // `has_changed()` 一律返回 Err（该检查先于版本比较），会把已写入
                    // 的最终值误判成"发起者被取消"，令等待者白白发起新连接。
                    // 因此以 `borrow()` 读到的值为准，`changed()` 只负责挂起等待。
                    let shared = loop {
                        // 借出当前值：guard 是语句级临时值，在下一次 await 前释放。
                        let outcome = match &*rx.borrow() {
                            ConnectOutcome::Pending => None,
                            ConnectOutcome::Connected(arc) => {
                                Some(ConnectOutcome::Connected(Arc::clone(arc)))
                            }
                            ConnectOutcome::Failed(message) => {
                                Some(ConnectOutcome::Failed(Arc::clone(message)))
                            }
                        };
                        match outcome {
                            Some(outcome) => break Some(outcome),
                            // 无结果且 channel 关闭：发起者被取消（未发送即 drop），
                            // 重跑循环，phase 1 会清理陈旧占位。
                            None => {
                                if rx.changed().await.is_err() {
                                    break None;
                                }
                            }
                        }
                    };
                    match shared {
                        Some(ConnectOutcome::Connected(arc)) => return Ok(arc),
                        Some(ConnectOutcome::Failed(message)) => {
                            return Err(anyhow::anyhow!("{message}"));
                        }
                        // Some(Pending) 仅因类型穷尽性需要（Pending 在上方已映射为 None）。
                        Some(ConnectOutcome::Pending) | None => continue,
                    }
                }
                Phase1::StartConnect { tx, generation } => {
                    // connect 期间不持 state 锁，别的调用者可以继续 inspect/wait。
                    // 取消语义：若本 future 在 connect 返回后、写回前被取消，新连接随
                    // result 一起 drop——不会向服务器发优雅 DISCONNECT，但连接不泄漏：
                    // russh Handle 持有 session task 的消息 sender，最后一个 sender drop
                    // 后 session task 退出并拆除 TCP（russh 0.60.3 run_inner select 分支）。
                    // 注意若仍有存活的 Channel（其 write_half 共享同一 sender），拆除会
                    // 延迟到所有 channel 释放；此语义同样适用于 invalidate()/迟到关闭路径。
                    let result = self.connector.connect(self.config.clone()).await;
                    let mut state = self.state.lock().await;
                    if state.generation != generation {
                        // 迟到保护：期间发生过 disconnect/invalidate，本次连接已过期。
                        // 不能写回 state（用户刚明确要求丢弃会话），且必须关闭新连接。
                        drop(state);
                        if let Ok(mut client) = result {
                            let _ = client.disconnect().await;
                        }
                        // 重跑循环发起新一轮连接。
                        continue;
                    }
                    state.connecting = None;
                    match result {
                        Ok(new_client) => {
                            let arc = Arc::new(Mutex::new(new_client));
                            state.client = Some(arc.clone());
                            state.shell_integration = None;
                            state.last_ping = Some(Instant::now());
                            // 发送必须在持锁的同一临界区内完成：
                            // 保证等待者在锁下克隆 receiver 时，要么看到 Pending（version 0），
                            // 要么看到 connecting 已被清空（走 client 分支），不存在中间态。
                            let _ = tx.send(ConnectOutcome::Connected(arc.clone()));
                            return Ok(arc);
                        }
                        Err(err) => {
                            // 等待者共享同一条失败结果，避免每个等待者重复发起 connect。
                            let message: Arc<str> =
                                Arc::from(format!("ssh connect failed: {err}").as_str());
                            let _ = tx.send(ConnectOutcome::Failed(Arc::clone(&message)));
                            return Err(anyhow::anyhow!("{message}"));
                        }
                    }
                }
            }
        }
    }

    /// 如果死 client 仍挂在 state 上，清掉它（同时丢弃配套的 integration 缓存 / 探活时间）。
    async fn clear_dead_client(&self, dead: &Arc<Mutex<C>>) {
        let mut state = self.state.lock().await;
        if let Some(current) = &state.client {
            if Arc::ptr_eq(current, dead) {
                state.client = None;
                state.shell_integration = None;
                state.last_ping = None;
            }
        }
    }

    async fn invalidate(&self) {
        // 注意：这里只 drop client 的池内引用，不做优雅 disconnect——连接的非优雅拆除
        // 语义见 `client()` StartConnect 分支的取消语义注释（drop 最后一个持有者时
        // session task 退出并拆 TCP；有存活 Channel 时延迟到 channel 释放）。
        let mut state = self.state.lock().await;
        // 代数递增：进行中的 connect 完成时发现代数不一致，将丢弃并关闭其新连接。
        state.generation = state.generation.wrapping_add(1);
        state.client = None;
        state.shell_integration = None;
        state.last_ping = None;
    }

    async fn disconnect(&self) -> Result<()> {
        let client = {
            let mut state = self.state.lock().await;
            // 同 invalidate：递增代数，让进行中的 connect 结果过期。
            state.generation = state.generation.wrapping_add(1);
            state.shell_integration = None;
            state.last_ping = None;
            state.client.take()
        };

        if let Some(client) = client {
            client.lock().await.disconnect().await?;
        }
        Ok(())
    }

    async fn cached_shell_integration(&self) -> Option<ShellIntegrationSetup> {
        self.state.lock().await.shell_integration.clone()
    }

    /// 缓存一次 shell integration 安装结果。只有 `for_client` 与当前 state 中的 client 指向同一
    /// session 时才生效，防止我们把老 session 的 session_dir 绑到重建后的新 session 上。
    async fn set_shell_integration(
        &self,
        for_client: &Arc<Mutex<C>>,
        setup: ShellIntegrationSetup,
    ) {
        let mut state = self.state.lock().await;
        if let Some(current) = &state.client {
            if Arc::ptr_eq(current, for_client) {
                state.shell_integration = Some(setup);
            }
        }
    }
}

enum Phase1<C> {
    Inspect {
        client: Arc<Mutex<C>>,
        recently_pinged: bool,
    },
    Wait(watch::Receiver<ConnectOutcome<C>>),
    /// 发起者登记的共享结果 sender。接管陈旧占位的调用者也会登记自己的新 channel，
    /// 因此这里恒有 sender；完成时必须在持 state 锁的临界区内发送。
    StartConnect {
        tx: watch::Sender<ConnectOutcome<C>>,
        generation: u64,
    },
}

#[derive(Clone, Copy, Default)]
struct RusshClientConnector;

#[async_trait]
impl SharedSessionClient for RusshClient {
    fn is_connected(&self) -> bool {
        SshClient::is_connected(self)
    }

    async fn ping(&self) -> Result<()> {
        SshClient::ping(self).await
    }

    async fn disconnect(&mut self) -> Result<()> {
        SshClient::disconnect(self).await
    }
}

#[async_trait]
impl SharedSessionConnector<RusshClient> for RusshClientConnector {
    async fn connect(&self, config: SshConnectConfig) -> Result<RusshClient> {
        RusshClient::connect(config).await
    }
}

#[derive(Clone)]
pub struct SshSessionManager {
    inner: Arc<SessionPool<RusshClient, RusshClientConnector>>,
}

impl SshSessionManager {
    pub fn new(config: SshConnectConfig) -> Self {
        Self {
            inner: Arc::new(SessionPool::new(config, RusshClientConnector)),
        }
    }

    pub fn config(&self) -> SshConnectConfig {
        self.inner.config.clone()
    }

    pub async fn client(&self) -> Result<Arc<Mutex<RusshClient>>> {
        self.inner.client().await
    }

    pub async fn open_channel(&self) -> Result<RusshChannel> {
        let client = self.client().await?;
        let mut guard = client.lock().await;
        guard.open_channel().await
    }

    pub async fn open_raw_channel(&self) -> Result<russh::Channel<russh::client::Msg>> {
        let client = self.client().await?;
        let mut guard = client.lock().await;
        guard.open_raw_channel().await
    }

    pub async fn invalidate(&self) {
        self.inner.invalidate().await;
    }

    pub async fn disconnect(&self) -> Result<()> {
        self.inner.disconnect().await
    }

    /// 读取已缓存的 shell integration 结果；缓存会跟随当前 session 生命周期一起失效。
    pub async fn cached_shell_integration(&self) -> Option<ShellIntegrationSetup> {
        self.inner.cached_shell_integration().await
    }

    /// 在当前 session 上记录 shell integration 结果。`for_client` 必须是 `client()` 返回的 Arc，
    /// 否则写入会被静默丢弃（防止串到已重建的新 session）。
    pub async fn set_shell_integration(
        &self,
        for_client: &Arc<Mutex<RusshClient>>,
        setup: ShellIntegrationSetup,
    ) {
        self.inner.set_shell_integration(for_client, setup).await;
    }
}

#[cfg(test)]
mod tests {
    // 测试代码大量使用 expect/unwrap 断言意图，显式豁免（与 db crate executor 测试一致）。
    #![allow(clippy::expect_used, clippy::unwrap_used)]
    use super::ConnectOutcome;
    use super::{PING_THROTTLE, SessionPool, SharedSessionClient, SharedSessionConnector};
    use crate::{
        JumpServerConnectConfig, ProxyConnectConfig, ShellIntegrationSetup, SshAuth,
        SshConnectConfig,
    };
    use anyhow::{Result, anyhow};
    use async_trait::async_trait;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Mutex;
    use tokio::sync::Notify;
    use tokio::time::{Duration, sleep};

    #[derive(Default)]
    struct FakeConnector {
        connect_count: AtomicUsize,
        fail_first: AtomicBool,
    }

    #[derive(Debug)]
    struct FakeClient {
        connected: AtomicBool,
        disconnect_count: Arc<AtomicUsize>,
        ping_count: Arc<AtomicUsize>,
        ping_fails: AtomicBool,
    }

    struct SlowFakeConnector {
        connect_count: AtomicUsize,
        connect_started: Notify,
        /// 首次 connect 失败（延迟后返回 Err），用于并发失败合并测试。
        fail_first: AtomicBool,
    }

    #[async_trait]
    impl SharedSessionClient for FakeClient {
        fn is_connected(&self) -> bool {
            self.connected.load(Ordering::SeqCst)
        }

        async fn ping(&self) -> Result<()> {
            self.ping_count.fetch_add(1, Ordering::SeqCst);
            if self.ping_fails.load(Ordering::SeqCst) {
                Err(anyhow!("fake ping failure"))
            } else {
                Ok(())
            }
        }

        async fn disconnect(&mut self) -> Result<()> {
            self.connected.store(false, Ordering::SeqCst);
            self.disconnect_count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[async_trait]
    impl SharedSessionConnector<FakeClient> for Arc<FakeConnector> {
        async fn connect(&self, _config: SshConnectConfig) -> Result<FakeClient> {
            let n = self.connect_count.fetch_add(1, Ordering::SeqCst);
            if n == 0 && self.fail_first.load(Ordering::SeqCst) {
                return Err(anyhow!("first connect fails"));
            }
            Ok(FakeClient {
                connected: AtomicBool::new(true),
                disconnect_count: Arc::new(AtomicUsize::new(0)),
                ping_count: Arc::new(AtomicUsize::new(0)),
                ping_fails: AtomicBool::new(false),
            })
        }
    }

    #[async_trait]
    impl SharedSessionConnector<FakeClient> for Arc<SlowFakeConnector> {
        async fn connect(&self, _config: SshConnectConfig) -> Result<FakeClient> {
            let n = self.connect_count.fetch_add(1, Ordering::SeqCst);
            // notify_one 存放许可：先发后注册也不丢（notify_waiters 有注册窗口）。
            self.connect_started.notify_one();
            sleep(Duration::from_millis(50)).await;
            if n == 0 && self.fail_first.load(Ordering::SeqCst) {
                return Err(anyhow!("slow first connect fails"));
            }
            Ok(FakeClient {
                connected: AtomicBool::new(true),
                disconnect_count: Arc::new(AtomicUsize::new(0)),
                ping_count: Arc::new(AtomicUsize::new(0)),
                ping_fails: AtomicBool::new(false),
            })
        }
    }

    fn test_config() -> SshConnectConfig {
        SshConnectConfig {
            host: "example.com".to_string(),
            port: 22,
            username: "tester".to_string(),
            auth: SshAuth::Agent,
            timeout: None,
            keepalive_interval: None,
            keepalive_max: None,
            enable_legacy_kex: false,
            jump_server: None::<JumpServerConnectConfig>,
            proxy: None::<ProxyConnectConfig>,
            keyboard_interactive_responder: None,
            auto_accept_new_keys: false,
            auto_learn_unknown_hosts: false,
        }
    }

    #[tokio::test]
    async fn reuses_single_connector_invocation_for_repeated_client_access() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("第一次获取 client 应成功");
        let second = pool.client().await.expect("第二次获取 client 应成功");

        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn invalidate_forces_next_client_access_to_reconnect() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("第一次获取 client 应成功");
        pool.invalidate().await;
        let second = pool.client().await.expect("失效后再次获取 client 应成功");

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn disconnect_clears_cached_client() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("第一次获取 client 应成功");
        let disconnect_count = first.lock().await.disconnect_count.clone();

        pool.disconnect().await.expect("disconnect 应成功");
        let second = pool.client().await.expect("断开后再次获取 client 应成功");

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(disconnect_count.load(Ordering::SeqCst), 1);
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn coalesces_concurrent_client_connects() {
        let connector = Arc::new(SlowFakeConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            fail_first: AtomicBool::new(false),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let first_pool = pool.clone();
        let first =
            tokio::spawn(async move { first_pool.client().await.expect("第一次并发应成功") });

        connector.connect_started.notified().await;

        let second = pool.client().await.expect("第二次并发应成功");
        let first = first.await.expect("第一次任务应成功");

        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 1);
    }

    // start_paused：last_ping 用 tokio Instant，虚拟时钟可瞬时跨过 5s 节流窗口。
    #[tokio::test(start_paused = true)]
    async fn ping_failure_forces_reconnect_on_next_client_call() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("首次连接应成功");
        // 让下次 ping 失败，同时超出节流窗口。
        first.lock().await.ping_fails.store(true, Ordering::SeqCst);
        tokio::time::sleep(PING_THROTTLE + Duration::from_millis(20)).await;

        let second = pool.client().await.expect("ping 失败后应自动重连");

        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn ping_throttled_within_window() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("首次连接应成功");
        let ping_count = first.lock().await.ping_count.clone();
        // 连着再取 5 次，节流窗口内不应发新的 ping。
        for _ in 0..5 {
            let _ = pool.client().await.expect("命中缓存应成功");
        }

        assert_eq!(ping_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn shell_integration_cache_invalidates_with_client() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let first = pool.client().await.expect("首次连接应成功");
        pool.set_shell_integration(
            &first,
            ShellIntegrationSetup {
                home_dir: "/tmp/home".into(),
                session_dir: "/tmp/home/.config/omnihub/sessions/1".into(),
                login_shell: Some("/bin/zsh".into()),
            },
        )
        .await;
        assert!(pool.cached_shell_integration().await.is_some());

        pool.invalidate().await;
        assert!(
            pool.cached_shell_integration().await.is_none(),
            "invalidate 后 integration 缓存必须清空"
        );
    }

    #[tokio::test]
    async fn stale_integration_write_is_dropped_after_reconnect() {
        let connector = Arc::new(FakeConnector::default());
        let pool = SessionPool::new(test_config(), connector.clone());

        let old = pool.client().await.expect("首次连接");
        pool.invalidate().await;
        let _new = pool.client().await.expect("重连");

        // 拿旧 Arc 写缓存，不应该被接受（防止串到新 session）。
        pool.set_shell_integration(
            &old,
            ShellIntegrationSetup {
                home_dir: "/stale".into(),
                session_dir: "/stale".into(),
                login_shell: None,
            },
        )
        .await;
        assert!(pool.cached_shell_integration().await.is_none());
    }

    /// 带闸门的连接器：前 `gate_first_n` 次 connect 会阻塞在 gate 上直到测试放行（notify_one），
    /// 用于精确构造「connect 进行中」的时序（含接管连接也被闸住的判别场景）。
    struct GatedConnector {
        connect_count: AtomicUsize,
        connect_started: Notify,
        gate: Notify,
        gate_first_n: AtomicUsize,
        /// 置位后首次 connect 在放行后返回失败（用于并发失败合并测试）。
        fail_first: AtomicBool,
        /// 每次 connect 创建的 client 的 disconnect 计数，按创建顺序记录
        /// （第二轮 connect 会覆盖"最近一次"记录，因此必须保留全部历史）。
        client_disconnects: Mutex<Vec<Arc<AtomicUsize>>>,
    }

    #[async_trait]
    impl SharedSessionConnector<FakeClient> for Arc<GatedConnector> {
        async fn connect(&self, _config: SshConnectConfig) -> Result<FakeClient> {
            let n = self.connect_count.fetch_add(1, Ordering::SeqCst);
            // notify_one 存放许可：先发后注册也不丢（notify_waiters 有注册窗口）。
            self.connect_started.notify_one();
            if n < self.gate_first_n.load(Ordering::SeqCst) {
                self.gate.notified().await;
            }
            if n == 0 && self.fail_first.load(Ordering::SeqCst) {
                return Err(anyhow!("gated first connect fails"));
            }
            let disconnect_count = Arc::new(AtomicUsize::new(0));
            self.client_disconnects
                .lock()
                .await
                .push(Arc::clone(&disconnect_count));
            Ok(FakeClient {
                connected: AtomicBool::new(true),
                disconnect_count,
                ping_count: Arc::new(AtomicUsize::new(0)),
                ping_fails: AtomicBool::new(false),
            })
        }
    }

    /// 4.2：等待者共享连接结果——watch receiver 没有注册窗口。
    /// 等待者可以在结果产生前后的任意时刻订阅，都能拿到同一个 Arc / 同一条错误。
    #[tokio::test]
    async fn waiters_share_connect_result_without_registration_window() {
        let connector = Arc::new(FakeConnector::default());
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        // 直接预置一个"已完成"的共享结果，模拟等待者在连接完成后才订阅的场景
        // （这正是旧 Notify 方案 notify_waiters() 会漏掉、新 watch 方案必然送达的情形）。
        // 注意：这是合成的原语级场景——真实实现中"占位在 + 值已完成"不可达
        // （发送与清占位同临界区）；可达的真实交错见 coalesces_concurrent_client_connects。
        let (tx, rx) = tokio::sync::watch::channel(ConnectOutcome::Pending);
        let shared_client = Arc::new(Mutex::new(FakeClient {
            connected: AtomicBool::new(true),
            disconnect_count: Arc::new(AtomicUsize::new(0)),
            ping_count: Arc::new(AtomicUsize::new(0)),
            ping_fails: AtomicBool::new(false),
        }));
        {
            let mut state = pool.state.lock().await;
            state.connecting = Some(rx);
        }
        // 连接完成：发送结果（与实现一致，发送本身不依赖 state 锁；
        // 测试中 receiver 早已克隆进 connecting 占位，这里直接发送即可）。
        // 注意：不清理 connecting 占位——迟到的等待者正是通过这个占位进入 Wait 分支，
        // 从 watch 中读到已完成的结果（旧 Notify 方案在此场景会因注册窗口漏通知而挂死）。
        let _ = tx.send(ConnectOutcome::Connected(Arc::clone(&shared_client)));

        let client = pool.client().await.expect("应直接共享到已完成的结果");
        assert!(
            Arc::ptr_eq(&client, &shared_client),
            "等待者必须拿到共享结果中的 client"
        );
        assert_eq!(
            connector.connect_count.load(Ordering::SeqCst),
            0,
            "共享结果路径不得发起新的 connect"
        );
    }

    /// 4.2：等待者共享失败结果——所有等待者收到同一条错误，且只有一次 connect。
    /// 用 GatedConnector 构造确定性时序：发起者阻塞在闸门内，等待者先进入 Wait 分支，
    /// 再放行让 connect 失败（若放行时等待者尚未订阅，可能自己发起新连接而破坏断言）。
    #[tokio::test]
    async fn waiters_share_connect_failure_and_no_retry_storm() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            gate_first_n: AtomicUsize::new(1),
            fail_first: AtomicBool::new(true),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let initiator = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        // 当前线程运行时下，await notified() 是让出点：发起者此刻必然已阻塞在闸门内。
        connector.connect_started.notified().await;

        let waiter = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        // 让等待者走到 Wait 分支（changed().await 是让出点；闸门未开前发起者不会完成）。
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        // 放行：connect 失败，发起者把失败写入共享结果。
        connector.gate.notify_one();

        let a = initiator.await.expect("发起者任务不应 panic");
        let b = waiter.await.expect("等待者任务不应 panic");

        assert!(a.is_err() && b.is_err(), "两边都必须失败：a={a:?}, b={b:?}");
        assert_eq!(
            a.as_ref().unwrap_err().to_string(),
            b.as_ref().unwrap_err().to_string(),
            "等待者必须共享同一条失败信息"
        );
        assert_eq!(
            connector.connect_count.load(Ordering::SeqCst),
            1,
            "并发失败必须合并为一次 connect"
        );
    }

    /// 4.3：disconnect 后迟到的 connect 不能写回，且新连接必须被关闭。
    #[tokio::test]
    async fn late_connect_after_disconnect_is_disclosed_and_closed() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            gate_first_n: AtomicUsize::new(1),
            fail_first: AtomicBool::new(false),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let task = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        connector.connect_started.notified().await;
        // connect 进行中调用 disconnect：代数递增，让这次连接过期。
        pool.disconnect().await.expect("disconnect 应成功");
        connector.gate.notify_one(); // 放行被闸住的 connect

        let result = task.await.expect("任务不应 panic");
        assert!(result.is_ok(), "断开后的 client() 调用应重连成功");
        assert_eq!(
            connector.connect_count.load(Ordering::SeqCst),
            2,
            "过期连接被丢弃后应发起新一轮 connect"
        );
        let counters = connector.client_disconnects.lock().await.clone();
        assert_eq!(counters.len(), 2, "应有两次 connect 各创建一个 client");
        assert_eq!(
            counters[0].load(Ordering::SeqCst),
            1,
            "迟到的连接必须被关闭（disconnect 一次）"
        );
        assert_eq!(
            counters[1].load(Ordering::SeqCst),
            0,
            "新一轮连接应保持打开"
        );
    }

    /// 4.3：invalidate 后迟到的 connect 同样不能写回。
    #[tokio::test]
    async fn late_connect_after_invalidate_is_disclosed_and_closed() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            gate_first_n: AtomicUsize::new(1),
            fail_first: AtomicBool::new(false),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let task = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        connector.connect_started.notified().await;
        pool.invalidate().await;
        connector.gate.notify_one();

        let result = task.await.expect("任务不应 panic");
        assert!(result.is_ok());
        let counters = connector.client_disconnects.lock().await.clone();
        assert_eq!(counters.len(), 2, "应有两次 connect 各创建一个 client");
        assert_eq!(
            counters[0].load(Ordering::SeqCst),
            1,
            "invalidate 后迟到的连接必须被关闭"
        );
        assert_eq!(
            counters[1].load(Ordering::SeqCst),
            0,
            "新一轮连接应保持打开"
        );
    }

    /// 4.3：connect 协程被 abort 后，陈旧的 connecting 占位必须被清理，
    /// 后续调用者能正常发起新连接（取消安全清理）。
    #[tokio::test]
    async fn aborted_connect_cleans_stale_connecting_slot() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            gate_first_n: AtomicUsize::new(1),
            fail_first: AtomicBool::new(false),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let task = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        connector.connect_started.notified().await;
        // abort 正在 connect 的任务：sender 随任务 drop，channel 关闭。
        task.abort();
        let _ = task.await;

        // 陈旧占位应被清理并成功发起新连接（gate_first 只闸第一次）。
        let client = pool.client().await.expect("abort 后的调用者应触发全新连接");
        drop(client);
        assert_eq!(connector.connect_count.load(Ordering::SeqCst), 2);
    }

    /// 4.3 P0 判别测试：发起者被 abort 后，**两个并发等待者**必须共享同一轮接管连接。
    /// 接管连接（n=1）也被闸住，保证第二个等待者必然在「接管 connect 在途」期间被调度：
    /// 新方案下它看到开放且 Pending 的新占位进入 Wait；旧方案（接管者不登记占位）下它
    /// 会看到 connecting == None 而发起第二次 connect（n=2 不被闸）→ count==3、两个不同
    /// Arc、且先完成者写回覆盖后者的 client——断言干净失败，真正判别回归。
    #[tokio::test]
    async fn concurrent_waiters_after_aborted_initiator_share_single_connect() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            // 闸住 n=0（发起者）与 n=1（接管连接）两次。
            gate_first_n: AtomicUsize::new(2),
            fail_first: AtomicBool::new(false),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let initiator = {
            let pool = pool.clone();
            tokio::spawn(async move { pool.client().await })
        };
        connector.connect_started.notified().await;
        // abort 发起者：留下 closed-and-Pending 的陈旧占位。
        initiator.abort();
        let _ = initiator.await;

        // 两个并发等待者接管陈旧占位（无论谁先抢到锁，接管者都会登记新占位并闸住）。
        let mut waiters = Vec::new();
        for _ in 0..2 {
            let pool = pool.clone();
            waiters.push(tokio::spawn(async move { pool.client().await }));
        }
        // 接管连接已进入闸门（第二次 connect_started 通知）。
        connector.connect_started.notified().await;
        // 放行被闸的接管连接：等待者共享其结果。
        connector.gate.notify_one();

        let mut clients = Vec::new();
        for waiter in waiters {
            clients.push(
                waiter
                    .await
                    .expect("等待者任务不应 panic")
                    .expect("接管后应成功"),
            );
        }
        // n=0 是被 abort 的发起者，n=1 是唯一的接管连接。
        assert_eq!(
            connector.connect_count.load(Ordering::SeqCst),
            2,
            "两个并发等待者必须共享同一轮接管连接（不得各连一次）"
        );
        assert!(
            Arc::ptr_eq(&clients[0], &clients[1]),
            "两个等待者必须拿到同一个 client Arc"
        );
    }

    /// 4.2：连接成功后等待者拿到的是同一个 client（共享结果，不是各自重连）。
    #[tokio::test]
    async fn slow_connect_waiters_all_receive_same_client() {
        let connector = Arc::new(GatedConnector {
            connect_count: AtomicUsize::new(0),
            connect_started: Notify::new(),
            gate: Notify::new(),
            gate_first_n: AtomicUsize::new(1),
            fail_first: AtomicBool::new(false),
            client_disconnects: Mutex::new(Vec::new()),
        });
        let pool = Arc::new(SessionPool::new(test_config(), connector.clone()));

        let mut tasks = Vec::new();
        for _ in 0..4 {
            let pool = pool.clone();
            tasks.push(tokio::spawn(async move { pool.client().await }));
        }
        // 等首个 connect 进入闸门，再放行（notify_one 存放许可，闸住的 connect 立即继续）。
        connector.connect_started.notified().await;
        connector.gate.notify_one();

        let mut clients = Vec::new();
        for task in tasks {
            clients.push(task.await.expect("任务不应 panic").expect("应共享同一连接"));
        }
        assert_eq!(
            connector.connect_count.load(Ordering::SeqCst),
            1,
            "四个并发等待者必须合并为一次 connect"
        );
        let first = &clients[0];
        assert!(
            clients.iter().all(|c| Arc::ptr_eq(first, c)),
            "所有等待者必须拿到同一个 client Arc"
        );
    }
}
