use super::*;

fn make_connection(
    id: i64,
    name: &str,
    created_at: i64,
    updated_at: i64,
    sort_order: i64,
) -> StoredConnection {
    StoredConnection {
        id: Some(id),
        name: name.to_string(),
        connection_type: ConnectionType::Database,
        params: String::new(),
        sort_order: Some(sort_order),
        workspace_id: None,
        selected_databases: None,
        remark: None,
        sync_enabled: true,
        cloud_id: None,
        last_synced_at: None,
        created_at: Some(created_at),
        updated_at: Some(updated_at),
        owner_id: None,
    }
}

mod preview;
mod sorting;
