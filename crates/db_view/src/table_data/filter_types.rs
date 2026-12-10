//! 数据筛选构建器类型定义与 SQL 生成器

use db::ColumnInfo;
use one_core::storage::DatabaseType;
use one_ui::edit_table::ColumnSort;
use tracing;

/// 标识符引用风格（WHERE/ORDER BY 中列名加引号，防注入与关键字冲突）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IdentifierQuote {
    /// 双引号（PostgreSQL / SQLite / 标准 SQL）
    #[default]
    Double,
    /// 反引号（MySQL）
    Backtick,
}

impl IdentifierQuote {
    /// 按数据库类型选择引用风格（MySQL 反引号，其余双引号）
    pub fn from_database_type(db_type: DatabaseType) -> Self {
        match db_type {
            DatabaseType::MySQL => Self::Backtick,
            _ => Self::Double,
        }
    }

    /// 给标识符加引号，内嵌引号字符按 SQL 规则双写转义
    pub fn quote(&self, identifier: &str) -> String {
        match self {
            Self::Double => format!("\"{}\"", identifier.replace('"', "\"\"")),
            Self::Backtick => format!("`{}`", identifier.replace('`', "``")),
        }
    }
}

/// 操作符分组类别
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatorCategory {
    /// 比较运算：等于、不等于
    Comparison,
    /// 数值范围：大于、小于、BETWEEN
    Range,
    /// 模式匹配：LIKE、NOT LIKE
    Pattern,
    /// 列表运算：IN、NOT IN
    List,
    /// 空值判断：IS NULL、IS NOT NULL
    Null,
}

impl OperatorCategory {
    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::Comparison => "Filter.category_comparison",
            Self::Range => "Filter.category_range",
            Self::Pattern => "Filter.category_pattern",
            Self::List => "Filter.category_list",
            Self::Null => "Filter.category_null",
        }
    }
}

/// 筛选操作符
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterOperator {
    Equal,
    NotEqual,
    GreaterThan,
    LessThan,
    GreaterOrEqual,
    LessOrEqual,
    Like,
    NotLike,
    In,
    NotIn,
    IsNull,
    IsNotNull,
    Between,
}

impl FilterOperator {
    /// 转换为 SQL 操作符字符串
    pub fn to_sql(&self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::NotEqual => "!=",
            Self::GreaterThan => ">",
            Self::LessThan => "<",
            Self::GreaterOrEqual => ">=",
            Self::LessOrEqual => "<=",
            Self::Like => "LIKE",
            Self::NotLike => "NOT LIKE",
            Self::In => "IN",
            Self::NotIn => "NOT IN",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
            Self::Between => "BETWEEN",
        }
    }

    /// 操作符是否需要值输入
    pub fn needs_value(&self) -> bool {
        !matches!(self, Self::IsNull | Self::IsNotNull)
    }

    /// 操作符是否需要两个值（BETWEEN）
    pub fn needs_two_values(&self) -> bool {
        matches!(self, Self::Between)
    }

    /// 操作符是否需要列表值（IN / NOT IN）
    pub fn needs_list_value(&self) -> bool {
        matches!(self, Self::In | Self::NotIn)
    }

    /// 获取操作符显示标签
    pub fn label(&self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::NotEqual => "!=",
            Self::GreaterThan => ">",
            Self::LessThan => "<",
            Self::GreaterOrEqual => ">=",
            Self::LessOrEqual => "<=",
            Self::Like => "LIKE",
            Self::NotLike => "NOT LIKE",
            Self::In => "IN",
            Self::NotIn => "NOT IN",
            Self::IsNull => "IS NULL",
            Self::IsNotNull => "IS NOT NULL",
            Self::Between => "BETWEEN",
        }
    }

    /// 获取操作符分组类别
    pub fn category(&self) -> OperatorCategory {
        match self {
            Self::Equal | Self::NotEqual => OperatorCategory::Comparison,
            Self::GreaterThan
            | Self::LessThan
            | Self::GreaterOrEqual
            | Self::LessOrEqual
            | Self::Between => OperatorCategory::Range,
            Self::Like | Self::NotLike => OperatorCategory::Pattern,
            Self::In | Self::NotIn => OperatorCategory::List,
            Self::IsNull | Self::IsNotNull => OperatorCategory::Null,
        }
    }

    /// 获取操作符说明的翻译键名
    pub fn description_key(&self) -> &'static str {
        match self {
            Self::Equal => "Filter.operator_equal",
            Self::NotEqual => "Filter.operator_not_equal",
            Self::GreaterThan => "Filter.operator_greater_than",
            Self::LessThan => "Filter.operator_less_than",
            Self::GreaterOrEqual => "Filter.operator_greater_or_equal",
            Self::LessOrEqual => "Filter.operator_less_or_equal",
            Self::Like => "Filter.operator_like",
            Self::NotLike => "Filter.operator_not_like",
            Self::In => "Filter.operator_in",
            Self::NotIn => "Filter.operator_not_in",
            Self::IsNull => "Filter.operator_is_null",
            Self::IsNotNull => "Filter.operator_is_not_null",
            Self::Between => "Filter.operator_between",
        }
    }
}

