use anyhow::Result;
use gpui::SharedString;
use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::storage::connection::SqliteConnection;
use crate::storage::now;
use crate::storage::row_mapping::FromSqliteRow;
use crate::storage::traits::Repository;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: i64,
    pub name: String,
    pub provider_id: String,
    pub connection_id: Option<String>,
    pub database_name: Option<String>,
    pub database_type: Option<String>,
    pub schema_name: Option<String>,
    pub title_source: String,
    pub created_at: i64,
    pub updated_at: i64,
}

impl FromSqliteRow for ChatSession {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(ChatSession {
            id: row.get("id")?,
            name: row.get("name")?,
            provider_id: row.get("provider_id")?,
            connection_id: row.get("connection_id").ok(),
            database_name: row.get("database_name").ok(),
            database_type: row.get("database_type").ok(),
            schema_name: row.get("schema_name").ok(),
            title_source: row
                .get("title_source")
                .unwrap_or_else(|_| "extracted".to_string()),
            created_at: row.get("created_at")?,
            updated_at: row.get("updated_at")?,
        })
    }
}

impl crate::storage::traits::Entity for ChatSession {
    fn id(&self) -> Option<i64> {
        Some(self.id)
    }

    fn created_at(&self) -> i64 {
        self.created_at
    }

    fn updated_at(&self) -> i64 {
        self.updated_at
    }
}

impl ChatSession {
    pub fn new(name: String, provider_id: String) -> Self {
        let now = now();
        Self {
            id: 0,
            name,
            provider_id,
            connection_id: None,
            database_name: None,
            database_type: None,
            schema_name: None,
            title_source: "extracted".to_string(),
            created_at: now,
            updated_at: now,
        }
    }

    pub fn with_connection_info(
        name: String,
        provider_id: String,
        connection_id: Option<String>,
        database_name: Option<String>,
        database_type: Option<String>,
        schema_name: Option<String>,
    ) -> Self {
        let mut session = Self::new(name, provider_id);
        session.connection_id = connection_id;
        session.database_name = database_name;
        session.database_type = database_type;
        session.schema_name = schema_name;
        session
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub session_id: i64,
    pub role: String,
    pub content: String,
    pub created_at: i64,
    /// role='tool' 时对应的 tool call id；普通消息为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// role='assistant' 且携带工具调用时，存 Vec<ToolCall> 的 JSON；普通消息为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls_json: Option<String>,
}

impl FromSqliteRow for ChatMessage {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(ChatMessage {
            id: row.get("id")?,
            session_id: row.get("session_id")?,
            role: row.get("role")?,
            content: row.get("content")?,
            created_at: row.get("created_at")?,
            // 既有行（migration 前的数据）这两列为 NULL，get→Option 安全回落
            tool_call_id: row.get("tool_call_id")?,
            tool_calls_json: row.get("tool_calls_json")?,
        })
    }
}

impl crate::storage::traits::Entity for ChatMessage {
    fn id(&self) -> Option<i64> {
        Some(self.id)
    }

    fn created_at(&self) -> i64 {
        self.created_at
    }

    fn updated_at(&self) -> i64 {
        self.created_at
    }
}

impl ChatMessage {
    pub fn new(session_id: i64, role: String, content: String) -> Self {
        Self {
            id: 0,
            session_id,
            role,
            content,
            created_at: now(),
            tool_call_id: None,
            tool_calls_json: None,
        }
    }

    pub fn user(session_id: i64, content: String) -> Self {
        Self::new(session_id, "user".to_string(), content)
    }

    pub fn assistant(session_id: i64, content: String) -> Self {
        Self::new(session_id, "assistant".to_string(), content)
    }

    pub fn system(session_id: i64, content: String) -> Self {
        Self::new(session_id, "system".to_string(), content)
    }

    /// assistant 携带工具调用的消息：content 为文本部分，tool_calls_json 为
    /// `serde_json::to_string(&Vec<ToolCall>)` 的结果。
    pub fn assistant_tool_calls(session_id: i64, content: String, tool_calls_json: String) -> Self {
        Self {
            id: 0,
            session_id,
            role: "assistant".to_string(),
            content,
            created_at: now(),
            tool_call_id: None,
            tool_calls_json: Some(tool_calls_json),
        }
    }

