use super::*;

#[test]
fn test_get_charsets() {
    let plugin = create_plugin();
    let charsets = plugin.get_charsets();

    assert!(!charsets.is_empty());
    assert!(charsets.iter().any(|c| c.name == "utf8mb4"));
    assert!(charsets.iter().any(|c| c.name == "latin1"));
    assert!(charsets.iter().any(|c| c.name == "gbk"));
}

#[test]
fn test_get_collations_utf8mb4() {
    let plugin = create_plugin();
    let collations = plugin.get_collations("utf8mb4");

    assert!(!collations.is_empty());
    assert!(collations.iter().any(|c| c.name == "utf8mb4_general_ci"));
    assert!(collations.iter().any(|c| c.name == "utf8mb4_unicode_ci"));
    assert!(collations.iter().any(|c| c.name == "utf8mb4_bin"));
}

#[test]
fn test_get_collations_utf8mb3_uses_utf8mb3_names() {
    let plugin = create_plugin();
    let collations = plugin.get_collations("utf8mb3");

    assert!(!collations.is_empty());
    assert!(collations.iter().any(|c| c.name == "utf8mb3_general_ci"));
    assert!(collations.iter().all(|c| c.charset == "utf8mb3"));
}

#[test]
fn test_get_collations_latin1() {
    let plugin = create_plugin();
    let collations = plugin.get_collations("latin1");

    assert!(!collations.is_empty());
    assert!(collations.iter().any(|c| c.name == "latin1_swedish_ci"));
}

#[test]
fn test_get_collations_unknown() {
    let plugin = create_plugin();
    let collations = plugin.get_collations("unknown_charset");
    assert!(collations.is_empty());
}

#[test]
fn test_mysql_manifest_exposes_engine_list() {
    let plugin = create_plugin();
    let manifest = plugin.ui_manifest();

    assert_eq!(
        manifest.capabilities.table_engines,
        vec![
            "InnoDB".to_string(),
            "MyISAM".to_string(),
            "MEMORY".to_string(),
            "CSV".to_string(),
            "ARCHIVE".to_string(),
            "BLACKHOLE".to_string(),
            "FEDERATED".to_string(),
        ]
    );
}

#[test]
fn test_mysql_manifest_contains_expected_forms_and_tabs() {
    let plugin = create_plugin();
    let manifest = plugin.ui_manifest();

    assert_eq!(manifest.forms.len(), 3);
    assert_eq!(
        manifest
            .forms
            .iter()
            .map(|form| form.kind)
            .collect::<Vec<_>>(),
        vec![
            DatabaseFormKind::Connection,
            DatabaseFormKind::CreateDatabase,
            DatabaseFormKind::EditDatabase,
        ]
    );

    let Some(connection_form) = manifest
        .forms
        .iter()
        .find(|form| form.kind == DatabaseFormKind::Connection)
    else {
        panic!("missing connection_form")
    };
    assert_eq!(
        connection_form
            .tabs
            .iter()
            .map(|tab| tab.id.as_str())
            .collect::<Vec<_>>(),
        vec!["general", "advanced", "ssl", "ssh", "notes"]
    );

    let Some(ssh_host) = connection_form
        .tabs
        .iter()
        .find(|tab| tab.id == "ssh")
        .and_then(|tab| tab.fields.iter().find(|field| field.id == "ssh_host"))
    else {
        panic!("missing ssh_host")
    };
    assert_eq!(ssh_host.visible_when.len(), 1);
    assert_eq!(ssh_host.visible_when[0].when_field, "ssh_tunnel_enabled");
    assert_eq!(
        ssh_host.visible_when[0].condition,
        FormValueCondition::Equals("true".into())
    );
}