/// 筛选条件的值
#[derive(Debug, Clone)]
pub enum FilterValue {
    /// 单个值（用于 =, !=, >, < 等）
    Single(String),
    /// 列表值（用于 IN, NOT IN），逗号分隔
    List(String),
    /// 范围值（用于 BETWEEN），两个值用 AND 分隔
    Range { start: String, end: String },
}

impl Default for FilterValue {
    fn default() -> Self {
        Self::Single(String::new())
    }
}

impl FilterValue {
    /// 缺少字段元数据时，按完整字面量推断类型。
    #[cfg(test)]
    pub fn to_sql(&self, _operator: FilterOperator) -> String {
        self.to_sql_for_type(None)
    }

    fn to_sql_for_type(&self, data_type: Option<&str>) -> String {
        let quote_values = data_type.is_some_and(|dt| {
            // 只看类型名，不能把 ENUM 可选值中的 INT 等字样误判为数值类型。
            let base = dt
                .trim()
                .split(|c: char| c == '(' || c.is_whitespace())
                .next()
                .unwrap_or_default();
            !matches!(
                db::FieldType::from_db_type(base),
                db::FieldType::Integer | db::FieldType::Decimal | db::FieldType::Boolean
            )
        });
        let literal = |value: &str| {
            let value = value.trim();
            if value.eq_ignore_ascii_case("NULL") {
                "NULL".to_string()
            } else if !quote_values
                && (is_numeric_literal(value)
                    || value.eq_ignore_ascii_case("TRUE")
                    || value.eq_ignore_ascii_case("FALSE"))
            {
                value.to_string()
            } else {
                format!("'{}'", escape_sql_string(value))
            }
        };
        match self {
            FilterValue::Single(v) => literal(v),
            FilterValue::List(items) => {
                if items.is_empty() {
                    return "()".to_string();
                }
                let items: Vec<String> = items.split(',').map(literal).collect();
                format!("({})", items.join(", "))
            }
            FilterValue::Range { start, end } => {
                format!("{} AND {}", literal(start), literal(end))
            }
        }
    }
}

/// 仅完整、有限的数值允许直接进入 SQL，不能按首字符推断。
fn is_numeric_literal(value: &str) -> bool {
    value.parse::<f64>().is_ok_and(|number| number.is_finite())
}

/// 转义 SQL 字符串中的单引号
fn escape_sql_string(s: &str) -> String {
    s.replace('\'', "''")
}

