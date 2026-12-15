use super::*;

/// 重命名的列同时也是索引列
#[test]
fn test_rename_column_in_index() {
    let original = build_design(
        vec![build_col("a"), build_col("b"), build_col("c")],
        vec!["b"],
    );
    // 重命名索引列 b→b2，索引也应指向 b2
    let mut current = build_design(
        vec![build_col("a"), build_col("b2"), build_col("c")],
        vec!["b2"],
    );
    current.indexes[0].name = "idx_test".to_string();
    let renames = vec![("b".to_string(), "b2".to_string())];

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql_with_renames(&original, &current, &renames);
        // 应包含重命名语句
        let has_rename = sql.contains("RENAME COLUMN")
            || sql.contains("CHANGE COLUMN")
            || sql.contains("sp_rename");
        assert!(has_rename, "[{:?}] 应包含重命名 SQL: {sql}", database_type);
        // 不应误删再重建索引（因为 map_design_for_diff 会将 b2 映射回 b）
        assert!(
            !sql.contains("DROP INDEX"),
            "[{:?}] 重命名索引列不应删除索引: {sql}",
            database_type
        );
    }
}

/// 新增索引（无列重命名）
#[test]
fn test_add_index_for_all_databases() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let current = build_design(vec![build_col("a"), build_col("b")], vec!["a"]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        // 应包含 INDEX 相关关键字
        assert!(
            sql.to_uppercase().contains("INDEX"),
            "[{:?}] 新增索引应包含 INDEX 关键字: {sql}",
            database_type
        );
    }
}

/// 删除索引（无列重命名）
#[test]
fn test_drop_index_for_all_databases() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec!["a"]);
    let current = build_design(vec![build_col("a"), build_col("b")], vec![]);

    for database_type in DatabaseType::all().iter().copied() {
        let plugin = build_plugin(database_type);
        let sql = plugin.build_alter_table_sql(&original, &current);
        assert!(
            sql.to_uppercase().contains("DROP") && sql.to_uppercase().contains("INDEX"),
            "[{:?}] 删除索引应包含 DROP INDEX: {sql}",
            database_type
        );
    }
}

/// map_design_for_diff 支持多列重命名
#[test]
fn test_map_design_for_diff_multiple_renames() {
    let current = build_design(
        vec![build_col("x"), build_col("y"), build_col("z")],
        vec!["x", "y"],
    );
    let renames = vec![
        ("a".to_string(), "x".to_string()),
        ("b".to_string(), "y".to_string()),
    ];
    let mapped = db::plugin::map_design_for_diff(&current, &renames);
    let names: Vec<&str> = mapped.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b", "z"]);
    // 索引列也应被回退
    assert_eq!(
        mapped.indexes[0].columns,
        vec!["a".to_string(), "b".to_string()]
    );
}

/// map_design_for_diff 当列名不匹配时不做任何修改
#[test]
fn test_map_design_for_diff_no_matching_column() {
    let current = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let renames = vec![("x".to_string(), "y".to_string())];
    let mapped = db::plugin::map_design_for_diff(&current, &renames);
    let names: Vec<&str> = mapped.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b"]);
}

/// map_design_for_diff 传空重命名列表时返回原样
#[test]
fn test_map_design_for_diff_empty_renames() {
    let current = build_design(vec![build_col("a"), build_col("b")], vec!["a"]);
    let mapped = db::plugin::map_design_for_diff(&current, &[]);
    let names: Vec<&str> = mapped.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["a", "b"]);
    assert_eq!(mapped.indexes[0].columns, vec!["a".to_string()]);
}

/// merge_alter_sql 同时有 base SQL 和 rename 语句时两者都保留
#[test]
fn test_merge_alter_sql_combines_base_and_renames() {
    let base = "ALTER TABLE \"users\" ADD COLUMN \"c\" INT NOT NULL;".to_string();
    let renames = vec![
        "ALTER TABLE \"users\" RENAME COLUMN \"a\" TO \"x\";".to_string(),
        "ALTER TABLE \"users\" RENAME COLUMN \"b\" TO \"y\";".to_string(),
    ];
    let result = db::plugin::merge_alter_sql(base.clone(), renames);
    assert!(result.contains(&base), "应包含 base SQL");
    assert!(
        result.contains("RENAME COLUMN \"a\" TO \"x\""),
        "应包含第一条 rename"
    );
    assert!(
        result.contains("RENAME COLUMN \"b\" TO \"y\""),
        "应包含第二条 rename"
    );
    // 各语句用换行分隔
    assert_eq!(result.lines().count(), 3, "应有 3 行 SQL 语句");
}