    /// tool 结果消息：tool_call_id 对应 assistant 发起的 call id，content 为结果文本。
    pub fn tool_result(session_id: i64, tool_call_id: String, content: String) -> Self {
        Self {
            id: 0,
            session_id,
            role: "tool".to_string(),
            content,
            created_at: now(),
            tool_call_id: Some(tool_call_id),
            tool_calls_json: None,
        }
    }
}

#[derive(Clone)]
pub struct SessionRepository {
    conn: SqliteConnection,
}

impl SessionRepository {
    pub fn new(conn: SqliteConnection) -> Self {
        Self { conn }
    }
}

impl Repository for SessionRepository {
    type Entity = ChatSession;

    fn entity_type(&self) -> SharedString {
        SharedString::from("ChatSession")
    }

    fn insert(&self, item: &mut Self::Entity) -> Result<i64> {
        let name = item.name.clone();
        let provider_id = item.provider_id.clone();
        let connection_id = item.connection_id.clone();
        let database_name = item.database_name.clone();
        let database_type = item.database_type.clone();
        let schema_name = item.schema_name.clone();
        let title_source = item.title_source.clone();
        let created_at = item.created_at;
        let updated_at = item.updated_at;

        let id = self.conn.with_connection(|conn| {
            conn.execute(
                "INSERT INTO chat_sessions (name, provider_id, connection_id, database_name, database_type, schema_name, title_source, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![name, provider_id, connection_id, database_name, database_type, schema_name, title_source, created_at, updated_at],
            )?;
            Ok(conn.last_insert_rowid())
        })?;

        item.id = id;
        Ok(id)
    }

    fn update(&self, item: &Self::Entity) -> Result<()> {
        let id = item.id;
        let name = item.name.clone();
        let provider_id = item.provider_id.clone();
        let connection_id = item.connection_id.clone();
        let database_name = item.database_name.clone();
        let database_type = item.database_type.clone();
        let schema_name = item.schema_name.clone();
        let title_source = item.title_source.clone();
        let updated_at = now();

        self.conn.with_connection(|conn| {
            conn.execute(
                "UPDATE chat_sessions SET name = ?1, provider_id = ?2, connection_id = ?3, database_name = ?4, database_type = ?5, schema_name = ?6, title_source = ?7, updated_at = ?8 WHERE id = ?9",
                params![name, provider_id, connection_id, database_name, database_type, schema_name, title_source, updated_at, id],
            )?;
            Ok(())
        })
    }

    fn delete(&self, id: i64) -> Result<()> {
        self.conn.with_connection(|conn| {
            conn.execute("DELETE FROM chat_sessions WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    fn get(&self, id: i64) -> Result<Option<Self::Entity>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, name, provider_id, connection_id, database_name, database_type, schema_name, title_source, created_at, updated_at FROM chat_sessions WHERE id = ?1")?;
            let mut rows = stmt.query(params![id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(ChatSession::from_row(row)?))
            } else {
                Ok(None)
            }
        })
    }

    fn list(&self) -> Result<Vec<Self::Entity>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, name, provider_id, connection_id, database_name, database_type, schema_name, title_source, created_at, updated_at FROM chat_sessions ORDER BY updated_at DESC")?;
            let rows = stmt.query_map([], |row| ChatSession::from_row(row))?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    fn count(&self) -> Result<i64> {
        self.conn.with_connection(|conn| {
            let count: i64 =
                conn.query_row("SELECT COUNT(*) FROM chat_sessions", [], |row| row.get(0))?;
            Ok(count)
        })
    }

    fn exists(&self, id: i64) -> Result<bool> {
        self.conn.with_connection(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_sessions WHERE id = ?1)",
                params![id],
                |row| row.get(0),
            )?;
            Ok(exists == 1)
        })
    }
}

impl SessionRepository {
    pub fn list_by_provider(&self, provider_id: &str) -> Result<Vec<ChatSession>> {
        let provider_id = provider_id.to_string();
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, name, provider_id, connection_id, database_name, database_type, schema_name, title_source, created_at, updated_at FROM chat_sessions WHERE provider_id = ?1 ORDER BY updated_at DESC")?;
            let rows = stmt.query_map(params![provider_id], |row| ChatSession::from_row(row))?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }
}

#[derive(Clone)]
pub struct MessageRepository {
    conn: SqliteConnection,
}

