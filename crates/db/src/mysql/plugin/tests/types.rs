use super::*;

#[test]
fn parse_mysql_enum_values_simple() {
    let parsed = parse_mysql_enum_values("enum('a','b','c')");
    assert_eq!(Some(["a", "b", "c"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_uppercase_keyword() {
    let parsed = parse_mysql_enum_values("ENUM('Draft','Active')");
    assert_eq!(Some(["Draft", "Active"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_with_escaped_quote() {
    let parsed = parse_mysql_enum_values("enum('a''b','c')");
    assert_eq!(Some(["a'b", "c"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_set() {
    let parsed = parse_mysql_enum_values("set('x','y')");
    assert_eq!(Some(["x", "y"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_non_enum_returns_none() {
    assert_eq!(parse_mysql_enum_values("varchar(10)"), None);
    assert_eq!(parse_mysql_enum_values("int"), None);
    assert_eq!(parse_mysql_enum_values("datetime(6)"), None);
}

#[test]
fn parse_mysql_enum_values_empty_list() {
    let parsed = parse_mysql_enum_values("enum()");
    assert_eq!(Some(Vec::new()), parsed);
}

#[test]
fn parse_mysql_enum_values_with_escapes() {
    let parsed = parse_mysql_enum_values("enum('a\\nb','c')");
    assert_eq!(Some(["a\nb", "c"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_backslash_quote() {
    let parsed = parse_mysql_enum_values("enum('a\\\\b')");
    assert_eq!(Some(["a\\b"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_with_empty_element() {
    let parsed = parse_mysql_enum_values("enum('','a')");
    assert_eq!(Some(["", "a"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_set_multiple() {
    let parsed = parse_mysql_enum_values("set('a','b','c')");
    assert_eq!(Some(["a", "b", "c"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_set_with_comma_in_value() {
    // MySQL 允许 ENUM/SET 值含字面逗号，存储在 COLUMN_TYPE 时仍以引号包裹。
    let parsed = parse_mysql_enum_values("set('a,b','c')");
    assert_eq!(Some(["a,b", "c"].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_set_empty_quoted_only() {
    let parsed = parse_mysql_enum_values("set('')");
    assert_eq!(Some([""].map(String::from).to_vec()), parsed);
}

#[test]
fn parse_mysql_enum_values_leading_whitespace() {
    let parsed = parse_mysql_enum_values("  enum('a','b')");
    assert_eq!(Some(["a", "b"].map(String::from).to_vec()), parsed);
}

fn default_test_column(data_type: &str) -> ColumnInfo {
    ColumnInfo {
        name: "col".to_string(),
        data_type: data_type.to_string(),
        is_nullable: true,
        is_primary_key: false,
        is_generated: false,
        default_value: None,
        comment: None,
        charset: None,
        collation: None,
        enum_values: None,
    }
}

#[test]
fn format_column_default_quotes_enum_literal() {
    let column = default_test_column("enum('api','manual')");
    assert_eq!(format_column_default(&column, "manual"), "'manual'");
}

#[test]
fn format_column_default_quotes_string_and_escapes() {
    let column = default_test_column("varchar(32)");
    assert_eq!(format_column_default(&column, "it's"), "'it''s'");
}

#[test]
fn format_column_default_keeps_numeric() {
    let column = default_test_column("int");
    assert_eq!(format_column_default(&column, "42"), "42");
    let column = default_test_column("decimal(12,2)");
    assert_eq!(format_column_default(&column, "-1.5"), "-1.5");
}

#[test]
fn format_column_default_keeps_expressions() {
    let column = default_test_column("datetime");
    assert_eq!(
        format_column_default(&column, "CURRENT_TIMESTAMP"),
        "CURRENT_TIMESTAMP"
    );
    assert_eq!(format_column_default(&column, "now()"), "now()");
    assert_eq!(format_column_default(&column, "(uuid())"), "(uuid())");
}

#[test]
fn format_column_default_keeps_quoted_and_bit_hex() {
    let column = default_test_column("varchar(8)");
    assert_eq!(format_column_default(&column, "'abc'"), "'abc'");
    let bit = default_test_column("bit(1)");
    assert_eq!(format_column_default(&bit, "b'1'"), "b'1'");
    let hex = default_test_column("binary(2)");
    assert_eq!(format_column_default(&hex, "x'0A'"), "x'0A'");
}