/// 排序方向
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    pub fn to_sql(&self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// 排序条件
#[derive(Debug, Clone)]
pub struct SortCondition {
    pub column: String,
    pub direction: SortDirection,
}

impl SortCondition {
    pub fn new(column: String, direction: SortDirection) -> Self {
        Self { column, direction }
    }

    pub fn to_sql(&self, quote: IdentifierQuote) -> String {
        format!("{} {}", quote.quote(&self.column), self.direction.to_sql())
    }
}

/// 筛选条件项（叶子节点）
#[derive(Debug, Clone)]
pub struct ConditionItem {
    pub column: String,
    /// 原始字段类型；缺少 schema 时才退回字面量推断。
    pub data_type: Option<String>,
    pub operator: FilterOperator,
    pub value: FilterValue,
    pub enabled: bool,
    /// 连接到此条件的逻辑操作符（仅用于 SQL 生成，视觉显示由 UI 层处理）
    pub logic_operator: LogicOperator,
}

#[cfg(test)]
impl ConditionItem {
    /// 转换为 SQL WHERE 片段（无前导逻辑操作符）
    pub fn to_sql(&self, quote: IdentifierQuote) -> Option<String> {
        condition_sql_fragment(self, quote)
    }
}

fn condition_sql_fragment(condition: &ConditionItem, quote: IdentifierQuote) -> Option<String> {
    if !condition.enabled {
        return None;
    }

    let col = quote.quote(&condition.column);
    let op = condition.operator;

    match op {
        FilterOperator::IsNull => Some(format!("{} IS NULL", col)),
        FilterOperator::IsNotNull => Some(format!("{} IS NOT NULL", col)),
        _ => {
            let value_sql = condition
                .value
                .to_sql_for_type(condition.data_type.as_deref());
            Some(format!("{} {} {}", col, op.to_sql(), value_sql))
        }
    }
}

/// 逻辑操作符（用于分组内各条件之间）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogicOperator {
    And,
    Or,
}

impl LogicOperator {
    pub fn to_sql(&self) -> &'static str {
        match self {
            Self::And => "AND",
            Self::Or => "OR",
        }
    }
}

/// 子节点（可以是条件或嵌套分组）
#[derive(Debug, Clone)]
pub enum FilterChild {
    Condition(ConditionItem),
    Group(Box<FilterGroup>),
}

/// 筛选分组（包含多个子条件或嵌套分组）
#[derive(Debug, Clone)]
pub struct FilterGroup {
    pub enabled: bool,
    pub logic_operator: LogicOperator,
    pub children: Vec<FilterChild>,
}

impl FilterGroup {
    pub fn new(logic_operator: LogicOperator) -> Self {
        Self {
            enabled: true,
            logic_operator,
            children: Vec::new(),
        }
    }

    /// 添加条件
    pub fn add_condition(&mut self, condition: ConditionItem) {
        self.children.push(FilterChild::Condition(condition));
    }

    /// 添加嵌套分组
    pub fn add_group(&mut self, group: FilterGroup) {
        self.children.push(FilterChild::Group(Box::new(group)));
    }
    /// 转换为 SQL WHERE 片段
    /// 每个条件的 logic_operator 表示它如何连接到前一个条件
    pub fn to_sql(&self, quote: IdentifierQuote) -> Option<String> {
        // 如果分组被禁用，整个分组不生成 SQL
        if !self.enabled || self.children.is_empty() {
            return None;
        }

        let mut result = String::new();
        let mut is_first = true;

        for child in &self.children {
            match child {
                FilterChild::Condition(c) => {
                    let Some(cond_sql) = condition_sql_fragment(c, quote) else {
                        continue;
                    };
                    if is_first {
                        result = cond_sql;
                        is_first = false;
                    } else {
                        // 使用当前条件的 logic_operator 连接到前一个
                        result = format!("{} {} {}", result, c.logic_operator.to_sql(), cond_sql);
                    }
                }
                FilterChild::Group(g) => {
                    if let Some(s) = g.to_sql(quote) {
                        if is_first {
                            result = s;
                            is_first = false;
                        } else {
                            // 嵌套分组使用自己的 logic_operator
                            result = format!("{} {} {}", result, g.logic_operator.to_sql(), s);
                        }
                    }
                }
            }
        }

        if result.is_empty() {
            return None;
        }

        // 如果只有1个条件，不需要括号
        if self
            .children
            .iter()
            .filter(|c| match c {
                FilterChild::Condition(c) => c.enabled,
                FilterChild::Group(g) => g.to_sql(quote).is_some(),
            })
            .count()
            == 1
        {
            return Some(result);
        }

        Some(format!("({})", result))
    }
}

