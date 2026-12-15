use super::*;

/// build_alter_table_sql_with_renames 传入空设计（无列、无索引）
#[test]
fn test_alter_table_with_renames_empty_designs() {
    let empty = build_design(vec![], vec![]);
    let plugin = PostgresPlugin::new();
    let sql = plugin.build_alter_table_sql_with_renames(&empty, &empty, &[]);
    assert_eq!(sql, "-- No changes detected");
}

/// 重命名 + 修改同一列的类型（重命名列同时改了 data_type）
#[test]
fn test_rename_and_modify_same_column() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let mut renamed_and_modified = build_col("a_new");
    renamed_and_modified.data_type = "BIGINT".to_string();
    let current = build_design(vec![renamed_and_modified, build_col("b")], vec![]);
    let renames = vec![("a".to_string(), "a_new".to_string())];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 应包含重命名
        let has_rename = sql.contains("RENAME COLUMN")
            || sql.contains("CHANGE COLUMN")
            || sql.contains("sp_rename");
        assert!(has_rename, "[{:?}] 应包含重命名 SQL: {sql}", database_type);
        // 对于 MySQL 的 CHANGE COLUMN，类型变更和重命名合为一条
        // 对于其他数据库，类型变更和重命名分别生成
        if database_type == DatabaseType::MySQL {
            // MySQL CHANGE COLUMN 自带完整列定义，包含新类型
            assert!(
                sql.contains("BIGINT"),
                "[MySQL] CHANGE COLUMN 应包含新类型 BIGINT: {sql}"
            );
        } else {
            // 其他数据库应同时包含 RENAME 和 ALTER COLUMN（类型变更）
            assert!(
                sql.contains("BIGINT"),
                "[{:?}] 应包含类型变更 BIGINT: {sql}",
                database_type
            );
        }
    }
}

/// 所有列都被删除后应生成合法 SQL
#[test]
fn test_delete_all_columns() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let current = build_design(vec![], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        // 应生成非空 SQL（而非 no changes）
        assert!(
            !sql.starts_with("-- No changes"),
            "[{:?}] 删除所有列不应返回 no changes: {sql}",
            database_type
        );
    }
}

/// 从零列新增多列
#[test]
fn test_add_multiple_columns_from_empty() {
    let original = build_design(vec![], vec![]);
    let current = build_design(vec![build_col("a"), build_col("b"), build_col("c")], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        let quoted_a = plugin.quote_identifier("a");
        let quoted_b = plugin.quote_identifier("b");
        let quoted_c = plugin.quote_identifier("c");
        assert!(
            sql.contains(&quoted_a) && sql.contains(&quoted_b) && sql.contains(&quoted_c),
            "[{:?}] 应包含所有新增列 a, b, c: {sql}",
            database_type
        );
    }
}

/// 同时新增和删除索引
#[test]
fn test_add_and_drop_index_simultaneously() {
    let mut original = build_design(
        vec![build_col("a"), build_col("b"), build_col("c")],
        vec!["a"],
    );
    original.indexes[0].name = "idx_old".to_string();

    let mut current = build_design(
        vec![build_col("a"), build_col("b"), build_col("c")],
        vec!["b"],
    );
    current.indexes[0].name = "idx_new".to_string();

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        let upper = sql.to_uppercase();
        assert!(
            upper.contains("DROP") && upper.contains("INDEX"),
            "[{:?}] 应包含 DROP INDEX: {sql}",
            database_type
        );
        // 应包含创建新索引（INDEX 关键字出现在创建和删除两处）
        let idx_count = upper.match_indices("INDEX").count();
        assert!(
            idx_count >= 2,
            "[{:?}] INDEX 关键字应至少出现 2 次（增+删）: {sql}",
            database_type
        );
    }
}

/// 添加带完整属性的列（default、comment、nullable）
#[test]
fn test_add_column_with_full_attributes() {
    let original = build_design(vec![build_col("id")], vec![]);
    let new_col = ColumnDefinition {
        name: "email".to_string(),
        data_type: "VARCHAR".to_string(),
        length: Some(255),
        is_nullable: true,
        default_value: Some("''".to_string()),
        comment: "邮箱地址".to_string(),
        ..Default::default()
    };
    let current = build_design(vec![build_col("id"), new_col], vec![]);

    // MySQL 支持 COMMENT 和 DEFAULT
    let plugin = MySqlPlugin::new();
    let sql = plugin.build_alter_table_sql(&original, &current);
    assert!(sql.contains("VARCHAR(255)"), "应包含类型和长度: {sql}");
    assert!(sql.contains("DEFAULT ''"), "应包含 DEFAULT: {sql}");
    assert!(sql.contains("COMMENT '邮箱地址'"), "应包含 COMMENT: {sql}");
}

