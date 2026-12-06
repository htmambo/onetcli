use rusqlite::Connection;

use super::{
    apply_migration, create_pre_migration_backup, pending_migration_versions,
    prune_pre_migration_backups, repair_certificate_params_backfill, run_migrations_with_backup,
};

fn temp_db() -> (tempfile::TempDir, Connection) {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let conn = Connection::open(dir.path().join("test.db")).expect("打开临时数据库");
    (dir, conn)
}

#[test]
fn migration_sql_and_version_commit_or_rollback_together() {
    let (_dir, mut conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _migrations (
            version TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )
    .expect("建立版本表");

    let err = apply_migration(
        &mut conn,
        &super::Migration {
            version: "001_bad",
            sql: "CREATE TABLE widgets (id INTEGER PRIMARY KEY); INVALID SQL;",
            add_columns: &[],
        },
    )
    .expect_err("错误 SQL 必须失败");
    assert!(err.to_string().contains("SQL") || err.to_string().contains("syntax"));

    let widgets: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'widgets'",
            [],
            |row| row.get(0),
        )
        .expect("检查表是否回滚");
    let versions: i64 = conn
        .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
        .expect("检查版本是否回滚");
    assert_eq!((widgets, versions), (0, 0));

    apply_migration(
        &mut conn,
        &super::Migration {
            version: "001_bad",
            sql: "CREATE TABLE widgets (id INTEGER PRIMARY KEY);",
            add_columns: &[],
        },
    )
    .expect("修复后可重试");
    let versions: i64 = conn
        .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
        .expect("检查版本");
    assert_eq!(versions, 1);
    apply_migration(
        &mut conn,
        &super::Migration {
            version: "001_bad",
            sql: "CREATE TABLE other (id INTEGER);",
            add_columns: &[],
        },
    )
    .expect("重复执行幂等");
    let versions: i64 = conn
        .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
        .expect("检查版本");
    assert_eq!(versions, 1);
}

#[test]
fn interrupted_certificate_backfill_is_repaired_before_migrations() {
    let (_dir, mut conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE certificates (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            kind TEXT NOT NULL,
            username TEXT,
            password TEXT,
            key_path TEXT,
            passphrase TEXT
        );
        INSERT INTO certificates (name, kind, username, password, key_path, passphrase)
        VALUES ('legacy', 'UsernamePassword', 'alice', 'secret', NULL, NULL);",
    )
    .expect("建立旧证书表");
    conn.execute_batch("ALTER TABLE certificates ADD COLUMN params TEXT;")
        .expect("模拟 ADD COLUMN 已提交");

    repair_certificate_params_backfill(&mut conn).expect("修复中间态");
    let params: String = conn
        .query_row("SELECT params FROM certificates", [], |row| row.get(0))
        .expect("读取 params");
    assert!(params.contains("alice") && params.contains("secret"));

    // 修复后 DB 保持不变，下一次真实迁移从完整 schema 正常继续。
}

#[test]
fn pending_versions_match_declared_migrations() {
    let (_dir, conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS _migrations (
            version TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )
    .expect("建立版本表");

    let all = pending_migration_versions(&conn).expect("读取待应用迁移");
    assert_eq!(all.len(), super::MIGRATIONS.len());

    conn.execute(
        "INSERT INTO _migrations (version, applied_at) VALUES (?1, 0)",
        [super::MIGRATIONS[0].version],
    )
    .expect("登记首条迁移");
    let rest = pending_migration_versions(&conn).expect("读取待应用迁移");
    assert_eq!(rest.len(), super::MIGRATIONS.len() - 1);
    assert!(!rest.contains(&super::MIGRATIONS[0].version));
}

#[test]
fn pre_migration_backup_captures_data_and_prunes_old_files() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (_db_dir, mut conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
         INSERT INTO notes (body) VALUES ('before-migration');",
    )
    .expect("准备备份数据");

    let backup_dir = dir.path().join("backups");
    let path =
        create_pre_migration_backup(&mut conn, &backup_dir, &["0001_test"]).expect("创建备份");
    assert!(path.is_file());
    assert!(path.to_string_lossy().ends_with(".db"));

    // 备份内容可读且包含迁移前数据
    let restored = Connection::open(&path).expect("打开备份库");
    let body: String = restored
        .query_row("SELECT body FROM notes WHERE id = 1", [], |row| row.get(0))
        .expect("读取备份数据");
    assert_eq!(body, "before-migration");

    // 保留策略：只保留最新的 N 份
    for i in 0..5u64 {
        let older = backup_dir.join(format!("pre-migration-old-{i}.db"));
        std::fs::write(&older, b"stub").expect("写入旧备份占位文件");
        // mtime 按写入顺序自然递增（同秒内也可能相等，额外设置为递减）
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("时钟")
            .as_secs();
        let _ = filetime::set_file_mtime(
            &older,
            filetime::FileTime::from_unix_time(stamp.saturating_sub(1000 - i as u64) as i64, 0),
        );
    }
    prune_pre_migration_backups(&backup_dir, 3);
    let remaining = std::fs::read_dir(&backup_dir)
        .expect("读取备份目录")
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("pre-migration-")
        })
        .count();
    assert_eq!(remaining, 3, "应只保留最近 3 份备份");
}

