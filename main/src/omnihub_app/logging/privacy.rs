//! Driver logs can contain SQL literals and credentials, regardless of level.
//! The application emits sanitized query metadata under its own targets.
pub(super) fn filter() -> impl tracing_subscriber::Layer<tracing_subscriber::Registry> {
    tracing_subscriber::filter::filter_fn(|metadata| {
        // This global filter also sees log::Record metadata through LogTracer's
        // enabled check. RUST_LOG cannot override this privacy boundary.
        ![
            "tokio_postgres",
            "postgres",
            "postgres_protocol",
            "mysql_async",
            "mysql_common",
            "mysql",
            "rusqlite",
            "sqlx",
            "sqlparser",
        ]
        .iter()
        .any(|root| {
            metadata.target() == *root
                || metadata
                    .target()
                    .strip_prefix(root)
                    .is_some_and(|suffix| suffix.starts_with("::"))
        })
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)] // Test prerequisites and assertions must fail fast.
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn debug_output_omits_driver_sql_from_tracing_and_log_bridge() {
        let output = Capture::default();
        let writer = output.clone();
        let subscriber = tracing_subscriber::registry()
            .with(filter())
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .without_time()
                    .with_writer(move || writer.clone()),
            )
            .with(tracing_subscriber::EnvFilter::new("trace"));
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!(target: "tokio_postgres::prepare", "SELECT tracing-secret");
            tracing::error!(target: "mysql_async::query", "SQL log-secret");
            tracing::debug!(target: "sqlparser::parser", "Parsing sql 'SELECT tracing-parser-secret'");
            let logger = tracing_log::LogTracer::new();
            log::Log::log(
                &logger,
                &log::Record::builder()
                    .args(format_args!("SELECT bridge-secret"))
                    .level(log::Level::Debug)
                    .target("tokio_postgres::prepare")
                    .build(),
            );
            log::Log::log(
                &logger,
                &log::Record::builder()
                    .args(format_args!("Parsing sql 'SELECT bridge-parser-secret'"))
                    .level(log::Level::Debug)
                    .target("sqlparser::parser")
                    .build(),
            );
            tracing::info!(target: "db::query_log", fingerprint = "abc123", "safe query failed");
            tracing::info!(target: "postgres_metrics", "safe independent target");
        });
        let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
        assert!(!text.contains("secret"), "driver SQL leaked: {text}");
        assert!(text.contains("safe query failed"));
        assert!(text.contains("safe independent target"));
    }
}
