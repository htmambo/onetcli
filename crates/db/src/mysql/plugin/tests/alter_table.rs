use super::*;

#[test]
fn test_build_alter_table_sql_add_column() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![ColumnDefinition::new("id").data_type("INT")],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("email")
                .data_type("VARCHAR")
                .length(100),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert!(sql.contains("ADD COLUMN"));
    assert!(sql.contains("`email`"));
}

#[test]
fn test_build_alter_table_sql_add_column_no_reorder() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("email")
                .data_type("VARCHAR")
                .length(100),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert!(sql.contains("ADD COLUMN"));
    assert!(sql.contains("`email`"));
    assert!(!sql.contains("MODIFY COLUMN `name`"));
}

#[test]
fn test_build_alter_table_sql_drop_column() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("old_column")
                .data_type("VARCHAR")
                .length(50),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![ColumnDefinition::new("id").data_type("INT")],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert!(sql.contains("DROP COLUMN"));
    assert!(sql.contains("`old_column`"));
}

#[test]
fn test_build_alter_table_sql_modify_column() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(100),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert!(sql.contains("MODIFY COLUMN"));
    assert!(sql.contains("`name`"));
    assert!(sql.contains("VARCHAR(100)"));
}

#[test]
fn test_build_alter_table_sql_reorder_columns() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
            ColumnDefinition::new("age").data_type("INT"),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("age").data_type("INT"),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert!(sql.contains("MODIFY COLUMN"));
    assert!(sql.contains("`name`"));
    assert!(sql.contains(" AFTER `id`") || sql.contains(" FIRST"));
}

#[test]
fn test_build_alter_table_sql_reorder_with_modify_column() {
    let plugin = create_plugin();

    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(50),
            ColumnDefinition::new("age").data_type("INT"),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("age").data_type("INT"),
            ColumnDefinition::new("id").data_type("INT"),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(120),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    let modify_count = sql.matches("MODIFY COLUMN `name`").count();
    assert_eq!(modify_count, 1);
    assert!(sql.contains("VARCHAR(120)"));
    assert!(sql.contains(" AFTER `id`") || sql.contains(" FIRST"));
}

#[test]
fn test_build_alter_table_sql_no_changes_with_text_metadata() {
    let plugin = create_plugin();

    let column = ColumnDefinition {
        name: "session_id".to_string(),
        data_type: "varchar".to_string(),
        length: Some(255),
        is_nullable: false,
        comment: "会话ID".to_string(),
        charset: Some("utf8mb4".to_string()),
        collation: Some("utf8mb4_general_ci".to_string()),
        ..Default::default()
    };
    let original = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "task_execution_record".to_string(),
        columns: vec![column.clone()],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };
    let new = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "task_execution_record".to_string(),
        columns: vec![column],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_alter_table_sql(&original, &new);
    assert_eq!(sql, "-- No changes detected");
}

// ==================== Charset & Collation Tests ====================