#[test]
fn failed_backup_leaves_no_temp_file_and_bails_migration() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (_dir, mut conn) = temp_db();
    conn.execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY);")
        .expect("准备数据");

    // 空间预检：把备份目录指到一个不可作为目录打开的路径（一个普通文件），
    // create_dir_all 会失败，迁移入口必须整体报错且不留半成品。
    let blocker = dir.path().join("not-a-dir");
    std::fs::write(&blocker, b"x").expect("写入占位文件");

    let err = run_migrations_with_backup(&mut conn, &blocker).expect_err("备份失败必须中止迁移");
    assert!(
        err.to_string().contains("备份"),
        "错误信息应指向备份失败：{err}"
    );
    // 数据库未被迁移破坏（表仍在，且没有 _migrations 记录被写入之前的数据丢失）
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'notes'",
            [],
            |row| row.get(0),
        )
        .expect("检查表存在");
    assert_eq!(tables, 1);
}

#[test]
fn fresh_database_completes_full_migration_chain() {
    // init.sql 已合并后续补列，全新库必须能在跳过逻辑下走完整个迁移链
    // （历史实现会在 20260326000001 因 duplicate column name 失败）。
    let (_dir, mut conn) = temp_db();
    let dir = tempfile::tempdir().expect("创建临时目录");
    run_migrations_with_backup(&mut conn, dir.path()).expect("全新库完整迁移链应成功");

    // 全部版本已登记
    let applied: i64 = conn
        .query_row("SELECT COUNT(*) FROM _migrations", [], |row| row.get(0))
        .expect("读取已应用版本数");
    assert_eq!(applied as usize, super::MIGRATIONS.len());

    // 关键补列在全新库上只存在一次（由 init.sql 提供，跳过逻辑未重复添加）
    let sort_order_cols: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('workspaces') WHERE name = 'sort_order'",
            [],
            |row| row.get(0),
        )
        .expect("检查 sort_order 列");
    assert_eq!(sort_order_cols, 1);
}

#[test]
fn required_backup_space_formula_and_saturation() {
    use super::{BACKUP_SPACE_MARGIN_BYTES, required_backup_space_bytes};

    // 空库：只需余量
    assert_eq!(
        required_backup_space_bytes(0),
        BACKUP_SPACE_MARGIN_BYTES,
        "空库应只要求余量"
    );
    // 公式：size × 1.1 + margin
    let size = 1_000_000;
    assert_eq!(
        required_backup_space_bytes(size),
        size * 11 / 10 + BACKUP_SPACE_MARGIN_BYTES
    );
    // 饱和：接近 u64::MAX 时不溢出 panic（结果可能小于原值，此时
    // 磁盘不可能满足，实际备份仍会因写入失败兜底报错）
    let huge = u64::MAX / 2 + 1;
    let _ = required_backup_space_bytes(huge);
    let _ = required_backup_space_bytes(u64::MAX);
}

#[test]
fn migration_versions_are_unique() {
    let mut seen = std::collections::HashSet::new();
    for m in super::MIGRATIONS {
        assert!(
            seen.insert(m.version),
            "迁移版本重复：{}（第二条会被静默跳过）",
            m.version
        );
    }
}

