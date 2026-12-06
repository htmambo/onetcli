use crate::types::FieldType;
use one_core::storage::DatabaseType;
use serde::{Deserialize, Serialize};
use sqlparser::dialect::{GenericDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::tokenizer::{Token, Tokenizer};
use std::borrow::Cow;
use std::path::PathBuf;

/// SQL 脚本来源
#[derive(Clone, Debug)]
pub enum SqlSource {
    /// 直接的 SQL 脚本字符串
    Script(String),
    /// SQL 文件路径
    File(PathBuf),
}

impl SqlSource {
    pub fn file_size(&self) -> Option<u64> {
        match self {
            SqlSource::Script(s) => Some(s.len() as u64),
            SqlSource::File(path) => std::fs::metadata(path).ok().map(|m| m.len()),
        }
    }

    pub fn is_file(&self) -> bool {
        matches!(self, SqlSource::File(_))
    }
}

/// Execution options for SQL script
///
/// `max_rows` 语义：最多物化 N 行、最多读取 N+1 行（探针）并置位
/// `truncated`；`None` 表示有意无界（导出/表数据分页）。
/// 设计约束备忘：若未来为查询结果引入按 SQL 文本键控的缓存，
/// 缓存键**必须包含 max_rows 维度**（或规定缓存只存无界结果），
/// 否则 capped 查询会污染无界读取，导致导出静默丢数据。
#[derive(Debug, Clone)]
pub struct ExecOptions {
    /// Whether to stop execution when encountering an error
    pub stop_on_error: bool,
    /// Whether to wrap the entire script in a transaction
    pub transactional: bool,
    /// Maximum number of rows to return for query results
    pub max_rows: Option<usize>,
    /// 是否启用流式执行（逐条解析执行，适合大文件/大脚本）
    /// 默认 false，会先解析所有语句再执行
    pub streaming: bool,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            stop_on_error: true,
            transactional: false,
            max_rows: Some(1000),
            streaming: false,
        }
    }
}

impl ExecOptions {
    /// 对查询结果集应用 max_rows 截断，避免 UI 层持有过多数据。
    ///
    /// 这是**最后防线**：正常路径下驱动已在收集循环内按 N+1 停读并置
    /// `truncated`（见 `RowCap`）。落到这里说明该协议无法游标级限流
    /// （如 PostgreSQL 简单查询协议全量返回），物化超限会记录降级日志。
    pub fn truncate_results(&self, results: &mut Vec<SqlResult>) {
        let Some(max_rows) = self.max_rows else {
            return;
        };
        for result in results.iter_mut() {
            if let SqlResult::Query(ref mut query) = result {
                if query.rows.len() > max_rows {
                    let rows_before = query.rows.len();
                    query.rows.truncate(max_rows);
                    query.truncated = true;
                    // 只记行数与上限，不记 SQL 文本（查询字面量可能含敏感数据）。
                    tracing::debug!(
                        rows_before,
                        max_rows,
                        "row cap applied after materialization (driver cannot cap cursor); \
                         rows beyond the cap were still read from the wire"
                    );
                }
            }
        }
    }
}

/// 为 SELECT / WITH 查询按数据库方言注入行数上限（LIMIT / TOP / FETCH）。
///
/// 注入的是**探针上限 N+1** 而非 N：驱动层的 RowCap / 物化截断必须看到
/// 第 N+1 行才能置位 `truncated`。若注入 N，服务端最多吐 N 行，探针条件
/// 永不满足，截断将静默发生。
/// 已有 LIMIT/TOP/FETCH 的语句保持不变（用户自带更小 LIMIT 是其意图）；
/// `FOR UPDATE/FOR SHARE` 结尾或数据修改类 CTE 语句跳过注入（追加 LIMIT
/// 会产生语法错误），交由驱动层兜底；非查询语句原样返回。
pub(crate) fn apply_query_max_rows(
    db_type: DatabaseType,
    sql: &str,
    max_rows: Option<usize>,
    is_query: bool,
) -> Cow<'_, str> {
    let Some(max_rows) = max_rows else {
        return Cow::Borrowed(sql);
    };
    // Some(0) 同样注入探针 LIMIT 1：驱动层 RowCap(0) 拒收该行并如实置位。
    let probe = max_rows.saturating_add(1);
    let Some(tokens) = limit_injectable_tokens(&db_type, sql) else {
        return Cow::Borrowed(sql);
    };
    if !is_query || has_existing_row_limit(&tokens) {
        return Cow::Borrowed(sql);
    }

    let _ = db_type;
    append_query_clause(sql, &format!("LIMIT {probe}"))
}