/// 筛选状态（根分组 + 排序条件）
#[derive(Debug, Clone)]
pub struct FilterState {
    pub root: FilterGroup,
    pub sorts: Vec<SortCondition>,
}

impl Default for FilterState {
    fn default() -> Self {
        Self::new()
    }
}

impl FilterState {
    pub fn new() -> Self {
        Self {
            root: FilterGroup::new(LogicOperator::And),
            sorts: Vec::new(),
        }
    }

    /// 转换为完整 WHERE 子句（不含 WHERE 关键字）
    pub fn to_where_clause(&self, quote: IdentifierQuote) -> String {
        let sql = self.root.to_sql(quote).unwrap_or_default();
        tracing::debug!(
            condition_count = self.root.children.len(),
            "Building table filter"
        );
        sql
    }

    /// 转换为 ORDER BY 子句（不含 ORDER BY 关键字）
    pub fn to_order_by_clause(&self, quote: IdentifierQuote) -> String {
        if self.sorts.is_empty() {
            tracing::debug!("[FilterState] to_order_by_clause: (no sorts)");
            return String::new();
        }
        let sql = self
            .sorts
            .iter()
            .map(|s| s.to_sql(quote))
            .collect::<Vec<_>>()
            .join(", ");
        tracing::info!(sort_count = self.sorts.len(), "Building table sort");
        sql
    }

    /// 应用表头点击排序：表头只支持单列三态排序。
    pub fn apply_header_sort(&mut self, column: &str, direction: ColumnSort) {
        self.sorts.clear();

        let sort_dir = match direction {
            ColumnSort::Ascending => SortDirection::Asc,
            ColumnSort::Descending => SortDirection::Desc,
            ColumnSort::Default => return,
        };

        self.sorts
            .push(SortCondition::new(column.to_string(), sort_dir));
    }
}

/// 生成简单 UUID（用于 React/DOM 风格的 key）
pub fn uuid_simple() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos)
}

/// 检测是否为字符串类型
pub fn is_string_type(data_type: &str) -> bool {
    let dt = data_type.to_uppercase();
    dt.contains("CHAR")
        || dt.contains("TEXT")
        || dt.contains("VARCHAR")
        || dt.contains("LONGTEXT")
        || dt.contains("MEDIUMTEXT")
        || dt.contains("TINYTEXT")
        || dt.contains("STRING")
        || dt.contains("JSON")
}

/// 检测是否为数值类型
pub fn is_numeric_type(data_type: &str) -> bool {
    let dt = data_type.to_uppercase();
    dt.contains("INT")
        || dt.contains("BIGINT")
        || dt.contains("SMALLINT")
        || dt.contains("TINYINT")
        || dt.contains("DECIMAL")
        || dt.contains("FLOAT")
        || dt.contains("DOUBLE")
        || dt.contains("NUMERIC")
        || dt.contains("NUMBER")
        || dt.contains("REAL")
        || dt.contains("SERIAL")
}

/// 检测是否为日期时间类型
pub fn is_datetime_type(data_type: &str) -> bool {
    let dt = data_type.to_uppercase();
    dt.contains("DATE")
        || dt.contains("TIME")
        || dt.contains("YEAR")
        || dt.contains("TIMESTAMP")
        || dt.contains("DATETIME")
}

/// 检测是否为 ENUM 类型（带可选值列表）
///
/// 优先用 `ColumnInfo.enum_values` 字段判断；缺失时回退到 `data_type` 字符串前缀。
pub fn is_enum_column(column: &ColumnInfo) -> bool {
    if column
        .enum_values
        .as_ref()
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        return true;
    }
    let dt = column.data_type.trim_start().to_uppercase();
    let base_end = dt
        .find(|c: char| c == '(' || c.is_whitespace())
        .unwrap_or(dt.len());
    matches!(&dt[..base_end], "ENUM" | "SET")
}