const CHAT_HISTORY_BEFORE_SQL: &str =
    "SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages
     WHERE session_id = ?1 AND (created_at, id) < (?2, ?3)
     ORDER BY created_at DESC, id DESC LIMIT ?4";

impl MessageRepository {
    pub fn new(conn: SqliteConnection) -> Self {
        Self { conn }
    }
}

impl Repository for MessageRepository {
    type Entity = ChatMessage;

    fn entity_type(&self) -> SharedString {
        SharedString::from("ChatMessage")
    }

    fn insert(&self, item: &mut Self::Entity) -> Result<i64> {
        let session_id = item.session_id;
        let role = item.role.clone();
        let content = item.content.clone();
        let created_at = item.created_at;
        let tool_call_id = item.tool_call_id.clone();
        let tool_calls_json = item.tool_calls_json.clone();

        let id = self.conn.with_connection(|conn| {
            conn.execute(
                "INSERT INTO chat_messages (session_id, role, content, created_at, tool_call_id, tool_calls_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![session_id, role, content, created_at, tool_call_id, tool_calls_json],
            )?;
            Ok(conn.last_insert_rowid())
        })?;

        item.id = id;
        Ok(id)
    }

    fn update(&self, item: &Self::Entity) -> Result<()> {
        let id = item.id;
        let session_id = item.session_id;
        let role = item.role.clone();
        let content = item.content.clone();
        let tool_call_id = item.tool_call_id.clone();
        let tool_calls_json = item.tool_calls_json.clone();

        self.conn.with_connection(|conn| {
            conn.execute(
                "UPDATE chat_messages SET session_id = ?1, role = ?2, content = ?3, tool_call_id = ?4, tool_calls_json = ?5 WHERE id = ?6",
                params![session_id, role, content, tool_call_id, tool_calls_json, id],
            )?;
            Ok(())
        })
    }

    fn delete(&self, id: i64) -> Result<()> {
        self.conn.with_connection(|conn| {
            conn.execute("DELETE FROM chat_messages WHERE id = ?1", params![id])?;
            Ok(())
        })
    }

    fn get(&self, id: i64) -> Result<Option<Self::Entity>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages WHERE id = ?1",
            )?;
            let mut rows = stmt.query(params![id])?;
            if let Some(row) = rows.next()? {
                Ok(Some(ChatMessage::from_row(row)?))
            } else {
                Ok(None)
            }
        })
    }

    fn list(&self) -> Result<Vec<Self::Entity>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages ORDER BY created_at ASC")?;
            let rows = stmt.query_map([], |row| ChatMessage::from_row(row))?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    fn count(&self) -> Result<i64> {
        self.conn.with_connection(|conn| {
            let count: i64 =
                conn.query_row("SELECT COUNT(*) FROM chat_messages", [], |row| row.get(0))?;
            Ok(count)
        })
    }

    fn exists(&self, id: i64) -> Result<bool> {
        self.conn.with_connection(|conn| {
            let exists: i64 = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM chat_messages WHERE id = ?1)",
                params![id],
                |row| row.get(0),
            )?;
            Ok(exists == 1)
        })
    }
}

