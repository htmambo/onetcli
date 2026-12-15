use super::*;

#[test]
fn test_plugin_name() {
    let plugin = create_plugin();
    assert_eq!(plugin.name(), DatabaseType::MySQL);
}

#[test]
fn test_quote_identifier() {
    let plugin = create_plugin();
    assert_eq!(plugin.quote_identifier("table_name"), "`table_name`");
    assert_eq!(plugin.quote_identifier("column"), "`column`");
    assert_eq!(plugin.quote_identifier("col`umn"), "`col``umn`");
}

#[test]
fn test_mysql_foreign_keys_sql_targets_table_metadata() {
    let sql = mysql_foreign_keys_sql("app", "order_items");

    assert!(sql.contains("INFORMATION_SCHEMA.KEY_COLUMN_USAGE"));
    assert!(sql.contains("INFORMATION_SCHEMA.REFERENTIAL_CONSTRAINTS"));
    assert!(sql.contains("k.TABLE_SCHEMA = 'app'"));
    assert!(sql.contains("k.TABLE_NAME = 'order_items'"));
    assert!(sql.contains("k.REFERENCED_TABLE_NAME IS NOT NULL"));
}

#[test]
fn test_parse_mysql_foreign_keys_groups_composite_columns() {
    let foreign_keys = parse_mysql_foreign_keys(vec![
        row(&[
            "fk_order_items_order",
            "tenant_id",
            "orders",
            "tenant_id",
            "CASCADE",
            "RESTRICT",
        ]),
        row(&[
            "fk_order_items_order",
            "order_id",
            "orders",
            "id",
            "CASCADE",
            "RESTRICT",
        ]),
    ]);

    assert_eq!(1, foreign_keys.len());
    assert_eq!("fk_order_items_order", foreign_keys[0].name);
    assert_eq!(
        vec!["tenant_id".to_string(), "order_id".to_string()],
        foreign_keys[0].columns
    );
    assert_eq!("orders", foreign_keys[0].ref_table);
    assert_eq!(
        vec!["tenant_id".to_string(), "id".to_string()],
        foreign_keys[0].ref_columns
    );
    assert_eq!("CASCADE", foreign_keys[0].on_delete);
    assert_eq!("RESTRICT", foreign_keys[0].on_update);
}

#[test]
fn test_mysql_table_triggers_sql_filters_table() {
    let sql = mysql_table_triggers_sql("app", "orders");

    assert!(sql.contains("INFORMATION_SCHEMA.TRIGGERS"));
    assert!(sql.contains("TRIGGER_SCHEMA = 'app'"));
    assert!(sql.contains("EVENT_OBJECT_TABLE = 'orders'"));
    assert!(sql.contains("ACTION_STATEMENT"));
}

#[test]
fn test_parse_mysql_triggers_maps_table_event_timing_and_definition() {
    let triggers = parse_mysql_triggers(vec![row(&[
        "orders_before_insert",
        "orders",
        "INSERT",
        "BEFORE",
        "SET NEW.created_at = NOW()",
    ])]);

    assert_eq!(1, triggers.len());
    assert_eq!("orders_before_insert", triggers[0].name);
    assert_eq!("orders", triggers[0].table_name);
    assert_eq!("INSERT", triggers[0].event);
    assert_eq!("BEFORE", triggers[0].timing);
    assert_eq!(
        Some("SET NEW.created_at = NOW()".to_string()),
        triggers[0].definition
    );
}

// ==================== DDL SQL Generation Tests ====================

#[test]
fn test_drop_database() {
    let plugin = create_plugin();
    let sql = plugin.drop_database("test_db");
    assert!(sql.contains("DROP DATABASE"));
    assert!(sql.contains("`test_db`"));
}

#[test]
fn test_drop_table() {
    let plugin = create_plugin();
    let sql = plugin.drop_table("test_db", None, "users");
    assert!(sql.contains("DROP TABLE"));
    assert!(sql.contains("`test_db`"));
    assert!(sql.contains("`users`"));
}

#[test]
fn test_truncate_table() {
    let plugin = create_plugin();
    let sql = plugin.truncate_table("test_db", "users");
    assert!(sql.contains("TRUNCATE TABLE"));
    assert!(sql.contains("`users`"));
}

#[test]
fn test_rename_table() {
    let plugin = create_plugin();
    let sql = plugin.rename_table("test_db", "old_name", "new_name");
    assert!(sql.contains("RENAME TABLE"));
    assert!(sql.contains("`old_name`"));
    assert!(sql.contains("`new_name`"));
}

#[test]
fn test_build_backup_table_sql() {
    let plugin = create_plugin();
    let sql = plugin.build_backup_table_sql("test_db", None, "orders", "orders_bak");
    assert!(sql.contains("CREATE TABLE `test_db`.`orders_bak` LIKE `test_db`.`orders`;"));
    assert!(sql.contains("INSERT INTO `test_db`.`orders_bak` SELECT * FROM `test_db`.`orders`;"));
}

#[test]
fn test_drop_view() {
    let plugin = create_plugin();
    let sql = plugin.drop_view("test_db", "my_view");
    assert!(sql.contains("DROP VIEW"));
    assert!(sql.contains("`my_view`"));
}

// ==================== Database Operations Tests ====================

#[test]
fn test_build_create_database_sql() {
    let plugin = create_plugin();
    let mut field_values = HashMap::new();
    field_values.insert("charset".to_string(), "utf8mb4".to_string());
    field_values.insert("collation".to_string(), "utf8mb4_unicode_ci".to_string());

    let request = crate::plugin::DatabaseOperationRequest {
        database_name: "new_db".to_string(),
        field_values,
    };

    let sql = plugin.build_create_database_sql(&request);
    assert!(sql.contains("CREATE DATABASE"));
    assert!(sql.contains("`new_db`"));
    assert!(sql.contains("utf8mb4"));
    assert!(sql.contains("utf8mb4_unicode_ci"));
}

#[test]
fn test_build_create_database_sql_escapes_identifier() {
    let plugin = create_plugin();
    let mut field_values = HashMap::new();
    field_values.insert("charset".to_string(), "utf8mb4".to_string());
    field_values.insert("collation".to_string(), "utf8mb4_general_ci".to_string());

    let request = crate::plugin::DatabaseOperationRequest {
        database_name: "new`db".to_string(),
        field_values,
    };

    let sql = plugin.build_create_database_sql(&request);
    assert!(sql.contains("CREATE DATABASE"));
    assert!(sql.contains("`new``db`"));
}

#[test]
fn test_build_modify_database_sql() {
    let plugin = create_plugin();
    let mut field_values = HashMap::new();
    field_values.insert("charset".to_string(), "utf8mb4".to_string());
    field_values.insert("collation".to_string(), "utf8mb4_bin".to_string());

    let request = crate::plugin::DatabaseOperationRequest {
        database_name: "my_db".to_string(),
        field_values,
    };

    let sql = plugin.build_modify_database_sql(&request);
    assert!(sql.contains("ALTER DATABASE"));
    assert!(sql.contains("`my_db`"));
    assert!(sql.contains("utf8mb4_bin"));
}

#[test]
fn test_build_drop_database_sql() {
    let plugin = create_plugin();
    let sql = plugin.build_drop_database_sql("old_db");
    assert_eq!(sql, "DROP DATABASE `old_db`;");
}

#[test]
fn test_build_drop_database_sql_escapes_identifier() {
    let plugin = create_plugin();
    let sql = plugin.build_drop_database_sql("old`db");
    assert_eq!(sql, "DROP DATABASE `old``db`;");
}

// ==================== Column Definition Tests ====================
