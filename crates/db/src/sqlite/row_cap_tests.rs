//! SQLite 游标级行数上限（RowCap）测试。
//!
//! 验证 `execute_statement` 的不变量：
//! 1. 超限时最多物化 N 行、最多读取 N+1 行（N+1 停读）；
//! 2. `None`（有意无界）读满全表且不置 truncated；
//! 3. 恰好 N 行时正常返回且不置 truncated；
//! 4. 注入层（LIMIT N+1 探针）与驱动层（RowCap N）串联的端到端行为。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use rusqlite::Connection;
use rusqlite::functions::FunctionFlags;

use super::SqliteDbConnection;
use crate::executor::{SqlResult, apply_query_max_rows};
use one_core::storage::DatabaseType;

/// 建一张 50 行的表，返回内存连接。
fn setup_conn(rows: usize) -> Connection {
    let conn = Connection::open_in_memory().expect("open in-memory database");
    conn.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, val TEXT);")
        .expect("create table");
    for i in 0..rows {
        conn.execute("INSERT INTO t (val) VALUES (?1)", [format!("v{i}")])
            .expect("insert row");
    }
    conn
}

fn assert_query(result: &SqlResult) -> (&str, usize, bool) {
    let SqlResult::Query(query) = result else {
        panic!("expected query result, got: {result:?}");
    };
    (&query.sql, query.rows.len(), query.truncated)
}

#[test]
fn sqlite_stops_reading_after_n_plus_one_rows() {
    let conn = setup_conn(50);
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_clone = Arc::clone(&counter);
    conn.create_scalar_function(
        "call_counter",
        0,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        move |_| Ok(counter_clone.fetch_add(1, Ordering::SeqCst) as i64),
    )
    .expect("register scalar function");

    let result = SqliteDbConnection::execute_statement(
        &conn,
        "SELECT call_counter(), val FROM t",
        Instant::now(),
        Some(10),
    );
    let (sql, row_count, truncated) = assert_query(&result);
    assert_eq!(sql, "SELECT call_counter(), val FROM t");
    // 最多物化 N 行。
    assert_eq!(row_count, 10);
    assert!(truncated, "must set truncated when the cap is hit");
    // 最多读取 N+1 行：探测到第 11 行即停，不扫完整表。
    let reads = counter.load(Ordering::SeqCst);
    assert!(
        reads <= 11,
        "should stop reading at N+1 rows, but read {reads} rows"
    );
}

#[test]
fn sqlite_none_max_rows_is_unbounded_and_not_truncated() {
    let conn = setup_conn(50);
    let result = SqliteDbConnection::execute_statement(
        &conn,
        "SELECT val FROM t",
        Instant::now(),
        None, // 有意无界（导出场景）
    );
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 50);
    assert!(!truncated);
}

#[test]
fn sqlite_exactly_n_rows_is_not_truncated() {
    let conn = setup_conn(20);
    let result =
        SqliteDbConnection::execute_statement(&conn, "SELECT val FROM t", Instant::now(), Some(20));
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 20);
    assert!(!truncated, "exactly N rows must not be flagged truncated");
}

#[test]
fn sqlite_under_limit_passes_through() {
    let conn = setup_conn(50);
    let result = SqliteDbConnection::execute_statement(
        &conn,
        "SELECT val FROM t",
        Instant::now(),
        Some(10_000),
    );
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 50);
    assert!(!truncated);
}

#[test]
fn sqlite_zero_cap_returns_no_rows_with_flag() {
    // Some(0) 是最易写错的分支：返回 0 行，且表非空时必须置位。
    let conn = setup_conn(50);
    let result =
        SqliteDbConnection::execute_statement(&conn, "SELECT val FROM t", Instant::now(), Some(0));
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 0);
    assert!(truncated, "non-empty table with cap 0 must be truncated");

    // 空表 + Some(0)：没有探针行，不置位。
    let empty = Connection::open_in_memory().expect("open in-memory database");
    empty
        .execute_batch("CREATE TABLE t (val TEXT);")
        .expect("create table");
    let result =
        SqliteDbConnection::execute_statement(&empty, "SELECT val FROM t", Instant::now(), Some(0));
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 0);
    assert!(!truncated);
}

#[test]
fn sqlite_user_limit_larger_than_cap_is_still_capped() {
    // 用户自带 LIMIT 30 但 cap 为 10：注入被跳过，RowCap 仍按 10 截断。
    let conn = setup_conn(50);
    let result = SqliteDbConnection::execute_statement(
        &conn,
        "SELECT val FROM t LIMIT 30",
        Instant::now(),
        Some(10),
    );
    let (_, row_count, truncated) = assert_query(&result);
    assert_eq!(row_count, 10);
    assert!(truncated);
}

#[test]
fn sqlite_injection_and_row_cap_end_to_end() {
    // 端到端串联：apply_query_max_rows 注入探针 LIMIT N+1，
    // execute_statement 以 RowCap(N) 收行——这是 P0「注入 N 与探针 N
    // 互锁导致 truncated 恒 false」曾经逃过测试的完整路径。
    let conn = setup_conn(50);
    for sql in [
        "SELECT val FROM t",
        "WITH c AS (SELECT val FROM t) SELECT * FROM c",
    ] {
        let injected = apply_query_max_rows(DatabaseType::SQLite, sql, Some(10), true);
        assert!(
            injected.ends_with("LIMIT 11"),
            "probe must be N+1: {injected}"
        );
        let result =
            SqliteDbConnection::execute_statement(&conn, &injected, Instant::now(), Some(10));
        let (_, row_count, truncated) = assert_query(&result);
        assert_eq!(row_count, 10, "must materialize exactly N rows");
        assert!(truncated, "probe row must set truncated");
    }
}
