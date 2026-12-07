//! Logging boundary: never accepts database error text for formatting.
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::OnceLock;

/// Process-keyed fingerprint permits correlation without publishing SQL or a stable dictionary hash.
pub(super) fn fingerprint(sql: &str) -> String {
    static HASHER: OnceLock<RandomState> = OnceLock::new();
    format!(
        "{:016x}",
        HASHER.get_or_init(RandomState::new).hash_one(sql)
    )
}

pub(super) fn failure(database: &'static str, error_category: &'static str, sql: Option<&str>) {
    let query_fingerprint = sql.map(fingerprint);
    tracing::error!(
        database,
        error_category,
        query_fingerprint,
        "database operation failed"
    );
}