/// merge_alter_sql base 为空字符串时只保留 rename 语句
#[test]
fn test_merge_alter_sql_empty_base_with_renames() {
    let renames = vec!["ALTER TABLE t RENAME COLUMN a TO b;".to_string()];
    let result = db::plugin::merge_alter_sql(String::new(), renames);
    assert_eq!(result, "ALTER TABLE t RENAME COLUMN a TO b;");
}

/// merge_alter_sql base 为纯空白时跳过 base
#[test]
fn test_merge_alter_sql_whitespace_base() {
    let renames = vec!["RENAME SQL;".to_string()];
    let result = db::plugin::merge_alter_sql("   \n  ".to_string(), renames);
    assert_eq!(result, "RENAME SQL;");
}

/// normalize_column_renames 过滤自身重命名（old == new）
#[test]
fn test_normalize_column_renames_filters_self_renames() {
    let original = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let current = build_design(vec![build_col("a"), build_col("b")], vec![]);
    let normalized = TableDesigner::normalize_column_renames(
        &original,
        &current,
        &[("a".to_string(), "a".to_string())],
    );
    assert!(normalized.is_empty(), "old == new 的重命名应被过滤");
}

/// normalize_column_renames 去重：同一旧列名只保留第一次出现
#[test]
fn test_normalize_column_renames_dedup_old_name() {
    let original = build_design(vec![build_col("a"), build_col("b"), build_col("c")], vec![]);
    let current = build_design(vec![build_col("x"), build_col("y"), build_col("c")], vec![]);
    let normalized = TableDesigner::normalize_column_renames(
        &original,
        &current,
        &[
            ("a".to_string(), "x".to_string()),
            ("a".to_string(), "y".to_string()), // 重复旧列名
        ],
    );
    assert_eq!(
        normalized,
        vec![("a".to_string(), "x".to_string())],
        "同一旧列名只保留第一次"
    );
}

/// normalize_column_renames 去重：同一新列名只保留第一次出现
#[test]
fn test_normalize_column_renames_dedup_new_name() {
    let original = build_design(vec![build_col("a"), build_col("b"), build_col("c")], vec![]);
    let current = build_design(vec![build_col("x"), build_col("b"), build_col("c")], vec![]);
    let normalized = TableDesigner::normalize_column_renames(
        &original,
        &current,
        &[
            ("a".to_string(), "x".to_string()),
            ("b".to_string(), "x".to_string()), // 重复新列名
        ],
    );
    assert_eq!(
        normalized,
        vec![("a".to_string(), "x".to_string())],
        "同一新列名只保留第一次"
    );
}

/// MySQL build_column_rename_sql 无列定义时回退为 RENAME COLUMN
#[test]
fn test_mysql_rename_sql_fallback_without_column_def() {
    let plugin = MySqlPlugin::new();
    let sql = plugin.build_column_rename_sql("users", "old_col", "new_col", None);
    assert!(
        sql.contains("RENAME COLUMN"),
        "MySQL 无列定义时应回退为 RENAME COLUMN: {sql}"
    );
    assert!(
        !sql.contains("CHANGE COLUMN"),
        "MySQL 无列定义时不应使用 CHANGE COLUMN: {sql}"
    );
}

/// MySQL CHANGE COLUMN 保留 default 值和 comment
#[test]
fn test_mysql_change_column_preserves_default_and_comment() {
    let plugin = MySqlPlugin::new();
    let col = ColumnDefinition {
        name: "new_name".to_string(),
        data_type: "VARCHAR".to_string(),
        length: Some(100),
        is_nullable: true,
        default_value: Some("'hello'".to_string()),
        comment: "用户名字段".to_string(),
        ..Default::default()
    };
    let sql = plugin.build_column_rename_sql("users", "old_name", "new_name", Some(&col));
    assert!(sql.contains("CHANGE COLUMN"), "应使用 CHANGE COLUMN: {sql}");
    assert!(sql.contains("DEFAULT 'hello'"), "应保留 DEFAULT 值: {sql}");
    assert!(
        sql.contains("COMMENT '用户名字段'"),
        "应保留 COMMENT: {sql}"
    );
}

/// MySQL CHANGE COLUMN 保留 auto_increment
#[test]
fn test_mysql_change_column_preserves_auto_increment() {
    let plugin = MySqlPlugin::new();
    let col = ColumnDefinition {
        name: "id".to_string(),
        data_type: "INT".to_string(),
        is_nullable: false,
        is_auto_increment: true,
        ..Default::default()
    };
    let sql = plugin.build_column_rename_sql("users", "old_id", "id", Some(&col));
    assert!(
        sql.contains("AUTO_INCREMENT"),
        "应保留 AUTO_INCREMENT: {sql}"
    );
}