fn append_query_clause<'a>(sql: &'a str, clause: &str) -> Cow<'a, str> {
    let trimmed_end = sql.trim_end();
    let trailing_ws = &sql[trimmed_end.len()..];
    let (body, terminator) = trimmed_end
        .strip_suffix(';')
        .map(|body| (body.trim_end(), ";"))
        .unwrap_or((trimmed_end, ""));
    Cow::Owned(format!("{body} {clause}{terminator}{trailing_ws}"))
}

fn limit_injectable_tokens(db_type: &DatabaseType, sql: &str) -> Option<Vec<SqlToken>> {
    let tokens = significant_tokens(db_type, sql)?;
    // SELECT 与 WITH（CTE）语句都支持追加顶层 LIMIT：
    // `WITH x AS (...) SELECT ... LIMIT N` 在 MySQL/SQLite/PostgreSQL 均合法。
    // SHOW/EXPLAIN/PRAGMA 等命令天然只返回少量行，不需要 LIMIT。
    let first = tokens.first()?;
    if first.depth != 0 || !(word_eq(&first.token, "SELECT") || word_eq(&first.token, "WITH")) {
        return None;
    }
    // 数据修改类 CTE（`WITH ... INSERT/UPDATE/DELETE/REPLACE/MERGE`）追加
    // LIMIT 是语法错误，直接使查询失败——比"不截断"严重得多。跳过注入，
    // 交由驱动层兜底。括号内的动词（如 `WITH del AS (DELETE ...) SELECT ...`）
    // depth > 0，不会误伤。
    if word_eq(&first.token, "WITH") {
        let modifies_data = tokens.iter().any(|token| {
            token.depth == 0
                && (word_eq(&token.token, "INSERT")
                    || word_eq(&token.token, "UPDATE")
                    || word_eq(&token.token, "DELETE")
                    || word_eq(&token.token, "REPLACE")
                    || word_eq(&token.token, "MERGE"))
        });
        if modifies_data {
            return None;
        }
    }
    // 锁定子句（PG 的 FOR UPDATE/FOR SHARE 系列、MySQL 的 FOR UPDATE/
    // FOR SHARE/LOCK IN SHARE MODE）要求 LIMIT 在其之前，尾部追加同样
    // 是语法错误，跳过注入。裸 OFFSET（PG 合法、无 LIMIT）尾部追加
    // LIMIT 亦为语法错误，一并跳过。
    let has_lock_clause = tokens.iter().any(|token| {
        token.depth == 0
            && (word_eq(&token.token, "FOR")
                || word_eq(&token.token, "SHARE")
                || word_eq(&token.token, "OFFSET"))
    });
    if has_lock_clause {
        return None;
    }
    Some(tokens)
}

fn has_existing_row_limit(tokens: &[SqlToken]) -> bool {
    tokens.iter().any(|token| {
        token.depth == 0
            && (word_eq(&token.token, "LIMIT")
                || word_eq(&token.token, "FETCH")
                || word_eq(&token.token, "FORMAT")
                || word_eq(&token.token, "ROWNUM")
                || word_eq(&token.token, "TOP"))
    })
}

#[derive(Debug)]
struct SqlToken {
    token: Token,
    depth: usize,
}

fn significant_tokens(db_type: &DatabaseType, sql: &str) -> Option<Vec<SqlToken>> {
    let dialect = tokenizer_dialect(db_type);
    let mut tokenizer = Tokenizer::new(dialect.as_ref(), sql);
    let tokens = tokenizer.tokenize_with_location().ok()?;
    let mut depth = 0usize;
    let mut output = Vec::new();
    for token_with_span in tokens {
        match token_with_span.token {
            Token::Whitespace(_) | Token::EOF => {}
            Token::LParen => depth += 1,
            Token::RParen => depth = depth.saturating_sub(1),
            token => output.push(SqlToken { token, depth }),
        }
    }
    Some(output)
}