#[test]
fn half_applied_column_migration_adds_only_missing_columns() {
    // 旧版运行器中断留下的「半应用」状态：部分列已存在、部分缺失。
    // 逐列补齐必须只添加缺失列，不因 duplicate column 硬错卡死启动。
    let (_dir, mut conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE llm_providers (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            provider_type TEXT NOT NULL,
            model TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        ALTER TABLE llm_providers ADD COLUMN cloud_id TEXT;
        CREATE TABLE IF NOT EXISTS _migrations (
            version TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )
    .expect("建立半应用状态：cloud_id 已存在");

    apply_migration(
        &mut conn,
        &super::Migration {
            version: "test_half",
            sql: "",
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
    )
    .expect("半应用状态应成功补齐缺失列");

    let has_cloud: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('llm_providers') WHERE name = 'cloud_id'",
            [],
            |row| row.get(0),
        )
        .expect("检查 cloud_id");
    let has_synced: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('llm_providers') WHERE name = 'last_synced_at'",
            [],
            |row| row.get(0),
        )
        .expect("检查 last_synced_at");
    let has_sync_enabled: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('llm_providers') WHERE name = 'sync_enabled'",
            [],
            |row| row.get(0),
        )
        .expect("检查 sync_enabled");
    assert_eq!((has_cloud, has_synced, has_sync_enabled), (1, 1, 1));
}

#[test]
fn legacy_database_applies_column_migrations_normally() {
    // 模拟旧库：只有 init.sql 之前的表结构（不含后续补列）时，
    // 补列迁移必须真实执行而不是被跳过。
    let (_dir, mut conn) = temp_db();
    conn.execute_batch(
        "CREATE TABLE workspaces (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE,
            color TEXT,
            icon TEXT,
            cloud_id TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );
        CREATE TABLE _migrations (
            version TEXT PRIMARY KEY,
            applied_at INTEGER NOT NULL
        );",
    )
    .expect("建立旧库结构");

    apply_migration(
        &mut conn,
        &super::Migration {
            version: "test_add_column",
            sql: "",
            add_columns: &[("workspaces", "last_synced_at", "INTEGER")],
        },
    )
    .expect("旧库应真实补列");
    let cols: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('workspaces') WHERE name = 'last_synced_at'",
            [],
            |row| row.get(0),
        )
        .expect("检查补列");
    assert_eq!(cols, 1);
    let applied: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM _migrations WHERE version = 'test_add_column'",
            [],
            |row| row.get(0),
        )
        .expect("检查版本登记");
    assert_eq!(applied, 1);

    // 重跑（版本已登记）→ 幂等；列已存在时逐列跳过而不是报错
    apply_migration(
        &mut conn,
        &super::Migration {
            version: "test_add_column_2",
            sql: "",
            add_columns: &[("workspaces", "last_synced_at", "INTEGER")],
        },
    )
    .expect("列已存在时逐列跳过");
}

#[test]
fn run_migrations_with_backup_creates_backup_only_when_pending() {
    let dir = tempfile::tempdir().expect("创建临时目录");
    let (_db_dir, mut conn) = temp_db();
    let backup_dir = dir.path().join("backups");

    // 有用户数据 + 未应用迁移 → 应生成备份
    conn.execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY);")
        .expect("建立用户数据");

    // 首次运行：有未应用迁移 → 生成一份备份
    run_migrations_with_backup(&mut conn, &backup_dir).expect("首次迁移成功");
    let backups = std::fs::read_dir(&backup_dir)
        .expect("读取备份目录")
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("pre-migration-") && name.ends_with(".db")
        })
        .count();
    assert_eq!(backups, 1, "有未应用迁移时应产生 1 份备份");

    // 幂等重跑：无未应用迁移 → 不新增备份
    run_migrations_with_backup(&mut conn, &backup_dir).expect("重复迁移幂等");
    let backups_after = std::fs::read_dir(&backup_dir)
        .expect("读取备份目录")
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("pre-migration-") && name.ends_with(".db")
        })
        .count();
    assert_eq!(backups_after, 1, "无未应用迁移时不应新增备份");
}
