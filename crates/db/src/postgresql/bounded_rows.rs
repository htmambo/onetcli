use smol::stream::{Stream, StreamExt};

/// Drain the stream to observe all errors, converting and retaining only the
/// requested result window. This bounds materialized rows, not server execution.
pub(super) async fn collect_rows<S, T, U, E>(
    stream: S,
    max_rows: Option<usize>,
    mut convert: impl FnMut(T) -> U,
) -> Result<(Vec<U>, bool), E>
where
    S: Stream<Item = Result<T, E>>,
{
    let mut stream = std::pin::pin!(stream);
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(row) = stream.next().await {
        let row = row?;
        if max_rows.is_some_and(|limit| rows.len() >= limit) {
            truncated = true;
            continue;
        }
        rows.push(convert(row));
    }
    Ok((rows, truncated))
}

#[cfg(test)]
// Test setup and assertions must fail fast when their prerequisites are violated.
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn bounded_stream_drains_all_rows_but_converts_only_the_limit() {
        let reads = Cell::new(0);
        let converted = Cell::new(0);
        let input = smol::stream::iter((0..1000).map(|row| {
            reads.set(reads.get() + 1);
            Ok::<_, &str>(row)
        }));
        let (rows, truncated) = smol::block_on(collect_rows(input, Some(3), |row| {
            converted.set(converted.get() + 1);
            row
        }))
        .unwrap();
        assert_eq!(rows, vec![0, 1, 2]);
        assert!(truncated);
        assert_eq!(reads.get(), 1000);
        assert_eq!(converted.get(), 3);
    }

    #[test]
    fn exact_limit_zero_and_export_keep_distinct_semantics() {
        for (count, limit, expected, truncated) in [
            (3, Some(3), 3, false),
            (1, Some(0), 0, true),
            (0, Some(0), 0, false),
            (9, None, 9, false),
        ] {
            let input = smol::stream::iter((0..count).map(Ok::<_, &str>));
            let result = smol::block_on(collect_rows(input, limit, |row| row)).unwrap();
            assert_eq!(result.0.len(), expected);
            assert_eq!(result.1, truncated);
        }
    }

    #[test]
    fn stream_error_is_returned_before_the_limit() {
        let input = smol::stream::iter([Ok(1), Err("cancelled")]);
        assert_eq!(
            smol::block_on(collect_rows(input, Some(2), |row| row)),
            Err("cancelled")
        );
    }

    #[test]
    fn stream_error_after_truncation_is_returned_without_extra_conversion() {
        for limit in [0, 2] {
            let converted = Cell::new(0);
            let input = smol::stream::iter([Ok(0), Ok(1), Ok(2), Ok(3), Err("late server error")]);
            let result = smol::block_on(collect_rows(input, Some(limit), |row| {
                converted.set(converted.get() + 1);
                row
            }));
            assert_eq!(result, Err("late server error"), "limit={limit}");
            assert_eq!(converted.get(), limit, "limit={limit}");
        }
    }
}
