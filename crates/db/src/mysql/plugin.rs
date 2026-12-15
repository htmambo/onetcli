use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::Result;
use gpui_component::table::Column;
use one_core::storage::{DatabaseType, DbConnectionConfig};
use rust_i18n::t;

use crate::connection::{DbConnection, DbError};
use crate::executor::SqlResult;
use crate::import_export::{
    ExportConfig, ExportProgressSender, ExportResult, ImportConfig, ImportProgressSender,
    ImportResult,
};
use crate::mysql::connection::MysqlDbConnection;
use crate::plugin::{DatabasePlugin, SqlCompletionInfo};
use crate::plugin_manifest::{
    DatabaseActionDescriptor, DatabaseActionId, DatabaseActionManifest, DatabaseActionPlacement,
    DatabaseActionTarget, DatabaseActionToolbarScope, DatabaseCapabilities, DatabaseFormField,
    DatabaseFormFieldType, DatabaseFormKind, DatabaseFormManifest, DatabaseFormTab,
    DatabaseUiCapabilities, DatabaseUiManifest, FormDefaultRule, FormSelectOption,
    FormValueCondition, FormVisibilityRule, ReferenceDataKind,
};
use crate::table_count_cache::TableCountCache;
use crate::types::*;

/// 解析 MySQL ENUM/SET 列的可选值列表
///
/// 输入来自 `INFORMATION_SCHEMA.COLUMNS.COLUMN_TYPE`，例如
/// `enum('a','b','c')` / `set('x','y')` / `ENUM('','a',NULL)`。
///
/// 返回 `None` 表示输入不是 ENUM/SET 类型；
/// 返回 `Some(vec)` 表示已成功切分（包含空元素，如 `ENUM('','a')` → `Some(vec!["".into(), "a".into()])`）。
///
/// MySQL 转义规则：
/// - `''` 表示字面量单引号
/// - `\\` 表示字面量反斜杠
/// - `\n`/`\r`/`\t`/`\0`/`\Z`/`\b` 为控制字符转义
/// - `\"`、`\'` 与 `''` 等价
/// 格式化列默认值：information_schema 返回的字符串/枚举默认值是裸字面量，
/// 需要补单引号；数字、表达式（含括号或白名单关键字）与已加引号的原样输出
pub(crate) fn format_column_default(column: &ColumnInfo, default: &str) -> String {
    let trimmed = default.trim();
    let lower = trimmed.to_lowercase();
    let already_quoted = trimmed.starts_with('\'')
        || trimmed.starts_with('"')
        || lower.starts_with("b'")
        || lower.starts_with("x'");
    let is_expression = trimmed.contains('(')
        || matches!(
            lower.as_str(),
            "null"
                | "true"
                | "false"
                | "current_timestamp"
                | "current_date"
                | "current_time"
                | "localtime"
                | "localtimestamp"
                | "current_user"
                | "now"
        );
    if already_quoted || is_expression || trimmed.parse::<f64>().is_ok() {
        return trimmed.to_string();
    }
    match FieldType::from_db_type(&column.data_type) {
        FieldType::Integer | FieldType::Decimal | FieldType::Boolean => trimmed.to_string(),
        _ => format!("'{}'", trimmed.replace('\'', "''")),
    }
}

pub(crate) fn parse_mysql_enum_values(column_type: &str) -> Option<Vec<String>> {
    let trimmed_start = column_type.trim_start();
    let upper = trimmed_start.to_uppercase();
    let base_end = upper
        .find(|c: char| c == '(' || c.is_whitespace())
        .unwrap_or(upper.len());
    let base = &upper[..base_end];
    if base != "ENUM" && base != "SET" {
        return None;
    }

    let open = trimmed_start.find('(')?;
    let close = trimmed_start.rfind(')')?;
    if close <= open {
        return None;
    }
    let body = &trimmed_start[open + 1..close];

    let mut values: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut value_completed = false;
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' if in_quote => {
                // 处于引号内：下一个字符决定行为
                match chars.peek().copied() {
                    Some('\'') => {
                        // '' 是字面量单引号
                        current.push('\'');
                        chars.next();
                    }
                    Some(_) => {
                        // 闭合引号
                        in_quote = false;
                        value_completed = true;
                    }
                    None => {
                        // 字符串末尾的闭合引号
                        in_quote = false;
                        value_completed = true;
                    }
                }
            }
            '\'' => {
                // 不在引号内：开始一个新引号段
                in_quote = true;
            }
            '\\' if in_quote => {
                // 引号内反斜杠转义：消费下一字符
                if let Some(next) = chars.next() {
                    current.push(decode_mysql_backslash(next));
                }
            }
            ',' if !in_quote => {
                values.push(std::mem::take(&mut current));
                value_completed = false;
            }
            _ if in_quote => {
                current.push(ch);
            }
            _ => {
                // 引号外的字符（理论不应出现）：按字面量保留
                current.push(ch);
            }
        }
    }

    // 末尾处理：
    // - 若刚闭合过引号，把已收集内容当作一个值保留（即使为空，如 `set('')`）；
    // - 若 current 非空（罕见，如末尾引号外残留字符），也保留。
    if value_completed || !current.is_empty() {
        values.push(current);
    }

    Some(values)
}

/// 解码 MySQL 字符串内的反斜杠转义（仅在引号内有效）
fn decode_mysql_backslash(next: char) -> char {
    match next {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'b' => '\u{08}',
        '0' => '\0',
        'Z' => '\u{1A}',
        '\\' | '\'' | '"' => next,
        other => other,
    }
}

/// MySQL data types (name, description)
pub const MYSQL_DATA_TYPES: &[(&str, &str)] = &[
    ("TINYINT", "Very small integer (-128 to 127)"),
    ("SMALLINT", "Small integer (-32768 to 32767)"),
    ("MEDIUMINT", "Medium integer (-8388608 to 8388607)"),
    ("INT", "Standard integer (-2147483648 to 2147483647)"),
    ("BIGINT", "Large integer"),
    ("DECIMAL", "Fixed-point number"),
    ("FLOAT", "Single-precision floating-point"),
    ("DOUBLE", "Double-precision floating-point"),
    ("BIT", "Bit field"),
    ("CHAR", "Fixed-length string"),
    ("VARCHAR", "Variable-length string"),
    ("TINYTEXT", "Very small text (255 bytes)"),
    ("TEXT", "Text (65KB)"),
    ("MEDIUMTEXT", "Medium text (16MB)"),
    ("LONGTEXT", "Large text (4GB)"),
    ("BINARY", "Fixed-length binary"),
    ("VARBINARY", "Variable-length binary"),
    ("TINYBLOB", "Very small BLOB (255 bytes)"),
    ("BLOB", "BLOB (65KB)"),
    ("MEDIUMBLOB", "Medium BLOB (16MB)"),
    ("LONGBLOB", "Large BLOB (4GB)"),
    ("DATE", "Date (YYYY-MM-DD)"),
    ("TIME", "Time (HH:MM:SS)"),
    ("DATETIME", "Date and time"),
    ("TIMESTAMP", "Timestamp with timezone"),
    ("YEAR", "Year (1901-2155)"),
    ("BOOLEAN", "Boolean (TINYINT(1))"),
    ("JSON", "JSON document"),
    ("ENUM", "Enumeration"),
    ("SET", "Set of values"),
];

/// MySQL database plugin implementation (stateless)
pub struct MySqlPlugin {
    /// 表行数缓存：翻页时复用 `COUNT(*)` 结果
    count_cache: TableCountCache,
}

const MYSQL_ENGINES: &[&str] = &[
    "InnoDB",
    "MyISAM",
    "MEMORY",
    "CSV",
    "ARCHIVE",
    "BLACKHOLE",
    "FEDERATED",
];

static MYSQL_UI_MANIFEST: LazyLock<DatabaseUiManifest> = LazyLock::new(build_mysql_ui_manifest);

impl MySqlPlugin {
    pub fn new() -> Self {
        Self {
            count_cache: TableCountCache::default(),
        }
    }

    fn column_change_reasons(
        original: &ColumnDefinition,
        new: &ColumnDefinition,
    ) -> Vec<&'static str> {
        let mut reasons = Vec::new();

        if original.data_type.to_uppercase() != new.data_type.to_uppercase() {
            reasons.push("data_type");
        }
        if original.length != new.length {
            reasons.push("length");
        }
        if original.precision != new.precision {
            reasons.push("precision");
        }
        if original.scale != new.scale {
            reasons.push("scale");
        }
        if original.is_nullable != new.is_nullable {
            reasons.push("is_nullable");
        }
        if original.is_auto_increment != new.is_auto_increment {
            reasons.push("is_auto_increment");
        }
        if original.is_unsigned != new.is_unsigned {
            reasons.push("is_unsigned");
        }
        if original.default_value != new.default_value {
            reasons.push("default_value");
        }
        if original.comment != new.comment {
            reasons.push("comment");
        }
        if original.charset != new.charset {
            reasons.push("charset");
        }
        if original.collation != new.collation {
            reasons.push("collation");
        }

        reasons
    }
}

fn build_mysql_ui_manifest() -> DatabaseUiManifest {
    DatabaseUiManifest {
        capabilities: DatabaseUiCapabilities {
            supports_schema: false,
            uses_schema_as_database: false,
            supports_sequences: false,
            supports_ddl_build_database: false,
            supports_functions: true,
            supports_procedures: true,
            supports_triggers: true,
            supports_table_engine: true,
            supports_table_charset: true,
            supports_table_collation: true,
            supports_auto_increment: true,
            supports_tablespace: false,
            supports_unsigned: true,
            supports_enum_values: true,
            show_charset_in_column_detail: true,
            show_collation_in_column_detail: true,
            table_engines: mysql_engine_names(),
        },
        forms: vec![
            mysql_connection_form(),
            mysql_database_form(false),
            mysql_database_form(true),
        ],
        actions: mysql_action_manifest(),
        ..DatabaseUiManifest::default()
    }
}

fn mysql_engine_names() -> Vec<String> {
    MYSQL_ENGINES
        .iter()
        .map(|engine| (*engine).to_string())
        .collect()
}

