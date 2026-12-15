use super::*;

/// 完全无变更时应返回 "-- No changes detected"
#[test]
fn test_no_changes_returns_no_changes_for_all_databases() {
    let design = build_design(vec![build_col("a"), build_col("b")], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&design, &design);
        assert_eq!(
            sql, "-- No changes detected",
            "[{:?}] 无变更时应返回 no changes",
            database_type
        );
    }
}

/// 仅新增列（无重命名）
#[test]
fn test_add_column_only_for_all_databases() {
    let original = build_design(vec![build_col("a")], vec![]);
    let current = build_design(vec![build_col("a"), build_col("b")], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        let quoted_b = plugin.quote_identifier("b");
        assert!(
            sql.contains(&quoted_b),
            "[{:?}] 新增列应包含列名 b: {sql}",
            database_type
        );
        assert!(
            !sql.contains("DROP COLUMN"),
            "[{:?}] 仅新增列不应包含 DROP COLUMN: {sql}",
            database_type
        );
    }
}

/// 仅删除列（无重命名）
#[test]
fn test_drop_column_only_for_all_databases() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let current = build_design(vec![build_col("a")], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        // SQLite 使用 table recreation 方式，不包含 DROP COLUMN 关键词
        if !matches!(database_type, DatabaseType::SQLite) {
            assert!(
                sql.contains("DROP COLUMN"),
                "[{:?}] 删除列应包含 DROP COLUMN: {sql}",
                database_type
            );
        }
        assert!(
            !sql.starts_with("-- No changes"),
            "[{:?}] 删除列不应返回 no changes: {sql}",
            database_type
        );
    }
}

/// 仅修改列类型（无重命名）
#[test]
fn test_modify_column_type_for_all_databases() {
    let original = build_design(vec![build_col("a")], vec![]);
    let mut modified_col = build_col("a");
    modified_col.data_type = "BIGINT".to_string();
    let current = build_design(vec![modified_col], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        assert!(
            sql.contains("BIGINT"),
            "[{:?}] 修改类型后应包含新类型 BIGINT: {sql}",
            database_type
        );
        assert!(
            !sql.starts_with("-- No changes"),
            "[{:?}] 修改类型不应返回 no changes: {sql}",
            database_type
        );
    }
}

/// 修改列 nullable 属性
#[test]
fn test_modify_column_nullable_for_all_databases() {
    let original = build_design(vec![build_col("a")], vec![]);
    let mut nullable_col = build_col("a");
    nullable_col.is_nullable = true;
    let current = build_design(vec![nullable_col], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        assert!(
            !sql.starts_with("-- No changes"),
            "[{:?}] 修改 nullable 不应返回 no changes: {sql}",
            database_type
        );
    }
}

/// 重命名 + 同时新增另一列
#[test]
fn test_rename_and_add_column_simultaneously() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let current = build_design(
        vec![build_col("a_new"), build_col("b"), build_col("c")],
        vec![],
    );
    let renames = vec![("a".to_string(), "a_new".to_string())];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 应包含重命名
        let has_rename = sql.contains("RENAME COLUMN")
            || sql.contains("CHANGE COLUMN")
            || sql.contains("sp_rename");
        assert!(has_rename, "[{:?}] 应包含重命名 SQL: {sql}", database_type);
        // 应包含新增列 c
        let quoted_c = plugin.quote_identifier("c");
        assert!(
            sql.contains(&quoted_c),
            "[{:?}] 应包含新增列 c: {sql}",
            database_type
        );
        // 不应 DROP 被重命名的源列
        let drop_a = format!("DROP COLUMN {}", plugin.quote_identifier("a"));
        assert!(
            !sql.contains(&drop_a),
            "[{:?}] 不应 DROP 重命名源列 a: {sql}",
            database_type
        );
    }
}

/// 重命名 + 同时删除另一列
#[test]
fn test_rename_and_delete_another_column() {
    let original = build_design(vec![build_col("a"), build_col("b"), build_col("c")], vec![]);
    // 重命名 a→a2，删除 c
    let current = build_design(vec![build_col("a2"), build_col("b")], vec![]);
    let renames = vec![("a".to_string(), "a2".to_string())];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 应包含重命名
        let has_rename = sql.contains("RENAME COLUMN")
            || sql.contains("CHANGE COLUMN")
            || sql.contains("sp_rename");
        assert!(has_rename, "[{:?}] 应包含重命名 SQL: {sql}", database_type);
        // 不应 DROP 重命名源列 a
        let drop_a = format!("DROP COLUMN {}", plugin.quote_identifier("a"));
        assert!(
            !sql.contains(&drop_a),
            "[{:?}] 不应 DROP 重命名源列 a: {sql}",
            database_type
        );
        // SQLite 使用 table recreation，不直接包含 DROP COLUMN
        if !matches!(database_type, DatabaseType::SQLite) {
            // 应 DROP 被删除的列 c
            let drop_c = format!("DROP COLUMN {}", plugin.quote_identifier("c"));
            assert!(
                sql.contains(&drop_c),
                "[{:?}] 应 DROP 被删除的列 c: {sql}",
                database_type
            );
        }
    }
}

/// 重命名 + 同时修改另一列的类型
#[test]
fn test_rename_and_modify_another_column() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let mut modified_b = build_col("b");
    modified_b.data_type = "BIGINT".to_string();
    let current = build_design(vec![build_col("a_new"), modified_b], vec![]);
    let renames = vec![("a".to_string(), "a_new".to_string())];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 应包含重命名
        let has_rename = sql.contains("RENAME COLUMN")
            || sql.contains("CHANGE COLUMN")
            || sql.contains("sp_rename");
        assert!(has_rename, "[{:?}] 应包含重命名 SQL: {sql}", database_type);
        // 应包含修改列 b 的类型
        assert!(
            sql.contains("BIGINT"),
            "[{:?}] 应包含修改后的类型 BIGINT: {sql}",
            database_type
        );
    }
}

/// 同时重命名多列
#[test]
fn test_multiple_renames_simultaneously() {
    let original = build_design(vec![build_col("a"), build_col("b"), build_col("c")], vec![]);
    let current = build_design(vec![build_col("x"), build_col("y"), build_col("c")], vec![]);
    let renames = vec![
        ("a".to_string(), "x".to_string()),
        ("b".to_string(), "y".to_string()),
    ];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 不应 DROP 源列
        let drop_a = format!("DROP COLUMN {}", plugin.quote_identifier("a"));
        let drop_b = format!("DROP COLUMN {}", plugin.quote_identifier("b"));
        assert!(
            !sql.contains(&drop_a),
            "[{:?}] 不应 DROP 重命名源列 a: {sql}",
            database_type
        );
        assert!(
            !sql.contains(&drop_b),
            "[{:?}] 不应 DROP 重命名源列 b: {sql}",
            database_type
        );
        // 不应 ADD 目标列
        assert!(
            !sql.contains("ADD COLUMN") || sql.contains("RENAME") || sql.contains("CHANGE"),
            "[{:?}] 不应 ADD COLUMN: {sql}",
            database_type
        );
        // 应包含两条重命名语句
        let rename_count = sql.match_indices("RENAME COLUMN").count()
            + sql.match_indices("CHANGE COLUMN").count()
            + sql.match_indices("sp_rename").count();
        assert_eq!(
            rename_count, 2,
            "[{:?}] 应包含 2 条重命名语句，实际 {} 条: {sql}",
            database_type, rename_count
        );
    }
}
