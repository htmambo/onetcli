use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gpui::{App, AsyncApp, Entity, Task, Window};

use crate::connection_restore::{
    connection_restore_path, serialize_connection_restore_snapshot, snapshot_from_tab_state,
};
use crate::storage::get_config_dir;
use crate::tab_container::{TabContainer, TabContainerState, TabContentRegistry};

const TAB_STATE_FILE: &str = "tab_state.json";
const SAVE_DELAY_SECS: u64 = 5;

/// 保存序号：后台任务完成顺序不确定，用序号保证旧状态不会覆盖新状态。
static SAVE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// 已成功写入的最大序号。
static WRITTEN_SEQUENCE: AtomicU64 = AtomicU64::new(0);
/// 两份状态文件必须成对写入；串行化所有写盘路径（含退出时的同步落盘）。
static WRITE_LOCK: Mutex<()> = Mutex::new(());
/// 后台保存开关。确认关闭应用后容器会被强制清空，此时任何后台 dump
/// 都会把空状态写盘并删掉恢复快照，因此需临时挂起。
static SAVES_SUSPENDED: AtomicBool = AtomicBool::new(false);

/// 暂停后台标签状态保存（确认关闭应用时调用；同步 flush 不受影响）。
pub fn suspend_tab_state_saves() {
    SAVES_SUSPENDED.store(true, Ordering::SeqCst);
}

/// 恢复后台标签状态保存（取消关闭、或强制关闭失败时调用）。
pub fn resume_tab_state_saves() {
    SAVES_SUSPENDED.store(false, Ordering::SeqCst);
}

/// 后台保存是否已暂停。
pub fn tab_state_saves_suspended() -> bool {
    SAVES_SUSPENDED.load(Ordering::SeqCst)
}

/// 一次保存所需的完整写盘负载：两份 JSON 在同一后台线程内生成。
struct TabStatePayload {
    generation: u64,
    tab_path: PathBuf,
    tab_json: String,
    restore_path: PathBuf,
    restore_json: Option<String>,
}

fn next_generation() -> u64 {
    SAVE_SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1
}

fn get_tab_state_path() -> Result<PathBuf> {
    let config_dir = get_config_dir()?;
    if !config_dir.exists() {
        std::fs::create_dir_all(&config_dir)?;
    }
    Ok(config_dir.join(TAB_STATE_FILE))
}

fn build_tab_state_payload(state: &TabContainerState, generation: u64) -> Result<TabStatePayload> {
    let tab_path = get_tab_state_path()?;
    let tab_json = serde_json::to_string_pretty(state)?;
    let snapshot = snapshot_from_tab_state(state);
    let restore_path = connection_restore_path()?;
    let restore_json = serialize_connection_restore_snapshot(&snapshot)?;
    Ok(TabStatePayload {
        generation,
        tab_path,
        tab_json,
        restore_path,
        restore_json,
    })
}

/// 写临时文件再 rename，避免进程退出/崩溃时留下半截 JSON。
fn write_file_atomic(path: &Path, contents: &str, generation: u64) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state.json");
    let tmp_path = path.with_file_name(format!("{file_name}.{generation}.tmp"));
    // `std::fs::rename` 在 Windows 上走 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，
    // 可直接覆盖目标文件；不要先删目标，否则 rename 失败时会连唯一完好副本一起丢掉。
    let result =
        std::fs::write(&tmp_path, contents).and_then(|()| std::fs::rename(&tmp_path, path));
    if result.is_err() {
        // 失败时清理临时文件，避免留下孤儿 tmp；失败本身照常上报。
        let _ = std::fs::remove_file(&tmp_path);
    }
    result?;
    Ok(())
}

/// 判断一次写盘请求是否已被更新的写入超越。
fn is_stale_write(generation: u64, written: u64) -> bool {
    generation < written
}