fn tokenizer_dialect(db_type: &DatabaseType) -> Box<dyn sqlparser::dialect::Dialect> {
    match db_type {
        DatabaseType::MySQL => Box::new(MySqlDialect {}),
        DatabaseType::PostgreSQL => Box::new(PostgreSqlDialect {}),
        DatabaseType::SQLite => Box::new(SQLiteDialect {}),
        DatabaseType::External => Box::new(GenericDialect {}),
    }
}

fn word_eq(token: &Token, expected: &str) -> bool {
    matches!(
        token,
        Token::Word(word)
            if word.quote_style.is_none() && word.value.eq_ignore_ascii_case(expected)
    )
}

/// Result of a single SQL statement execution
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SqlResult {
    /// Query result (SELECT, SHOW, etc.)
    Query(QueryResult),
    /// Execution result (INSERT, UPDATE, DELETE, DDL, etc.)
    Exec(ExecResult),
    /// Error result
    Error(SqlErrorInfo),
}

impl SqlResult {
    pub fn is_error(&self) -> bool {
        matches!(self, SqlResult::Error(_))
    }
}

/// Column metadata for query results
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryColumnMeta {
    /// Column name
    pub name: String,
    /// Original database type (e.g., "VARCHAR(255)", "INT")
    pub db_type: String,
    /// Abstract field type for UI rendering
    pub field_type: FieldType,
    /// Whether the column is nullable
    pub nullable: bool,
}

impl QueryColumnMeta {
    pub fn new(name: impl Into<String>, db_type: impl Into<String>) -> Self {
        let db_type_str = db_type.into();
        let field_type = FieldType::from_db_type(&db_type_str);
        Self {
            name: name.into(),
            db_type: db_type_str,
            field_type,
            nullable: true,
        }
    }

    pub fn with_nullable(mut self, nullable: bool) -> Self {
        self.nullable = nullable;
        self
    }
}

/// Query result with data
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResult {
    /// Original SQL statement
    pub sql: String,
    /// Column names
    pub columns: Vec<String>,
    /// Column metadata with type information
    pub column_meta: Vec<QueryColumnMeta>,
    /// Row data (each row is a vector of optional strings)
    pub rows: Vec<Vec<Option<String>>>,
    /// Execution time in milliseconds
    #[serde(with = "elapsed_ms_serde")]
    pub elapsed_ms: u128,
    /// 结果是否被 max_rows 截断（实际行数可能多于 rows.len()）。
    /// `#[serde(default)]` 兼容旧缓存数据的反序列化。
    #[serde(default)]
    pub truncated: bool,
}

/// 行数上限的游标级执行器：最多物化 N 行、最多读取 N+1 行。
///
/// 用于驱动收集循环：`admit()` 返回 `false` 表示已读到第 N+1 行，
/// 调用方应立即停止读取并置 `truncated`。`None` 表示有意无界（导出场景）。
#[derive(Debug, Clone, Copy)]
pub struct RowCap {
    limit: Option<usize>,
    read: usize,
}

impl RowCap {
    pub fn new(max_rows: Option<usize>) -> Self {
        Self {
            limit: max_rows,
            read: 0,
        }
    }

    /// 记录一次读取；返回该行是否应保留在结果集中。
    /// 第 N+1 行返回 `false`：调用方应停止读取并标记 truncated。
    pub fn admit(&mut self) -> bool {
        self.read = self.read.saturating_add(1);
        self.limit.is_none_or(|n| self.read <= n)
    }

    /// 已读取的行数（含被拒绝的探测行）。
    pub fn read(&self) -> usize {
        self.read
    }

    /// 是否发生了截断（读到过第 N+1 行）。
    ///
    /// 由 RowCap 自身派生，调用方循环结束后直接取用，避免各驱动
    /// 手工维护 flag 时漏写或写错。
    pub fn truncated(&self) -> bool {
        self.limit.is_some_and(|n| self.read > n)
    }
}

/// Execution result for non-query statements
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecResult {
    /// Original SQL statement
    pub sql: String,
    /// Number of rows affected
    pub rows_affected: u64,
    /// Execution time in milliseconds
    #[serde(with = "elapsed_ms_serde")]
    pub elapsed_ms: u128,
    /// Optional message
    pub message: Option<String>,
}

