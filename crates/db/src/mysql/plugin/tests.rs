use super::*;
use crate::plugin::DatabasePlugin;
use crate::types::{ColumnDefinition, IndexDefinition, TableDesign, TableOptions};
use crate::{DatabaseActionId, DatabaseFormKind, FormValueCondition, ReferenceDataKind};

fn create_plugin() -> MySqlPlugin {
    MySqlPlugin::new()
}

fn cell(value: &str) -> Option<String> {
    Some(value.to_string())
}

fn row(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|value| cell(value)).collect()
}

// ==================== Basic Plugin Info Tests ====================

mod alter_table;
mod columns;
mod database;
mod manifest;
mod types;