fn mysql_foreign_keys_sql(database: &str, table: &str) -> String {
    format!(
        "SELECT k.CONSTRAINT_NAME, k.COLUMN_NAME, k.REFERENCED_TABLE_NAME, \
         k.REFERENCED_COLUMN_NAME, rc.DELETE_RULE, rc.UPDATE_RULE \
         FROM INFORMATION_SCHEMA.KEY_COLUMN_USAGE k \
         LEFT JOIN INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS rc \
           ON rc.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA \
          AND rc.CONSTRAINT_NAME = k.CONSTRAINT_NAME \
          AND rc.TABLE_NAME = k.TABLE_NAME \
         WHERE k.TABLE_SCHEMA = '{}' AND k.TABLE_NAME = '{}' \
           AND k.REFERENCED_TABLE_NAME IS NOT NULL \
         ORDER BY k.CONSTRAINT_NAME, k.ORDINAL_POSITION",
        database, table
    )
}

fn mysql_table_triggers_sql(database: &str, table: &str) -> String {
    format!(
        "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, EVENT_MANIPULATION, ACTION_TIMING, \
         ACTION_STATEMENT \
         FROM INFORMATION_SCHEMA.TRIGGERS \
         WHERE TRIGGER_SCHEMA = '{}' AND EVENT_OBJECT_TABLE = '{}' \
         ORDER BY TRIGGER_NAME",
        database, table
    )
}

fn row_value(row: &[Option<String>], index: usize) -> String {
    row.get(index).and_then(|v| v.clone()).unwrap_or_default()
}

fn parse_mysql_foreign_keys(rows: Vec<Vec<Option<String>>>) -> Vec<ForeignKeyDefinition> {
    let mut foreign_keys = Vec::new();
    let mut positions = HashMap::new();

    for row in rows {
        let name = row_value(&row, 0);
        if name.is_empty() {
            continue;
        }

        let index = *positions.entry(name.clone()).or_insert_with(|| {
            foreign_keys.push(ForeignKeyDefinition {
                name: name.clone(),
                columns: Vec::new(),
                ref_table: row_value(&row, 2),
                ref_columns: Vec::new(),
                on_delete: row_value(&row, 4),
                on_update: row_value(&row, 5),
            });
            foreign_keys.len() - 1
        });

        foreign_keys[index].columns.push(row_value(&row, 1));
        foreign_keys[index].ref_columns.push(row_value(&row, 3));
    }

    foreign_keys
}

fn parse_mysql_triggers(rows: Vec<Vec<Option<String>>>) -> Vec<TriggerInfo> {
    rows.into_iter()
        .map(|row| TriggerInfo {
            name: row_value(&row, 0),
            table_name: row_value(&row, 1),
            event: row_value(&row, 2),
            timing: row_value(&row, 3),
            definition: row.get(4).and_then(|v| v.clone()),
        })
        .collect()
}

fn mysql_connection_form() -> DatabaseFormManifest {
    DatabaseFormManifest {
        kind: DatabaseFormKind::Connection,
        title_i18n_key: "Common.new".into(),
        submit_i18n_key: "Common.save".into(),
        tabs: vec![
            tab(
                "general",
                "ConnectionForm.general",
                vec![
                    field(
                        "name",
                        "ConnectionForm.connection_name",
                        DatabaseFormFieldType::Text,
                    )
                    .with_placeholder("My MySQL Database")
                    .with_default("Local MySQL"),
                    field("host", "ConnectionForm.host", DatabaseFormFieldType::Text)
                        .with_placeholder("localhost")
                        .with_default("localhost"),
                    field("port", "ConnectionForm.port", DatabaseFormFieldType::Number)
                        .with_placeholder("3306")
                        .with_default("3306"),
                    field(
                        "username",
                        "ConnectionForm.username",
                        DatabaseFormFieldType::Text,
                    )
                    .with_placeholder("root")
                    .with_default("root"),
                    field(
                        "password",
                        "ConnectionForm.password",
                        DatabaseFormFieldType::Password,
                    )
                    .with_placeholder("Enter password"),
                    field(
                        "database",
                        "ConnectionForm.database",
                        DatabaseFormFieldType::Text,
                    )
                    .optional()
                    .with_placeholder("database name (optional)")
                    .with_default("ai_app"),
                ],
            ),
            tab(
                "advanced",
                "ConnectionForm.advanced",
                vec![
                    field(
                        "connect_timeout",
                        "ConnectionForm.connect_timeout",
                        DatabaseFormFieldType::Number,
                    )
                    .optional()
                    .with_placeholder("30")
                    .with_default("30"),
                    field(
                        "charset",
                        "ConnectionForm.charset",
                        DatabaseFormFieldType::Text,
                    )
                    .optional()
                    .with_placeholder("gbk"),
                    field(
                        "collation",
                        "ConnectionForm.collation",
                        DatabaseFormFieldType::Text,
                    )
                    .optional()
                    .with_placeholder("gbk_chinese_ci"),
                    field(
                        "read_timeout",
                        "ConnectionForm.read_timeout",
                        DatabaseFormFieldType::Number,
                    )
                    .optional()
                    .with_placeholder("28800"),
                ],
            ),
            tab(
                "ssl",
                "ConnectionForm.ssl",
                vec![
                    field(
                        "require_ssl",
                        "ConnectionForm.require_ssl",
                        DatabaseFormFieldType::Select,
                    )
                    .optional()
                    .with_default("false")
                    .with_options(yes_no_options()),
                    field(
                        "verify_ca",
                        "ConnectionForm.verify_ca",
                        DatabaseFormFieldType::Select,
                    )
                    .optional()
                    .with_default("true")
                    .with_options(yes_no_options()),
                    field(
                        "verify_identity",
                        "ConnectionForm.verify_identity",
                        DatabaseFormFieldType::Select,
                    )
                    .optional()
                    .with_default("true")
                    .with_options(yes_no_options()),
                    field(
                        "ssl_root_cert_path",
                        "ConnectionForm.ssl_root_cert_path",
                        DatabaseFormFieldType::Text,
                    )
                    .optional()
                    .with_placeholder("ConnectionForm.ssl_root_cert_path_placeholder"),
                    field(
                        "tls_hostname_override",
                        "ConnectionForm.tls_hostname_override",
                        DatabaseFormFieldType::Text,
                    )
                    .optional()
                    .with_placeholder("ConnectionForm.tls_hostname_override_placeholder"),
                ],
            ),
            tab(
                "ssh",
                "ConnectionForm.ssh",
                vec![
                    field(
                        "ssh_tunnel_enabled",
                        "ConnectionForm.ssh_tunnel_enabled",
                        DatabaseFormFieldType::Select,
                    )
                    .optional()
                    .with_default("false")
                    .with_options(yes_no_options()),
                    ssh_field("ssh_host", "ConnectionForm.ssh_host")
                        .with_placeholder("jump.example.com"),
                    ssh_number_field("ssh_port", "ConnectionForm.ssh_port")
                        .with_default("22")
                        .with_placeholder("22"),
                    ssh_field("ssh_username", "ConnectionForm.ssh_username")
                        .with_placeholder("root"),
                    field(
                        "ssh_auth_type",
                        "ConnectionForm.ssh_auth_type",
                        DatabaseFormFieldType::Select,
                    )
                    .optional()
                    .with_default("password")
                    .with_options(vec![
                        option("password", "ConnectionForm.ssh_auth_password"),
                        option("private_key", "ConnectionForm.ssh_auth_private_key"),
                        option("agent", "ConnectionForm.ssh_auth_agent"),
                    ])
                    .with_visibility(ssh_enabled_rules()),
                    ssh_password_field(
                        "ssh_password",
                        "ConnectionForm.ssh_password",
                        "Enter SSH password",
                    )
                    .with_visibility(ssh_auth_rules("password")),
                    ssh_field("ssh_private_key", "ConnectionForm.ssh_private_key")
                        .with_placeholder("~/.ssh/id_rsa")
                        .with_visibility(ssh_auth_rules("private_key")),
                    ssh_password_field(
                        "ssh_private_key_passphrase",
                        "ConnectionForm.ssh_private_key_passphrase",
                        "Enter key passphrase",
                    )
                    .with_visibility(ssh_auth_rules("private_key")),
                    ssh_field("ssh_target_host", "ConnectionForm.ssh_target_host")
                        .with_placeholder("127.0.0.1"),
                    ssh_number_field("ssh_target_port", "ConnectionForm.ssh_target_port")
                        .with_placeholder("3306"),
                ],
            ),
            tab(
                "notes",
                "ConnectionForm.notes",
                vec![
                    field(
                        "remark",
                        "ConnectionForm.remark",
                        DatabaseFormFieldType::TextArea,
                    )
                    .optional()
                    .with_rows(14)
                    .with_placeholder("ConnectionForm.enter_remark"),
                ],
            ),
        ],
    }
}

fn mysql_database_form(is_edit_mode: bool) -> DatabaseFormManifest {
    DatabaseFormManifest {
        kind: if is_edit_mode {
            DatabaseFormKind::EditDatabase
        } else {
            DatabaseFormKind::CreateDatabase
        },
        title_i18n_key: if is_edit_mode {
            "Database.edit_database".into()
        } else {
            "Database.new_database".into()
        },
        submit_i18n_key: if is_edit_mode {
            "Common.save".into()
        } else {
            "Common.create".into()
        },
        tabs: vec![tab(
            "general",
            "ConnectionForm.general",
            vec![
                field(
                    "name",
                    "Database.database_name",
                    DatabaseFormFieldType::Text,
                )
                .with_placeholder("Database.enter_database_name")
                .disabled_when_editing(is_edit_mode),
                field(
                    "charset",
                    "ConnectionForm.charset",
                    DatabaseFormFieldType::Select,
                )
                .optional()
                .with_default("utf8mb4")
                .with_options_source(ReferenceDataKind::MySqlCharsets),
                field(
                    "collation",
                    "ConnectionForm.collation",
                    DatabaseFormFieldType::Select,
                )
                .optional()
                .with_default("utf8mb4_general_ci")
                .with_options_source(ReferenceDataKind::MySqlCollations)
                .with_default_rules(vec![FormDefaultRule {
                    when_field_changes: "charset".into(),
                    via: ReferenceDataKind::MySqlCollations,
                }]),
            ],
        )],
    }
}