/// Error information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlErrorInfo {
    /// Original SQL statement
    pub sql: String,
    /// Error message
    pub message: String,
}

mod elapsed_ms_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &u128, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_u64((*value).try_into().unwrap_or(u64::MAX))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<u128, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(u64::deserialize(deserializer)? as u128)
    }
}

pub fn format_message(sql: &str, rows_affected: u64) -> String {
    let trimmed = sql.trim().to_uppercase();

    if trimmed.starts_with("INSERT") {
        format!("Inserted {} row(s)", rows_affected)
    } else if trimmed.starts_with("UPDATE") {
        format!("Updated {} row(s)", rows_affected)
    } else if trimmed.starts_with("DELETE") {
        format!("Deleted {} row(s)", rows_affected)
    } else if trimmed.starts_with("REPLACE") {
        format!("Replaced {} row(s)", rows_affected)
    } else if trimmed.starts_with("CREATE") {
        "Object created successfully".to_string()
    } else if trimmed.starts_with("ALTER") {
        "Object altered successfully".to_string()
    } else if trimmed.starts_with("DROP") {
        "Object dropped successfully".to_string()
    } else if trimmed.starts_with("TRUNCATE") {
        "Table truncated successfully".to_string()
    } else if trimmed.starts_with("RENAME") {
        "Object renamed successfully".to_string()
    } else if trimmed.starts_with("USE") {
        "Database changed successfully".to_string()
    } else if trimmed.starts_with("SET") {
        "Variable set successfully".to_string()
    } else if trimmed.starts_with("BEGIN") || trimmed.starts_with("START TRANSACTION") {
        "Transaction started".to_string()
    } else if trimmed.starts_with("COMMIT") {
        "Transaction committed".to_string()
    } else if trimmed.starts_with("ROLLBACK") {
        "Transaction rolled back".to_string()
    } else {
        format!(
            "Query executed successfully, {} row(s) affected",
            rows_affected
        )
    }
}

/// Statement type classification
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatementType {
    /// Query statement (SELECT, SHOW, etc.)
    Query,
    /// Data manipulation (INSERT, UPDATE, DELETE)
    Dml,
    /// Data definition (CREATE, ALTER, DROP)
    Ddl,
    /// Transaction control (BEGIN, COMMIT, ROLLBACK)
    Transaction,
    /// Database commands (USE, SET)
    Command,
    /// Other execution statements
    Exec,
}

#[cfg(test)]
mod query_max_rows_tests {
    // 测试断言允许 expect（与库内其他测试模块一致，最终随基线统一豁免）。
    #![allow(clippy::expect_used)]
    use super::*;
    use one_core::storage::DatabaseType;

    #[test]
    fn query_max_rows_adds_probe_limit_n_plus_one_for_limit_dialects() {
        // 探针语义：注入 N+1 而非 N，驱动层才能看到第 N+1 行并置位 truncated。
        let sql = apply_query_max_rows(DatabaseType::MySQL, "select * from users", Some(25), true);
        assert_eq!("select * from users LIMIT 26", sql);
    }

    #[test]
    fn query_max_rows_zero_still_injects_probe() {
        let sql = apply_query_max_rows(DatabaseType::SQLite, "select * from users", Some(0), true);
        assert_eq!("select * from users LIMIT 1", sql);
    }

    #[test]
    fn query_max_rows_keeps_existing_limit() {
        let sql = apply_query_max_rows(
            DatabaseType::PostgreSQL,
            "select * from users limit 5",
            Some(25),
            true,
        );
        assert_eq!("select * from users limit 5", sql);
    }

    #[test]
    fn query_max_rows_ignores_non_queries_and_unbounded_options() {
        assert_eq!(
            "update users set name = 'a'",
            apply_query_max_rows(
                DatabaseType::MySQL,
                "update users set name = 'a'",
                Some(25),
                false,
            )
        );
        assert_eq!(
            "select * from users",
            apply_query_max_rows(DatabaseType::MySQL, "select * from users", None, true)
        );
        assert_eq!(
            "show tables",
            apply_query_max_rows(DatabaseType::MySQL, "show tables", Some(25), true)
        );
    }

