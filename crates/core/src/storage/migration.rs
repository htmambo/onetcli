use anyhow::{Context, Result};
use rusqlite::{Connection, TransactionBehavior, params};
use std::path::{Path, PathBuf};

/// 迁移定义。
struct Migration {
    version: &'static str,
    sql: &'static str,
    /// 「补列」类迁移的逐列定义（表名, 列名, 列 DDL）。
    ///
    /// `init.sql` 是合并后的最终 schema，已包含这些列；全新库按声明顺序
    /// 执行到该迁移时会因 `duplicate column name` 失败。SQLite 的
    /// `ADD COLUMN` 不支持 `IF NOT EXISTS`，因此由运行器**逐列**检查存在性：
    /// 已存在的列跳过、缺失的列补上。相比整体跳过，逐列方案还能安全处理
    /// 旧版运行器中断留下的「半应用」状态（部分列已存在）。
    add_columns: &'static [(&'static str, &'static str, &'static str)],
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: "20260225000001",
        sql: include_str!("../../migrations/20260225000001_init.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260315000001",
        sql: "",
        add_columns: &[],
    },
    Migration {
        version: "20260317000001",
        sql: include_str!("../../migrations/20260317000001_connection_owner.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260325000001",
        sql: include_str!("../../migrations/20260325000001_certificate_management.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260326000001",
        sql: include_str!("../../migrations/20260326000001_workspace_sync_state.sql"),
        add_columns: &[("workspaces", "last_synced_at", "INTEGER")],
    },
    Migration {
        version: "20260326000002",
        sql: include_str!("../../migrations/20260326000002_workspace_delete_context.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260326000003",
        sql: include_str!("../../migrations/20260326000003_home_manual_sort.sql"),
        add_columns: &[
            ("workspaces", "sort_order", "INTEGER NOT NULL DEFAULT 0"),
            ("connections", "sort_order", "INTEGER NOT NULL DEFAULT 0"),
        ],
    },
    Migration {
        version: "20260408000001",
        sql: include_str!("../../migrations/20260408000001_llm_thinking_budget.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260410000001",
        sql: include_str!("../../migrations/20260410000001_certificate_params.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260410000002",
        sql: include_str!("../../migrations/20260410000002_key_value.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260418000001",
        sql: include_str!("../../migrations/20260418000001_drop_old_certificate_columns.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260502000001",
        sql: include_str!("../../migrations/20260502000001_chat_session_connection.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260516000001",
        sql: include_str!("../../migrations/20260516000001_chat_session_schema.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260517000001",
        sql: include_str!("../../migrations/20260517000001_llm_provider_sync.sql"),
        add_columns: &[
            ("llm_providers", "cloud_id", "TEXT"),
            ("llm_providers", "last_synced_at", "INTEGER"),
            (
                "llm_providers",
                "sync_enabled",
                "INTEGER NOT NULL DEFAULT 1",
            ),
        ],
    },
    Migration {
        version: "20260610000001",
        sql: include_str!("../../migrations/20260610000001_sftp_favorite_paths.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20260624000001",
        sql: include_str!("../../migrations/20260624000001_chat_message_tool_calls.sql"),
        add_columns: &[],
    },
    Migration {
        version: "20261121000001",
        sql: include_str!("../../migrations/20261121000001_chat_message_indexes.sql"),
        add_columns: &[],
    },
];

pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    prepare_migration_state(conn)?;
    for migration in MIGRATIONS {
        apply_migration(conn, migration)?;
    }
    Ok(())
}

/// 带一致性备份的迁移入口（生产主库使用）。
///
/// 只要还有未应用的迁移，就先把整库备份到 `backup_dir`
/// （在线备份 API，不阻断业务连接），随后再逐条应用。
/// 备份失败（磁盘空间预检不通过等）则中止迁移：宁可无法启动，
/// 也不在无备份的情况下执行可能删列/重建表的破坏性迁移。
///
/// 顺序约束：备份必须先于**一切写入**——包括 `_migrations` 建表和
/// 证书中间态修复——否则备份捕获的是修复后状态，丢失“迁移前”快照价值。
/// 空库（无用户表）跳过备份：全新安装没有需要保护的旧数据。
pub fn run_migrations_with_backup(conn: &mut Connection, backup_dir: &Path) -> Result<()> {
    // 只读探测：决定备份的 pending 集合，不做任何写操作
    let has_state_table = table_exists(conn, "_migrations")?;
    let pending: Vec<&'static str> = if has_state_table {
        pending_migration_versions(conn)?
    } else {
        MIGRATIONS.iter().map(|m| m.version).collect()
    };

    if !pending.is_empty() && has_user_tables(conn)? {
        let backup_path = create_pre_migration_backup(conn, backup_dir, &pending)?;
        tracing::info!(
            pending = pending.len(),
            backup = %backup_path.display(),
            "pre-migration backup created"
        );
    }

    // 一切写入都发生在备份之后
    prepare_migration_state(conn)?;
    for migration in MIGRATIONS {
        apply_migration(conn, migration)?;
    }
    // 迁移全部成功后才轮转旧备份：失败重试不会挤掉最初的恢复点
    prune_pre_migration_backups(backup_dir, PRE_MIGRATION_BACKUPS_TO_KEEP);
    Ok(())
}

/// 只读检查表是否存在。
fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// 只读检查是否存在用户表（排除 SQLite 内部表）。
/// 空库无需备份：没有可丢失的旧数据。
fn has_user_tables(conn: &Connection) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        [],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// 迁移前公共准备：确保 `_migrations` 表存在并执行中间态修复。
fn prepare_migration_state(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _migrations (
            version TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )?;
    repair_certificate_params_backfill(conn)
}

/// 当前尚未应用的迁移版本号（按声明顺序）。
fn pending_migration_versions(conn: &Connection) -> Result<Vec<&'static str>> {
    let mut stmt = conn.prepare("SELECT version FROM _migrations")?;
    let applied: std::collections::HashSet<String> = {
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<std::collections::HashSet<_>>>()?
    };
    Ok(MIGRATIONS
        .iter()
        .filter(|m| !applied.contains(m.version))
        .map(|m| m.version)
        .collect())
}

/// 单条迁移：SQL/补列与版本记录在同一 IMMEDIATE 事务中提交。
/// 任一步失败则整条回滚，进程重启后可安全重试。
///
/// `add_columns` 逐列检查存在性：已存在的列跳过、缺失的列补上，
/// 天然覆盖全新库（列全在）、旧库（列全缺）与半应用旧库（部分列在）。
fn apply_migration(conn: &mut Connection, migration: &Migration) -> Result<()> {
    let applied: i64 = conn.query_row(
        "SELECT COUNT(*) FROM _migrations WHERE version = ?1",
        [migration.version],
        |row| row.get(0),
    )?;
    if applied > 0 {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (table, column, ddl) in migration.add_columns {
        // 不变量：add_columns 必须先于 migration.sql 执行——
        // sql 中的回填语句可能引用补列（如 20260326000003 的 UPDATE）。
        if column_exists(&tx, table, column)? {
            tracing::info!(
                version = migration.version,
                table,
                column,
                "column already exists, skipping add"
            );
            continue;
        }
        // 表名/列名来自编译期常量，DDL 为受控迁移定义，无动态拼接风险
        tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ddl};"))?;
    }
    if !migration.sql.trim().is_empty() {
        tx.execute_batch(migration.sql)?;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    tx.execute(
        "INSERT INTO _migrations (version, applied_at) VALUES (?1, ?2)",
        params![migration.version, now],
    )?;
    tx.commit()?;
    tracing::info!(version = migration.version, "migration applied");
    Ok(())
}

/// 检查表中是否存在指定列；表不存在时视为不存在。
/// `pragma_table_info` 表值函数支持参数绑定，避免任何拼接。
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM pragma_table_info(?1) WHERE name = ?2",
        params![table, column],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

/// 修复“ADD COLUMN 已提交、UPDATE 未提交、版本未登记”的证书中间态。
/// 只有旧列仍存在且 params 为空时才回填；不吞掉其他 schema 错误。
fn repair_certificate_params_backfill(conn: &mut Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(certificates)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let required = ["params", "username", "password", "key_path", "passphrase"];
    if !required
        .iter()
        .all(|name| columns.iter().any(|c| c == name))
    {
        return Ok(());
    }

    let pending: i64 = conn.query_row(
        "SELECT COUNT(*) FROM certificates WHERE params IS NULL OR params = ''",
        [],
        |row| row.get(0),
    )?;
    if pending == 0 {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let changed = tx.execute(
        "UPDATE certificates SET params = json_object(
            'username', COALESCE(username, ''),
            'password', password,
            'key_path', key_path,
            'passphrase', passphrase
        ) WHERE params IS NULL OR params = ''",
        [],
    )?;
    tx.commit()?;
    if changed > 0 {
        tracing::warn!(
            rows = changed,
            "repaired interrupted certificate params backfill"
        );
    }
    Ok(())
}

/// 迁移备份保留数量：保留最近 3 份，更旧的在下次备份时清理。
const PRE_MIGRATION_BACKUPS_TO_KEEP: usize = 3;
/// 备份所需最低空闲空间 = 库大小 × 1.1 + 10 MiB 余量。
const BACKUP_SPACE_MARGIN_BYTES: u64 = 10 * 1024 * 1024;
const BACKUP_FILE_PREFIX: &str = "pre-migration-";

/// 计算备份所需的最低空闲空间（纯函数，便于单测公式与饱和逻辑）。
fn required_backup_space_bytes(db_size: u64) -> u64 {
    db_size
        .saturating_mul(11)
        .saturating_div(10)
        .saturating_add(BACKUP_SPACE_MARGIN_BYTES)
}

/// 手动恢复备份的注意事项（恢复流程文档化前的最小提示，Batch 9 补全）：
/// 关闭应用后先删除主库的 `-wal`/`-shm` 文件，再把备份改名回主库文件名；
/// 若保留旧 WAL，会在恢复文件上重放旧日志造成损坏。
/// 备份由在线 API 生成，自身是自包含快照，无需配套 WAL 文件。
/// 创建迁移前一致性备份（同数据目录）。
///
/// 使用 SQLite 在线备份 API（`rusqlite::backup`），源库可继续被其他连接读写；
/// 先写入临时文件，fsync 后原子改名，失败则清理残留文件。
/// 磁盘空闲空间低于「库大小 × 1.1 + 余量」时拒绝备份；
/// 可用空间**查询失败**只降级为警告（网络盘/特殊文件系统），由实际写入兜底。
fn create_pre_migration_backup(
    conn: &mut Connection,
    backup_dir: &Path,
    pending: &[&str],
) -> Result<PathBuf> {
    std::fs::create_dir_all(backup_dir)
        .with_context(|| format!("创建备份目录失败：{}", backup_dir.display()))?;

    let db_size = database_size_bytes(conn)?;
    let required = required_backup_space_bytes(db_size);
    match fs4::available_space(backup_dir) {
        Ok(free) if free < required => {
            anyhow::bail!(
                "磁盘空间不足以完成迁移前备份：需要约 {required} 字节，仅剩 {free} 字节。请先释放空间。",
            );
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(
                backup_dir = %backup_dir.display(),
                error = %error,
                "备份目录可用空间查询失败，跳过预检（写入失败时会自然报错）"
            );
        }
    }

    let oldest_pending = pending.first().copied().unwrap_or("unknown");
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let target = backup_dir.join(format!(
        "{BACKUP_FILE_PREFIX}{oldest_pending}-{timestamp}.db"
    ));
    let temp_path = backup_dir.join(format!(
        "{BACKUP_FILE_PREFIX}{oldest_pending}-{timestamp}.db.tmp"
    ));

    let result = (|| -> Result<()> {
        let mut dest = Connection::open(&temp_path)
            .with_context(|| format!("打开备份临时文件失败：{}", temp_path.display()))?;
        {
            let backup = rusqlite::backup::Backup::new(conn, &mut dest)?;
            // 每步 64 页，页间暂停 5ms，避免大库备份饿死 IO。
            // 源被并发写入时 backup API 会自动重启拷贝，产物仍是一致快照。
            backup.run_to_completion(64, std::time::Duration::from_millis(5), None)?;
        }
        drop(dest);
        // fsync 文件内容，再 fsync 目录让 rename 本身持久（掉电后备份不丢）
        std::fs::OpenOptions::new()
            .write(true)
            .open(&temp_path)?
            .sync_all()
            .with_context(|| format!("备份文件 fsync 失败：{}", temp_path.display()))?;
        std::fs::rename(&temp_path, &target)
            .with_context(|| format!("备份临时文件改名失败：{}", target.display()))?;
        if let Ok(dir) = std::fs::File::open(backup_dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if let Err(error) = result {
        // 失败清理半成品，避免目录里堆临时文件
        let _ = std::fs::remove_file(&temp_path);
        return Err(error);
    }
    Ok(target)
}

/// 当前库文件的近似大小（`page_count × page_size`）。
fn database_size_bytes(conn: &Connection) -> Result<u64> {
    let page_count: i64 = conn.query_row("PRAGMA page_count", [], |row| row.get(0))?;
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))?;
    Ok((page_count.max(0) as u64) * (page_size.max(0) as u64))
}

/// 清理旧的迁移前备份，按修改时间保留最新 `keep` 份。
/// 崩溃/掉电残留的 `.db.tmp` 属于孤儿文件，一律删除。
/// 清理失败只记日志，不影响迁移流程。
fn prune_pre_migration_backups(backup_dir: &Path, keep: usize) {
    let entries: Vec<(PathBuf, bool, std::time::SystemTime)> = std::fs::read_dir(backup_dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    name.starts_with(BACKUP_FILE_PREFIX)
                        && (name.ends_with(".db") || name.ends_with(".db.tmp"))
                })
                .filter_map(|entry| {
                    let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
                    let is_tmp = entry.path().extension().is_some_and(|ext| ext == "tmp");
                    Some((entry.path(), is_tmp, modified))
                })
                .collect()
        })
        .unwrap_or_default();

    // 残留临时文件直接删除
    for (path, _, _) in entries.iter().filter(|(_, is_tmp, _)| *is_tmp) {
        let _ = std::fs::remove_file(path);
        tracing::warn!(backup = %path.display(), "清理崩溃残留的备份临时文件");
    }

    let mut backups: Vec<(PathBuf, std::time::SystemTime)> = entries
        .into_iter()
        .filter(|(_, is_tmp, _)| !*is_tmp)
        .map(|(path, _, modified)| (path, modified))
        .collect();
    if backups.len() <= keep {
        return;
    }
    backups.sort_by_key(|(_, modified)| std::cmp::Reverse(*modified));
    for (path, _) in backups.into_iter().skip(keep) {
        if let Err(error) = std::fs::remove_file(&path) {
            tracing::warn!(
                backup = %path.display(),
                error = %error,
                "清理旧迁移备份失败"
            );
        }
    }
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod migration_tests;