#[test]
fn test_mysql_database_form_uses_reference_data_sources() {
    let plugin = create_plugin();
    let manifest = plugin.ui_manifest();
    let Some(create_form) = manifest
        .forms
        .iter()
        .find(|form| form.kind == DatabaseFormKind::CreateDatabase)
    else {
        panic!("missing create_form")
    };

    let Some(charset) = create_form
        .tabs
        .iter()
        .flat_map(|tab| tab.fields.iter())
        .find(|field| field.id == "charset")
    else {
        panic!("missing charset")
    };
    assert_eq!(
        charset.options_source,
        Some(ReferenceDataKind::MySqlCharsets)
    );

    let Some(collation) = create_form
        .tabs
        .iter()
        .flat_map(|tab| tab.fields.iter())
        .find(|field| field.id == "collation")
    else {
        panic!("missing collation")
    };
    assert_eq!(
        collation.options_source,
        Some(ReferenceDataKind::MySqlCollations)
    );
    assert_eq!(collation.default_when.len(), 1);
    assert_eq!(collation.default_when[0].when_field_changes, "charset");
    assert_eq!(
        collation.default_when[0].via,
        ReferenceDataKind::MySqlCollations
    );
}

#[test]
fn test_mysql_manifest_declares_context_menu_and_toolbar_actions() {
    let plugin = create_plugin();
    let manifest = plugin.ui_manifest();
    let ids = manifest
        .actions
        .actions
        .iter()
        .map(|action| action.id)
        .collect::<Vec<_>>();

    for action_id in [
        DatabaseActionId::RunSqlFile,
        DatabaseActionId::CloseConnection,
        DatabaseActionId::DeleteConnection,
        DatabaseActionId::CreateDatabase,
        DatabaseActionId::EditDatabase,
        DatabaseActionId::DeleteDatabase,
        DatabaseActionId::OpenTableData,
        DatabaseActionId::DesignTable,
        DatabaseActionId::RenameTable,
        DatabaseActionId::CopyTable,
        DatabaseActionId::TruncateTable,
        DatabaseActionId::DeleteTable,
        DatabaseActionId::ImportData,
        DatabaseActionId::ExportData,
        DatabaseActionId::OpenViewData,
        DatabaseActionId::DeleteView,
        DatabaseActionId::CreateNewQuery,
        DatabaseActionId::OpenNamedQuery,
        DatabaseActionId::RenameQuery,
        DatabaseActionId::DeleteQuery,
        DatabaseActionId::DumpSqlStructure,
        DatabaseActionId::DumpSqlData,
        DatabaseActionId::DumpSqlStructureAndData,
    ] {
        assert!(
            ids.contains(&action_id),
            "missing MySQL action descriptor: {:?}",
            action_id
        );
    }
}

// ==================== Data Types Tests ====================

#[test]
fn test_get_data_types() {
    let plugin = create_plugin();
    let types = plugin.get_data_types();

    assert!(!types.is_empty());
    assert!(types.iter().any(|t| t.0 == "INT"));
    assert!(types.iter().any(|t| t.0 == "VARCHAR"));
    assert!(types.iter().any(|t| t.0 == "TEXT"));
    assert!(types.iter().any(|t| t.0 == "DATETIME"));
    assert!(types.iter().any(|t| t.0 == "JSON"));
}

// ==================== Completion Info Tests ====================

#[test]
fn test_get_completion_info() {
    let plugin = create_plugin();
    let info = plugin.get_completion_info();

    assert!(!info.keywords.is_empty());
    assert!(!info.functions.is_empty());
    assert!(!info.operators.is_empty());
    assert!(!info.data_types.is_empty());
    assert!(!info.snippets.is_empty());

    assert!(info.keywords.iter().any(|(k, _)| *k == "AUTO_INCREMENT"));
    assert!(
        info.functions
            .iter()
            .any(|(f, _)| f.starts_with("GROUP_CONCAT"))
    );
    assert!(info.operators.iter().any(|(o, _)| *o == "REGEXP"));
}

// ==================== parse_mysql_enum_values Tests ====================