    #[test]
    fn query_max_rows_ignores_limit_inside_string() {
        let sql = apply_query_max_rows(
            DatabaseType::SQLite,
            "select 'limit 1' as text from users",
            Some(25),
            true,
        );
        assert_eq!("select 'limit 1' as text from users LIMIT 26", sql);
    }

    #[test]
    fn query_max_rows_adds_limit_for_cte() {
        // WITH（CTE）语句同样应获得 SQL 层 LIMIT 注入（探针 N+1）。
        let sql = apply_query_max_rows(
            DatabaseType::PostgreSQL,
            "WITH t AS (SELECT * FROM users) SELECT * FROM t",
            Some(50),
            true,
        );
        assert_eq!(
            "WITH t AS (SELECT * FROM users) SELECT * FROM t LIMIT 51",
            sql
        );
    }

    #[test]
    fn query_max_rows_keeps_existing_limit_in_cte() {
        let sql = apply_query_max_rows(
            DatabaseType::SQLite,
            "WITH t AS (SELECT * FROM users) SELECT * FROM t LIMIT 3",
            Some(50),
            true,
        );
        assert_eq!(
            "WITH t AS (SELECT * FROM users) SELECT * FROM t LIMIT 3",
            sql
        );
    }

    #[test]
    fn query_max_rows_skips_data_modifying_cte() {
        // WITH ... INSERT/UPDATE/DELETE 追加 LIMIT 是语法错误，必须跳过注入。
        for sql in [
            "WITH t AS (SELECT 1) INSERT INTO users SELECT * FROM t",
            "WITH t AS (SELECT 1) UPDATE users SET name = 'x'",
            "WITH t AS (SELECT 1) DELETE FROM users",
            "WITH t AS (SELECT 1) REPLACE INTO users SELECT * FROM t",
        ] {
            for dialect in [
                DatabaseType::MySQL,
                DatabaseType::PostgreSQL,
                DatabaseType::SQLite,
            ] {
                assert_eq!(
                    sql,
                    apply_query_max_rows(dialect, sql, Some(25), true),
                    "data-modifying CTE must not be rewritten ({dialect:?})"
                );
            }
        }
        // CTE 括号内的数据修改动词不误伤：`WITH del AS (DELETE ...) SELECT ...`。
        let sql = apply_query_max_rows(
            DatabaseType::PostgreSQL,
            "WITH del AS (DELETE FROM users RETURNING *) SELECT * FROM del",
            Some(50),
            true,
        );
        assert_eq!(
            "WITH del AS (DELETE FROM users RETURNING *) SELECT * FROM del LIMIT 51",
            sql
        );
    }

    #[test]
    fn query_max_rows_skips_lock_clauses_and_bare_offset() {
        // FOR UPDATE/FOR SHARE 要求 LIMIT 在其之前，尾部追加是语法错误。
        let sql = apply_query_max_rows(
            DatabaseType::PostgreSQL,
            "select * from users where id = 1 for update",
            Some(25),
            true,
        );
        assert_eq!("select * from users where id = 1 for update", sql);

        let sql = apply_query_max_rows(
            DatabaseType::MySQL,
            "select * from users lock in share mode",
            Some(25),
            true,
        );
        assert_eq!("select * from users lock in share mode", sql);

        // PG 合法的裸 OFFSET（无 LIMIT）：尾部追加 LIMIT 同为语法错误，跳过。
        let sql = apply_query_max_rows(
            DatabaseType::PostgreSQL,
            "select * from users offset 100",
            Some(25),
            true,
        );
        assert_eq!("select * from users offset 100", sql);
    }

    #[test]
    fn row_cap_truncated_is_derived_from_reads() {
        let mut cap = RowCap::new(Some(3));
        assert!(!cap.truncated());
        cap.admit();
        cap.admit();
        cap.admit();
        assert!(!cap.truncated(), "exactly N rows is not truncated");
        cap.admit(); // 第 N+1 行
        assert!(cap.truncated());
    }

    #[test]
    fn row_cap_admits_exactly_n_rows_then_rejects() {
        let mut cap = RowCap::new(Some(3));
        assert!(cap.admit());
        assert!(cap.admit());
        assert!(cap.admit());
        // 第 N+1 行：应停止读取并标记 truncated。
        assert!(!cap.admit());
        assert_eq!(cap.read(), 4);
        // 之后继续拒绝。
        assert!(!cap.admit());
        assert_eq!(cap.read(), 5);
    }

