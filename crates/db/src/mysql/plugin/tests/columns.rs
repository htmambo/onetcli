use super::*;

#[test]
fn test_build_column_def_simple() {
    let plugin = create_plugin();
    let col = ColumnDefinition::new("id")
        .data_type("INT")
        .nullable(false)
        .primary_key(true)
        .auto_increment(true);

    let def = plugin.build_column_def(&col);
    assert!(def.contains("`id`"));
    assert!(def.contains("INT"));
    assert!(def.contains("NOT NULL"));
    assert!(def.contains("AUTO_INCREMENT"));
}

#[test]
fn test_build_column_def_with_length() {
    let plugin = create_plugin();
    let col = ColumnDefinition::new("name")
        .data_type("VARCHAR")
        .length(255)
        .nullable(true);

    let def = plugin.build_column_def(&col);
    assert!(def.contains("`name`"));
    assert!(def.contains("VARCHAR(255)"));
    assert!(!def.contains("NOT NULL"));
}

#[test]
fn test_build_column_def_with_default() {
    let plugin = create_plugin();
    let mut col = ColumnDefinition::new("status")
        .data_type("INT")
        .default_value("0");
    col.is_nullable = false;

    let def = plugin.build_column_def(&col);
    assert!(def.contains("DEFAULT 0"));
    assert!(def.contains("NOT NULL"));
}

#[test]
fn test_build_column_def_with_comment() {
    let plugin = create_plugin();
    let col = ColumnDefinition::new("email")
        .data_type("VARCHAR")
        .length(100)
        .comment("User email address");

    let def = plugin.build_column_def(&col);
    assert!(def.contains("COMMENT 'User email address'"));
}

#[test]
fn test_build_column_def_unsigned() {
    let plugin = create_plugin();
    let mut col = ColumnDefinition::new("age").data_type("INT");
    col.is_unsigned = true;
    col.is_nullable = false;

    let def = plugin.build_column_def(&col);
    assert!(def.contains("UNSIGNED"));
}

#[test]
fn test_build_column_def_decimal() {
    let plugin = create_plugin();
    let mut col = ColumnDefinition::new("price").data_type("DECIMAL");
    col.length = Some(10);

    let def = plugin.build_column_def(&col);
    assert!(def.contains("DECIMAL(10)"));
}

// ==================== CREATE TABLE Tests ====================

#[test]
fn test_build_create_table_sql_simple() {
    let plugin = create_plugin();
    let design = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "users".to_string(),
        columns: vec![
            ColumnDefinition::new("id")
                .data_type("INT")
                .nullable(false)
                .primary_key(true)
                .auto_increment(true),
            ColumnDefinition::new("name")
                .data_type("VARCHAR")
                .length(100),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_create_table_sql(&design);
    assert!(sql.contains("CREATE TABLE `users`"));
    assert!(sql.contains("`id`"));
    assert!(sql.contains("INT"));
    assert!(sql.contains("AUTO_INCREMENT"));
    assert!(sql.contains("`name`"));
    assert!(sql.contains("VARCHAR(100)"));
    assert!(sql.contains("PRIMARY KEY"));
}

#[test]
fn test_build_create_table_sql_with_options() {
    let plugin = create_plugin();
    let design = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "products".to_string(),
        columns: vec![
            ColumnDefinition::new("id")
                .data_type("INT")
                .nullable(false)
                .primary_key(true),
        ],
        indexes: vec![],
        foreign_keys: vec![],
        options: TableOptions {
            engine: Some("InnoDB".to_string()),
            charset: Some("utf8mb4".to_string()),
            collation: Some("utf8mb4_unicode_ci".to_string()),
            comment: "Product table".to_string(),
            auto_increment: None,
        },
    };

    let sql = plugin.build_create_table_sql(&design);
    assert!(sql.contains("ENGINE=InnoDB"));
    assert!(sql.contains("DEFAULT CHARSET=utf8mb4"));
    assert!(sql.contains("COLLATE=utf8mb4_unicode_ci"));
    assert!(sql.contains("COMMENT='Product table'"));
}

#[test]
fn test_build_create_table_sql_with_indexes() {
    let plugin = create_plugin();
    let design = TableDesign {
        database_name: "test_db".to_string(),
        table_name: "orders".to_string(),
        columns: vec![
            ColumnDefinition::new("id")
                .data_type("INT")
                .nullable(false)
                .primary_key(true),
            ColumnDefinition::new("user_id")
                .data_type("INT")
                .nullable(false),
            ColumnDefinition::new("email")
                .data_type("VARCHAR")
                .length(100),
        ],
        indexes: vec![
            IndexDefinition::new("idx_user_id")
                .columns(vec!["user_id".to_string()])
                .unique(false),
            IndexDefinition::new("idx_email")
                .columns(vec!["email".to_string()])
                .unique(true),
        ],
        foreign_keys: vec![],
        options: TableOptions::default(),
    };

    let sql = plugin.build_create_table_sql(&design);
    assert!(sql.contains("INDEX `idx_user_id`"));
    assert!(sql.contains("UNIQUE INDEX `idx_email`"));
}

// ==================== ALTER TABLE Tests ====================