fn write_tab_state_payload(payload: &TabStatePayload) -> Result<()> {
    // 注意：本锁只在阻塞上下文内获取，绝不跨 await 持有。
    let _guard = WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let written = WRITTEN_SEQUENCE.load(Ordering::SeqCst);
    if is_stale_write(payload.generation, written) {
        // 已有更新的状态落盘，旧任务直接放弃，避免状态倒退。
        tracing::debug!(
            generation = payload.generation,
            written,
            "skipping stale tab state write"
        );
        return Ok(());
    }

    let started = Instant::now();
    // 先写恢复快照、再写 tab_state：两份文件无法原子提交，崩溃落在中间时
    // 恢复快照至少来自与本次 dump 相同的新状态，而不是更旧的版本。
    match &payload.restore_json {
        Some(json) => write_file_atomic(&payload.restore_path, json, payload.generation)?,
        None => {
            if payload.restore_path.exists() {
                std::fs::remove_file(&payload.restore_path)?;
            }
        }
    }
    write_file_atomic(&payload.tab_path, &payload.tab_json, payload.generation)?;
    // 写入失败时不推进序号：宁可让下一次保存重试，也不要静默丢状态。
    WRITTEN_SEQUENCE.store(payload.generation, Ordering::SeqCst);
    tracing::debug!(
        generation = payload.generation,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "tab state written"
    );
    Ok(())
}

/// 同步保存标签状态。
///
/// 既有的同步调用方（含退出前落盘与测试）继续使用；内部复用带序号与写锁的
/// 同一条写盘路径，因此与后台保存之间也保持“旧不盖新”。
pub fn save_tab_state(state: &TabContainerState) -> Result<()> {
    let payload = build_tab_state_payload(state, next_generation())?;
    write_tab_state_payload(&payload)
}

/// 在后台线程完成序列化与写盘；调用方负责 detach。
///
/// 状态以 `Arc` 传入，避免 30s 恢复循环为了保留“上次状态”而额外深拷贝一份。
pub fn spawn_save_tab_state(state: Arc<TabContainerState>, cx: &App) -> Task<()> {
    // 序号必须在调用线程（主线程）分配，否则后台任务的启动顺序会影响新旧判断。
    let generation = next_generation();
    cx.background_executor().spawn(async move {
        // 确认关闭应用后容器会被清空；此时的后台 dump 会删掉刚保存的恢复快照。
        // 这里不做“被更新请求超越”的早退：序号分配早于实际写入，若新请求最终
        // 失败或被取消，按分配序跳过旧请求会导致最近编辑丢失。是否过期只在
        // 锁内按已成功写入的序号判断。
        if tab_state_saves_suspended() {
            tracing::debug!(
                generation,
                "skipping tab state save while close confirmation is active"
            );
            return;
        }

        let result = smol::unblock(move || {
            let payload = build_tab_state_payload(state.as_ref(), generation)?;
            write_tab_state_payload(&payload)
        })
        .await;

        if let Err(err) = result {
            tracing::warn!(error = ?err, "failed to save tab state in background");
        }
    })
}

pub fn load_tab_state() -> Result<TabContainerState> {
    let path = get_tab_state_path()?;
    if !path.exists() {
        return Ok(TabContainerState::default());
    }
    let json = std::fs::read_to_string(&path).context("Failed to read tab state file")?;
    let state = serde_json::from_str(&json).context("Failed to parse tab state JSON")?;
    // tracing::info!("Tab state loaded from {:?}", path);
    Ok(state)
}

pub fn tab_state_exists() -> bool {
    get_tab_state_path().map(|p| p.exists()).unwrap_or(false)
}

pub fn load_tabs(
    tab_container: &Entity<TabContainer>,
    registry: &TabContentRegistry,
    window: &mut Window,
    cx: &mut App,
) -> Result<usize> {
    let state = load_tab_state()?;

    let active_index = state.active_index;

    if state.tabs.is_empty() {
        return Ok(0);
    }

    tab_container.update(cx, |container, cx| {
        container.load(state, registry, window, cx);
    });

    Ok(active_index)
}

