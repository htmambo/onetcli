use super::*;

#[test]
fn test_preview_refresh_schedule_state_coalesces_requests_in_same_cycle() {
    let mut state = PreviewRefreshScheduleState::default();

    assert!(state.request_refresh(), "第一次请求应当安排一次预览刷新");
    assert!(
        !state.request_refresh(),
        "同一事件周期内的第二次请求不应重复安排刷新"
    );
}

#[test]
fn test_preview_refresh_schedule_state_allows_reschedule_after_finish() {
    let mut state = PreviewRefreshScheduleState::default();

    assert!(state.request_refresh(), "第一次请求应当成功安排刷新");
    state.finish_refresh();
    assert!(
        state.request_refresh(),
        "完成一次刷新后，后续请求应当可以再次安排刷新"
    );
}

#[test]
fn test_contains_destructive_sql_detects_drop_column() {
    let sql = "ALTER TABLE users DROP COLUMN age;";
    assert!(TableDesigner::contains_destructive_sql(sql));
}

#[test]
fn test_contains_destructive_sql_detects_drop_index() {
    let sql = "ALTER TABLE users DROP INDEX idx_users_name;";
    assert!(TableDesigner::contains_destructive_sql(sql));
}

#[test]
fn test_contains_destructive_sql_detects_drop_constraint_and_table() {
    assert!(TableDesigner::contains_destructive_sql(
        "ALTER TABLE users DROP CONSTRAINT users_pk;"
    ));
    assert!(TableDesigner::contains_destructive_sql(
        "DROP TABLE users_backup;"
    ));
}

#[test]
fn test_contains_destructive_sql_ignores_comment_only_drop_keyword() {
    let sql = "-- DROP COLUMN age\nALTER TABLE users ADD COLUMN age INT;";
    assert!(!TableDesigner::contains_destructive_sql(sql));
}

#[test]
fn test_contains_destructive_sql_ignores_non_drop_changes() {
    assert!(!TableDesigner::contains_destructive_sql(
        "ALTER TABLE users ADD COLUMN age INT;"
    ));
    assert!(!TableDesigner::contains_destructive_sql(
        "ALTER TABLE users MODIFY COLUMN age BIGINT;"
    ));
}

#[test]
fn test_contains_destructive_sql_ignores_no_changes_output() {
    assert!(!TableDesigner::contains_destructive_sql(
        "-- No changes detected"
    ));
}

#[test]
fn test_normalize_column_renames_filters_invalid_items() {
    let original = build_design(
        vec![build_col("a"), build_col("b"), build_col("c")],
        vec!["a"],
    );
    let current = build_design(vec![build_col("a"), build_col("c")], vec!["a"]);

    let normalized = TableDesigner::normalize_column_renames(
        &original,
        &current,
        &[
            ("b".to_string(), "a".to_string()),
            ("x".to_string(), "z".to_string()),
            ("b".to_string(), "a2".to_string()),
            ("c".to_string(), "".to_string()),
        ],
    );

    assert_eq!(normalized, vec![("b".to_string(), "a".to_string())]);
}

#[test]
fn test_map_design_for_diff_rewrites_column_and_index_names() {
    let current = build_design(vec![build_col("a"), build_col("c")], vec!["a"]);
    let mapped = db::plugin::map_design_for_diff(&current, &[("b".to_string(), "a".to_string())]);

    let column_names: Vec<&str> = mapped.columns.iter().map(|col| col.name.as_str()).collect();
    assert_eq!(column_names, vec!["b", "c"]);
    assert_eq!(mapped.indexes[0].columns, vec!["b".to_string()]);
}

#[test]
fn test_merge_alter_sql_behaviour() {
    let sql = db::plugin::merge_alter_sql(
        "-- No changes detected".to_string(),
        vec!["ALTER TABLE \"users\" RENAME COLUMN \"b\" TO \"a\";".to_string()],
    );
    assert_eq!(sql, "ALTER TABLE \"users\" RENAME COLUMN \"b\" TO \"a\";");

    let no_change = db::plugin::merge_alter_sql(String::new(), Vec::new());
    assert_eq!(no_change, "-- No changes detected");
}

#[test]
fn test_loaded_column_type_missing_from_picker_is_preserved() {
    let mut data_types = vec!["INT".to_string(), "VARCHAR".to_string()];

    let idx = ColumnsEditor::ensure_loaded_type_option(&mut data_types, "jsonb");

    assert_eq!(idx, 2);
    assert_eq!(data_types, vec!["INT", "VARCHAR", "jsonb"]);
}

#[test]
fn test_primary_indexes_with_database_specific_names_are_not_editable_indexes() {
    let design = build_table_design_from_metadata(
        DatabaseType::PostgreSQL,
        "app".to_string(),
        "users".to_string(),
        &[],
        &[
            IndexInfo {
                name: "users_pkey".to_string(),
                columns: vec!["id".to_string()],
                is_unique: true,
                is_primary: true,
                index_type: Some("btree".to_string()),
            },
            IndexInfo {
                name: "idx_users_email".to_string(),
                columns: vec!["email".to_string()],
                is_unique: true,
                is_primary: false,
                index_type: Some("btree".to_string()),
            },
        ],
        None,
    );

    assert_eq!(design.indexes.len(), 1);
    assert_eq!(design.indexes[0].name, "idx_users_email");
}