fn mysql_action_manifest() -> DatabaseActionManifest {
    DatabaseActionManifest {
        actions: vec![
            action(
                DatabaseActionId::RunSqlFile,
                "ImportExport.run_sql_file",
                vec![DbNodeType::Connection, DbNodeType::Database],
                DatabaseActionPlacement::ContextMenu,
            ),
            action_with_scope(
                DatabaseActionId::CloseConnection,
                "Connection.close_connection",
                vec![DbNodeType::Connection],
                DatabaseActionPlacement::Both,
                false,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::DeleteConnection,
                "Connection.delete_connection",
                vec![DbNodeType::Connection],
                DatabaseActionPlacement::Both,
                false,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::CreateDatabase,
                "Database.new_database",
                vec![DbNodeType::Connection],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action_with_scope(
                DatabaseActionId::EditDatabase,
                "Database.edit_database",
                vec![DbNodeType::Database],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action(
                DatabaseActionId::CloseDatabase,
                "Database.close_database",
                vec![DbNodeType::Database],
                DatabaseActionPlacement::ContextMenu,
            )
            .always_enabled(),
            action_with_scope(
                DatabaseActionId::DeleteDatabase,
                "Database.delete_database",
                vec![DbNodeType::Database],
                DatabaseActionPlacement::Both,
                false,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action(
                DatabaseActionId::DesignTable,
                "Table.new_table",
                vec![DbNodeType::Database, DbNodeType::TablesFolder],
                DatabaseActionPlacement::Both,
            )
            .with_toolbar_scope(DatabaseActionToolbarScope::CurrentNode),
            action(
                DatabaseActionId::DesignTable,
                "Table.design_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::Both,
            )
            .with_toolbar_scope(DatabaseActionToolbarScope::CurrentNode),
            action_with_scope(
                DatabaseActionId::OpenTableData,
                "Table.view_data",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::OpenTableData,
                "Table.view_data",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::Toolbar,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action(
                DatabaseActionId::RenameTable,
                "Table.rename_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::CopyTable,
                "Table.copy_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::TruncateTable,
                "Table.truncate_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action_with_scope(
                DatabaseActionId::DeleteTable,
                "Table.delete_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::DeleteTable,
                "Table.delete_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::Toolbar,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action(
                DatabaseActionId::DumpSqlStructure,
                "ImportExport.export_structure",
                vec![DbNodeType::Database, DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::DumpSqlData,
                "ImportExport.export_data",
                vec![DbNodeType::Database, DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::DumpSqlStructureAndData,
                "ImportExport.export_structure_and_data",
                vec![DbNodeType::Database, DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::ImportData,
                "ImportExport.import_data",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::ExportData,
                "ImportExport.export_table",
                vec![DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action(
                DatabaseActionId::DataTransfer,
                "ImportExport.data_transfer",
                vec![DbNodeType::Database, DbNodeType::Table],
                DatabaseActionPlacement::ContextMenu,
            ),
            action_with_scope(
                DatabaseActionId::OpenViewData,
                "View.view_data",
                vec![DbNodeType::View],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::OpenViewData,
                "View.view_data",
                vec![DbNodeType::View],
                DatabaseActionPlacement::Toolbar,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action_with_scope(
                DatabaseActionId::DeleteView,
                "View.delete_view",
                vec![DbNodeType::View],
                DatabaseActionPlacement::Both,
                true,
                Some(DatabaseActionToolbarScope::SelectedRow),
            ),
            action_with_scope(
                DatabaseActionId::DeleteView,
                "View.delete_view",
                vec![DbNodeType::View],
                DatabaseActionPlacement::Toolbar,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action(
                DatabaseActionId::CreateNewQuery,
                "Query.new_query",
                vec![DbNodeType::Database, DbNodeType::QueriesFolder],
                DatabaseActionPlacement::ContextMenu,
            ),
            action_with_scope(
                DatabaseActionId::CreateNewQuery,
                "Query.new_query",
                vec![
                    DbNodeType::QueriesFolder,
                    DbNodeType::NamedQuery,
                    DbNodeType::Schema,
                ],
                DatabaseActionPlacement::Toolbar,
                true,
                Some(DatabaseActionToolbarScope::CurrentNode),
            ),
            action(
                DatabaseActionId::OpenNamedQuery,
                "Query.open_query",
                vec![DbNodeType::NamedQuery],
                DatabaseActionPlacement::Both,
            )
            .with_toolbar_scope(DatabaseActionToolbarScope::SelectedRow),
            action(
                DatabaseActionId::RenameQuery,
                "Query.rename_query",
                vec![DbNodeType::NamedQuery],
                DatabaseActionPlacement::Both,
            )
            .with_toolbar_scope(DatabaseActionToolbarScope::SelectedRow),
            action(
                DatabaseActionId::DeleteQuery,
                "Query.delete_query",
                vec![DbNodeType::NamedQuery],
                DatabaseActionPlacement::Both,
            )
            .with_toolbar_scope(DatabaseActionToolbarScope::SelectedRow),
        ],
    }
}

fn tab(id: &str, label_i18n_key: &str, fields: Vec<ManifestFieldBuilder>) -> DatabaseFormTab {
    DatabaseFormTab {
        id: id.into(),
        label_i18n_key: label_i18n_key.into(),
        fields: fields.into_iter().map(Into::into).collect(),
    }
}

fn field(
    id: &str,
    label_i18n_key: &str,
    field_type: DatabaseFormFieldType,
) -> ManifestFieldBuilder {
    ManifestFieldBuilder::new(id, label_i18n_key, field_type)
}

fn ssh_field(id: &str, label_i18n_key: &str) -> ManifestFieldBuilder {
    field(id, label_i18n_key, DatabaseFormFieldType::Text)
        .optional()
        .with_visibility(ssh_enabled_rules())
}

fn ssh_number_field(id: &str, label_i18n_key: &str) -> ManifestFieldBuilder {
    field(id, label_i18n_key, DatabaseFormFieldType::Number)
        .optional()
        .with_visibility(ssh_enabled_rules())
}

fn ssh_password_field(id: &str, label_i18n_key: &str, placeholder: &str) -> ManifestFieldBuilder {
    field(id, label_i18n_key, DatabaseFormFieldType::Password)
        .optional()
        .with_placeholder(placeholder)
        .with_visibility(ssh_enabled_rules())
}

fn yes_no_options() -> Vec<FormSelectOption> {
    vec![option("false", "Common.no"), option("true", "Common.yes")]
}

fn option(value: &str, label_i18n_key: &str) -> FormSelectOption {
    FormSelectOption {
        value: value.into(),
        label_i18n_key: label_i18n_key.into(),
    }
}

fn action(
    id: DatabaseActionId,
    label_i18n_key: &str,
    targets: Vec<DbNodeType>,
    placement: DatabaseActionPlacement,
) -> DatabaseActionDescriptor {
    action_with_scope(id, label_i18n_key, targets, placement, true, None)
}

fn action_with_scope(
    id: DatabaseActionId,
    label_i18n_key: &str,
    targets: Vec<DbNodeType>,
    placement: DatabaseActionPlacement,
    requires_active_connection: bool,
    toolbar_scope: Option<DatabaseActionToolbarScope>,
) -> DatabaseActionDescriptor {
    DatabaseActionDescriptor {
        id,
        label_i18n_key: label_i18n_key.into(),
        icon: None,
        targets: targets.into_iter().map(target).collect(),
        placement,
        requires_active_connection,
        group: None,
        submenu_of: None,
        toolbar_scope,
    }
}

impl DatabaseActionDescriptor {
    fn always_enabled(mut self) -> Self {
        self.requires_active_connection = false;
        self
    }

    fn with_toolbar_scope(mut self, toolbar_scope: DatabaseActionToolbarScope) -> Self {
        self.toolbar_scope = Some(toolbar_scope);
        self
    }
}

fn target(node_type: DbNodeType) -> DatabaseActionTarget {
    DatabaseActionTarget { node_type }
}

fn equals_rule(field: &str, value: &str) -> FormVisibilityRule {
    FormVisibilityRule {
        when_field: field.into(),
        condition: FormValueCondition::Equals(value.into()),
    }
}

fn ssh_enabled_rules() -> Vec<FormVisibilityRule> {
    vec![equals_rule("ssh_tunnel_enabled", "true")]
}

fn ssh_auth_rules(expected_auth_type: &str) -> Vec<FormVisibilityRule> {
    vec![
        equals_rule("ssh_tunnel_enabled", "true"),
        equals_rule("ssh_auth_type", expected_auth_type),
    ]
}

#[derive(Clone)]
struct ManifestFieldBuilder {
    field: DatabaseFormField,
}

impl ManifestFieldBuilder {
    fn new(id: &str, label_i18n_key: &str, field_type: DatabaseFormFieldType) -> Self {
        Self {
            field: DatabaseFormField {
                id: id.into(),
                label_i18n_key: label_i18n_key.into(),
                field_type,
                required: true,
                default_value: None,
                placeholder_i18n_key: None,
                help_i18n_key: None,
                options: Vec::new(),
                options_source: None,
                visible_when: Vec::new(),
                default_when: Vec::new(),
                disabled_when_editing: false,
                rows: None,
                min: None,
                max: None,
            },
        }
    }

    fn optional(mut self) -> Self {
        self.field.required = false;
        self
    }

    fn with_default(mut self, value: &str) -> Self {
        self.field.default_value = Some(value.into());
        self
    }

    fn with_placeholder(mut self, value: &str) -> Self {
        self.field.placeholder_i18n_key = Some(value.into());
        self
    }

    fn with_options(mut self, options: Vec<FormSelectOption>) -> Self {
        self.field.options = options;
        self
    }

    fn with_options_source(mut self, source: ReferenceDataKind) -> Self {
        self.field.options_source = Some(source);
        self
    }

    fn with_visibility(mut self, rules: Vec<FormVisibilityRule>) -> Self {
        self.field.visible_when = rules;
        self
    }

    fn with_default_rules(mut self, rules: Vec<FormDefaultRule>) -> Self {
        self.field.default_when = rules;
        self
    }

    fn disabled_when_editing(mut self, disabled: bool) -> Self {
        self.field.disabled_when_editing = disabled;
        self
    }

    fn with_rows(mut self, rows: u32) -> Self {
        self.field.rows = Some(rows);
        self
    }
}

impl From<ManifestFieldBuilder> for DatabaseFormField {
    fn from(value: ManifestFieldBuilder) -> Self {
        value.field
    }
}

#[async_trait::async_trait]
impl DatabasePlugin for MySqlPlugin {
    fn table_count_cache(&self) -> Option<&TableCountCache> {
        Some(&self.count_cache)
    }

    fn name(&self) -> DatabaseType {
        DatabaseType::MySQL
    }

    fn quote_identifier(&self, identifier: &str) -> String {
        format!("`{}`", identifier.replace("`", "``"))
    }

    fn get_completion_info(&self) -> SqlCompletionInfo {
        SqlCompletionInfo {
            keywords: vec![
                // MySQL-specific keywords only
                ("AUTO_INCREMENT", "Auto-increment column attribute"),
                ("ENGINE", "Storage engine specification"),
                ("CHARSET", "Character set specification"),
                ("COLLATE", "Collation specification"),
                ("UNSIGNED", "Unsigned integer attribute"),
                ("ZEROFILL", "Zero-fill display attribute"),
                ("BINARY", "Binary string comparison"),
                ("IGNORE", "Ignore errors during operation"),
                ("REPLACE", "Replace existing rows"),
                ("DUPLICATE KEY UPDATE", "On duplicate key update"),
                ("STRAIGHT_JOIN", "Force join order"),
                ("SQL_CALC_FOUND_ROWS", "Calculate total rows"),
                ("HIGH_PRIORITY", "High priority query"),
                ("LOW_PRIORITY", "Low priority query"),
                ("DELAYED", "Delayed insert"),
                ("FORCE INDEX", "Force index usage"),
                ("USE INDEX", "Suggest index usage"),
                ("IGNORE INDEX", "Ignore index"),
            ],
            functions: vec![
                // MySQL-specific functions only (standard SQL functions are added via with_standard_sql())
                ("CONCAT_WS(sep, str1, str2, ...)", "Concatenate with separator"),
                ("CHAR_LENGTH(str)", "String length in characters"),
                ("LPAD(str, len, pad)", "Left pad string"),
                ("RPAD(str, len, pad)", "Right pad string"),
                ("LOCATE(substr, str)", "Find substring position"),
                ("INSTR(str, substr)", "Find substring position"),
                ("REPEAT(str, count)", "Repeat string"),
                ("SPACE(n)", "Generate spaces"),
                ("FORMAT(num, decimals)", "Format number"),
                ("TRUNCATE(x, d)", "Truncate to d decimal places"),
                ("POW(x, y)", "Power function"),
                ("RAND()", "Random number 0-1"),
                ("CURDATE()", "Current date"),
                ("CURTIME()", "Current time"),
                ("DATE(expr)", "Extract date part"),
                ("TIME(expr)", "Extract time part"),
                ("YEAR(date)", "Extract year"),
                ("MONTH(date)", "Extract month"),
                ("DAY(date)", "Extract day"),
                ("HOUR(time)", "Extract hour"),
                ("MINUTE(time)", "Extract minute"),
                ("SECOND(time)", "Extract second"),
                ("DAYOFWEEK(date)", "Day of week (1=Sunday)"),
                ("DAYOFMONTH(date)", "Day of month"),
                ("DAYOFYEAR(date)", "Day of year"),
                ("WEEK(date)", "Week number"),
                ("WEEKDAY(date)", "Weekday (0=Monday)"),
                ("DATE_ADD(date, INTERVAL)", "Add interval to date"),
                ("DATE_SUB(date, INTERVAL)", "Subtract interval from date"),
                ("DATEDIFF(date1, date2)", "Difference in days"),
                ("TIMESTAMPDIFF(unit, dt1, dt2)", "Difference in specified unit"),
                ("DATE_FORMAT(date, format)", "Format date"),
                ("STR_TO_DATE(str, format)", "Parse string to date"),
                ("UNIX_TIMESTAMP()", "Current Unix timestamp"),
                ("FROM_UNIXTIME(ts)", "Convert Unix timestamp"),
                ("GROUP_CONCAT(col)", "Concatenate group values"),
                ("IF(cond, then, else)", "Conditional expression"),
                ("IFNULL(expr, alt)", "Return alt if expr is NULL"),
                ("JSON_EXTRACT(doc, path)", "Extract JSON value"),
                ("JSON_UNQUOTE(json)", "Unquote JSON string"),
                ("JSON_OBJECT(key, val, ...)", "Create JSON object"),
                ("JSON_ARRAY(val, ...)", "Create JSON array"),
                ("JSON_CONTAINS(doc, val)", "Check if JSON contains value"),
                ("JSON_LENGTH(doc)", "JSON document length"),
                ("CONVERT(expr, type)", "Type conversion"),
                ("UUID()", "Generate UUID"),
                ("LAST_INSERT_ID()", "Last auto-increment ID"),
                ("FOUND_ROWS()", "Rows found by previous query"),
                ("ROW_COUNT()", "Affected rows count"),
                ("DATABASE()", "Current database name"),
                ("USER()", "Current user"),
                ("VERSION()", "MySQL version"),
            ],
            operators: vec![
                ("REGEXP", "Regular expression match"),
                ("RLIKE", "Regular expression match (alias)"),
                ("SOUNDS LIKE", "Soundex comparison"),
                ("<=>", "NULL-safe equal"),
                ("DIV", "Integer division"),
                ("XOR", "Logical XOR"),
                (":=", "Assignment operator"),
            ],
            data_types: MYSQL_DATA_TYPES.to_vec(),
            snippets: vec![
                ("crt", "CREATE TABLE $1 (\n  id INT AUTO_INCREMENT PRIMARY KEY,\n  $2\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4", "Create table"),
                ("idx", "CREATE INDEX $1 ON $2 ($3)", "Create index"),
                ("alt", "ALTER TABLE $1 ADD COLUMN $2", "Add column"),
                ("jn", "JOIN $1 ON $2.$3 = $4.$5", "Join clause"),
                ("lj", "LEFT JOIN $1 ON $2.$3 = $4.$5", "Left join clause"),
            ],
        }.with_standard_sql()
    }

    fn capabilities(&self) -> DatabaseCapabilities {
        DatabaseUiCapabilities {
            supports_functions: true,
            supports_procedures: true,
            supports_triggers: true,
            supports_table_engine: true,
            supports_table_charset: true,
            supports_table_collation: true,
            supports_auto_increment: true,
            supports_unsigned: true,
            supports_enum_values: true,
            show_charset_in_column_detail: true,
            show_collation_in_column_detail: true,
            table_engines: self.engines(),
            ..DatabaseUiCapabilities::default()
        }
    }

    fn ui_manifest(&self) -> DatabaseUiManifest {
        MYSQL_UI_MANIFEST.clone()
    }

    async fn create_connection(
        &self,
        config: DbConnectionConfig,
    ) -> Result<Box<dyn DbConnection + Send + Sync>, DbError> {
        let mut conn = MysqlDbConnection::new(config);
        conn.connect().await?;
        Ok(Box::new(conn))
    }

    async fn list_databases(&self, connection: &dyn DbConnection) -> Result<Vec<String>> {
        let result = connection
            .query("SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA ORDER BY SCHEMA_NAME")
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list databases: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .filter_map(|row| row.first().and_then(|v| v.clone()))
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    // === Database/Schema Level Operations ===

    async fn list_databases_view(&self, connection: &dyn DbConnection) -> Result<ObjectView> {
        use gpui::px;

        let databases = self.list_databases_detailed(connection).await?;

        let columns = vec![
            Column::new("name", "Name").width(px(180.0)),
            Column::new("charset", "Charset").width(px(120.0)),
            Column::new("collation", "Collation").width(px(180.0)),
            Column::new("size", "Size").width(px(100.0)).text_right(),
            Column::new("tables", t!("Tree.tables").into_owned())
                .width(px(80.0))
                .text_right(),
            Column::new("comment", "Comment").width(px(250.0)),
        ];

        let rows: Vec<Vec<String>> = databases
            .iter()
            .map(|db| {
                vec![
                    db.name.clone(),
                    db.charset.as_deref().unwrap_or("-").to_string(),
                    db.collation.as_deref().unwrap_or("-").to_string(),
                    db.size.as_deref().unwrap_or("-").to_string(),
                    db.table_count
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                    db.comment.as_deref().unwrap_or("").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Database,
            title: format!("{} database(s)", databases.len()),
            columns,
            rows,
        })
    }

    async fn list_databases_detailed(
        &self,
        connection: &dyn DbConnection,
    ) -> Result<Vec<DatabaseInfo>> {
        let result = connection
            .query(
                "SELECT 
                s.SCHEMA_NAME as name,
                s.DEFAULT_CHARACTER_SET_NAME as charset,
                s.DEFAULT_COLLATION_NAME as collation,
                COUNT(t.TABLE_NAME) as table_count
            FROM INFORMATION_SCHEMA.SCHEMATA s
            LEFT JOIN INFORMATION_SCHEMA.TABLES t 
                ON s.SCHEMA_NAME = t.TABLE_SCHEMA AND t.TABLE_TYPE = 'BASE TABLE'
            GROUP BY s.SCHEMA_NAME, s.DEFAULT_CHARACTER_SET_NAME, s.DEFAULT_COLLATION_NAME
            ORDER BY s.SCHEMA_NAME",
            )
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list databases: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            let databases: Vec<DatabaseInfo> = query_result
                .rows
                .iter()
                .filter_map(|row| {
                    let name = row.first().and_then(|v| v.clone())?;
                    let charset = row.get(1).and_then(|v| v.clone());
                    let collation = row.get(2).and_then(|v| v.clone());
                    let table_count = row
                        .get(3)
                        .and_then(|v| v.clone())
                        .and_then(|s| s.parse::<i64>().ok());

                    Some(DatabaseInfo {
                        name,
                        charset,
                        collation,
                        size: None,
                        table_count,
                        comment: None,
                    })
                })
                .collect();
            Ok(databases)
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    fn sql_dialect(&self) -> Box<dyn sqlparser::dialect::Dialect> {
        Box::new(sqlparser::dialect::MySqlDialect {})
    }

    // === Table Operations ===

    async fn list_tables(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
    ) -> Result<Vec<TableInfo>> {
        // Query to get all tables with their description/metadata
        let sql = format!(
            "SELECT \
                TABLE_NAME, \
                TABLE_COMMENT, \
                ENGINE, \
                TABLE_ROWS, \
                CREATE_TIME, \
                TABLE_COLLATION \
             FROM INFORMATION_SCHEMA.TABLES \
             WHERE TABLE_SCHEMA = '{}' AND TABLE_TYPE IN ('BASE TABLE','SYSTEM VIEW') \
             ORDER BY TABLE_NAME",
            database
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list tables: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            let tables: Vec<TableInfo> = query_result
                .rows
                .iter()
                .map(|row| {
                    let collation = row.get(5).and_then(|v| v.clone());
                    // Extract charset from collation (e.g., "utf8mb4_general_ci" -> "utf8mb4")
                    let charset = collation
                        .as_ref()
                        .and_then(|c| c.split('_').next().map(|s| s.to_string()));

                    // Parse row count
                    let row_count = row
                        .get(3)
                        .and_then(|v| v.clone())
                        .and_then(|s| s.parse::<i64>().ok());

                    TableInfo {
                        name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                        schema: None,
                        comment: row.get(1).and_then(|v| v.clone()).filter(|s| !s.is_empty()),
                        engine: row.get(2).and_then(|v| v.clone()),
                        row_count,
                        create_time: row.get(4).and_then(|v| v.clone()),
                        charset,
                        collation,
                    }
                })
                .collect();

            Ok(tables)
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_tables_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
    ) -> Result<ObjectView> {
        use gpui::px;

        let tables = self.list_tables(connection, database, None).await?;

        let columns = vec![
            Column::new("name", "Name").width(px(200.0)),
            Column::new("engine", "Engine").width(px(150.0)),
            Column::new("rows", "Rows").width(px(100.0)).text_right(),
            Column::new("created", "Created").width(px(180.0)),
            Column::new("comment", "Comment").width(px(300.0)),
        ];

        let rows: Vec<Vec<String>> = tables
            .iter()
            .map(|table| {
                vec![
                    table.name.clone(),
                    table.engine.as_deref().unwrap_or("-").to_string(),
                    table
                        .row_count
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                    table.create_time.as_deref().unwrap_or("-").to_string(),
                    table.comment.as_deref().unwrap_or("").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Table,
            title: format!("{} table(s)", tables.len()),
            columns,
            rows,
        })
    }

    async fn list_columns(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
        table: &str,
    ) -> Result<Vec<ColumnInfo>> {
        let sql = format!(
            "SELECT COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_KEY, COLUMN_DEFAULT, COLUMN_COMMENT, \
             CHARACTER_SET_NAME, COLLATION_NAME, EXTRA \
             FROM INFORMATION_SCHEMA.COLUMNS \
             WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' \
             ORDER BY ORDINAL_POSITION",
            database, table
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list columns: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| {
                    let data_type = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
                    let enum_values = parse_mysql_enum_values(&data_type);
                    ColumnInfo {
                        name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                        data_type,
                        is_nullable: row
                            .get(2)
                            .and_then(|v| v.clone())
                            .map(|v| v == "YES")
                            .unwrap_or(true),
                        is_primary_key: row
                            .get(3)
                            .and_then(|v| v.clone())
                            .map(|v| v == "PRI")
                            .unwrap_or(false),
                        is_generated: row.get(8).and_then(Option::as_deref).is_some_and(|extra| {
                            extra.contains("VIRTUAL GENERATED")
                                || extra.contains("STORED GENERATED")
                        }),
                        default_value: row.get(4).and_then(|v| v.clone()),
                        comment: row.get(5).and_then(|v| v.clone()),
                        charset: row.get(6).and_then(|v| v.clone()),
                        collation: row.get(7).and_then(|v| v.clone()),
                        enum_values,
                    }
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_columns_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        schema: Option<String>,
        table: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let columns_data = self
            .list_columns(connection, database, schema, table)
            .await?;

        let columns = vec![
            Column::new("name", "Name").width(px(180.0)),
            Column::new("type", "Type").width(px(150.0)),
            Column::new("nullable", "Nullable").width(px(80.0)),
            Column::new("key", "Key").width(px(80.0)),
            Column::new("default", "Default").width(px(120.0)),
            Column::new("comment", "Comment").width(px(250.0)),
        ];

        let rows: Vec<Vec<String>> = columns_data
            .iter()
            .map(|col| {
                vec![
                    col.name.clone(),
                    col.data_type.clone(),
                    if col.is_nullable { "YES" } else { "NO" }.to_string(),
                    if col.is_primary_key { "PRI" } else { "" }.to_string(),
                    col.default_value.as_deref().unwrap_or("").to_string(),
                    col.comment.as_deref().unwrap_or("").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Column,
            title: format!("{} column(s)", columns_data.len()),
            columns,
            rows,
        })
    }

    async fn list_indexes(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
        table: &str,
    ) -> Result<Vec<IndexInfo>> {
        let sql = format!(
            "SELECT INDEX_NAME, COLUMN_NAME, NON_UNIQUE, INDEX_TYPE \
             FROM INFORMATION_SCHEMA.STATISTICS \
             WHERE TABLE_SCHEMA = '{}' AND TABLE_NAME = '{}' AND INDEX_NAME != 'PRIMARY' \
             ORDER BY INDEX_NAME, SEQ_IN_INDEX",
            database, table
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list indexes: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            let mut indexes: HashMap<String, IndexInfo> = HashMap::new();

            for row in query_result.rows {
                let index_name = row.first().and_then(|v| v.clone()).unwrap_or_default();
                let column_name = row.get(1).and_then(|v| v.clone()).unwrap_or_default();
                let is_unique = row
                    .get(2)
                    .and_then(|v| v.clone())
                    .map(|v| v == "0")
                    .unwrap_or(false);
                let index_type = row.get(3).and_then(|v| v.clone());

                indexes
                    .entry(index_name.clone())
                    .or_insert_with(|| IndexInfo {
                        name: index_name,
                        columns: Vec::new(),
                        is_unique,
                        is_primary: false,
                        index_type: index_type.clone(),
                    })
                    .columns
                    .push(column_name);
            }

            Ok(indexes.into_values().collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_indexes_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        schema: Option<&str>,
        table: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let indexes = self
            .list_indexes(connection, database, schema.map(|s| s.to_string()), table)
            .await?;

        let columns = vec![
            Column::new("name", "Name").width(px(180.0)),
            Column::new("columns", "Columns").width(px(250.0)),
            Column::new("unique", "Unique").width(px(80.0)),
            Column::new("type", "Type").width(px(120.0)),
        ];

        let rows: Vec<Vec<String>> = indexes
            .iter()
            .map(|idx| {
                vec![
                    idx.name.clone(),
                    idx.columns.join(", "),
                    if idx.is_unique { "YES" } else { "NO" }.to_string(),
                    idx.index_type.as_deref().unwrap_or("-").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Index,
            title: format!("{} index(es)", indexes.len()),
            columns,
            rows,
        })
    }

    async fn list_foreign_keys(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
        table: &str,
    ) -> Result<Vec<ForeignKeyDefinition>> {
        let sql = mysql_foreign_keys_sql(database, table);
        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list foreign keys: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(parse_mysql_foreign_keys(query_result.rows))
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    // === View Operations ===

    async fn list_table_checks(
        &self,
        _connection: &dyn DbConnection,
        _database: &str,
        _schema: Option<String>,
        _table: &str,
    ) -> Result<Vec<CheckInfo>> {
        let sql = format!(
            "SELECT cc.CONSTRAINT_NAME, tc.TABLE_NAME, cc.CHECK_CLAUSE \
             FROM INFORMATION_SCHEMA.CHECK_CONSTRAINTS cc \
             JOIN INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
                ON cc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA \
                AND cc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
             WHERE tc.CONSTRAINT_SCHEMA = '{}' AND tc.TABLE_NAME = '{}' \
               AND tc.CONSTRAINT_TYPE = 'CHECK' \
             ORDER BY cc.CONSTRAINT_NAME",
            _database, _table
        );

        let result = _connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list check constraints: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| CheckInfo {
                    name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                    table_name: row.get(1).and_then(|v| v.clone()).unwrap_or_default(),
                    definition: row.get(2).and_then(|v| v.clone()),
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_views(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
    ) -> Result<Vec<ViewInfo>> {
        let sql = format!(
            "SELECT TABLE_NAME, VIEW_DEFINITION \
             FROM INFORMATION_SCHEMA.VIEWS \
             WHERE TABLE_SCHEMA = '{}' \
             ORDER BY TABLE_NAME",
            database
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list views: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| ViewInfo {
                    name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                    schema: None,
                    definition: row.get(1).and_then(|v| v.clone()),
                    comment: None,
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    // === Function Operations ===

    async fn list_views_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let views = self.list_views(connection, database, None).await?;

        let columns = vec![
            Column::new("name", "Name").width(px(200.0)),
            Column::new("definition", "Definition").width(px(400.0)),
        ];

        let rows: Vec<Vec<String>> = views
            .iter()
            .map(|view| {
                vec![
                    view.name.clone(),
                    view.definition.as_deref().unwrap_or("").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::View,
            title: format!("{} view(s)", views.len()),
            columns,
            rows,
        })
    }

    async fn list_functions(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<Vec<FunctionInfo>> {
        let sql = format!(
            "SELECT ROUTINE_NAME, DTD_IDENTIFIER \
             FROM INFORMATION_SCHEMA.ROUTINES \
             WHERE ROUTINE_SCHEMA = '{}' AND ROUTINE_TYPE = 'FUNCTION' \
             ORDER BY ROUTINE_NAME",
            database
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list functions: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| FunctionInfo {
                    name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                    return_type: row.get(1).and_then(|v| v.clone()),
                    parameters: Vec::new(),
                    definition: None,
                    comment: None,
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    // === Procedure Operations ===

    async fn list_functions_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let functions = self.list_functions(connection, database).await?;

        let columns = vec![
            Column::new("name", "Name").width(px(200.0)),
            Column::new("return_type", "Return Type").width(px(150.0)),
        ];

        let rows: Vec<Vec<String>> = functions
            .iter()
            .map(|func| {
                vec![
                    func.name.clone(),
                    func.return_type.as_deref().unwrap_or("-").to_string(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Function,
            title: format!("{} function(s)", functions.len()),
            columns,
            rows,
        })
    }

    async fn list_procedures(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<Vec<FunctionInfo>> {
        let sql = format!(
            "SELECT ROUTINE_NAME \
             FROM INFORMATION_SCHEMA.ROUTINES \
             WHERE ROUTINE_SCHEMA = '{}' AND ROUTINE_TYPE = 'PROCEDURE' \
             ORDER BY ROUTINE_NAME",
            database
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list procedures: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| FunctionInfo {
                    name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                    return_type: None,
                    parameters: Vec::new(),
                    definition: None,
                    comment: None,
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    // === Trigger Operations ===

    async fn list_procedures_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let procedures = self.list_procedures(connection, database).await?;

        let columns = vec![Column::new("name", "Name").width(px(200.0))];

        let rows: Vec<Vec<String>> = procedures
            .iter()
            .map(|proc| vec![proc.name.clone()])
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Procedure,
            title: format!("{} procedure(s)", procedures.len()),
            columns,
            rows,
        })
    }

    async fn list_triggers(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<Vec<TriggerInfo>> {
        let sql = format!(
            "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, EVENT_MANIPULATION, ACTION_TIMING \
             FROM INFORMATION_SCHEMA.TRIGGERS \
             WHERE TRIGGER_SCHEMA = '{}' \
             ORDER BY TRIGGER_NAME",
            database
        );

        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list triggers: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(query_result
                .rows
                .iter()
                .map(|row| TriggerInfo {
                    name: row.first().and_then(|v| v.clone()).unwrap_or_default(),
                    table_name: row.get(1).and_then(|v| v.clone()).unwrap_or_default(),
                    event: row.get(2).and_then(|v| v.clone()).unwrap_or_default(),
                    timing: row.get(3).and_then(|v| v.clone()).unwrap_or_default(),
                    definition: None,
                })
                .collect())
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_table_triggers(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<String>,
        table: &str,
    ) -> Result<Vec<TriggerInfo>> {
        let sql = mysql_table_triggers_sql(database, table);
        let result = connection
            .query(&sql)
            .await
            .map_err(|e| anyhow::anyhow!("Failed to list table triggers: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            Ok(parse_mysql_triggers(query_result.rows))
        } else {
            Err(anyhow::anyhow!("Unexpected result type"))
        }
    }

    async fn list_triggers_view(
        &self,
        connection: &dyn DbConnection,
        database: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let triggers = self.list_triggers(connection, database).await?;

        let columns = vec![
            Column::new("name", "Name").width(px(180.0)),
            Column::new("table", "Table").width(px(150.0)),
            Column::new("event", "Event").width(px(100.0)),
            Column::new("timing", "Timing").width(px(100.0)),
        ];

        let rows: Vec<Vec<String>> = triggers
            .iter()
            .map(|trigger| {
                vec![
                    trigger.name.clone(),
                    trigger.table_name.clone(),
                    trigger.event.clone(),
                    trigger.timing.clone(),
                ]
            })
            .collect();

        Ok(ObjectView {
            db_node_type: DbNodeType::Trigger,
            title: format!("{} trigger(s)", triggers.len()),
            columns,
            rows,
        })
    }

    // === Sequence Operations ===
    // MySQL doesn't support sequences natively (until MySQL 8.0 which has AUTO_INCREMENT only)
    // Return empty results

    async fn list_sequences(
        &self,
        _connection: &dyn DbConnection,
        _database: &str,
        _schema: Option<String>,
    ) -> Result<Vec<SequenceInfo>> {
        Ok(Vec::new())
    }

    async fn list_sequences_view(
        &self,
        _connection: &dyn DbConnection,
        _database: &str,
    ) -> Result<ObjectView> {
        use gpui::px;

        let columns = vec![Column::new("name", "Name").width(px(200.0))];

        Ok(ObjectView {
            db_node_type: DbNodeType::Sequence,
            title: "0 sequence(s)".to_string(),
            columns,
            rows: vec![],
        })
    }

    fn build_column_definition(&self, column: &ColumnInfo, include_name: bool) -> String {
        let mut def = String::new();

        if include_name {
            def.push_str(&self.quote_identifier(&column.name));
            def.push(' ');
        }

        def.push_str(&column.data_type);

        if !column.is_nullable {
            def.push_str(" NOT NULL");
        }

        if let Some(default) = &column.default_value {
            def.push_str(&format!(
                " DEFAULT {}",
                format_column_default(column, default)
            ));
        }

        if column.is_primary_key {
            def.push_str(" PRIMARY KEY");
        }

        if let Some(comment) = &column.comment {
            def.push_str(&format!(" COMMENT '{}'", comment.replace("'", "''")));
        }

        def
    }

    // === Database Management Operations ===
    fn build_create_database_sql(
        &self,
        request: &crate::plugin::DatabaseOperationRequest,
    ) -> String {
        let db_name = self.quote_identifier(&request.database_name);
        let charset = request
            .field_values
            .get("charset")
            .map(|s| s.as_str())
            .unwrap_or("utf8mb4");
        let collation = request
            .field_values
            .get("collation")
            .map(|s| s.as_str())
            .unwrap_or("utf8mb4_general_ci");

        format!(
            "CREATE DATABASE {} CHARACTER SET {} COLLATE {};",
            db_name, charset, collation
        )
    }

    fn build_modify_database_sql(
        &self,
        request: &crate::plugin::DatabaseOperationRequest,
    ) -> String {
        let db_name = self.quote_identifier(&request.database_name);
        let charset = request
            .field_values
            .get("charset")
            .map(|s| s.as_str())
            .unwrap_or("utf8mb4");
        let collation = request
            .field_values
            .get("collation")
            .map(|s| s.as_str())
            .unwrap_or("utf8mb4_general_ci");

        format!(
            "ALTER DATABASE {} CHARACTER SET {} COLLATE {};",
            db_name, charset, collation
        )
    }

    fn build_drop_database_sql(&self, database_name: &str) -> String {
        format!("DROP DATABASE {};", self.quote_identifier(database_name))
    }

    fn build_limit_clause(&self) -> String {
        " LIMIT 1".to_string()
    }

    fn build_where_and_limit_clause(
        &self,
        request: &TableSaveRequest,
        original_data: &[String],
    ) -> (String, String) {
        let where_clause = self.build_table_change_where_clause(request, original_data);
        (where_clause, self.build_limit_clause())
    }

    async fn export_table_create_sql(
        &self,
        connection: &dyn DbConnection,
        database: &str,
        _schema: Option<&str>,
        table: &str,
    ) -> Result<String> {
        let table_ref = self.format_table_reference(database, None, table);
        let show_create = format!("SHOW CREATE TABLE {}", table_ref);
        let result = connection
            .query(&show_create)
            .await
            .map_err(|e| anyhow::anyhow!("Query failed: {}", e))?;

        if let SqlResult::Query(query_result) = result {
            if let Some(row) = query_result.rows.first() {
                if let Some(Some(create_sql)) = row.get(1) {
                    return Ok(create_sql.clone());
                }
            }
        }
        Ok(String::new())
    }

    fn get_charsets(&self) -> Vec<CharsetInfo> {
        vec![
            CharsetInfo {
                name: "utf8mb4".into(),
                description: "UTF-8 Unicode (4 bytes)".into(),
                default_collation: "utf8mb4_general_ci".into(),
            },
            CharsetInfo {
                name: "utf8mb3".into(),
                description: "UTF-8 Unicode (3 bytes)".into(),
                default_collation: "utf8mb3_general_ci".into(),
            },
            CharsetInfo {
                name: "utf8".into(),
                description: "UTF-8 Unicode (alias for utf8mb3)".into(),
                default_collation: "utf8_general_ci".into(),
            },
            CharsetInfo {
                name: "latin1".into(),
                description: "West European (ISO 8859-1)".into(),
                default_collation: "latin1_swedish_ci".into(),
            },
            CharsetInfo {
                name: "latin2".into(),
                description: "Central European (ISO 8859-2)".into(),
                default_collation: "latin2_general_ci".into(),
            },
            CharsetInfo {
                name: "ascii".into(),
                description: "US ASCII".into(),
                default_collation: "ascii_general_ci".into(),
            },
            CharsetInfo {
                name: "gbk".into(),
                description: "GBK Simplified Chinese".into(),
                default_collation: "gbk_chinese_ci".into(),
            },
            CharsetInfo {
                name: "gb2312".into(),
                description: "GB2312 Simplified Chinese".into(),
                default_collation: "gb2312_chinese_ci".into(),
            },
            CharsetInfo {
                name: "gb18030".into(),
                description: "GB18030 Chinese".into(),
                default_collation: "gb18030_chinese_ci".into(),
            },
            CharsetInfo {
                name: "big5".into(),
                description: "Big5 Traditional Chinese".into(),
                default_collation: "big5_chinese_ci".into(),
            },
            CharsetInfo {
                name: "sjis".into(),
                description: "Shift-JIS Japanese".into(),
                default_collation: "sjis_japanese_ci".into(),
            },
            CharsetInfo {
                name: "euckr".into(),
                description: "EUC-KR Korean".into(),
                default_collation: "euckr_korean_ci".into(),
            },
            CharsetInfo {
                name: "greek".into(),
                description: "ISO 8859-7 Greek".into(),
                default_collation: "greek_general_ci".into(),
            },
            CharsetInfo {
                name: "hebrew".into(),
                description: "ISO 8859-8 Hebrew".into(),
                default_collation: "hebrew_general_ci".into(),
            },
            CharsetInfo {
                name: "cp1251".into(),
                description: "Windows Cyrillic".into(),
                default_collation: "cp1251_general_ci".into(),
            },
            CharsetInfo {
                name: "cp1256".into(),
                description: "Windows Arabic".into(),
                default_collation: "cp1256_general_ci".into(),
            },
            CharsetInfo {
                name: "binary".into(),
                description: "Binary pseudo charset".into(),
                default_collation: "binary".into(),
            },
        ]
    }

    fn get_collations(&self, charset: &str) -> Vec<CollationInfo> {
        match charset {
            "utf8mb4" => vec![
                CollationInfo {
                    name: "utf8mb4_general_ci".into(),
                    charset: "utf8mb4".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "utf8mb4_unicode_ci".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_unicode_520_ci".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_bin".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_0900_ai_ci".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_0900_as_ci".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_0900_as_cs".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_zh_0900_as_cs".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb4_ja_0900_as_cs".into(),
                    charset: "utf8mb4".into(),
                    is_default: false,
                },
            ],
            "utf8mb3" => vec![
                CollationInfo {
                    name: "utf8mb3_general_ci".into(),
                    charset: "utf8mb3".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "utf8mb3_unicode_ci".into(),
                    charset: "utf8mb3".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8mb3_bin".into(),
                    charset: "utf8mb3".into(),
                    is_default: false,
                },
            ],
            "utf8" => vec![
                CollationInfo {
                    name: "utf8_general_ci".into(),
                    charset: "utf8".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "utf8_unicode_ci".into(),
                    charset: "utf8".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "utf8_bin".into(),
                    charset: "utf8".into(),
                    is_default: false,
                },
            ],
            "latin1" => vec![
                CollationInfo {
                    name: "latin1_swedish_ci".into(),
                    charset: "latin1".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "latin1_general_ci".into(),
                    charset: "latin1".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "latin1_general_cs".into(),
                    charset: "latin1".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "latin1_bin".into(),
                    charset: "latin1".into(),
                    is_default: false,
                },
            ],
            "latin2" => vec![
                CollationInfo {
                    name: "latin2_general_ci".into(),
                    charset: "latin2".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "latin2_bin".into(),
                    charset: "latin2".into(),
                    is_default: false,
                },
            ],
            "ascii" => vec![
                CollationInfo {
                    name: "ascii_general_ci".into(),
                    charset: "ascii".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "ascii_bin".into(),
                    charset: "ascii".into(),
                    is_default: false,
                },
            ],
            "gbk" => vec![
                CollationInfo {
                    name: "gbk_chinese_ci".into(),
                    charset: "gbk".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "gbk_bin".into(),
                    charset: "gbk".into(),
                    is_default: false,
                },
            ],
            "gb2312" => vec![
                CollationInfo {
                    name: "gb2312_chinese_ci".into(),
                    charset: "gb2312".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "gb2312_bin".into(),
                    charset: "gb2312".into(),
                    is_default: false,
                },
            ],
            "gb18030" => vec![
                CollationInfo {
                    name: "gb18030_chinese_ci".into(),
                    charset: "gb18030".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "gb18030_bin".into(),
                    charset: "gb18030".into(),
                    is_default: false,
                },
                CollationInfo {
                    name: "gb18030_unicode_520_ci".into(),
                    charset: "gb18030".into(),
                    is_default: false,
                },
            ],
            "big5" => vec![
                CollationInfo {
                    name: "big5_chinese_ci".into(),
                    charset: "big5".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "big5_bin".into(),
                    charset: "big5".into(),
                    is_default: false,
                },
            ],
            "sjis" => vec![
                CollationInfo {
                    name: "sjis_japanese_ci".into(),
                    charset: "sjis".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "sjis_bin".into(),
                    charset: "sjis".into(),
                    is_default: false,
                },
            ],
            "euckr" => vec![
                CollationInfo {
                    name: "euckr_korean_ci".into(),
                    charset: "euckr".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "euckr_bin".into(),
                    charset: "euckr".into(),
                    is_default: false,
                },
            ],
            "greek" => vec![
                CollationInfo {
                    name: "greek_general_ci".into(),
                    charset: "greek".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "greek_bin".into(),
                    charset: "greek".into(),
                    is_default: false,
                },
            ],
            "hebrew" => vec![
                CollationInfo {
                    name: "hebrew_general_ci".into(),
                    charset: "hebrew".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "hebrew_bin".into(),
                    charset: "hebrew".into(),
                    is_default: false,
                },
            ],
            "cp1251" => vec![
                CollationInfo {
                    name: "cp1251_general_ci".into(),
                    charset: "cp1251".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "cp1251_bin".into(),
                    charset: "cp1251".into(),
                    is_default: false,
                },
            ],
            "cp1256" => vec![
                CollationInfo {
                    name: "cp1256_general_ci".into(),
                    charset: "cp1256".into(),
                    is_default: true,
                },
                CollationInfo {
                    name: "cp1256_bin".into(),
                    charset: "cp1256".into(),
                    is_default: false,
                },
            ],
            "binary" => vec![CollationInfo {
                name: "binary".into(),
                charset: "binary".into(),
                is_default: true,
            }],
            _ => vec![],
        }
    }

    fn resolve_reference_data(
        &self,
        kind: ReferenceDataKind,
        context: &HashMap<String, String>,
    ) -> Vec<FormSelectOption> {
        match kind {
            ReferenceDataKind::MySqlCharsets => self
                .get_charsets()
                .into_iter()
                .map(|charset| FormSelectOption {
                    value: charset.name.clone(),
                    label_i18n_key: format!("{} - {}", charset.name, charset.description),
                })
                .collect(),
            ReferenceDataKind::MySqlCollations => {
                let charset = context
                    .get("charset")
                    .map(String::as_str)
                    .unwrap_or("utf8mb4");
                self.get_collations(charset)
                    .into_iter()
                    .map(|collation| FormSelectOption {
                        value: collation.name.clone(),
                        label_i18n_key: if collation.is_default {
                            format!("{} (default)", collation.name)
                        } else {
                            collation.name
                        },
                    })
                    .collect()
            }
            ReferenceDataKind::TableEngines => self
                .engines()
                .into_iter()
                .map(|engine| FormSelectOption {
                    value: engine.clone(),
                    label_i18n_key: engine,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn engines(&self) -> Vec<String> {
        mysql_engine_names()
    }

    fn get_data_types(&self) -> &[(&'static str, &'static str)] {
        MYSQL_DATA_TYPES
    }

    fn parse_column_type(&self, type_str: &str) -> ParsedColumnType {
        let upper = type_str.to_uppercase();
        let is_unsigned = upper.contains("UNSIGNED");
        let is_auto_increment = upper.contains("AUTO_INCREMENT");

        let base_upper = upper.split_whitespace().next().unwrap_or(&upper);
        if base_upper.starts_with("ENUM") || base_upper.starts_with("SET") {
            if let Some(start) = type_str.find('(') {
                if let Some(end) = type_str.rfind(')') {
                    let base_type = type_str[..start].trim().to_string();
                    let enum_values = type_str[start + 1..end].to_string();
                    return ParsedColumnType {
                        base_type,
                        length: None,
                        scale: None,
                        enum_values: Some(enum_values),
                        is_unsigned,
                        is_auto_increment,
                    };
                }
            }
        }

        if let Some(start) = type_str.find('(') {
            if let Some(end) = type_str.find(')') {
                let base_type = type_str[..start].trim().to_string();
                let params = &type_str[start + 1..end];

                if let Some(comma) = params.find(',') {
                    let length = params[..comma].trim().parse().ok();
                    let scale = params[comma + 1..].trim().parse().ok();
                    return ParsedColumnType {
                        base_type,
                        length,
                        scale,
                        enum_values: None,
                        is_unsigned,
                        is_auto_increment,
                    };
                }

                let length = params.trim().parse().ok();
                return ParsedColumnType {
                    base_type,
                    length,
                    scale: None,
                    enum_values: None,
                    is_unsigned,
                    is_auto_increment,
                };
            }
        }

        ParsedColumnType {
            base_type: type_str
                .split_whitespace()
                .next()
                .unwrap_or(type_str)
                .to_string(),
            length: None,
            scale: None,
            enum_values: None,
            is_unsigned,
            is_auto_increment,
        }
    }

    fn is_enum_type(&self, type_name: &str) -> bool {
        let upper = type_name.to_uppercase();
        upper.starts_with("ENUM") || upper.starts_with("SET")
    }

    fn rename_table(&self, _database: &str, old_name: &str, new_name: &str) -> String {
        format!(
            "RENAME TABLE {} TO {}",
            self.quote_identifier(old_name),
            self.quote_identifier(new_name)
        )
    }

    fn build_backup_table_sql(
        &self,
        database: &str,
        _schema: Option<&str>,
        source_table: &str,
        target_table: &str,
    ) -> String {
        let source = format!(
            "{}.{}",
            self.quote_identifier(database),
            self.quote_identifier(source_table)
        );
        let target = format!(
            "{}.{}",
            self.quote_identifier(database),
            self.quote_identifier(target_table)
        );
        format!(
            "CREATE TABLE {} LIKE {};\nINSERT INTO {} SELECT * FROM {};",
            target, source, target, source
        )
    }

    fn build_column_def(&self, col: &ColumnDefinition) -> String {
        let mut def = String::new();
        def.push_str(&self.quote_identifier(&col.name));
        def.push(' ');

        let type_str = self.build_type_string(col);
        def.push_str(&type_str);

        if col.is_unsigned {
            def.push_str(" UNSIGNED");
        }

        if !col.is_nullable {
            def.push_str(" NOT NULL");
        }

        if col.is_auto_increment {
            def.push_str(" AUTO_INCREMENT");
        }

        if let Some(default) = &col.default_value {
            if !default.is_empty() {
                def.push_str(&format!(" DEFAULT {}", default));
            }
        }

        if !col.comment.is_empty() {
            def.push_str(&format!(" COMMENT '{}'", col.comment.replace("'", "''")));
        }

        def
    }

    fn build_create_table_sql(&self, design: &TableDesign) -> String {
        let mut sql = String::new();
        sql.push_str("CREATE TABLE ");
        sql.push_str(&self.quote_identifier(&design.table_name));
        sql.push_str(" (\n");

        let mut definitions: Vec<String> = Vec::new();

        for col in &design.columns {
            definitions.push(format!("  {}", self.build_column_def(col)));
        }

        let pk_columns: Vec<&str> = design
            .columns
            .iter()
            .filter(|c| c.is_primary_key)
            .map(|c| c.name.as_str())
            .collect();
        if !pk_columns.is_empty() {
            let pk_cols: Vec<String> = pk_columns
                .iter()
                .map(|c| self.quote_identifier(c))
                .collect();
            definitions.push(format!("  PRIMARY KEY ({})", pk_cols.join(", ")));
        }

        for idx in &design.indexes {
            if idx.is_primary {
                continue;
            }
            let idx_cols: Vec<String> = idx
                .columns
                .iter()
                .map(|c| self.quote_identifier(c))
                .collect();
            let idx_type = if idx.is_unique {
                "UNIQUE INDEX"
            } else {
                "INDEX"
            };
            definitions.push(format!(
                "  {} {} ({})",
                idx_type,
                self.quote_identifier(&idx.name),
                idx_cols.join(", ")
            ));
        }

        sql.push_str(&definitions.join(",\n"));
        sql.push_str("\n)");

        if let Some(engine) = &design.options.engine {
            sql.push_str(&format!(" ENGINE={}", engine));
        }
        if let Some(charset) = &design.options.charset {
            sql.push_str(&format!(" DEFAULT CHARSET={}", charset));
        }
        if let Some(collation) = &design.options.collation {
            sql.push_str(&format!(" COLLATE={}", collation));
        }
        if !design.options.comment.is_empty() {
            sql.push_str(&format!(
                " COMMENT='{}'",
                design.options.comment.replace("'", "''")
            ));
        }

        sql.push(';');
        sql
    }

    /// MySQL 使用 CHANGE COLUMN 语法进行列重命名，需要完整列定义。
    fn build_column_rename_sql(
        &self,
        table_name: &str,
        old_name: &str,
        new_name: &str,
        new_column: Option<&ColumnDefinition>,
    ) -> String {
        let quoted_table = self.quote_identifier(table_name);
        let quoted_old = self.quote_identifier(old_name);
        if let Some(col) = new_column {
            let col_def = self.build_column_def(col);
            format!(
                "ALTER TABLE {} CHANGE COLUMN {} {};",
                quoted_table, quoted_old, col_def
            )
        } else {
            let quoted_new = self.quote_identifier(new_name);
            format!(
                "ALTER TABLE {} RENAME COLUMN {} TO {};",
                quoted_table, quoted_old, quoted_new
            )
        }
    }

    fn build_alter_table_sql(&self, original: &TableDesign, new: &TableDesign) -> String {
        let mut statements: Vec<String> = Vec::new();
        let table_name = self.quote_identifier(&new.table_name);

        let original_cols: HashMap<&str, &ColumnDefinition> = original
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c))
            .collect();
        let new_cols: HashMap<&str, &ColumnDefinition> =
            new.columns.iter().map(|c| (c.name.as_str(), c)).collect();
        let original_order: HashMap<&str, usize> = original
            .columns
            .iter()
            .enumerate()
            .map(|(idx, col)| (col.name.as_str(), idx))
            .collect();
        let original_existing: Vec<&str> = original
            .columns
            .iter()
            .map(|col| col.name.as_str())
            .collect();
        let new_existing: Vec<&str> = new
            .columns
            .iter()
            .filter(|col| original_cols.contains_key(col.name.as_str()))
            .map(|col| col.name.as_str())
            .collect();
        let order_changed = original_existing != new_existing;
        let new_existing_positions: HashMap<&str, usize> = new_existing
            .iter()
            .enumerate()
            .map(|(idx, name)| (*name, idx))
            .collect();

        if order_changed {
            tracing::warn!(
                target: "table_designer_diag",
                table = %new.table_name,
                ?original_existing,
                ?new_existing,
                "[table_designer_diag][mysql] detected existing-column order change"
            );
        }

        for name in original_cols.keys() {
            if !new_cols.contains_key(name) {
                statements.push(format!(
                    "ALTER TABLE {} DROP COLUMN {};",
                    table_name,
                    self.quote_identifier(name)
                ));
            }
        }

        for (idx, col) in new.columns.iter().enumerate() {
            if let Some(orig_col) = original_cols.get(col.name.as_str()) {
                let changed_fields = Self::column_change_reasons(orig_col, col);

                if !changed_fields.is_empty() {
                    let col_def = self.build_column_def(col);
                    let position = if idx == 0 {
                        " FIRST".to_string()
                    } else {
                        format!(
                            " AFTER {}",
                            self.quote_identifier(&new.columns[idx - 1].name)
                        )
                    };
                    tracing::warn!(
                        target: "table_designer_diag",
                        table = %new.table_name,
                        column = %col.name,
                        ?changed_fields,
                        original = ?orig_col,
                        current = ?col,
                        position = %position,
                        "[table_designer_diag][mysql] generating MODIFY COLUMN because column fields changed"
                    );
                    statements.push(format!(
                        "ALTER TABLE {} MODIFY COLUMN {}{};",
                        table_name, col_def, position
                    ));
                } else if order_changed {
                    let original_idx = original_order.get(col.name.as_str());
                    let new_idx = new_existing_positions.get(col.name.as_str());
                    if let (Some(original_idx), Some(new_idx)) = (original_idx, new_idx) {
                        if original_idx != new_idx {
                            let col_def = self.build_column_def(col);
                            let position = if idx == 0 {
                                " FIRST".to_string()
                            } else {
                                format!(
                                    " AFTER {}",
                                    self.quote_identifier(&new.columns[idx - 1].name)
                                )
                            };
                            tracing::warn!(
                                target: "table_designer_diag",
                                table = %new.table_name,
                                column = %col.name,
                                original_index = *original_idx,
                                new_existing_index = *new_idx,
                                position = %position,
                                "[table_designer_diag][mysql] generating MODIFY COLUMN because existing-column order changed"
                            );
                            statements.push(format!(
                                "ALTER TABLE {} MODIFY COLUMN {}{};",
                                table_name, col_def, position
                            ));
                        }
                    }
                }
            } else {
                let col_def = self.build_column_def(col);
                let position = if idx == 0 {
                    " FIRST".to_string()
                } else {
                    format!(
                        " AFTER {}",
                        self.quote_identifier(&new.columns[idx - 1].name)
                    )
                };

                statements.push(format!(
                    "ALTER TABLE {} ADD COLUMN {}{};",
                    table_name, col_def, position
                ));
            }
        }

        let original_indexes: HashMap<&str, &IndexDefinition> = original
            .indexes
            .iter()
            .map(|i| (i.name.as_str(), i))
            .collect();
        let new_indexes: HashMap<&str, &IndexDefinition> =
            new.indexes.iter().map(|i| (i.name.as_str(), i)).collect();

        for (name, idx) in &original_indexes {
            if !new_indexes.contains_key(name) {
                if idx.is_primary {
                    statements.push(format!("ALTER TABLE {} DROP PRIMARY KEY;", table_name));
                } else {
                    statements.push(format!(
                        "ALTER TABLE {} DROP INDEX {};",
                        table_name,
                        self.quote_identifier(name)
                    ));
                }
            }
        }

        for (name, idx) in &new_indexes {
            if !original_indexes.contains_key(name) {
                let idx_cols: Vec<String> = idx
                    .columns
                    .iter()
                    .map(|c| self.quote_identifier(c))
                    .collect();

                if idx.is_primary {
                    statements.push(format!(
                        "ALTER TABLE {} ADD PRIMARY KEY ({});",
                        table_name,
                        idx_cols.join(", ")
                    ));
                } else {
                    let idx_type = if idx.is_unique {
                        "UNIQUE INDEX"
                    } else {
                        "INDEX"
                    };
                    statements.push(format!(
                        "ALTER TABLE {} ADD {} {} ({});",
                        table_name,
                        idx_type,
                        self.quote_identifier(name),
                        idx_cols.join(", ")
                    ));
                }
            }
        }

        let mut options_changed = false;
        let mut option_parts: Vec<String> = Vec::new();

        if original.options.engine != new.options.engine
            && original.options.engine.is_some()
            && new.options.engine.is_some()
        {
            if let Some(engine) = &new.options.engine {
                option_parts.push(format!("ENGINE={}", engine));
                options_changed = true;
            }
        }

        if original.options.charset != new.options.charset
            && original.options.charset.is_some()
            && new.options.charset.is_some()
        {
            if let Some(charset) = &new.options.charset {
                option_parts.push(format!("DEFAULT CHARSET={}", charset));
                options_changed = true;
            }
        }

        if original.options.collation != new.options.collation
            && original.options.collation.is_some()
            && new.options.collation.is_some()
        {
            if let Some(collation) = &new.options.collation {
                option_parts.push(format!("COLLATE={}", collation));
                options_changed = true;
            }
        }

        if original.options.comment != new.options.comment
            && !original.options.comment.is_empty()
            && !new.options.comment.is_empty()
        {
            option_parts.push(format!(
                "COMMENT='{}'",
                new.options.comment.replace("'", "''")
            ));
            options_changed = true;
        }

        if options_changed && !option_parts.is_empty() {
            statements.push(format!(
                "ALTER TABLE {} {};",
                table_name,
                option_parts.join(" ")
            ));
        }

        if statements.is_empty() {
            "-- No changes detected".to_string()
        } else {
            statements.join("\n")
        }
    }

    async fn import_data_with_progress(
        &self,
        connection: &dyn DbConnection,
        config: &ImportConfig,
        data: &str,
        file_name: &str,
        progress_tx: Option<ImportProgressSender>,
    ) -> Result<ImportResult> {
        crate::plugin::default_import_data_with_progress(
            self,
            connection,
            config,
            data,
            file_name,
            progress_tx,
        )
        .await
    }

    async fn export_data_with_progress(
        &self,
        connection: &dyn DbConnection,
        config: &ExportConfig,
        progress_tx: Option<ExportProgressSender>,
    ) -> Result<ExportResult> {
        crate::plugin::default_export_data_with_progress(self, connection, config, progress_tx)
            .await
    }
}

impl Default for MySqlPlugin {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
