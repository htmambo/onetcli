use std::collections::HashMap;

use one_core::storage::{DatabaseType, DbConnectionConfig};
use tokio::sync::mpsc;

use super::SqliteDbConnection;
use crate::connection::DbConnection;
use crate::executor::{ExecOptions, SqlSource};
use crate::sqlite::SqlitePlugin;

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