/// 取列的可选值（解析 `ColumnInfo.enum_values`；缺失时回退到解析 data_type）
pub fn enum_values_for_column(column: &ColumnInfo) -> Vec<String> {
    if let Some(values) = column.enum_values.as_ref() {
        if !values.is_empty() {
            return values.clone();
        }
    }
    match db::FieldType::from_db_type_with_values(&column.data_type, Vec::new()) {
        db::FieldType::Enum { values } => values,
        _ => Vec::new(),
    }
}

/// 根据列类型返回适合的操作符
pub fn operators_for_column(column: &ColumnInfo) -> Vec<FilterOperator> {
    let data_type = column.data_type.as_str();
    if is_enum_column(column) {
        // ENUM/SET 列：只暴露相等性、IN 列表与 NULL 判定，
        // 隐藏范围/模糊匹配类操作符。
        vec![
            FilterOperator::Equal,
            FilterOperator::NotEqual,
            FilterOperator::In,
            FilterOperator::NotIn,
            FilterOperator::IsNull,
            FilterOperator::IsNotNull,
        ]
    } else if is_string_type(data_type) {
        vec![
            FilterOperator::Equal,
            FilterOperator::NotEqual,
            FilterOperator::Like,
            FilterOperator::NotLike,
            FilterOperator::In,
            FilterOperator::NotIn,
            FilterOperator::IsNull,
            FilterOperator::IsNotNull,
        ]
    } else if is_numeric_type(data_type) {
        vec![
            FilterOperator::Equal,
            FilterOperator::NotEqual,
            FilterOperator::GreaterThan,
            FilterOperator::LessThan,
            FilterOperator::GreaterOrEqual,
            FilterOperator::LessOrEqual,
            FilterOperator::Between,
            FilterOperator::In,
            FilterOperator::NotIn,
            FilterOperator::IsNull,
            FilterOperator::IsNotNull,
        ]
    } else if is_datetime_type(data_type) {
        vec![
            FilterOperator::Equal,
            FilterOperator::NotEqual,
            FilterOperator::GreaterThan,
            FilterOperator::LessThan,
            FilterOperator::GreaterOrEqual,
            FilterOperator::LessOrEqual,
            FilterOperator::Between,
            FilterOperator::IsNull,
            FilterOperator::IsNotNull,
        ]
    } else {
        vec![
            FilterOperator::Equal,
            FilterOperator::NotEqual,
            FilterOperator::IsNull,
            FilterOperator::IsNotNull,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use one_ui::edit_table::ColumnSort;

    #[test]
    fn single_values_require_a_complete_numeric_literal() {
        for value in [
            "2026-12-10 09:30:00",
            "2026-12-10",
            "123ABC",
            "1 OR 1=1",
            "0); DROP TABLE users; --",
            "NaN",
            "inf",
            "",
        ] {
            assert_eq!(
                FilterValue::Single(value.into()).to_sql(FilterOperator::Equal),
                format!("'{value}'"),
                "value: {value:?}"
            );
        }
        for value in ["42", "-42", "+3.5", "0.125", "1e3", "NULL", "TRUE", "FALSE"] {
            assert_eq!(
                FilterValue::Single(value.into()).to_sql(FilterOperator::Equal),
                value
            );
        }
    }

    #[test]
    fn typed_literals_quote_character_temporal_and_enum_values() {
        for data_type in [
            "CHAR(10)",
            "VARCHAR(20)",
            "TEXT",
            "DATE",
            "DATETIME(6)",
            "TIMESTAMP WITH TIME ZONE",
            "TIME",
            "YEAR",
            "ENUM('001','002')",
            "ENUM('PRINT','001')",
        ] {
            for value in ["001", "123ABC", "2026-12-10 09:30:00", "TRUE", "O'Brien"] {
                assert_eq!(
                    FilterValue::Single(value.into()).to_sql_for_type(Some(data_type)),
                    format!("'{}'", value.replace('\'', "''")),
                    "type: {data_type}, value: {value}"
                );
            }
            assert_eq!(
                FilterValue::List("001, 002, O'Brien".into()).to_sql_for_type(Some(data_type)),
                "('001', '002', 'O''Brien')"
            );
            assert_eq!(
                FilterValue::Range {
                    start: "001".into(),
                    end: "099".into()
                }
                .to_sql_for_type(Some(data_type)),
                "'001' AND '099'"
            );
        }
    }

    #[test]
    fn typed_numeric_boolean_and_null_literals_preserve_sql_semantics() {
        for data_type in [
            "INT",
            "BIGINT UNSIGNED",
            "DECIMAL(10,2)",
            "DOUBLE PRECISION",
        ] {
            assert_eq!(
                FilterValue::Single("-42.5".into()).to_sql_for_type(Some(data_type)),
                "-42.5"
            );
            assert_eq!(
                FilterValue::List("1, -2, 3.5".into()).to_sql_for_type(Some(data_type)),
                "(1, -2, 3.5)"
            );
            assert_eq!(
                FilterValue::Range {
                    start: "-2".into(),
                    end: "3.5".into()
                }
                .to_sql_for_type(Some(data_type)),
                "-2 AND 3.5"
            );
        }
        assert_eq!(
            FilterValue::Single("TRUE".into()).to_sql_for_type(Some("BOOLEAN")),
            "TRUE"
        );
        assert_eq!(
            FilterValue::List("NULL, 1".into()).to_sql_for_type(Some("INT")),
            "(NULL, 1)"
        );
    }

    #[test]
    fn test_single_condition_sql() {
        let cond = ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("Alice".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Double),
            Some("\"name\" = 'Alice'".to_string())
        );
    }

    #[test]
    fn quotes_column_with_backtick_for_mysql() {
        let cond = ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("Alice".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Backtick),
            Some("`name` = 'Alice'".to_string())
        );
    }

    #[test]
    fn quote_escapes_embedded_quote_chars() {
        assert_eq!(
            IdentifierQuote::Double.quote("we\"ird"),
            "\"we\"\"ird\"".to_string()
        );
        assert_eq!(
            IdentifierQuote::Backtick.quote("we`ird"),
            "`we``ird`".to_string()
        );
    }

    #[test]
    fn identifier_quote_maps_database_type() {
        assert_eq!(
            IdentifierQuote::from_database_type(one_core::storage::DatabaseType::MySQL),
            IdentifierQuote::Backtick
        );
        assert_eq!(
            IdentifierQuote::from_database_type(one_core::storage::DatabaseType::PostgreSQL),
            IdentifierQuote::Double
        );
        assert_eq!(
            IdentifierQuote::from_database_type(one_core::storage::DatabaseType::SQLite),
            IdentifierQuote::Double
        );
        assert_eq!(
            IdentifierQuote::from_database_type(one_core::storage::DatabaseType::External),
            IdentifierQuote::Double
        );
    }

    #[test]
    fn test_is_null_condition() {
        let cond = ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::IsNull,
            value: FilterValue::default(),
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Double),
            Some("\"name\" IS NULL".to_string())
        );
    }

    #[test]
    fn test_disabled_condition() {
        let cond = ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("Bob".to_string()),
            enabled: false,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(cond.to_sql(IdentifierQuote::Double), None);
    }

    #[test]
    fn test_filter_group_and() {
        let mut group = FilterGroup::new(LogicOperator::And);
        group.enabled = true;
        group.add_condition(ConditionItem {
            column: "age".to_string(),
            data_type: None,
            operator: FilterOperator::GreaterThan,
            value: FilterValue::Single("18".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        });
        group.add_condition(ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Like,
            value: FilterValue::Single("A%".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        });
        assert_eq!(
            group.to_sql(IdentifierQuote::Double),
            Some("(\"age\" > 18 AND \"name\" LIKE 'A%')".to_string())
        );
    }

    #[test]
    fn test_filter_group_or() {
        let mut group = FilterGroup::new(LogicOperator::Or);
        group.enabled = true;
        group.add_condition(ConditionItem {
            column: "status".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("active".to_string()),
            enabled: true,
            logic_operator: LogicOperator::Or,
        });
        group.add_condition(ConditionItem {
            column: "status".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("pending".to_string()),
            enabled: true,
            logic_operator: LogicOperator::Or,
        });
        assert_eq!(
            group.to_sql(IdentifierQuote::Double),
            Some("(\"status\" = 'active' OR \"status\" = 'pending')".to_string())
        );
    }

    #[test]
    fn test_filter_group_mixed_logic() {
        // 验证混合 logic_operator：每个条件使用自己的 logic_operator
        let mut group = FilterGroup::new(LogicOperator::And);
        group.enabled = true;
        group.add_condition(ConditionItem {
            column: "age".to_string(),
            data_type: None,
            operator: FilterOperator::GreaterThan,
            value: FilterValue::Single("18".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And, // 第1个条件的 logic_operator 不使用
        });
        group.add_condition(ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Like,
            value: FilterValue::Single("A%".to_string()),
            enabled: true,
            logic_operator: LogicOperator::Or, // 第2个条件用 OR
        });
        group.add_condition(ConditionItem {
            column: "status".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("active".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And, // 第3个条件用 AND
        });
        assert_eq!(
            group.to_sql(IdentifierQuote::Double),
            Some("(\"age\" > 18 OR \"name\" LIKE 'A%' AND \"status\" = 'active')".to_string())
        );
    }

    #[test]
    fn test_nested_group() {
        let mut inner = FilterGroup::new(LogicOperator::Or);
        inner.enabled = true;
        inner.add_condition(ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("Alice".to_string()),
            enabled: true,
            logic_operator: LogicOperator::Or,
        });
        inner.add_condition(ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("Bob".to_string()),
            enabled: true,
            logic_operator: LogicOperator::Or,
        });

        let mut outer = FilterGroup::new(LogicOperator::And);
        outer.enabled = true;
        outer.add_condition(ConditionItem {
            column: "age".to_string(),
            data_type: None,
            operator: FilterOperator::GreaterThan,
            value: FilterValue::Single("18".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        });
        outer.add_group(inner);

        let sql = outer.to_sql(IdentifierQuote::Double).unwrap();
        assert!(sql.contains("\"age\" > 18"));
        assert!(sql.contains("(\"name\" = 'Alice' OR \"name\" = 'Bob')"));
    }

    #[test]
    fn test_in_operator() {
        let cond = ConditionItem {
            column: "status".to_string(),
            data_type: None,
            operator: FilterOperator::In,
            value: FilterValue::List("active, pending".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Double),
            Some("\"status\" IN ('active', 'pending')".to_string())
        );
    }

    #[test]
    fn test_between_operator() {
        let cond = ConditionItem {
            column: "age".to_string(),
            data_type: None,
            operator: FilterOperator::Between,
            value: FilterValue::Range {
                start: "18".to_string(),
                end: "30".to_string(),
            },
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Double),
            Some("\"age\" BETWEEN 18 AND 30".to_string())
        );
    }

    #[test]
    fn test_sort_to_sql() {
        let sort = SortCondition::new("created_at".to_string(), SortDirection::Desc);
        assert_eq!(sort.to_sql(IdentifierQuote::Double), "\"created_at\" DESC");
    }

    #[test]
    fn test_filter_state_full() {
        let mut state = FilterState::new();
        state.root.add_condition(ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Like,
            value: FilterValue::Single("A%".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        });
        state
            .sorts
            .push(SortCondition::new("id".to_string(), SortDirection::Asc));

        assert_eq!(
            state.to_where_clause(IdentifierQuote::Double),
            "\"name\" LIKE 'A%'"
        );
        assert_eq!(
            state.to_order_by_clause(IdentifierQuote::Double),
            "\"id\" ASC"
        );
    }

    #[test]
    fn header_sort_replaces_existing_sorts_with_single_column() {
        let mut state = FilterState::new();
        state
            .sorts
            .push(SortCondition::new("name".to_string(), SortDirection::Asc));
        state.sorts.push(SortCondition::new(
            "created_at".to_string(),
            SortDirection::Desc,
        ));

        state.apply_header_sort("updated_at", ColumnSort::Descending);

        assert_eq!(
            state.to_order_by_clause(IdentifierQuote::Double),
            "\"updated_at\" DESC"
        );
    }

    #[test]
    fn header_sort_default_clears_all_sort_conditions() {
        let mut state = FilterState::new();
        state
            .sorts
            .push(SortCondition::new("name".to_string(), SortDirection::Asc));

        state.apply_header_sort("name", ColumnSort::Default);

        assert!(state.sorts.is_empty());
        assert_eq!(state.to_order_by_clause(IdentifierQuote::Double), "");
    }

    #[test]
    fn test_sql_string_escape() {
        let cond = ConditionItem {
            column: "name".to_string(),
            data_type: None,
            operator: FilterOperator::Equal,
            value: FilterValue::Single("O'Brien".to_string()),
            enabled: true,
            logic_operator: LogicOperator::And,
        };
        assert_eq!(
            cond.to_sql(IdentifierQuote::Double),
            Some("\"name\" = 'O''Brien'".to_string())
        );
    }

    fn enum_column(values: &[&str]) -> ColumnInfo {
        ColumnInfo {
            name: "status".to_string(),
            data_type: format!("enum('{}')", values.join("','")),
            is_nullable: true,
            is_primary_key: false,
            is_generated: false,
            default_value: None,
            comment: None,
            charset: None,
            collation: None,
            enum_values: Some(values.iter().map(|s| s.to_string()).collect()),
        }
    }

    #[test]
    fn is_enum_column_detects_with_meta() {
        let col = enum_column(&["draft", "active"]);
        assert!(is_enum_column(&col));
        assert_eq!(
            enum_values_for_column(&col),
            vec!["draft".to_string(), "active".to_string()]
        );
    }

    #[test]
    fn is_enum_column_falls_back_to_data_type() {
        let col = ColumnInfo {
            name: "status".to_string(),
            data_type: "enum('a','b','c')".to_string(),
            is_nullable: true,
            is_primary_key: false,
            is_generated: false,
            default_value: None,
            comment: None,
            charset: None,
            collation: None,
            enum_values: None,
        };
        assert!(is_enum_column(&col));
        assert_eq!(
            enum_values_for_column(&col),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn is_enum_column_returns_false_for_non_enum() {
        let col = ColumnInfo {
            name: "name".to_string(),
            data_type: "varchar(50)".to_string(),
            is_nullable: true,
            is_primary_key: false,
            is_generated: false,
            default_value: None,
            comment: None,
            charset: None,
            collation: None,
            enum_values: None,
        };
        assert!(!is_enum_column(&col));
        assert!(enum_values_for_column(&col).is_empty());
    }

    #[test]
    fn operators_for_enum_hides_range_and_pattern() {
        let col = enum_column(&["draft", "active"]);
        let ops = operators_for_column(&col);
        assert!(ops.contains(&FilterOperator::Equal));
        assert!(ops.contains(&FilterOperator::NotEqual));
        assert!(ops.contains(&FilterOperator::In));
        assert!(ops.contains(&FilterOperator::NotIn));
        assert!(ops.contains(&FilterOperator::IsNull));
        assert!(ops.contains(&FilterOperator::IsNotNull));
        assert!(!ops.contains(&FilterOperator::Like));
        assert!(!ops.contains(&FilterOperator::Between));
        assert!(!ops.contains(&FilterOperator::GreaterThan));
    }
}