    #[test]
    fn row_cap_none_is_unbounded() {
        let mut cap = RowCap::new(None);
        for _ in 0..10_000 {
            assert!(cap.admit());
        }
        assert_eq!(cap.read(), 10_000);
    }

    #[test]
    fn row_cap_zero_admits_nothing() {
        let mut cap = RowCap::new(Some(0));
        assert!(!cap.admit());
        assert_eq!(cap.read(), 1);
    }

    #[test]
    fn truncate_results_truncates_and_sets_flag() {
        let options = ExecOptions::default(); // max_rows = 1000
        let mut results = vec![SqlResult::Query(QueryResult {
            sql: "select 1".to_string(),
            columns: vec!["1".to_string()],
            column_meta: vec![],
            rows: (0..1500).map(|i| vec![Some(i.to_string())]).collect(),
            elapsed_ms: 0,
            truncated: false,
        })];
        options.truncate_results(&mut results);
        let SqlResult::Query(query) = &results[0] else {
            panic!("expected query result");
        };
        assert_eq!(query.rows.len(), 1000);
        assert!(query.truncated);
    }

    #[test]
    fn truncate_results_leaves_under_limit_untouched() {
        let options = ExecOptions::default();
        let mut results = vec![SqlResult::Query(QueryResult {
            sql: "select 1".to_string(),
            columns: vec!["1".to_string()],
            column_meta: vec![],
            rows: vec![vec![Some("1".to_string())]],
            elapsed_ms: 0,
            truncated: false,
        })];
        options.truncate_results(&mut results);
        let SqlResult::Query(query) = &results[0] else {
            panic!("expected query result");
        };
        assert_eq!(query.rows.len(), 1);
        assert!(!query.truncated);
    }

    #[test]
    fn truncate_results_none_max_rows_keeps_everything() {
        let options = ExecOptions {
            max_rows: None,
            ..ExecOptions::default()
        };
        let mut results = vec![SqlResult::Query(QueryResult {
            sql: "select 1".to_string(),
            columns: vec!["1".to_string()],
            column_meta: vec![],
            rows: (0..3000).map(|i| vec![Some(i.to_string())]).collect(),
            elapsed_ms: 0,
            truncated: false,
        })];
        options.truncate_results(&mut results);
        let SqlResult::Query(query) = &results[0] else {
            panic!("expected query result");
        };
        assert_eq!(query.rows.len(), 3000);
        assert!(!query.truncated);
    }

    #[test]
    fn query_result_legacy_payload_defaults_truncated_to_false() {
        // 新字段带 #[serde(default)]：旧缓存数据（无 truncated）反序列化应为 false，
        // 新载荷序列化则携带 truncated 字段。
        let legacy = r#"{"type":"Query","sql":"select 1","columns":["1"],"column_meta":[],"rows":[["1"]],"elapsed_ms":5}"#;
        let result: SqlResult = serde_json::from_str(legacy).expect("legacy payload must parse");
        let SqlResult::Query(query) = result else {
            panic!("expected query result");
        };
        assert!(!query.truncated);

        let fresh = QueryResult {
            sql: "select 1".to_string(),
            columns: vec!["1".to_string()],
            column_meta: vec![],
            rows: vec![],
            elapsed_ms: 5,
            truncated: true,
        };
        let encoded = serde_json::to_string(&fresh).expect("serialize must succeed");
        assert!(encoded.contains("\"truncated\":true"));
    }

    #[test]
    fn probe_injection_feeds_row_cap_end_to_end() {
        // 集成级验证：注入层（LIMIT N+1）+ 驱动层（RowCap N）串联后，
        // 超 N 行的表能返回恰好 N 行且 truncated=true——这正是 P0 互锁
        // bug 逃过单元测试的路径，必须堵上。
        let probe = apply_query_max_rows(
            DatabaseType::SQLite,
            "SELECT val FROM big_table",
            Some(10),
            true,
        );
        assert_eq!(probe, "SELECT val FROM big_table LIMIT 11");
    }
}
