use std::collections::HashMap;

use one_core::storage::{DatabaseType, DbConnectionConfig};
use tokio::sync::mpsc;

use super::SqliteDbConnection;
use crate::connection::DbConnection;
use crate::executor::{ExecOptions, SqlSource};
use crate::sqlite::SqlitePlugin;
use crate::{DatabasePlugin, TableExportChunk};

fn config(path: &std::path::Path) -> DbConnectionConfig {
    DbConnectionConfig {
        id: "sqlite-streaming-cancel".to_string(),
        database_type: DatabaseType::SQLite,
        name: "test".to_string(),
        host: String::new(),
        port: 0,
        username: String::new(),
        password: String::new(),
        database: Some(path.to_string_lossy().into_owned()),
        service_name: None,
        sid: None,
        credential_ref: None,
        ssh_tunnel_credential_ref: None,
        workspace_id: None,
        extra_params: HashMap::new(),
    }
}

#[tokio::test]
#[allow(clippy::expect_used)] // Test setup names the failed operation.
async fn metadata_includes_generated_columns_and_all_composite_keys() {
    let temp = tempfile::NamedTempFile::new().expect("create database");
    let db = rusqlite::Connection::open(temp.path()).expect("open database");
    db.execute_batch(
        "CREATE TABLE items (a INT, b INT, generated INT AS (a+b), PRIMARY KEY (a,b))",
    )
    .expect("create composite key table");
    let mut connection = SqliteDbConnection::new(config(temp.path()));
    connection.connect().await.expect("connect database");
    let columns = SqlitePlugin::new()
        .list_columns(&connection, "main", None, "items")
        .await
        .expect("load metadata");
    assert_eq!(
        columns
            .iter()
            .map(|column| (
                column.name.as_str(),
                column.is_primary_key,
                column.is_generated
            ))
            .collect::<Vec<_>>(),
        [
            ("a", true, false),
            ("b", true, false),
            ("generated", false, true)
        ]
    );
}

#[tokio::test]
#[allow(clippy::expect_used)]
async fn closing_export_receiver_interrupts_work_before_first_row() {
    let temp = tempfile::NamedTempFile::new().expect("create database");
    let mut connection = SqliteDbConnection::new(config(temp.path()));
    connection.connect().await.expect("connect database");
    let (sender, mut receiver) = mpsc::channel(1);
    let export = tokio::spawn(async move {
        connection.stream_table_export(
            "WITH RECURSIVE n(x) AS (VALUES (0) UNION ALL SELECT x+1 FROM n WHERE x < 100000000) SELECT sum(x) FROM n",
            sender,
        ).await
    });
    assert!(matches!(
        receiver.recv().await,
        Some(TableExportChunk::Columns(_))
    ));
    drop(receiver);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(5), export)
            .await
            .expect("cancel before the first row")
            .expect("export task did not panic")
            .is_err()
    );
}

#[tokio::test]
#[allow(clippy::expect_used)]
async fn table_export_streams_sorted_rows_and_releases_the_cursor_on_cancel() {
    let temp = tempfile::NamedTempFile::new().expect("创建临时数据库");
    let db = rusqlite::Connection::open(temp.path()).expect("打开数据库");
    db.execute_batch(
        "CREATE TABLE events (id INTEGER PRIMARY KEY, body TEXT);
         WITH RECURSIVE ids(id) AS (VALUES (1) UNION ALL SELECT id + 1 FROM ids WHERE id < 600)
         INSERT INTO events SELECT id, 'value' FROM ids;",
    )
    .expect("填充导出数据");
    let mut connection = SqliteDbConnection::new(config(temp.path()));
    connection.connect().await.expect("连接 SQLite");
    let (sender, mut receiver) = mpsc::channel(1);
    let task = tokio::spawn(async move {
        connection
            .stream_table_export("SELECT * FROM events ORDER BY id DESC", sender)
            .await
    });
    assert!(
        matches!(receiver.recv().await, Some(TableExportChunk::Columns(columns)) if columns[0].name == "id")
    );
    let Some(TableExportChunk::Rows(rows)) = receiver.recv().await else {
        panic!("缺少首批导出行")
    };
    assert_eq!(rows.len(), crate::table_export_stream::EXPORT_BATCH_ROWS);
    assert!(matches!(&rows[0][0], crate::TableExportValue::Number(value) if value == "600"));
    assert!(matches!(&rows[255][0], crate::TableExportValue::Number(value) if value == "345"));
    drop(receiver);
    assert!(task.await.expect("导出任务不 panic").is_err());
    db.execute("INSERT INTO events VALUES (601, NULL)", [])
        .expect("取消后释放 SQLite 游标");
}

#[tokio::test]
async fn receiver_drop_rolls_back_both_streaming_transaction_modes() {
    for streaming in [false, true] {
        let temp = tempfile::NamedTempFile::new().expect("创建临时数据库");
        let path = temp.path().to_path_buf();
        let plugin = SqlitePlugin::new();
        let mut connection = SqliteDbConnection::new(config(&path));
        connection.connect().await.expect("连接 SQLite");
        connection
            .execute(
                &plugin,
                "CREATE TABLE events (id INTEGER PRIMARY KEY, body TEXT)",
                ExecOptions::default(),
            )
            .await
            .expect("创建测试表");

        // 容量 1 + 3 条语句是确定性的关键：receiver 一旦被 drop，
        // 剩余语句的 send 必然失败（缓冲区只有 1 格，生产者不可能在
        // drop 前把全部进度塞进缓冲区），事务必然走 ROLLBACK 分支。
        // 若用大容量 + 少语句，生产者可能赶在 drop 前发完全部进度，
        // send 永不失败，导致回滚断言出现竞态。
        let (sender, mut receiver) = mpsc::channel(1);
        let task = tokio::spawn(async move {
            connection
                .execute_streaming(
                    &plugin,
                    SqlSource::Script(
                        "INSERT INTO events(body) VALUES ('first');\
                         INSERT INTO events(body) VALUES ('second');\
                         INSERT INTO events(body) VALUES ('third');"
                            .to_string(),
                    ),
                    ExecOptions {
                        transactional: true,
                        streaming,
                        ..ExecOptions::default()
                    },
                    sender,
                )
                .await
        });

        let first = receiver.recv().await.expect("收到首条进度");
        assert!(!first.result.is_error());
        drop(receiver);
        task.await
            .expect("流式任务不 panic")
            .expect("取消应完成事务清理");

        let db = rusqlite::Connection::open(&path).expect("重新打开数据库");
        let count: i64 = db
            .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
            .expect("读取行数");
        assert_eq!(count, 0, "streaming={streaming} 时取消仍提交了前缀");
    }
}