impl MessageRepository {
    pub fn list_by_session(&self, session_id: i64) -> Result<Vec<ChatMessage>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages WHERE session_id = ?1 ORDER BY created_at ASC, id ASC")?;
            let rows = stmt.query_map(params![session_id], |row| ChatMessage::from_row(row))?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    /// 按会话读取最近 N 条消息（按时间升序返回）。
    ///
    /// 先按时间倒序取最近 N 条再在内存里翻转，
    /// 避免"全量读入后再截断"在长会话上把整段历史都拉进内存。
    /// 复合索引 `idx_chat_messages_session_created` 让倒序扫描同样走索引。
    pub fn list_by_session_limit(&self, session_id: i64, limit: i32) -> Result<Vec<ChatMessage>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages WHERE session_id = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2")?;
            let rows = stmt.query_map(params![session_id, limit], ChatMessage::from_row)?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            // 数据库按倒序返回，翻回时间升序与 list_by_session 保持一致
            results.reverse();
            Ok(results)
        })
    }

    /// Read an earlier page using the stable (created_at, id) cursor.
    /// Results are chronological; concurrent newer inserts cannot shift this page.
    pub fn list_before(
        &self,
        session_id: i64,
        before: Option<(i64, i64)>,
        limit: i32,
    ) -> Result<Vec<ChatMessage>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let limit = limit.min(500);
        let Some((created_at, id)) = before else {
            return self.list_by_session_limit(session_id, limit);
        };
        self.conn.with_connection(|conn| {
            let mut statement = conn.prepare(CHAT_HISTORY_BEFORE_SQL)?;
            let mut rows = statement
                .query_map(
                    params![session_id, created_at, id, limit],
                    ChatMessage::from_row,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.reverse();
            Ok(rows)
        })
    }

    /// 按会话分页读取消息（按时间升序），LIMIT/OFFSET 下推到 SQL。
    pub fn list_by_session_paged(
        &self,
        session_id: i64,
        offset: i32,
        limit: i32,
    ) -> Result<Vec<ChatMessage>> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let offset = offset.max(0);
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages WHERE session_id = ?1 ORDER BY created_at ASC, id ASC LIMIT ?2 OFFSET ?3")?;
            let rows = stmt.query_map(params![session_id, limit, offset], |row| {
                ChatMessage::from_row(row)
            })?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    pub fn list_recent(&self, limit: i32) -> Result<Vec<ChatMessage>> {
        self.conn.with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json FROM chat_messages ORDER BY created_at DESC, id DESC LIMIT ?1")?;
            let rows = stmt.query_map(params![limit], |row| ChatMessage::from_row(row))?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    /// 按时间倒序拉取最近 N 条 user 消息，可选排除指定会话。
    ///
    /// 用法：AI 输入框历史记录跨会话视图（排除当前会话避免与本地视图重复）。
    /// 排序 tiebreaker: `(created_at DESC, id DESC)`，保证稳定。
    ///
    /// **同步阻塞**：`conn.with_connection` 在当前线程上执行 SQLite I/O，
    /// async 调用方必须经 `smol::unblock` 或等价的 spawn_blocking 包装，
    /// 否则会占住 executor 线程。
    ///
    /// **limit 边界**：clamp 到 `[1, 200]`——SQLite 中 `LIMIT 0` 返回空集、
    /// `LIMIT -1` 等价于无上限（返回全表），均不报错；故此处显式防御。
    pub fn list_recent_user(
        &self,
        limit: i32,
        exclude_session_id: Option<i64>,
    ) -> Result<Vec<ChatMessage>> {
        const MIN_RECENT_USER: i32 = 1;
        const MAX_RECENT_USER: i32 = 200;
        let limit = limit.clamp(MIN_RECENT_USER, MAX_RECENT_USER);
        self.conn.with_connection(|conn| {
            // 始终用 ?2：`(?2 IS NULL OR session_id != ?2)` 让 exclude_session_id 为 NULL 时不过滤。
            // content != '' 同时过滤 NULL（SQL 中 NULL != '' 为 NULL，WHERE 视为 false）。
            let sql = "SELECT id, session_id, role, content, created_at, tool_call_id, tool_calls_json \
                       FROM chat_messages \
                       WHERE role = 'user' AND content != '' AND (?2 IS NULL OR session_id != ?2) \
                       ORDER BY created_at DESC, id DESC \
                       LIMIT ?1";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(
                params![limit, exclude_session_id],
                |row| ChatMessage::from_row(row),
            )?;
            let mut results = Vec::new();
            for row in rows {
                results.push(row?);
            }
            Ok(results)
        })
    }

    pub fn delete_by_session(&self, session_id: i64) -> Result<()> {
        self.conn.with_connection(|conn| {
            conn.execute(
                "DELETE FROM chat_messages WHERE session_id = ?1",
                params![session_id],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
// Test setup and assertions must fail fast if their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{
        CHAT_HISTORY_BEFORE_SQL, ChatMessage, ChatSession, MessageRepository, SessionRepository,
    };
    use crate::storage::StorageManager;
    use crate::storage::traits::Repository;

    fn temp_storage() -> StorageManager {
        let path = std::env::temp_dir().join(format!(
            "omnihub-chat-history-test-{}.db",
            uuid::Uuid::new_v4()
        ));
        let storage = StorageManager::with_path(&path).expect("创建测试存储失败");
        storage.register(SessionRepository::new(storage.connection()));
        storage.register(MessageRepository::new(storage.connection()));
        storage
    }

    #[test]
    fn deep_history_page_uses_the_timestamp_range_of_the_session_index() {
        let storage = temp_storage();
        storage
            .connection()
            .with_connection(|conn| {
                let mut statement =
                    conn.prepare(&format!("EXPLAIN QUERY PLAN {CHAT_HISTORY_BEFORE_SQL}"))?;
                let plans = statement
                    .query_map([1, 5, 2, 100], |row| row.get::<_, String>(3))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert!(
                    plans.iter().any(|plan| plan.contains("created_at<?")),
                    "{plans:?}"
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn list_before_pages_tied_timestamps_without_duplicate_or_omitted_messages() {
        let storage = temp_storage();
        let sessions = storage.get::<SessionRepository>().unwrap();
        let messages = storage.get::<MessageRepository>().unwrap();
        let sid = sessions
            .insert(&mut ChatSession::new("paging".into(), "provider".into()))
            .unwrap();
        for i in 0..205 {
            messages
                .insert(&mut ChatMessage::user(sid, i.to_string()))
                .unwrap();
        }
        storage
            .connection()
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE chat_messages SET created_at = 7 WHERE session_id = ?1",
                    [sid],
                )?;
                Ok(())
            })
            .unwrap();
        let latest = messages.list_before(sid, None, 100).unwrap();
        assert_eq!(latest.len(), 100);
        assert_eq!(latest.first().unwrap().content, "105");
        assert_eq!(latest.last().unwrap().content, "204");
        let first = &latest[0];
        let previous = messages
            .list_before(sid, Some((first.created_at, first.id)), 100)
            .unwrap();
        assert_eq!(previous.len(), 100);
        assert_eq!(previous.first().unwrap().content, "5");
        assert_eq!(previous.last().unwrap().content, "104");
        let first = &previous[0];
        let oldest = messages
            .list_before(sid, Some((first.created_at, first.id)), 100)
            .unwrap();
        assert_eq!(oldest.len(), 5);
        assert_eq!(oldest[0].content, "0");
        assert!(messages.list_before(sid, None, 0).unwrap().is_empty());
    }

    /// 会话历史下推 LIMIT：只返回最近 N 条，且仍按时间升序
    #[test]
    fn list_by_session_limit_returns_latest_in_ascending_order() {
        let storage = temp_storage();
        let session_repo = storage.get::<SessionRepository>().expect("会话仓库不可用");
        let message_repo = storage.get::<MessageRepository>().expect("消息仓库不可用");

        let mut session = ChatSession::new("测试会话".to_string(), "provider".to_string());
        let session_id = session_repo.insert(&mut session).expect("创建会话失败");

        for index in 0..5 {
            let mut message =
                ChatMessage::new(session_id, "user".to_string(), format!("消息{index}"));
            message_repo.insert(&mut message).expect("写入消息失败");
        }

        let limited = message_repo
            .list_by_session_limit(session_id, 2)
            .expect("查询最近消息失败");
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].content, "消息3");
        assert_eq!(limited[1].content, "消息4");

        // limit 非正数时返回空集合
        assert!(
            message_repo
                .list_by_session_limit(session_id, 0)
                .expect("查询最近消息失败")
                .is_empty()
        );
    }

    /// 分页读取：LIMIT/OFFSET 下推到 SQL，结果与全量切片一致
    #[test]
    fn list_by_session_paged_matches_full_slice() {
        let storage = temp_storage();
        let session_repo = storage.get::<SessionRepository>().expect("会话仓库不可用");
        let message_repo = storage.get::<MessageRepository>().expect("消息仓库不可用");

        let mut session = ChatSession::new("测试会话".to_string(), "provider".to_string());
        let session_id = session_repo.insert(&mut session).expect("创建会话失败");

        for index in 0..5 {
            let mut message =
                ChatMessage::new(session_id, "user".to_string(), format!("消息{index}"));
            message_repo.insert(&mut message).expect("写入消息失败");
        }

        let all = message_repo
            .list_by_session(session_id)
            .expect("查询全部消息失败");
        let page = message_repo
            .list_by_session_paged(session_id, 1, 2)
            .expect("分页查询失败");

        assert_eq!(page.len(), 2);
        assert_eq!(page[0].content, all[1].content);
        assert_eq!(page[1].content, all[2].content);
    }
}