/// 修改列 default 值
#[test]
fn test_modify_column_default_value() {
    let mut col_orig = build_col("a");
    col_orig.default_value = Some("0".to_string());
    let original = build_design(vec![col_orig], vec![]);

    let mut col_new = build_col("a");
    col_new.default_value = Some("1".to_string());
    let current = build_design(vec![col_new], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        assert!(
            !sql.starts_with("-- No changes"),
            "[{:?}] 修改 DEFAULT 值不应返回 no changes: {sql}",
            database_type
        );
    }
}

#[test]
fn test_column_info_to_definition_preserves_text_metadata() {
    let column = ColumnInfo {
        name: "session_id".to_string(),
        data_type: "varchar(255)".to_string(),
        is_nullable: false,
        is_primary_key: false,
        is_generated: false,
        default_value: None,
        comment: Some("会话ID".to_string()),
        charset: Some("utf8mb4".to_string()),
        collation: Some("utf8mb4_general_ci".to_string()),
        enum_values: None,
    };
    let parsed = MySqlPlugin::new().parse_column_type(&column.data_type);

    let definition = column_info_to_definition(DatabaseType::MySQL, &column, parsed);

    assert_eq!(definition.data_type, "varchar");
    assert_eq!(definition.length, Some(255));
    assert_eq!(definition.comment, "会话ID");
    assert_eq!(definition.charset.as_deref(), Some("utf8mb4"));
    assert_eq!(definition.collation.as_deref(), Some("utf8mb4_general_ci"));
}

#[test]
fn test_column_info_to_definition_preserves_unsigned_and_enum_values() {
    let numeric = ColumnInfo {
        name: "amount".to_string(),
        data_type: "int(11) unsigned".to_string(),
        is_nullable: false,
        is_primary_key: false,
        is_generated: false,
        default_value: Some("0".to_string()),
        comment: None,
        charset: None,
        collation: None,
        enum_values: None,
    };
    let enum_col = ColumnInfo {
        name: "status".to_string(),
        data_type: "enum('todo','done')".to_string(),
        is_nullable: false,
        is_primary_key: false,
        is_generated: false,
        default_value: Some("'todo'".to_string()),
        comment: None,
        charset: Some("utf8mb4".to_string()),
        collation: Some("utf8mb4_bin".to_string()),
        enum_values: None,
    };

    let numeric_definition = column_info_to_definition(
        DatabaseType::MySQL,
        &numeric,
        MySqlPlugin::new().parse_column_type(&numeric.data_type),
    );
    let enum_definition = column_info_to_definition(
        DatabaseType::MySQL,
        &enum_col,
        MySqlPlugin::new().parse_column_type(&enum_col.data_type),
    );

    assert!(numeric_definition.is_unsigned);
    assert_eq!(numeric_definition.length, Some(11));
    assert_eq!(enum_definition.data_type, "enum('todo','done')");
    assert_eq!(enum_definition.collation.as_deref(), Some("utf8mb4_bin"));
}

#[test]
fn test_build_existing_collation_selection_preserves_utf8mb3_collation() {
    let plugin = MySqlPlugin::new();

    let (items, selected_idx) = ColumnsEditor::build_existing_collation_selection(
        Some(&plugin),
        "utf8mb3",
        Some("utf8mb3_general_ci"),
    );

    assert!(
        items
            .iter()
            .any(|item| item.info.name == "utf8mb3_general_ci")
    );
    assert_eq!(items[selected_idx].info.name, "utf8mb3_general_ci");
}

#[test]
fn test_build_existing_collation_selection_preserves_unknown_collation() {
    let plugin = MySqlPlugin::new();

    let (items, selected_idx) = ColumnsEditor::build_existing_collation_selection(
        Some(&plugin),
        "utf8mb4",
        Some("utf8mb4_custom_ci"),
    );

    assert_eq!(items[selected_idx].info.name, "utf8mb4_custom_ci");
    assert_eq!(items[selected_idx].info.charset, "utf8mb4");
}
