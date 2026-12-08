use super::*;
use db::TableExportValue;

#[test]
#[allow(clippy::panic_in_result_fn)] // Test assertions fail at the violated invariant.
fn sql_preserves_number_text_and_blob_literals() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("table.sql");
    let mut export = ExportFile::new(&target, ExportFormat::InsertSql, CancellationToken::new())?;
    export.insert_prefix("INSERT INTO items VALUES ".into());
    export.row(
        &[
            TableExportValue::Number("7".into()),
            TableExportValue::Text("7".into()),
            TableExportValue::Binary(vec![0, 0xff]),
            TableExportValue::Null,
        ],
        None,
    )?;
    assert!(export.finish()?);
    assert_eq!(
        std::fs::read_to_string(target)?,
        "INSERT INTO items VALUES (7, '7', X'00ff', NULL);"
    );
    Ok(())
}

#[test]
#[allow(clippy::expect_used)] // Test setup names the failed operation.
fn csv_output_is_committed_only_after_success() {
    let dir = tempfile::tempdir().expect("create export directory");
    let target = dir.path().join("table.csv");
    let cancel = CancellationToken::new();
    let mut export =
        ExportFile::new(&target, ExportFormat::Csv, cancel.clone()).expect("open export");
    export.columns(&["name".into()]).expect("write heading");
    export
        .row(&[db::TableExportValue::Text("a,\"b\"\n".into())], None)
        .expect("write row");
    assert!(!target.exists());
    assert!(export.finish().expect("commit export"));
    assert_eq!(
        std::fs::read_to_string(&target).expect("read csv"),
        "name\n\"a,\"\"b\"\"\n\""
    );

    let failed_target = dir.path().join("failed.csv");
    let mut export =
        ExportFile::new(&failed_target, ExportFormat::Csv, cancel.clone()).expect("open export");
    export.columns(&["name".into()]).expect("write heading");
    export
        .row(&[db::TableExportValue::Text("value".into())], None)
        .expect("write row");
    cancel.cancel();
    assert!(export.finish().is_err());
    assert!(!failed_target.exists());
    assert_eq!(
        std::fs::read_dir(dir.path())
            .expect("list export directory")
            .count(),
        1
    );
}