/// 5s 防抖后保存布局状态。
///
/// 返回的 `Task` 在真正派发保存时产出本次 dump 的状态，调用方负责把它记为
/// “最近一次已保存状态”，否则去重会永远拿 `None` 比较而失效。被提前 drop
/// 表示防抖窗口内的新布局变化重置计时，此时不产出值。
pub fn schedule_save(
    tab_container: Entity<TabContainer>,
    last_layout_state: Option<TabContainerState>,
    cx: &mut App,
) -> Task<Option<TabContainerState>> {
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor()
            .timer(Duration::from_secs(SAVE_DELAY_SECS))
            .await;

        cx.update(move |cx| -> Option<TabContainerState> {
            let current_state = tab_container.read(cx).dump(cx);

            if Some(&current_state) == last_layout_state.as_ref() {
                // tracing::debug!("Tab state unchanged, skipping save");
                return None;
            }

            // 序列化与写盘下沉到后台；外层 Task 只负责 5s 防抖窗口，
            // 因此被 drop 时不会取消已经启动的保存。
            spawn_save_tab_state(Arc::new(current_state.clone()), cx).detach();
            Some(current_state)
        })
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::sync::{Mutex, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::connection_restore::load_connection_restore_snapshot;
    use crate::tab_container::{TabContainerConfig, TabItemState};

    fn home_env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    struct HomeDirGuard {
        previous_home: Option<OsString>,
        temp_home: PathBuf,
    }

    impl HomeDirGuard {
        fn new(temp_home: PathBuf) -> Self {
            let previous_home = std::env::var_os("HOME");
            unsafe {
                std::env::set_var("HOME", &temp_home);
            }
            Self {
                previous_home,
                temp_home,
            }
        }
    }

    impl Drop for HomeDirGuard {
        fn drop(&mut self) {
            if let Some(previous_home) = self.previous_home.as_ref() {
                unsafe {
                    std::env::set_var("HOME", previous_home);
                }
            } else {
                unsafe {
                    std::env::remove_var("HOME");
                }
            }

            let _ = std::fs::remove_dir_all(&self.temp_home);
        }
    }

    #[test]
    fn 保存标签状态时同步写入连接恢复快照() {
        let _guard = home_env_lock().lock().expect("获取 HOME 环境锁失败");
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("系统时间异常")
            .as_nanos();
        let temp_home = std::env::temp_dir().join(format!(
            "omnihub-tab-persistence-{}-{}",
            std::process::id(),
            unique
        ));
        std::fs::create_dir_all(&temp_home).expect("创建临时 HOME 目录失败");
        let _home_guard = HomeDirGuard::new(temp_home.clone());

        let state = TabContainerState {
            version: Some(1),
            tabs: vec![
                TabItemState {
                    metadata: Default::default(),
                    id: "ssh-terminal-42-1".into(),
                    from: "ssh".into(),
                    key: "Terminal".into(),
                    data: serde_json::json!({
                        "kind": "ssh_terminal",
                        "connection_id": 42,
                        "title": "服务器"
                    }),
                },
                TabItemState {
                    metadata: Default::default(),
                    id: "settings".into(),
                    from: "home".into(),
                    key: "Settings".into(),
                    data: serde_json::Value::Null,
                },
            ],
            active_index: 0,
            config: TabContainerConfig::default(),
        };

        save_tab_state(&state).expect("保存标签状态失败");

        let config_dir = temp_home.join(".config").join("omnihub");
        assert!(config_dir.join("tab_state.json").exists());
        assert!(config_dir.join("connection_restore_state.json").exists());

        // 新写盘路径（payload + 原子写）仍需产出可完整往返的标签状态。
        let round_trip: TabContainerState = serde_json::from_str(
            &std::fs::read_to_string(config_dir.join("tab_state.json"))
                .expect("读取标签状态文件失败"),
        )
        .expect("标签状态 JSON 解析失败");
        assert_eq!(round_trip, state);

        let snapshot = load_connection_restore_snapshot().expect("读取连接恢复快照失败");
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(snapshot.items[0].snapshot_id, "ssh-terminal-42-1");
        assert_eq!(snapshot.items[0].connection_id, Some(42));
    }

    #[test]
    fn 旧写序号被视为过期() {
        assert!(is_stale_write(1, 2));
        assert!(!is_stale_write(2, 2));
        assert!(!is_stale_write(3, 2));
    }
}
