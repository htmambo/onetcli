#[test]
fn column_editor_resize_updates_width_with_bounds() {
    let mut widths = COLUMN_EDITOR_DEFAULT_WIDTHS;

    ColumnsEditor::resize_column_width(&mut widths, COLUMN_NAME_COL, px(260.0));
    assert_eq!(px(260.0), widths[COLUMN_NAME_COL]);

    ColumnsEditor::resize_column_width(&mut widths, COLUMN_NAME_COL, px(8.0));
    assert_eq!(
        COLUMN_EDITOR_MIN_WIDTHS[COLUMN_NAME_COL],
        widths[COLUMN_NAME_COL]
    );

    ColumnsEditor::resize_column_width(&mut widths, COLUMN_NAME_COL, px(900.0));
    assert_eq!(
        COLUMN_EDITOR_MAX_WIDTHS[COLUMN_NAME_COL],
        widths[COLUMN_NAME_COL]
    );
}

#[test]
fn column_editor_resize_ignores_invalid_column_index() {
    let mut widths = COLUMN_EDITOR_DEFAULT_WIDTHS;

    ColumnsEditor::resize_column_width(&mut widths, COLUMN_EDITOR_COLUMN_COUNT, px(260.0));

    assert_eq!(COLUMN_EDITOR_DEFAULT_WIDTHS, widths);
}
use super::*;
use db::{
    mysql::MySqlPlugin, plugin::DatabasePlugin, postgresql::PostgresPlugin, sqlite::SqlitePlugin,
};

fn build_col(name: &str) -> ColumnDefinition {
    ColumnDefinition {
        name: name.to_string(),
        data_type: "INT".to_string(),
        is_nullable: false,
        ..Default::default()
    }
}

fn build_design(columns: Vec<ColumnDefinition>, index_columns: Vec<&str>) -> TableDesign {
    let indexes = if index_columns.is_empty() {
        vec![]
    } else {
        vec![IndexDefinition {
            name: "idx_test".to_string(),
            columns: index_columns
                .into_iter()
                .map(|name| name.to_string())
                .collect(),
            is_unique: false,
            is_primary: false,
            index_type: None,
            comment: String::new(),
        }]
    };

    TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns,
        indexes,
        foreign_keys: vec![],
        options: TableOptions::default(),
    }
}

fn build_plugin(database_type: DatabaseType) -> Box<dyn DatabasePlugin> {
    match database_type {
        DatabaseType::MySQL => Box::new(MySqlPlugin::new()),
        DatabaseType::PostgreSQL => Box::new(PostgresPlugin::new()),
        DatabaseType::SQLite => Box::new(SqlitePlugin::new()),
        DatabaseType::External => Box::new(MySqlPlugin::new()),
    }
}

fn build_delete_and_rename_conflict_case() -> (TableDesign, TableDesign, Vec<(String, String)>) {
    let original = build_design(
        vec![build_col("a"), build_col("b"), build_col("c")],
        vec!["b"],
    );
    let current = build_design(vec![build_col("a"), build_col("c")], vec!["a"]);
    let renames = vec![("b".to_string(), "a".to_string())];
    (original, current, renames)
}

fn assert_contains_rename_sql(sql: &str, database_type: DatabaseType) {
    match database_type {
        DatabaseType::MySQL => {
            assert!(
                sql.contains("CHANGE COLUMN"),
                "MySQL 应使用 CHANGE COLUMN: {sql}"
            );
            assert!(sql.contains("`b`"), "MySQL 重命名 SQL 应包含源列 b: {sql}");
            assert!(
                sql.contains("`a`"),
                "MySQL 重命名 SQL 应包含目标列 a: {sql}"
            );
        }
        DatabaseType::PostgreSQL => {
            assert!(
                sql.contains("RENAME COLUMN \"b\" TO \"a\""),
                "PostgreSQL 应使用 RENAME COLUMN: {sql}"
            );
        }
        DatabaseType::SQLite => {
            assert!(
                sql.contains("RENAME COLUMN \"b\" TO \"a\""),
                "SQLite 应使用 RENAME COLUMN: {sql}"
            );
        }
        _ => {}
    }
}

fn assert_not_drop_source_column(sql: &str, plugin: &dyn DatabasePlugin) {
    let drop_source = format!("DROP COLUMN {}", plugin.quote_identifier("b"));
    assert!(
        !sql.contains(&drop_source),
        "重命名来源列 b 不应被误删，出现 SQL: {drop_source} in {sql}"
    );
}

mod changes;
mod column_options;
mod indexes;
mod preview;
mod rename;
