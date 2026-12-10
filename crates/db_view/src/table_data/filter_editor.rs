use crate::table_data::filter_types::{
    ConditionItem, FilterGroup, FilterOperator, FilterState, FilterValue, IdentifierQuote,
    LogicOperator, OperatorCategory, enum_values_for_column, is_enum_column, operators_for_column,
    uuid_simple,
};
#[cfg(test)]
use crate::table_data::filter_types::{is_datetime_type, is_numeric_type, is_string_type};
use db::ColumnInfo;
use gpui::prelude::*;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, Styled, Window, px,
};
use gpui_component::input::{Input, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Icon, IconName, Sizable, checkbox::Checkbox, h_flex};
use gpui_component::{
    IndexPath,
    button::{Button, ButtonVariants as _},
    select::{
        SearchableVec, Select, SelectDelegate, SelectEvent, SelectGroup, SelectItem, SelectState,
    },
};
#[cfg(test)]
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Documentation, InsertReplaceEdit, Range,
};
use one_ui::edit_table::ColumnSort;
use rust_i18n::t;

#[derive(Clone)]
pub struct TableSchema {
    pub columns: Vec<ColumnInfo>,
}

// ========== Completion providers ==========

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ValueSuggestionKind {
    General,
    LikePattern,
    InList,
    BetweenStart,
    BetweenEnd,
    NullOnly,
}

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
enum SuggestionContext<'a> {
    Columns,
    Operators(&'a ColumnInfo),
    Values {
        column: Option<&'a ColumnInfo>,
        kind: ValueSuggestionKind,
    },
    IsKeywords,
    NotOperators(Option<&'a ColumnInfo>),
    Logic,
}

#[cfg(test)]
fn tokenize_where_context(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;

    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }

        if matches!(ch, '\'' | '"') {
            let quote = ch;
            index += 1;
            while index < chars.len() {
                if chars[index] == '\\' {
                    index += 2;
                    continue;
                }
                if chars[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push("__STRING__".into());
            continue;
        }

        if ch.is_ascii_digit() {
            let start = index;
            index += 1;
            while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == '.') {
                index += 1;
            }
            let token: String = chars[start..index].iter().collect();
            tokens.push(token.to_uppercase());
            continue;
        }

        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            let start = index;
            index += 1;
            while index < chars.len() {
                let next = chars[index];
                if !(next.is_ascii_alphanumeric() || next == '_' || next == '.') {
                    break;
                }
                index += 1;
            }
            let token: String = chars[start..index].iter().collect();
            tokens.push(token.to_uppercase());
            continue;
        }

        if let Some(next) = chars.get(index + 1) {
            let pair = match (ch, *next) {
                ('!', '=') => Some("!="),
                ('<', '=') => Some("<="),
                ('>', '=') => Some(">="),
                ('<', '>') => Some("<>"),
                _ => None,
            };
            if let Some(pair) = pair {
                tokens.push(pair.into());
                index += 2;
                continue;
            }
        }

        if matches!(ch, '=' | '<' | '>' | '(' | ')' | ',') {
            tokens.push(ch.to_string());
        }
        index += 1;
    }

    tokens
}

#[cfg(test)]
fn find_column<'a>(schema: &'a TableSchema, token: &str) -> Option<&'a ColumnInfo> {
    schema
        .columns
        .iter()
        .find(|column| column.name.eq_ignore_ascii_case(token))
}

#[cfg(test)]
fn find_preceding_column<'a>(
    schema: &'a TableSchema,
    tokens: &[String],
    skip_from_end: usize,
) -> Option<&'a ColumnInfo> {
    let limit = tokens.len().saturating_sub(skip_from_end);
    tokens[..limit]
        .iter()
        .rev()
        .find_map(|token| find_column(schema, token))
}

#[cfg(test)]
fn token_is_operator(token: &str) -> bool {
    matches!(
        token,
        "=" | "!=" | "<>" | ">" | "<" | ">=" | "<=" | "LIKE" | "IN" | "BETWEEN"
    )
}

#[cfg(test)]
fn token_is_value(token: &str) -> bool {
    token == "__STRING__"
        || token == ")"
        || token == "NULL"
        || token == "TRUE"
        || token == "FALSE"
        || token == "CURRENT_DATE"
        || token == "CURRENT_TIMESTAMP"
        || token == "NOW"
        || token.chars().next().is_some_and(|ch| ch.is_ascii_digit())
}

#[cfg(test)]
fn infer_suggestion_context<'a>(
    schema: &'a TableSchema,
    tokens: &[String],
) -> SuggestionContext<'a> {
    let Some(last) = tokens.last().map(String::as_str) else {
        return SuggestionContext::Columns;
    };

    match last {
        "(" => {
            let previous = tokens.iter().rev().nth(1).map(String::as_str);
            if previous == Some("IN") {
                SuggestionContext::Values {
                    column: find_preceding_column(schema, tokens, 2),
                    kind: ValueSuggestionKind::InList,
                }
            } else {
                SuggestionContext::Columns
            }
        }
        "AND" => {
            if tokens.len() >= 3
                && tokens[tokens.len() - 2].as_str() != "BETWEEN"
                && tokens[tokens.len() - 3].as_str() == "BETWEEN"
            {
                SuggestionContext::Values {
                    column: find_preceding_column(schema, tokens, 3),
                    kind: ValueSuggestionKind::BetweenEnd,
                }
            } else {
                SuggestionContext::Columns
            }
        }
        "OR" => SuggestionContext::Columns,
        "," => {
            if tokens.iter().rev().any(|token| token == "IN") {
                SuggestionContext::Values {
                    column: find_preceding_column(schema, tokens, 1),
                    kind: ValueSuggestionKind::InList,
                }
            } else {
                SuggestionContext::Columns
            }
        }
        "IS" => SuggestionContext::IsKeywords,
        "NOT" => {
            let previous = tokens.iter().rev().nth(1).map(String::as_str);
            if previous == Some("IS") {
                SuggestionContext::Values {
                    column: find_preceding_column(schema, tokens, 2),
                    kind: ValueSuggestionKind::NullOnly,
                }
            } else {
                SuggestionContext::NotOperators(find_preceding_column(schema, tokens, 1))
            }
        }
        "BETWEEN" => SuggestionContext::Values {
            column: find_preceding_column(schema, tokens, 1),
            kind: ValueSuggestionKind::BetweenStart,
        },
        token if token_is_operator(token) => SuggestionContext::Values {
            column: find_preceding_column(schema, tokens, 1),
            kind: if token == "LIKE" {
                ValueSuggestionKind::LikePattern
            } else if token == "IN" {
                ValueSuggestionKind::InList
            } else {
                ValueSuggestionKind::General
            },
        },
        token => {
            if let Some(column) = find_column(schema, token) {
                return SuggestionContext::Operators(column);
            }
            if token_is_value(token) {
                return SuggestionContext::Logic;
            }
            SuggestionContext::Columns
        }
    }
}

#[cfg(test)]
fn is_boolean_type(data_type: &str) -> bool {
    let data_type = data_type.to_uppercase();
    data_type.contains("BOOL") || data_type == "BOOLEAN" || data_type == "BIT"
}

#[cfg(test)]
fn suggest_items(
    schema: &TableSchema,
    current_word: &str,
    replace_range: Range,
    context_prefix: &str,
) -> Vec<CompletionItem> {
    let mut items = Vec::new();
    let tokens = tokenize_where_context(context_prefix);

    match infer_suggestion_context(schema, &tokens) {
        SuggestionContext::Columns => {
            suggest_columns(schema, current_word, replace_range, &mut items);
            suggest_functions(current_word, replace_range, &mut items);
        }
        SuggestionContext::Operators(column) => {
            suggest_operators(column, current_word, replace_range, &mut items);
        }
        SuggestionContext::Values { column, kind } => {
            suggest_value_templates(column, kind, current_word, replace_range, &mut items);
            if kind != ValueSuggestionKind::NullOnly {
                suggest_functions(current_word, replace_range, &mut items);
            }
        }
        SuggestionContext::IsKeywords => {
            suggest_is_keywords(current_word, replace_range, &mut items);
        }
        SuggestionContext::NotOperators(column) => {
            suggest_not_operators(column, current_word, replace_range, &mut items);
        }
        SuggestionContext::Logic => {
            add_logic_keywords(current_word, replace_range, &mut items);
        }
    }

    items.sort_by_key(|x| x.sort_text.clone().unwrap_or("9".into()));
    items
}

#[cfg(test)]
fn suggest_value_templates(
    column: Option<&ColumnInfo>,
    kind: ValueSuggestionKind,
    current_word: &str,
    range: Range,
    items: &mut Vec<CompletionItem>,
) {
    let data_type = column.map(|column| column.data_type.as_str()).unwrap_or("");
    let templates: Vec<(&str, &str, &str)> = match kind {
        ValueSuggestionKind::NullOnly => vec![("NULL", "NULL", "NULL value")],
        ValueSuggestionKind::LikePattern => vec![
            ("'%...%'", "'%'", "Contains pattern"),
            ("'...%'", "'%'", "Starts with pattern"),
            ("'%...'", "'%'", "Ends with pattern"),
            ("NULL", "NULL", "NULL value"),
        ],
        ValueSuggestionKind::BetweenStart | ValueSuggestionKind::BetweenEnd
            if is_datetime_type(data_type) =>
        {
            vec![
                ("'2024-01-01'", "'2024-01-01'", "Date value"),
                ("NOW()", "NOW()", "Current timestamp"),
                ("CURRENT_DATE", "CURRENT_DATE", "Current date"),
            ]
        }
        ValueSuggestionKind::BetweenStart | ValueSuggestionKind::BetweenEnd
            if is_numeric_type(data_type) =>
        {
            vec![
                ("0", "0", "Numeric value"),
                ("1", "1", "Numeric value"),
                ("NULL", "NULL", "NULL value"),
            ]
        }
        _ if is_boolean_type(data_type) => vec![
            ("true", "true", "Boolean true"),
            ("false", "false", "Boolean false"),
            ("NULL", "NULL", "NULL value"),
        ],
        _ if is_numeric_type(data_type) => vec![
            ("0", "0", "Numeric value"),
            ("1", "1", "Numeric value"),
            ("NULL", "NULL", "NULL value"),
        ],
        _ if is_datetime_type(data_type) => vec![
            ("'2024-01-01'", "'2024-01-01'", "Date value"),
            ("NOW()", "NOW()", "Current timestamp"),
            ("CURRENT_DATE", "CURRENT_DATE", "Current date"),
            ("NULL", "NULL", "NULL value"),
        ],
        _ => vec![
            ("'...'", "''", "String value"),
            ("NULL", "NULL", "NULL value"),
            ("true", "true", "Boolean true"),
            ("false", "false", "Boolean false"),
        ],
    };

    for (label, text, doc) in templates {
        if label
            .to_uppercase()
            .starts_with(&current_word.to_uppercase())
            || current_word.is_empty()
        {
            items.push(CompletionItem {
                label: label.to_string(),
                kind: Some(CompletionItemKind::VALUE),
                documentation: Some(Documentation::String(doc.to_string())),
                text_edit: Some(insert_replace(text, range)),
                sort_text: Some("0_VALUE".into()),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn suggest_columns(
    schema: &TableSchema,
    current_word: &str,
    replace_range: Range,
    items: &mut Vec<CompletionItem>,
) {
    for col in &schema.columns {
        if col.name.to_uppercase().starts_with(current_word) || current_word.is_empty() {
            let detail = if col.is_nullable {
                format!("{} (nullable)", col.data_type)
            } else {
                format!("{} (not null)", col.data_type)
            };

            items.push(CompletionItem {
                label: col.name.clone(),
                kind: Some(CompletionItemKind::FIELD),
                detail: Some(detail),
                documentation: Some(Documentation::String(format!(
                    "Column: {}\nType: {}\nNullable: {}",
                    col.name, col.data_type, col.is_nullable
                ))),
                sort_text: Some("2_COLUMN".into()),
                text_edit: Some(insert_replace(&col.name, replace_range)),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn suggest_operators(
    col: &ColumnInfo,
    current_word: &str,
    range: Range,
    items: &mut Vec<CompletionItem>,
) {
    let dt = col.data_type.to_uppercase();
    let ops: Vec<(&str, &str, &str)> =
        if dt.contains("CHAR") || dt.contains("TEXT") || dt.contains("VARCHAR") {
            vec![
                ("= ''", "= ''", "Equal to"),
                ("!= ''", "!= ''", "Not equal to"),
                ("LIKE '%%'", "LIKE '%%'", "Pattern match (contains)"),
                ("LIKE '%'", "LIKE '%'", "Pattern match (starts with)"),
                ("IN ()", "IN ()", "In list"),
                ("IS NULL", "IS NULL", "Is null"),
                ("IS NOT NULL", "IS NOT NULL", "Is not null"),
            ]
        } else if dt.contains("INT")
            || dt.contains("DECIMAL")
            || dt.contains("FLOAT")
            || dt.contains("DOUBLE")
            || dt.contains("NUMERIC")
        {
            vec![
                ("=", "= ", "Equal to"),
                ("!=", "!= ", "Not equal to"),
                ("<", "< ", "Less than"),
                (">", "> ", "Greater than"),
                ("<=", "<= ", "Less than or equal"),
                (">=", ">= ", "Greater than or equal"),
                ("BETWEEN", "BETWEEN  AND ", "Between range"),
                ("IN ()", "IN ()", "In list"),
                ("IS NULL", "IS NULL", "Is null"),
                ("IS NOT NULL", "IS NOT NULL", "Is not null"),
            ]
        } else if dt.contains("DATE") || dt.contains("TIME") {
            vec![
                ("= ''", "= ''", "Equal to"),
                ("!= ''", "!= ''", "Not equal to"),
                ("< ''", "< ''", "Before"),
                ("> ''", "> ''", "After"),
                ("BETWEEN '' AND ''", "BETWEEN '' AND ''", "Between dates"),
                ("IS NULL", "IS NULL", "Is null"),
                ("IS NOT NULL", "IS NOT NULL", "Is not null"),
            ]
        } else {
            vec![
                ("=", "= ", "Equal to"),
                ("!=", "!= ", "Not equal to"),
                ("IS NULL", "IS NULL", "Is null"),
                ("IS NOT NULL", "IS NOT NULL", "Is not null"),
            ]
        };

    for (label, text, doc) in ops {
        if !current_word.is_empty()
            && !label
                .to_uppercase()
                .starts_with(&current_word.to_uppercase())
        {
            continue;
        }

        items.push(CompletionItem {
            label: label.to_string(),
            kind: Some(CompletionItemKind::OPERATOR),
            detail: Some(format!("{} ({})", doc, col.data_type)),
            documentation: Some(Documentation::String(format!(
                "{}\n\nColumn: {} ({})",
                doc, col.name, col.data_type
            ))),
            text_edit: Some(insert_replace(text, range)),
            sort_text: Some("1_OPERATOR".into()),
            ..Default::default()
        });
    }
}

#[cfg(test)]
fn add_logic_keywords(current_word: &str, range: Range, items: &mut Vec<CompletionItem>) {
    let keywords = [
        ("AND", "AND ", "Logical AND - both conditions must be true"),
        (
            "OR",
            "OR ",
            "Logical OR - at least one condition must be true",
        ),
    ];

    for (label, snippet, doc) in &keywords {
        if label.starts_with(&current_word.to_uppercase()) || current_word.is_empty() {
            items.push(CompletionItem {
                label: label.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                documentation: Some(Documentation::String(doc.to_string())),
                text_edit: Some(insert_replace(snippet, range)),
                sort_text: Some("3_LOGIC".into()),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn suggest_is_keywords(current_word: &str, range: Range, items: &mut Vec<CompletionItem>) {
    let keywords = [
        ("NULL", "NULL", "NULL value"),
        ("NOT NULL", "NOT NULL", "Not null value"),
    ];

    for (label, text, doc) in keywords {
        if label.starts_with(&current_word.to_uppercase()) || current_word.is_empty() {
            items.push(CompletionItem {
                label: label.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                documentation: Some(Documentation::String(doc.to_string())),
                text_edit: Some(insert_replace(text, range)),
                sort_text: Some("0_IS".into()),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn suggest_not_operators(
    column: Option<&ColumnInfo>,
    current_word: &str,
    range: Range,
    items: &mut Vec<CompletionItem>,
) {
    let data_type = column.map(|column| column.data_type.as_str()).unwrap_or("");
    let ops: Vec<(&str, &str, &str)> = if is_string_type(data_type) {
        vec![
            ("LIKE", "LIKE ", "Negated pattern match"),
            ("IN", "IN ", "Negated list match"),
        ]
    } else if is_numeric_type(data_type) || is_datetime_type(data_type) {
        vec![
            ("IN", "IN ", "Negated list match"),
            ("BETWEEN", "BETWEEN ", "Negated range match"),
        ]
    } else {
        vec![("IN", "IN ", "Negated list match")]
    };

    for (label, text, doc) in ops {
        if !current_word.is_empty() && !label.starts_with(&current_word.to_uppercase()) {
            continue;
        }

        items.push(CompletionItem {
            label: label.to_string(),
            kind: Some(CompletionItemKind::OPERATOR),
            documentation: Some(Documentation::String(doc.to_string())),
            text_edit: Some(insert_replace(text, range)),
            sort_text: Some("0_NOT".into()),
            ..Default::default()
        });
    }
}

#[cfg(test)]
fn suggest_functions(current_word: &str, range: Range, items: &mut Vec<CompletionItem>) {
    let fns = [
        ("UPPER()", "UPPER()", "Convert to uppercase", "String"),
        ("LOWER()", "LOWER()", "Convert to lowercase", "String"),
        ("LENGTH()", "LENGTH()", "Get string length", "String"),
        ("TRIM()", "TRIM()", "Remove spaces", "String"),
        ("CONCAT()", "CONCAT(, )", "Concatenate strings", "String"),
        (
            "SUBSTRING()",
            "SUBSTRING(, , )",
            "Extract substring",
            "String",
        ),
        ("DATE()", "DATE()", "Extract date part", "Date"),
        ("YEAR()", "YEAR()", "Extract year", "Date"),
        ("MONTH()", "MONTH()", "Extract month", "Date"),
        ("DAY()", "DAY()", "Extract day", "Date"),
        ("NOW()", "NOW()", "Current timestamp", "Date"),
        ("COALESCE()", "COALESCE(, )", "First non-null", "Utility"),
        ("CAST()", "CAST( AS )", "Convert type", "Utility"),
    ];

    for (label, text, doc, category) in &fns {
        if label
            .to_uppercase()
            .starts_with(&current_word.to_uppercase())
            || current_word.is_empty()
        {
            items.push(CompletionItem {
                label: label.to_string(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(category.to_string()),
                documentation: Some(Documentation::String(doc.to_string())),
                text_edit: Some(insert_replace(text, range)),
                sort_text: Some("4_function".into()),
                ..Default::default()
            });
        }
    }
}

#[cfg(test)]
fn insert_replace(text: &str, range: Range) -> CompletionTextEdit {
    CompletionTextEdit::InsertAndReplace(InsertReplaceEdit {
        new_text: text.into(),
        insert: range,
        replace: range,
    })
}

// ========== 可视化筛选构建器 ==========

#[derive(Clone)]
pub enum FilterEditorEvent {
    QueryApply,
}

/// 筛选项的 Select 数据项
#[derive(Clone, Debug)]
pub struct FilterColumnItem {
    pub name: String,
}

impl SelectItem for FilterColumnItem {
    type Value = String;

    fn title(&self) -> SharedString {
        self.name.clone().into()
    }

    fn value(&self) -> &Self::Value {
        &self.name
    }
}

/// 操作符的 Select 数据项
#[derive(Clone, Debug)]
pub struct FilterOperatorItem {
    pub op: FilterOperator,
}

impl SelectItem for FilterOperatorItem {
    type Value = FilterOperator;

    fn title(&self) -> SharedString {
        let desc = t!(self.op.description_key());
        format!("{} - {}", self.op.label(), desc).into()
    }

    fn display_title(&self) -> Option<gpui::AnyElement> {
        Some(gpui::div().child(self.op.label()).into_any_element())
    }

    fn value(&self) -> &Self::Value {
        &self.op
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let desc: SharedString = t!(self.op.description_key()).into();
        gpui::div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                gpui::div()
                    .min_w(px(60.))
                    .text_sm()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.primary)
                    .child(self.op.label()),
            )
            .child(
                gpui::div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(desc),
            )
    }
}

/// 单个筛选条件行的状态
#[derive(Clone)]
struct ConditionRow {
    id: String,
    enabled: bool,
    column: String,
    operator: FilterOperator,
    value_text: String,
    value_start: String,
    value_end: String,
    /// 连接到此条件的逻辑操作符（用于显示在条件前的 AND/OR）
    logic_operator: LogicOperator,
    /// 操作符是否由多选联动自动切换而来（IN/NOT IN ↔ =/!=）；
    /// 手动选择的 IN/NOT IN 不参与自动回切
    op_auto_switched: bool,
}

impl ConditionRow {
    fn new(column: String, operator: FilterOperator, logic_op: LogicOperator) -> Self {
        Self {
            id: uuid_simple(),
            enabled: true,
            column,
            operator,
            value_text: String::new(),
            value_start: String::new(),
            value_end: String::new(),
            logic_operator: logic_op,
            op_auto_switched: false,
        }
    }

    /// 检查条件是否有效（所有必填值都已填写）
    fn is_valid(&self) -> bool {
        if self.operator.needs_two_values() {
            // BETWEEN 需要两个值
            !self.value_start.trim().is_empty() && !self.value_end.trim().is_empty()
        } else if self.operator.needs_list_value() {
            // IN/NOT IN 需要至少一个值
            !self.value_text.trim().is_empty()
        } else if self.operator.needs_value() {
            // 其他需要单个值
            !self.value_text.trim().is_empty()
        } else {
            // IS NULL / IS NOT NULL 不需要值
            true
        }
    }

    fn to_condition_item(&self, schema: Option<&TableSchema>) -> ConditionItem {
        let value = if self.operator.needs_two_values() {
            FilterValue::Range {
                start: self.value_start.clone(),
                end: self.value_end.clone(),
            }
        } else if self.operator.needs_list_value() {
            FilterValue::List(self.value_text.clone())
        } else {
            FilterValue::Single(self.value_text.clone())
        };

        // 如果条件无效，设置为 disabled
        let enabled = self.enabled && self.is_valid();

        ConditionItem {
            column: self.column.clone(),
            data_type: schema
                .and_then(|schema| schema.columns.iter().find(|col| col.name == self.column))
                .map(|col| col.data_type.clone()),
            operator: self.operator,
            value,
            enabled,
            logic_operator: self.logic_operator,
        }
    }
}

/// 分组行的状态
#[derive(Clone)]
struct GroupRow {
    id: String,
    enabled: bool,
    logic_operator: LogicOperator,
    /// 分组内的子项（条件或嵌套分组）
    children: Vec<FilterItem>,
}

impl GroupRow {
    fn new(logic_op: LogicOperator) -> Self {
        Self {
            id: uuid_simple(),
            enabled: true,
            logic_operator: logic_op,
            children: Vec::new(),
        }
    }
}

/// 可视化筛选项（条件或分组）
#[derive(Clone)]
enum FilterItem {
    Condition(ConditionRow),
    Group(GroupRow),
}

pub struct VisualFilterBuilder {
    schema: Option<TableSchema>,
    filter_state: FilterState,
    identifier_quote: IdentifierQuote,
    collapsed_groups: std::collections::HashSet<String>,
    /// 根级别的筛选项（条件或分组）
    root_items: Vec<FilterItem>,
    /// 列选择器实体，按行 ID 索引
    column_selects:
        std::collections::HashMap<String, Entity<SelectState<SearchableVec<FilterColumnItem>>>>,
    /// 操作符选择器实体，按行 ID 索引（分组的）
    operator_selects: std::collections::HashMap<
        String,
        Entity<SelectState<SearchableVec<SelectGroup<FilterOperatorItem>>>>,
    >,
    /// 值输入框实体，按行 ID 索引
    value_inputs: std::collections::HashMap<String, Entity<InputState>>,
    /// 范围起始值输入框实体，按行 ID 索引（BETWEEN 时使用）
    value_start_inputs: std::collections::HashMap<String, Entity<InputState>>,
    /// 范围结束值输入框实体，按行 ID 索引（BETWEEN 时使用）
    value_end_inputs: std::collections::HashMap<String, Entity<InputState>>,
    /// 输入框订阅，按行 ID 索引（避免被 drop）
    value_subscriptions: std::collections::HashMap<String, gpui::Subscription>,
}

// ========== 递归辅助函数（避免 borrow checker 问题）==========

/// 递归查找并更新条件列，同时返回是否需要重置操作符
fn update_condition_column_in_items(
    items: &mut Vec<FilterItem>,
    id: &str,
    column: String,
    valid_operators: &[FilterOperator],
) -> Option<FilterOperator> {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.column = column;
                if !valid_operators.contains(&row.operator) {
                    row.operator = valid_operators
                        .first()
                        .copied()
                        .unwrap_or(FilterOperator::Equal);
                }
                return Some(row.operator);
            }
            FilterItem::Group(group) => {
                if let Some(operator) = update_condition_column_in_items(
                    &mut group.children,
                    id,
                    column.clone(),
                    valid_operators,
                ) {
                    return Some(operator);
                }
            }
            _ => {}
        }
    }
    None
}

fn default_filter_operators() -> Vec<FilterOperator> {
    vec![
        FilterOperator::Equal,
        FilterOperator::NotEqual,
        FilterOperator::IsNull,
        FilterOperator::IsNotNull,
    ]
}

/// 按分组返回操作符列表
fn operator_groups_for_column(
    schema: Option<&TableSchema>,
    column: &str,
) -> SearchableVec<SelectGroup<FilterOperatorItem>> {
    let operators = schema
        .and_then(|s| s.columns.iter().find(|c| c.name == column))
        .map(operators_for_column)
        .unwrap_or_else(default_filter_operators);

    // 按类别分组
    let mut comparison = Vec::new();
    let mut range = Vec::new();
    let mut pattern = Vec::new();
    let mut list = Vec::new();
    let mut null = Vec::new();

    for op in operators {
        let item = FilterOperatorItem { op };
        match op.category() {
            OperatorCategory::Comparison => comparison.push(item),
            OperatorCategory::Range => range.push(item),
            OperatorCategory::Pattern => pattern.push(item),
            OperatorCategory::List => list.push(item),
            OperatorCategory::Null => null.push(item),
        }
    }

    let mut groups = SearchableVec::new(vec![]);
    if !comparison.is_empty() {
        let title: SharedString = t!(OperatorCategory::Comparison.i18n_key()).into();
        groups.push(SelectGroup::new(title).items(comparison));
    }
    if !range.is_empty() {
        let title: SharedString = t!(OperatorCategory::Range.i18n_key()).into();
        groups.push(SelectGroup::new(title).items(range));
    }
    if !pattern.is_empty() {
        let title: SharedString = t!(OperatorCategory::Pattern.i18n_key()).into();
        groups.push(SelectGroup::new(title).items(pattern));
    }
    if !list.is_empty() {
        let title: SharedString = t!(OperatorCategory::List.i18n_key()).into();
        groups.push(SelectGroup::new(title).items(list));
    }
    if !null.is_empty() {
        let title: SharedString = t!(OperatorCategory::Null.i18n_key()).into();
        groups.push(SelectGroup::new(title).items(null));
    }
    groups
}

/// 递归查找并更新条件操作符
fn update_condition_operator_in_items(
    items: &mut Vec<FilterItem>,
    id: &str,
    operator: FilterOperator,
) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.operator = operator;
                return true;
            }
            FilterItem::Group(group) => {
                if update_condition_operator_in_items(&mut group.children, id, operator) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 决定条件行使用哪种值控件（多选下拉 vs Input 文本）
///
/// ENUM/SET 列且操作符为 `=` / `!=` / `IN` / `NOT IN` 时使用多选下拉；
/// 其他场景保留文本输入。IS NULL/IS NOT NULL 不需要值控件。
fn use_multi_select_for_value(column: Option<&ColumnInfo>, operator: FilterOperator) -> bool {
    matches!(
        operator,
        FilterOperator::Equal
            | FilterOperator::NotEqual
            | FilterOperator::In
            | FilterOperator::NotIn
    ) && column.is_some_and(is_enum_column)
}

/// 解析多选值文本（逗号分隔）为值列表
fn parse_multi_values(text: &str) -> Vec<String> {
    text.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把多选值列表拼接回逗号分隔文本
fn join_multi_values(values: &[String]) -> String {
    values.join(", ")
}

/// ENUM 多选后的操作符联动决策：
/// - 选中 ≥ 2 个且当前为 `=` / `!=` → 切换为 `IN` / `NOT IN`（保持极性），标记为自动切换
/// - 减少到 ≤ 1 个且当前 `IN` / `NOT IN` 是自动切换来的 → 回切 `=` / `!=`
/// - 其他情况返回 None（不变），手动选择的 IN/NOT IN 不会被自动回切
fn operator_after_multi_select(
    current: FilterOperator,
    selected_count: usize,
    auto_switched: bool,
) -> Option<(FilterOperator, bool)> {
    match (selected_count >= 2, current, auto_switched) {
        (true, FilterOperator::Equal, _) => Some((FilterOperator::In, true)),
        (true, FilterOperator::NotEqual, _) => Some((FilterOperator::NotIn, true)),
        (false, FilterOperator::In, true) => Some((FilterOperator::Equal, false)),
        (false, FilterOperator::NotIn, true) => Some((FilterOperator::NotEqual, false)),
        _ => None,
    }
}

/// 手动切回单值操作符（`=` / `!=`）时的值归一化：
/// 多选值只保留第一个，避免生成 `col = 'a, b'` 这样的错误 SQL；无需调整时返回 None
fn normalize_value_for_single_operator(
    operator: FilterOperator,
    value_text: &str,
) -> Option<String> {
    if !matches!(operator, FilterOperator::Equal | FilterOperator::NotEqual) {
        return None;
    }
    let values = parse_multi_values(value_text);
    if values.len() > 1 {
        Some(values[0].clone())
    } else {
        None
    }
}

/// 取列的可选值（None 表示列不存在或非枚举列）
fn enum_values_for(column: Option<&ColumnInfo>) -> Option<Vec<String>> {
    let col = column?;
    if !is_enum_column(col) {
        return None;
    }
    let values = enum_values_for_column(col);
    if values.is_empty() {
        None
    } else {
        Some(values)
    }
}

/// 构建条件行的"单值"控件，ENUM 列 + = / != / IN / NOT IN 返回多选下拉标记，否则返回 Input。
///
/// 返回 `(控件 entity 索引, 初始订阅 key, value_text 当前值)`。
/// 调用方需要把 entity 存入对应的 HashMap，并注册订阅。
fn build_value_widget_kind(
    column: Option<&ColumnInfo>,
    operator: FilterOperator,
    initial_text: &str,
    window: &mut Window,
    cx: &mut Context<'_, VisualFilterBuilder>,
) -> ValueWidgetKind {
    if use_multi_select_for_value(column, operator) {
        // 多选下拉无持久 entity，选中状态直接以 ConditionRow.value_text 为唯一数据源
        return ValueWidgetKind::MultiSelect;
    }
    let placeholder = t!("Filter.placeholder_value").into_owned();
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
    if !initial_text.is_empty() {
        state.update(cx, |s, cx| {
            s.set_value(initial_text.to_string(), window, cx)
        });
    }
    ValueWidgetKind::Input(state)
}

/// 单值控件（Input 或 ENUM 多选下拉标记），用于筛选行的值区域。
enum ValueWidgetKind {
    Input(Entity<InputState>),
    /// ENUM/SET 多选下拉（无持久 entity，状态存于 ConditionRow.value_text）
    MultiSelect,
}

/// 递归查找条件所在列名
fn find_condition_column(items: &[FilterItem], id: &str) -> Option<String> {
    for item in items {
        match item {
            FilterItem::Condition(row) if row.id == id => return Some(row.column.clone()),
            FilterItem::Group(group) => {
                if let Some(col) = find_condition_column(&group.children, id) {
                    return Some(col);
                }
            }
            _ => {}
        }
    }
    None
}

/// 递归查找条件当前的 value_text
fn find_condition_value_text(items: &[FilterItem], id: &str) -> String {
    for item in items {
        match item {
            FilterItem::Condition(row) if row.id == id => return row.value_text.clone(),
            FilterItem::Group(group) => {
                let found = find_condition_value_text(&group.children, id);
                if !found.is_empty() {
                    return found;
                }
            }
            _ => {}
        }
    }
    String::new()
}

/// 递归查找并更新条件值
fn update_condition_value_in_items(items: &mut Vec<FilterItem>, id: &str, value: &str) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.value_text = value.to_string();
                return true;
            }
            FilterItem::Group(group) => {
                if update_condition_value_in_items(&mut group.children, id, value) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归查找条件并切换某个枚举值的选中状态；
/// 返回操作符联动结果（需要切换时为 Some(新操作符, 自动切换标记)）
fn toggle_enum_value_in_items(
    items: &mut Vec<FilterItem>,
    id: &str,
    value: &str,
) -> Option<Option<(FilterOperator, bool)>> {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                let mut values = parse_multi_values(&row.value_text);
                if let Some(pos) = values.iter().position(|v| v == value) {
                    values.remove(pos);
                } else {
                    values.push(value.to_string());
                }
                row.value_text = join_multi_values(&values);
                let decision =
                    operator_after_multi_select(row.operator, values.len(), row.op_auto_switched);
                if let Some((new_op, auto)) = decision {
                    row.operator = new_op;
                    row.op_auto_switched = auto;
                }
                return Some(decision);
            }
            FilterItem::Group(group) => {
                if let Some(found) = toggle_enum_value_in_items(&mut group.children, id, value) {
                    return Some(found);
                }
            }
            _ => {}
        }
    }
    None
}

/// 手动切换操作符后的归一化：清除自动切换标记；
/// ENUM 列切回 `=` / `!=` 时多选值只保留第一个
fn normalize_after_manual_operator_in_items(
    items: &mut Vec<FilterItem>,
    id: &str,
    is_enum: bool,
) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.op_auto_switched = false;
                if is_enum {
                    if let Some(normalized) =
                        normalize_value_for_single_operator(row.operator, &row.value_text)
                    {
                        row.value_text = normalized;
                    }
                }
                return true;
            }
            FilterItem::Group(group) => {
                if normalize_after_manual_operator_in_items(&mut group.children, id, is_enum) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归查找并更新范围起始值
fn update_condition_value_start_in_items(
    items: &mut Vec<FilterItem>,
    id: &str,
    value: &str,
) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.value_start = value.to_string();
                return true;
            }
            FilterItem::Group(group) => {
                if update_condition_value_start_in_items(&mut group.children, id, value) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归查找并更新范围结束值
fn update_condition_value_end_in_items(items: &mut Vec<FilterItem>, id: &str, value: &str) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.value_end = value.to_string();
                return true;
            }
            FilterItem::Group(group) => {
                if update_condition_value_end_in_items(&mut group.children, id, value) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归切换条件启用状态
fn toggle_condition_in_items(items: &mut Vec<FilterItem>, id: &str) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.enabled = !row.enabled;
                return true;
            }
            FilterItem::Group(group) => {
                if toggle_condition_in_items(&mut group.children, id) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归切换条件的逻辑操作符
fn toggle_condition_logic_in_items(items: &mut Vec<FilterItem>, id: &str) -> bool {
    for item in items.iter_mut() {
        match item {
            FilterItem::Condition(row) if row.id == id => {
                row.logic_operator = match row.logic_operator {
                    LogicOperator::And => LogicOperator::Or,
                    LogicOperator::Or => LogicOperator::And,
                };
                return true;
            }
            FilterItem::Group(group) => {
                if toggle_condition_logic_in_items(&mut group.children, id) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归查找分组，返回可变引用
fn find_group_row_mut<'a>(items: &'a mut Vec<FilterItem>, id: &str) -> Option<&'a mut GroupRow> {
    let mut rest = items.as_mut_slice();
    while let Some((first, tail)) = rest.split_first_mut() {
        rest = tail;
        if let FilterItem::Group(group) = first {
            if group.id == id {
                return Some(group);
            }
            if let Some(found) = find_group_row_mut(&mut group.children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// 递归从 items 中删除条件，返回是否找到并删除
fn delete_condition_from_items(items: &mut Vec<FilterItem>, id: &str) -> bool {
    for i in 0..items.len() {
        match &mut items[i] {
            FilterItem::Condition(row) if row.id == id => {
                items.remove(i);
                return true;
            }
            FilterItem::Group(group) => {
                if delete_condition_from_items(&mut group.children, id) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// 递归从 items 中删除分组，返回是否找到并删除
fn delete_group_from_items(items: &mut Vec<FilterItem>, id: &str) -> bool {
    for i in 0..items.len() {
        match &mut items[i] {
            FilterItem::Group(group) if group.id == id => {
                items.remove(i);
                return true;
            }
            FilterItem::Group(group) => {
                if delete_group_from_items(&mut group.children, id) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

impl VisualFilterBuilder {
    pub fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self {
            schema: None,
            filter_state: FilterState::new(),
            identifier_quote: IdentifierQuote::default(),
            collapsed_groups: std::collections::HashSet::new(),
            root_items: Vec::new(),
            column_selects: std::collections::HashMap::new(),
            operator_selects: std::collections::HashMap::new(),
            value_inputs: std::collections::HashMap::new(),
            value_start_inputs: std::collections::HashMap::new(),
            value_end_inputs: std::collections::HashMap::new(),
            value_subscriptions: std::collections::HashMap::new(),
        }
    }

    pub fn set_schema(&mut self, schema: TableSchema, _cx: &mut Context<Self>) {
        self.schema = Some(schema);
        // 通知重新渲染以更新列选择器
        _cx.notify();
    }

    pub fn get_where_clause(&self) -> String {
        self.filter_state.to_where_clause(self.identifier_quote)
    }

    pub fn get_order_by_clause(&self) -> String {
        self.filter_state.to_order_by_clause(self.identifier_quote)
    }

    /// 设置列名引用风格（按数据库类型，MySQL 反引号 / 其余双引号）
    pub fn set_identifier_quote(&mut self, quote: IdentifierQuote) {
        self.identifier_quote = quote;
    }

    pub fn add_sort_column(
        &mut self,
        column: &str,
        direction: ColumnSort,
        _cx: &mut Context<Self>,
    ) {
        tracing::info!(?direction, "Adding sort column");

        self.filter_state.apply_header_sort(column, direction);

        tracing::info!(
            sort_count = self.filter_state.sorts.len(),
            "Updated table sort"
        );
    }

    /// 从 root_items 树同步到 filter_state
    fn sync_filter_state(&mut self) {
        self.filter_state.root = FilterGroup::new(LogicOperator::And);
        for item in &self.root_items {
            match item {
                FilterItem::Condition(row) => {
                    let condition = row.to_condition_item(self.schema.as_ref());
                    self.filter_state.root.add_condition(condition);
                }
                FilterItem::Group(group_row) => {
                    let group = self.build_filter_group_from_row(group_row);
                    self.filter_state.root.add_group(group);
                }
            }
        }
    }

    /// 从 GroupRow 递归构建 FilterGroup
    fn build_filter_group_from_row(&self, row: &GroupRow) -> FilterGroup {
        let mut group = FilterGroup::new(row.logic_operator);
        group.enabled = row.enabled;
        for item in &row.children {
            match item {
                FilterItem::Condition(cr) => {
                    group.add_condition(cr.to_condition_item(self.schema.as_ref()));
                }
                FilterItem::Group(gr) => {
                    let nested = self.build_filter_group_from_row(gr);
                    group.add_group(nested);
                }
            }
        }
        group
    }

    fn add_condition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let schema = self.schema.clone();
        let first_col = schema
            .as_ref()
            .and_then(|s| s.columns.first())
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let first_op = schema
            .as_ref()
            .and_then(|s| s.columns.first())
            .map(operators_for_column)
            .and_then(|ops| ops.first().copied())
            .unwrap_or(FilterOperator::Equal);

        // 第一条条件使用 AND，后续条件从其 logic_operator 字段读取
        let row = ConditionRow::new(first_col.clone(), first_op, LogicOperator::And);
        let row_id = row.id.clone();

        // 创建列选择器
        let column_items: Vec<FilterColumnItem> = schema
            .as_ref()
            .map(|s| {
                s.columns
                    .iter()
                    .map(|c| FilterColumnItem {
                        name: c.name.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let selected_col_index = schema
            .as_ref()
            .and_then(|s| s.columns.iter().position(|c| c.name == first_col))
            .map(|i| IndexPath::new(i));

        let column_select_entity = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(column_items),
                selected_col_index,
                window,
                cx,
            )
        });

        // 订阅列选择事件
        let row_id_clone_for_col = row_id.clone();
        cx.subscribe_in(
            &column_select_entity,
            window,
            move |this, _, event: &SelectEvent<SearchableVec<FilterColumnItem>>, window, cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(col_name) = value {
                    this.update_condition_column(
                        &row_id_clone_for_col,
                        col_name.clone(),
                        window,
                        cx,
                    );
                }
            },
        )
        .detach();

        // 创建范围值输入框（BETWEEN 时使用）
        let value_start_input_entity = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Filter.placeholder_start").into_owned())
        });
        let value_end_input_entity = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Filter.placeholder_end").into_owned())
        });

        // 观察范围起始值输入变化
        let row_id_clone_for_val_start = row_id.clone();
        let value_start_input_clone = value_start_input_entity.clone();
        let val_start_sub = cx.observe(&value_start_input_entity, move |this, _, cx| {
            let text = value_start_input_clone.read(cx).text().to_string();
            this.update_condition_value_start(&row_id_clone_for_val_start, text);
            cx.notify();
        });

        // 观察范围结束值输入变化
        let row_id_clone_for_val_end = row_id.clone();
        let value_end_input_clone = value_end_input_entity.clone();
        let val_end_sub = cx.observe(&value_end_input_entity, move |this, _, cx| {
            let text = value_end_input_clone.read(cx).text().to_string();
            this.update_condition_value_end(&row_id_clone_for_val_end, text);
            cx.notify();
        });

        // 创建操作符选择器（分组）
        let operator_groups = operator_groups_for_column(schema.as_ref(), &first_col);

        let selected_op_index = operator_groups.position(&first_op);

        let operator_select_entity =
            cx.new(|cx| SelectState::new(operator_groups, selected_op_index, window, cx));

        // 订阅操作符选择事件
        let row_id_clone_for_op = row_id.clone();
        cx.subscribe_in(
            &operator_select_entity,
            window,
            move |this,
                  _,
                  event: &SelectEvent<SearchableVec<SelectGroup<FilterOperatorItem>>>,
                  window,
                  cx| {
                let SelectEvent::Confirm(value) = event;
                if let Some(op) = value {
                    this.update_condition_operator(&row_id_clone_for_op, *op, window, cx);
                }
            },
        )
        .detach();

        // 创建值控件（ENUM 列 + = / != / IN / NOT IN 用多选下拉，其他用 Input）
        let column_info = schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == first_col));
        let value_kind = build_value_widget_kind(column_info, first_op, "", window, cx);
        let val_sub = match &value_kind {
            ValueWidgetKind::Input(input) => {
                let row_id_clone_for_val = row_id.clone();
                let value_input_clone = input.clone();
                Some(cx.observe(input, move |this, _, cx| {
                    let text = value_input_clone.read(cx).text().to_string();
                    this.update_condition_value(&row_id_clone_for_val, text);
                    cx.notify();
                }))
            }
            ValueWidgetKind::MultiSelect => None,
        };

        self.root_items.push(FilterItem::Condition(row));
        self.column_selects
            .insert(row_id.clone(), column_select_entity);
        self.operator_selects
            .insert(row_id.clone(), operator_select_entity);
        if let ValueWidgetKind::Input(input) = value_kind {
            self.value_inputs.insert(row_id.clone(), input);
        }
        self.value_start_inputs
            .insert(row_id.clone(), value_start_input_entity);
        self.value_end_inputs
            .insert(row_id.clone(), value_end_input_entity);
        // 存储订阅，防止被 drop
        if let Some(sub) = val_sub {
            self.value_subscriptions.insert(row_id.clone(), sub);
        }
        self.value_subscriptions
            .insert(format!("{}_start", row_id), val_start_sub);
        self.value_subscriptions
            .insert(format!("{}_end", row_id), val_end_sub);
        self.sync_filter_state();
        cx.notify();
    }

    /// 在所有分组中递归查找并更新条件列
    fn update_condition_column(
        &mut self,
        id: &str,
        column: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let valid_operators = self
            .schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == column))
            .map(operators_for_column)
            .unwrap_or_else(default_filter_operators);

        let new_operator = update_condition_column_in_items(
            &mut self.root_items,
            id,
            column.clone(),
            &valid_operators,
        );

        if let Some(selected_operator) = new_operator {
            if let Some(select) = self.operator_selects.get(id) {
                let operator_groups = operator_groups_for_column(self.schema.as_ref(), &column);
                select.update(cx, |state, cx| {
                    state.set_items(operator_groups, window, cx);
                    state.set_selected_value(&selected_operator, window, cx);
                    cx.notify();
                });
            }
            // 列变化可能影响值控件类型（ENUM 切非 ENUM / 反之 / 操作符裁剪）
            self.rebuild_value_widget_for_row(id, &column, selected_operator, window, cx);
        }
        self.sync_filter_state();
        cx.notify();
    }

    /// 在所有分组中递归查找并更新条件操作符
    fn update_condition_operator(
        &mut self,
        id: &str,
        operator: FilterOperator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !update_condition_operator_in_items(&mut self.root_items, id, operator) {
            return;
        }
        // 取当前行所在列名以判断值控件类型
        let column_name = find_condition_column(&self.root_items, id).unwrap_or_default();
        // 手动切换操作符：清除自动切换标记；ENUM 列切回单值操作符时只保留第一个选中值
        let is_enum = self
            .schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == column_name))
            .map(is_enum_column)
            .unwrap_or(false);
        normalize_after_manual_operator_in_items(&mut self.root_items, id, is_enum);
        self.rebuild_value_widget_for_row(id, &column_name, operator, window, cx);
        self.sync_filter_state();
    }

    /// 切换 ENUM 多选值，并按选中数量联动操作符（= / != 与 IN / NOT IN 互转）。
    ///
    /// 注意：这里直接更新 operator 并同步操作符下拉显示，不走
    /// `update_condition_operator` 的重建路径，避免销毁正在交互的多选菜单。
    fn toggle_enum_value(
        &mut self,
        id: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(decision) = toggle_enum_value_in_items(&mut self.root_items, id, value) else {
            return;
        };
        if let Some((new_op, _)) = decision {
            if let Some(select) = self.operator_selects.get(id) {
                select.update(cx, |state, cx| {
                    state.set_selected_value(&new_op, window, cx);
                    cx.notify();
                });
            }
        }
        self.sync_filter_state();
        cx.notify();
    }

    /// 根据当前列类型与操作符重建值控件（多选下拉 / Input），保留已有 value_text。
    fn rebuild_value_widget_for_row(
        &mut self,
        id: &str,
        column: &str,
        operator: FilterOperator,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let column_info = self
            .schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == column));
        let current_value = find_condition_value_text(&self.root_items, id);

        // 移除旧控件
        self.value_inputs.remove(id);
        self.value_subscriptions.remove(id);

        if !operator.needs_value() || operator.needs_two_values() {
            // BETWEEN 不走单值控件；IS NULL/IS NOT NULL 不需要控件。
            return;
        }

        let value_kind = build_value_widget_kind(column_info, operator, &current_value, window, cx);
        if let ValueWidgetKind::Input(input) = &value_kind {
            let row_id = id.to_string();
            let value_input_clone = input.clone();
            let sub = cx.observe(input, move |this, _, cx| {
                let text = value_input_clone.read(cx).text().to_string();
                this.update_condition_value(&row_id, text);
                cx.notify();
            });
            self.value_subscriptions.insert(id.to_string(), sub);
        }
        if let ValueWidgetKind::Input(input) = value_kind {
            self.value_inputs.insert(id.to_string(), input);
        }
    }

    fn add_group(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group_row = GroupRow::new(LogicOperator::And);
        let group_id = group_row.id.clone();
        self.root_items.push(FilterItem::Group(group_row));
        self.add_condition_to_group(&group_id, window, cx);
    }

    /// 清除所有筛选条件
    fn clear_all(&mut self, cx: &mut Context<Self>) {
        self.root_items.clear();
        self.collapsed_groups.clear();
        self.column_selects.clear();
        self.operator_selects.clear();
        self.value_inputs.clear();
        self.value_start_inputs.clear();
        self.value_end_inputs.clear();
        self.value_subscriptions.clear();
        self.filter_state = FilterState::new();
        cx.notify();
    }

    fn add_group_to_group(
        &mut self,
        parent_group_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(parent) = find_group_row_mut(&mut self.root_items, parent_group_id) {
            let group_row = GroupRow::new(LogicOperator::And);
            let group_id = group_row.id.clone();
            parent.children.push(FilterItem::Group(group_row));
            self.collapsed_groups.remove(parent_group_id);
            self.sync_filter_state();
            cx.notify();
            // 复用 add_condition_to_group 来创建初始条件及完整订阅
            self.add_condition_to_group(&group_id, window, cx);
        }
    }

    /// 添加条件到指定分组内
    fn add_condition_to_group(
        &mut self,
        parent_group_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(parent) = find_group_row_mut(&mut self.root_items, parent_group_id) {
            let schema = self.schema.clone();
            let first_col = schema
                .as_ref()
                .and_then(|s| s.columns.first())
                .map(|c| c.name.clone())
                .unwrap_or_default();
            let first_op = schema
                .as_ref()
                .and_then(|s| s.columns.first())
                .map(operators_for_column)
                .and_then(|ops| ops.first().copied())
                .unwrap_or(FilterOperator::Equal);

            let row = ConditionRow::new(first_col.clone(), first_op, LogicOperator::And);
            let row_id = row.id.clone();

            // 创建列选择器
            let column_items: Vec<FilterColumnItem> = schema
                .as_ref()
                .map(|s| {
                    s.columns
                        .iter()
                        .map(|c| FilterColumnItem {
                            name: c.name.clone(),
                        })
                        .collect()
                })
                .unwrap_or_default();

            let selected_col_index = schema
                .as_ref()
                .and_then(|s| s.columns.iter().position(|c| c.name == first_col))
                .map(|i| IndexPath::new(i));

            let column_select_entity = cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(column_items),
                    selected_col_index,
                    window,
                    cx,
                )
            });

            // 订阅列选择事件
            let row_id_clone = row_id.clone();
            cx.subscribe_in(
                &column_select_entity,
                window,
                move |this, _, event: &SelectEvent<SearchableVec<FilterColumnItem>>, window, cx| {
                    let SelectEvent::Confirm(value) = event;
                    if let Some(col_name) = value {
                        this.update_condition_column(&row_id_clone, col_name.clone(), window, cx);
                    }
                },
            )
            .detach();

            // 创建范围值输入框
            let value_start_input_entity =
                cx.new(|cx| InputState::new(window, cx).placeholder("起始值".to_string()));
            let value_end_input_entity =
                cx.new(|cx| InputState::new(window, cx).placeholder("结束值".to_string()));

            // 观察范围起始值输入变化
            let row_id_clone_start = row_id.clone();
            let value_start_input_clone = value_start_input_entity.clone();
            let val_start_sub = cx.observe(&value_start_input_entity, move |this, _, cx| {
                let text = value_start_input_clone.read(cx).text().to_string();
                this.update_condition_value_start(&row_id_clone_start, text);
                cx.notify();
            });

            // 观察范围结束值输入变化
            let row_id_clone_end = row_id.clone();
            let value_end_input_clone = value_end_input_entity.clone();
            let val_end_sub = cx.observe(&value_end_input_entity, move |this, _, cx| {
                let text = value_end_input_clone.read(cx).text().to_string();
                this.update_condition_value_end(&row_id_clone_end, text);
                cx.notify();
            });

            // 创建操作符选择器（分组）
            let operator_groups = operator_groups_for_column(schema.as_ref(), &first_col);

            let selected_op_index = operator_groups.position(&first_op);

            let operator_select_entity =
                cx.new(|cx| SelectState::new(operator_groups, selected_op_index, window, cx));

            // 订阅操作符选择事件
            let row_id_clone_op = row_id.clone();
            cx.subscribe_in(
                &operator_select_entity,
                window,
                move |this,
                      _,
                      event: &SelectEvent<SearchableVec<SelectGroup<FilterOperatorItem>>>,
                      window,
                      cx| {
                    let SelectEvent::Confirm(value) = event;
                    if let Some(op) = value {
                        this.update_condition_operator(&row_id_clone_op, *op, window, cx);
                    }
                },
            )
            .detach();

            // 创建值控件（ENUM 列 + = / != / IN / NOT IN 用多选下拉，其他用 Input）
            let column_info = schema
                .as_ref()
                .and_then(|s| s.columns.iter().find(|c| c.name == first_col));
            let value_kind = build_value_widget_kind(column_info, first_op, "", window, cx);
            let val_sub = match &value_kind {
                ValueWidgetKind::Input(input) => {
                    let row_id_clone_val = row_id.clone();
                    let value_input_clone = input.clone();
                    Some(cx.observe(input, move |this, _, cx| {
                        let text = value_input_clone.read(cx).text().to_string();
                        this.update_condition_value(&row_id_clone_val, text);
                        cx.notify();
                    }))
                }
                ValueWidgetKind::MultiSelect => None,
            };

            parent.children.push(FilterItem::Condition(row));
            self.column_selects
                .insert(row_id.clone(), column_select_entity);
            self.operator_selects
                .insert(row_id.clone(), operator_select_entity);
            if let ValueWidgetKind::Input(input) = value_kind {
                self.value_inputs.insert(row_id.clone(), input);
            }
            self.value_start_inputs
                .insert(row_id.clone(), value_start_input_entity);
            self.value_end_inputs
                .insert(row_id.clone(), value_end_input_entity);
            if let Some(sub) = val_sub {
                self.value_subscriptions.insert(row_id.clone(), sub);
            }
            self.value_subscriptions
                .insert(format!("{}_start", row_id), val_start_sub);
            self.value_subscriptions
                .insert(format!("{}_end", row_id), val_end_sub);
            // 添加条件后展开分组（避免用户看不到刚添加的条件）
            self.collapsed_groups.remove(parent_group_id);
            self.sync_filter_state();
            cx.notify();
        }
    }

    fn toggle_group_collapse(&mut self, group_id: &str, cx: &mut Context<Self>) {
        if self.collapsed_groups.contains(group_id) {
            self.collapsed_groups.remove(group_id);
        } else {
            self.collapsed_groups.insert(group_id.to_string());
        }
        cx.notify();
    }

    fn delete_condition(&mut self, id: &str, cx: &mut Context<Self>) {
        delete_condition_from_items(&mut self.root_items, id);
        self.column_selects.remove(id);
        self.operator_selects.remove(id);
        self.value_inputs.remove(id);
        self.value_start_inputs.remove(id);
        self.value_end_inputs.remove(id);
        self.value_subscriptions.remove(id);
        self.sync_filter_state();
        cx.notify();
    }

    fn delete_group(&mut self, id: &str, cx: &mut Context<Self>) {
        // 先收集所有需要清理的 ID
        let ids_to_remove = self.collect_ids_for_cleanup(id);
        for row_id in &ids_to_remove {
            self.column_selects.remove(row_id);
            self.operator_selects.remove(row_id);
            self.value_inputs.remove(row_id);
            self.value_start_inputs.remove(row_id);
            self.value_end_inputs.remove(row_id);
            self.value_subscriptions.remove(row_id);
        }
        delete_group_from_items(&mut self.root_items, id);
        self.collapsed_groups.remove(id);
        self.sync_filter_state();
        cx.notify();
    }

    /// 递归收集分组及其嵌套分组内的所有条件行 ID
    fn collect_ids_for_cleanup(&self, group_id: &str) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(group) = self.find_group_by_id(&self.root_items, group_id) {
            self.collect_condition_ids_recursive(group, &mut ids);
        }
        ids
    }

    fn find_group_by_id<'a>(&'a self, items: &'a [FilterItem], id: &str) -> Option<&'a GroupRow> {
        for item in items {
            match item {
                FilterItem::Group(group) if group.id == id => return Some(group),
                FilterItem::Group(group) => {
                    if let Some(found) = self.find_group_by_id(&group.children, id) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn collect_condition_ids_recursive(&self, group: &GroupRow, out: &mut Vec<String>) {
        for item in &group.children {
            match item {
                FilterItem::Condition(row) => out.push(row.id.clone()),
                FilterItem::Group(nested) => self.collect_condition_ids_recursive(nested, out),
            }
        }
    }

    fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(group) = find_group_row_mut(&mut self.root_items, id) {
            group.enabled = !group.enabled;
        }
        self.sync_filter_state();
        cx.notify();
    }

    fn toggle_group_logic(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(group) = find_group_row_mut(&mut self.root_items, id) {
            group.logic_operator = match group.logic_operator {
                LogicOperator::And => LogicOperator::Or,
                LogicOperator::Or => LogicOperator::And,
            };
        }
        self.sync_filter_state();
        cx.notify();
    }

    fn toggle_condition(&mut self, id: &str, cx: &mut Context<Self>) {
        toggle_condition_in_items(&mut self.root_items, id);
        self.sync_filter_state();
        cx.notify();
    }

    fn update_condition_value(&mut self, id: &str, value: String) {
        if update_condition_value_in_items(&mut self.root_items, id, &value) {
            self.sync_filter_state();
        }
    }

    fn update_condition_value_start(&mut self, id: &str, value: String) {
        if update_condition_value_start_in_items(&mut self.root_items, id, &value) {
            self.sync_filter_state();
        }
    }

    fn update_condition_value_end(&mut self, id: &str, value: String) {
        if update_condition_value_end_in_items(&mut self.root_items, id, &value) {
            self.sync_filter_state();
        }
    }

    fn toggle_condition_logic(&mut self, id: &str, cx: &mut Context<Self>) {
        toggle_condition_logic_in_items(&mut self.root_items, id);
        cx.notify();
    }

    fn handle_apply_click(&self, cx: &mut Context<Self>) {
        cx.emit(FilterEditorEvent::QueryApply);
    }

    /// 收集所有需要渲染的筛选项（嵌套结构）
    fn collect_render_items(&self) -> Vec<RenderItem> {
        let mut items = Vec::new();
        for (idx, item) in self.root_items.iter().enumerate() {
            items.push(self.collect_items_recursive(item, idx, idx == 0));
        }
        items
    }

    fn collect_items_recursive(&self, item: &FilterItem, idx: usize, is_first: bool) -> RenderItem {
        match item {
            FilterItem::Condition(row) => RenderItem::Condition(RenderConditionRow {
                row: row.clone(),
                idx,
            }),
            FilterItem::Group(group) => {
                let mut children = Vec::new();
                for (child_idx, child) in group.children.iter().enumerate() {
                    children.push(self.collect_items_recursive(child, child_idx, child_idx == 0));
                }
                RenderItem::Group {
                    group: group.clone(),
                    children,
                    is_collapsed: self.collapsed_groups.contains(&group.id),
                    is_first,
                }
            }
        }
    }

    /// 渲染条件行
    fn render_condition_row(
        &self,
        cr: &RenderConditionRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let row = &cr.row;
        let row_id = row.id.clone();
        let row_id_for_click = row.id.clone();
        let row_id_for_logic = row.id.clone();
        let row_id_for_delete = row.id.clone();
        let is_enabled = row.enabled;
        let column_select = self.column_selects.get(&row.id);
        let operator_select = self.operator_selects.get(&row.id);
        let value_input = self.value_inputs.get(&row.id);
        let value_start_input = self.value_start_inputs.get(&row.id);
        let value_end_input = self.value_end_inputs.get(&row.id);
        let logic_is_and = matches!(row.logic_operator, LogicOperator::And);

        // 解析列元数据，决定值控件类型
        let column_info = self
            .schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == row.column));

        const LOGIC_TOGGLE_WIDTH: gpui::Pixels = px(48.);

        // 逻辑操作符选择器（根级别的第一条条件不显示）
        let logic_toggle = if cr.idx > 0 {
            gpui::div()
                .w(LOGIC_TOGGLE_WIDTH)
                .flex()
                .justify_center()
                .items_center()
                .text_xs()
                .py_px()
                .rounded_full()
                .bg(if logic_is_and {
                    theme.success
                } else {
                    theme.warning
                })
                .text_color(theme.primary_foreground)
                .font_weight(gpui::FontWeight::MEDIUM)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_condition_logic(&row_id_for_logic, cx);
                    }),
                )
                .child(if logic_is_and { "AND" } else { "OR" })
        } else {
            gpui::div().w(LOGIC_TOGGLE_WIDTH)
        };

        // 值输入区域
        let value_area: gpui::Div = if row.operator.needs_two_values() {
            gpui::div()
                .flex()
                .items_center()
                .gap_1()
                .flex_1()
                .child(
                    gpui::div()
                        .flex_1()
                        .h_7()
                        .when_some(value_start_input, |el, input| {
                            el.child(Input::new(input).small())
                        }),
                )
                .child(
                    gpui::div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .px_1()
                        .child("AND"),
                )
                .child(
                    gpui::div()
                        .flex_1()
                        .h_7()
                        .when_some(value_end_input, |el, input| {
                            el.child(Input::new(input).small())
                        }),
                )
        } else if row.operator.needs_value() {
            // ENUM/SET 列 + =/!=/IN/NOT IN 走多选下拉，其他走 Input
            if use_multi_select_for_value(column_info, row.operator) {
                gpui::div()
                    .flex_1()
                    .h_7()
                    .overflow_hidden()
                    .child(self.render_enum_multi_select(&row.id, column_info, cx))
            } else {
                gpui::div()
                    .flex_1()
                    .h_7()
                    .when_some(value_input, |el, input| el.child(Input::new(input).small()))
            }
        } else {
            gpui::div().flex_1()
        };

        gpui::div()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(if is_enabled {
                theme.secondary
            } else {
                theme.muted
            })
            .opacity(if is_enabled { 1.0 } else { 0.6 })
            .child(logic_toggle)
            .child(
                Checkbox::new(SharedString::from(format!("cond-check-{}", row_id.clone())))
                    .checked(is_enabled)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_condition(&row_id_for_click, cx);
                    })),
            )
            .child(
                gpui::div()
                    .w(px(140.))
                    .h_7()
                    .when_some(column_select, |el, select| {
                        el.child(Select::new(select).small())
                    }),
            )
            .child(
                gpui::div()
                    .w(px(100.))
                    .h_7()
                    .when_some(operator_select, |el, select| {
                        el.child(Select::new(select).small().menu_width(px(180.)))
                    }),
            )
            .child(value_area)
            .child(
                Button::new(format!("del-{}", row_id.clone()))
                    .small()
                    .ghost()
                    .icon(IconName::Trash)
                    .tooltip(t!("Filter.delete_condition"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delete_condition(&row_id_for_delete, cx);
                    })),
            )
    }

    /// 渲染 ENUM/SET 多选值下拉：勾选即生效，菜单保持打开（同列可见性菜单的模式）。
    ///
    /// 选中状态以 `ConditionRow.value_text`（逗号分隔）为唯一数据源，
    /// 菜单条目在重建时实时读取，勾选变化通过 `toggle_enum_value` 写回并联动操作符。
    fn render_enum_multi_select(
        &self,
        row_id: &str,
        column_info: Option<&ColumnInfo>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let items = enum_values_for(column_info).unwrap_or_default();
        let current_text = find_condition_value_text(&self.root_items, row_id);
        let label = if current_text.trim().is_empty() {
            t!("Filter.placeholder_value").into_owned()
        } else {
            current_text
        };
        let this_weak = cx.entity().downgrade();
        let row_id_owned = row_id.to_string();

        Button::new(SharedString::from(format!("enum-multi-{}", row_id)))
            .small()
            .w_full()
            .label(label)
            .dropdown_menu(move |menu, _window, _cx| {
                items
                    .iter()
                    .fold(menu, |menu, value| {
                        let value = value.clone();
                        let value_for_click = value.clone();
                        let weak_for_check = this_weak.clone();
                        let weak_for_click = this_weak.clone();
                        let rid_for_check = row_id_owned.clone();
                        let rid_for_click = row_id_owned.clone();
                        menu.item(
                            PopupMenuItem::element(move |_window, cx| {
                                let checked = weak_for_check
                                    .upgrade()
                                    .map(|this| {
                                        let text = find_condition_value_text(
                                            &this.read(cx).root_items,
                                            &rid_for_check,
                                        );
                                        parse_multi_values(&text).iter().any(|v| v == &value)
                                    })
                                    .unwrap_or(false);
                                let check_icon = if checked {
                                    Icon::new(IconName::Check)
                                        .xsmall()
                                        .text_color(cx.theme().success_foreground)
                                } else {
                                    Icon::empty().xsmall()
                                };
                                h_flex()
                                    .w_full()
                                    .gap_1()
                                    .items_center()
                                    .child(check_icon)
                                    .child(gpui::div().flex_1().child(value.clone()))
                            })
                            .on_click(move |_, window, cx| {
                                if let Some(this) = weak_for_click.upgrade() {
                                    this.update(cx, |this, cx| {
                                        this.toggle_enum_value(
                                            &rid_for_click,
                                            &value_for_click,
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            }),
                        )
                    })
                    .keep_open(true)
            })
    }

    /// 渲染分组（包含标题和子项）
    fn render_group(
        &self,
        group: &GroupRow,
        children: Vec<RenderItem>,
        is_collapsed: bool,
        is_first: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 提取所有需要的值，避免 borrow checker 问题
        let group_id = group.id.clone();
        let group_id_for_logic = group.id.clone();
        let logic_is_and = matches!(group.logic_operator, LogicOperator::And);
        let group_id_for_collapse = group.id.clone();
        let group_id_for_toggle = group.id.clone();
        let group_id_for_delete = group.id.clone();
        let group_id_for_add_cond = group.id.clone();
        let group_id_for_add_group = group.id.clone();
        let is_enabled = group.enabled;

        // 提取主题颜色
        let theme = cx.theme();
        let border_color = theme.border;
        let background_color = if is_enabled {
            theme.secondary.opacity(0.3)
        } else {
            theme.muted
        };
        let primary_bg = theme.primary;
        let primary_fg = theme.primary_foreground;
        let success_color = theme.success;
        let warning_color = theme.warning;

        // 预渲染子项
        let child_elements: Vec<gpui::AnyElement> = if is_collapsed {
            Vec::new()
        } else {
            children
                .into_iter()
                .map(|item| self.render_item(item, cx))
                .collect()
        };

        gpui::div()
            .flex()
            .flex_col()
            .gap_1()
            .ml_6()
            .border_1()
            .border_color(border_color)
            .rounded_md()
            .p_2()
            .bg(background_color)
            .opacity(if is_enabled { 1.0 } else { 0.6 })
            // 分组标题栏
            .child(
                gpui::div()
                    .flex()
                    .items_center()
                    .gap_2()
                    // 非首项时显示 AND/OR 徽章
                    .when(!is_first, |el| {
                        el.child(
                            gpui::div()
                                .text_xs()
                                .px_2()
                                .py_px()
                                .rounded_full()
                                .bg(if logic_is_and {
                                    success_color
                                } else {
                                    warning_color
                                })
                                .text_color(primary_fg)
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.toggle_group_logic(&group_id_for_logic, cx);
                                    }),
                                )
                                .child(if logic_is_and { "AND" } else { "OR" }),
                        )
                    })
                    .child(
                        gpui::div()
                            .text_xs()
                            .px_2()
                            .py_px()
                            .rounded_full()
                            .bg(primary_bg)
                            .text_color(primary_fg)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(t!("Filter.group")),
                    )
                    .child(
                        Button::new(format!("toggle-group-{}", group_id.clone()))
                            .small()
                            .ghost()
                            .icon(if is_collapsed {
                                IconName::ChevronRight
                            } else {
                                IconName::ChevronDown
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_group_collapse(&group_id_for_collapse, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!(
                            "group-check-{}",
                            group_id.clone()
                        )))
                        .checked(is_enabled)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_group(&group_id_for_toggle, cx);
                        })),
                    )
                    .child(
                        Button::new(format!("add-cond-to-group-{}", group_id.clone()))
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .tooltip(t!("Filter.add_condition_to_group"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_condition_to_group(&group_id_for_add_cond, window, cx);
                            })),
                    )
                    .child(
                        Button::new(format!("add-group-to-group-{}", group_id.clone()))
                            .small()
                            .ghost()
                            .icon(IconName::Folder)
                            .tooltip(t!("Filter.add_subgroup"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_group_to_group(&group_id_for_add_group, window, cx);
                            })),
                    )
                    .child(
                        Button::new(format!("del-group-{}", group_id.clone()))
                            .small()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip(t!("Filter.delete_group"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.delete_group(&group_id_for_delete, cx);
                            })),
                    ),
            )
            // 子项容器
            .children(child_elements)
    }

    /// 渲染单个 RenderItem（递归）
    fn render_item(&self, item: RenderItem, cx: &mut Context<Self>) -> gpui::AnyElement {
        match item {
            RenderItem::Condition(cr) => self.render_condition_row(&cr, cx).into_any_element(),
            RenderItem::Group {
                group,
                children,
                is_collapsed,
                is_first,
            } => self
                .render_group(&group, children, is_collapsed, is_first, cx)
                .into_any_element(),
        }
    }
}

/// 渲染项（嵌套结构，组包含其子项）
enum RenderItem {
    Condition(RenderConditionRow),
    Group {
        group: GroupRow,
        children: Vec<RenderItem>,
        is_collapsed: bool,
        is_first: bool,
    },
}

struct RenderConditionRow {
    row: ConditionRow,
    idx: usize,
}

impl Render for VisualFilterBuilder {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_filters = !self.root_items.is_empty();

        // 先收集渲染项，避免在闭包中多次访问 cx
        let render_items = self.collect_render_items();

        // 预渲染所有项（避免在闭包中捕获 cx）
        let rendered_items: Vec<gpui::AnyElement> = render_items
            .into_iter()
            .map(|item| self.render_item(item, cx))
            .collect();

        // 提取主题颜色
        let theme = cx.theme();
        let border_color = theme.border;
        let background_color = theme.background;
        let primary_color = theme.primary;
        let muted_foreground_color = theme.muted_foreground;

        gpui::div()
            .flex()
            .flex_col()
            .w_full()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(border_color)
            .bg(background_color)
            // WHERE 分区
            .child(
                gpui::div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    // 标题栏
                    .child(
                        gpui::div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(
                                gpui::div().flex().items_center().gap_2().child(
                                    gpui::div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(primary_color)
                                        .child(t!("Filter.where_clause")),
                                    // )
                                    // .child(
                                    //     gpui::div()
                                    //         .text_xs()
                                    //         .px_2()
                                    //         .py_px()
                                    //         .rounded_full()
                                    //         .bg(secondary_color)
                                    //         .text_color(primary_color)
                                    //         .font_weight(gpui::FontWeight::MEDIUM)
                                    //         .child(logic_label),
                                ),
                            )
                            .child(
                                gpui::div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new("add-condition")
                                            .small()
                                            .icon(IconName::Plus)
                                            .ghost()
                                            .tooltip(t!("Filter.add_condition"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_condition(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("add-group")
                                            .small()
                                            .icon(IconName::Folder)
                                            .ghost()
                                            .tooltip(t!("Filter.add_group"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.add_group(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("clear-btn")
                                            .small()
                                            .icon(IconName::Trash)
                                            .ghost()
                                            .tooltip(t!("Filter.clear_all"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clear_all(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("apply-btn")
                                            .small()
                                            .icon(IconName::Check)
                                            .border_1()
                                            .border_color(border_color)
                                            .tooltip(t!("Filter.apply_filter"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.handle_apply_click(cx);
                                            })),
                                    ),
                            ),
                    )
                    // 条件列表容器（限制最大高度并支持滚动）
                    .child(
                        gpui::div()
                            .id("filter-conditions-list")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .child(
                                gpui::div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .children(rendered_items)
                                    .when(!has_filters, |el| {
                                        el.child(
                                            gpui::div()
                                                .text_sm()
                                                .text_color(muted_foreground_color)
                                                .px_3()
                                                .py_2()
                                                .child(t!("Filter.empty_hint")),
                                        )
                                    }),
                            ),
                    ),
            )
    }
}

impl EventEmitter<FilterEditorEvent> for VisualFilterBuilder {}

// ========== 向后兼容的 TableFilterEditor ==========

pub struct TableFilterEditor {
    inner: Entity<VisualFilterBuilder>,
}

impl TableFilterEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inner = cx.new(|cx| VisualFilterBuilder::new(window, cx));
        let this = Self { inner };
        // 转发 inner 的 FilterEditorEvent
        cx.subscribe(&this.inner, |_this, _, evt: &FilterEditorEvent, cx| {
            cx.emit(evt.clone());
        })
        .detach();
        this
    }

    pub fn get_where_clause(&self, cx: &App) -> String {
        self.inner.read(cx).get_where_clause()
    }

    pub fn get_order_by_clause(&self, cx: &App) -> String {
        self.inner.read(cx).get_order_by_clause()
    }

    /// 设置列名引用风格（按数据库类型）
    pub fn set_identifier_quote(&mut self, quote: IdentifierQuote, cx: &mut Context<Self>) {
        self.inner
            .update(cx, |inner, _| inner.set_identifier_quote(quote));
    }

    pub fn set_schema(&mut self, schema: TableSchema, cx: &mut Context<Self>) {
        self.inner
            .update(cx, |inner, cx| inner.set_schema(schema, cx));
    }

    pub fn add_sort_column(&mut self, column: &str, direction: ColumnSort, cx: &mut Context<Self>) {
        self.inner
            .update(cx, |inner, cx| inner.add_sort_column(column, direction, cx));
    }
}

impl Render for TableFilterEditor {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.inner.clone()
    }
}

impl EventEmitter<FilterEditorEvent> for TableFilterEditor {}

// ========== 测试（保留）==========
#[cfg(test)]
mod tests {
    use super::*;

    fn sample_schema() -> TableSchema {
        TableSchema {
            columns: vec![
                ColumnInfo {
                    name: "name".into(),
                    data_type: "VARCHAR".into(),
                    is_nullable: true,
                    is_primary_key: false,
                    is_generated: false,
                    default_value: None,
                    comment: None,
                    charset: None,
                    collation: None,
                    enum_values: None,
                },
                ColumnInfo {
                    name: "age".into(),
                    data_type: "INT".into(),
                    is_nullable: false,
                    is_primary_key: false,
                    is_generated: false,
                    default_value: None,
                    comment: None,
                    charset: None,
                    collation: None,
                    enum_values: None,
                },
                ColumnInfo {
                    name: "created_at".into(),
                    data_type: "TIMESTAMP".into(),
                    is_nullable: false,
                    is_primary_key: false,
                    is_generated: false,
                    default_value: None,
                    comment: None,
                    charset: None,
                    collation: None,
                    enum_values: None,
                },
            ],
        }
    }

    fn labels_for(text: &str, current_word: &str) -> Vec<String> {
        let zero = lsp_types::Position::new(0, 0);
        suggest_items(&sample_schema(), current_word, Range::new(zero, zero), text)
            .into_iter()
            .map(|item| item.label)
            .collect()
    }

    #[test]
    fn character_filter_quotes_numeric_values_for_all_value_shapes() {
        let mut schema = sample_schema();
        schema.columns[0].data_type = "CHAR(10)".into();
        let mut row = ConditionRow::new("name".into(), FilterOperator::Equal, LogicOperator::And);
        for (operator, value, start, end, expected) in [
            (FilterOperator::Equal, "00123", "", "", "\"name\" = '00123'"),
            (FilterOperator::Like, "123%", "", "", "\"name\" LIKE '123%'"),
            (
                FilterOperator::In,
                "001, 002",
                "",
                "",
                "\"name\" IN ('001', '002')",
            ),
            (
                FilterOperator::Between,
                "",
                "001",
                "099",
                "\"name\" BETWEEN '001' AND '099'",
            ),
        ] {
            row.operator = operator;
            row.value_text = value.into();
            row.value_start = start.into();
            row.value_end = end.into();
            assert_eq!(
                row.to_condition_item(Some(&schema))
                    .to_sql(IdentifierQuote::Double)
                    .as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn datetime_filter_quotes_values_and_numeric_filter_preserves_numbers() {
        let mut schema = sample_schema();
        schema.columns[2].data_type = "DATETIME(6)".into();
        for (column, value, expected) in [
            (
                "created_at",
                "2026-12-10 09:30:00",
                "\"created_at\" = '2026-12-10 09:30:00'",
            ),
            ("age", "-42", "\"age\" = -42"),
        ] {
            let mut row =
                ConditionRow::new(column.into(), FilterOperator::Equal, LogicOperator::And);
            row.value_text = value.into();
            assert_eq!(
                row.to_condition_item(Some(&schema))
                    .to_sql(IdentifierQuote::Double)
                    .as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn filter_without_schema_still_quotes_dates_and_digit_prefixed_text() {
        for value in ["2026-12-10", "123ABC", "1 OR 1=1"] {
            let mut row =
                ConditionRow::new("unknown".into(), FilterOperator::Equal, LogicOperator::And);
            row.value_text = value.into();
            assert_eq!(
                row.to_condition_item(None)
                    .to_sql(IdentifierQuote::Backtick),
                Some(format!("`unknown` = '{value}'"))
            );
        }
    }

    #[test]
    fn suggests_columns_at_condition_start() {
        let labels = labels_for("AND ", "");
        assert!(labels.starts_with(&["name".into(), "age".into(), "created_at".into()]));
    }

    #[test]
    fn suggests_operators_after_column() {
        let labels = labels_for("name ", "");
        assert!(labels.contains(&"= ''".into()));
        assert!(labels.contains(&"LIKE '%%'".into()));
    }

    #[test]
    fn suggests_string_values_after_like() {
        let labels = labels_for("name LIKE ", "");
        assert_eq!(labels.first().map(String::as_str), Some("'%...%'"));
    }

    #[test]
    fn suggests_logic_after_complete_condition() {
        let labels = labels_for("name = 'Alice' ", "");
        assert_eq!(labels.first().map(String::as_str), Some("AND"));
        assert_eq!(labels.get(1).map(String::as_str), Some("OR"));
    }

    #[test]
    fn suggests_is_null_variants() {
        let labels = labels_for("name IS ", "");
        assert_eq!(labels, vec!["NULL".to_string(), "NOT NULL".to_string()]);
    }

    #[test]
    fn suggests_not_operators_for_string_columns() {
        let labels = labels_for("name NOT ", "");
        assert_eq!(labels, vec!["LIKE".to_string(), "IN".to_string()]);
    }

    #[test]
    fn suggests_between_end_value_after_and() {
        let labels = labels_for("age BETWEEN 1 AND ", "");
        assert_eq!(labels.first().map(String::as_str), Some("0"));
    }

    fn condition_row(value_text: &str) -> FilterItem {
        FilterItem::Condition(ConditionRow {
            id: "r1".into(),
            enabled: true,
            column: "department".into(),
            operator: FilterOperator::Equal,
            value_text: value_text.into(),
            value_start: String::new(),
            value_end: String::new(),
            logic_operator: LogicOperator::And,
            op_auto_switched: false,
        })
    }

    #[test]
    fn multi_values_parse_and_join_roundtrip() {
        assert_eq!(parse_multi_values(""), Vec::<String>::new());
        assert_eq!(parse_multi_values("技术"), vec!["技术".to_string()]);
        assert_eq!(
            parse_multi_values("投放, 财务, ,行政"),
            vec!["投放".to_string(), "财务".to_string(), "行政".to_string()]
        );
        assert_eq!(
            join_multi_values(&["投放".to_string(), "财务".to_string()]),
            "投放, 财务"
        );
    }

    #[test]
    fn multi_select_auto_switches_equal_to_in() {
        assert_eq!(
            operator_after_multi_select(FilterOperator::Equal, 2, false),
            Some((FilterOperator::In, true))
        );
        assert_eq!(
            operator_after_multi_select(FilterOperator::NotEqual, 3, false),
            Some((FilterOperator::NotIn, true))
        );
    }

    #[test]
    fn multi_select_auto_reverts_only_when_auto_switched() {
        // 自动切换来的 IN，减少到 1 个值时回切 =
        assert_eq!(
            operator_after_multi_select(FilterOperator::In, 1, true),
            Some((FilterOperator::Equal, false))
        );
        assert_eq!(
            operator_after_multi_select(FilterOperator::NotIn, 0, true),
            Some((FilterOperator::NotEqual, false))
        );
        // 手动选择的 IN 不自动回切
        assert_eq!(
            operator_after_multi_select(FilterOperator::In, 1, false),
            None
        );
        // 单值操作符保持单值不变
        assert_eq!(
            operator_after_multi_select(FilterOperator::Equal, 1, false),
            None
        );
        assert_eq!(
            operator_after_multi_select(FilterOperator::In, 2, true),
            None
        );
    }

    #[test]
    fn toggle_enum_value_updates_text_and_operator() {
        let mut items = vec![condition_row("")];

        // 勾选第一个值：保持 =，不切换
        let decision = toggle_enum_value_in_items(&mut items, "r1", "技术").unwrap();
        assert_eq!(decision, None);
        let FilterItem::Condition(row) = &items[0] else {
            panic!("expected condition");
        };
        assert_eq!(row.value_text, "技术");
        assert_eq!(row.operator, FilterOperator::Equal);

        // 勾选第二个值：自动切换为 IN
        let decision = toggle_enum_value_in_items(&mut items, "r1", "投放").unwrap();
        assert_eq!(decision, Some((FilterOperator::In, true)));
        let FilterItem::Condition(row) = &items[0] else {
            panic!("expected condition");
        };
        assert_eq!(row.value_text, "技术, 投放");
        assert_eq!(row.operator, FilterOperator::In);
        assert!(row.op_auto_switched);

        // 取消勾选回到 1 个值：自动回切 =
        let decision = toggle_enum_value_in_items(&mut items, "r1", "投放").unwrap();
        assert_eq!(decision, Some((FilterOperator::Equal, false)));
        let FilterItem::Condition(row) = &items[0] else {
            panic!("expected condition");
        };
        assert_eq!(row.value_text, "技术");
        assert_eq!(row.operator, FilterOperator::Equal);
        assert!(!row.op_auto_switched);
    }

    #[test]
    fn toggle_enum_value_supports_nested_groups() {
        let mut group = GroupRow::new(LogicOperator::And);
        group.children.push(condition_row("财务"));
        let mut items = vec![FilterItem::Group(group)];

        let decision = toggle_enum_value_in_items(&mut items, "r1", "行政").unwrap();
        assert_eq!(decision, Some((FilterOperator::In, true)));
    }

    #[test]
    fn manual_single_operator_keeps_only_first_value() {
        assert_eq!(
            normalize_value_for_single_operator(FilterOperator::Equal, "技术, 投放"),
            Some("技术".to_string())
        );
        // 单值无需调整
        assert_eq!(
            normalize_value_for_single_operator(FilterOperator::Equal, "技术"),
            None
        );
        // 列表操作符不截断
        assert_eq!(
            normalize_value_for_single_operator(FilterOperator::In, "技术, 投放"),
            None
        );
    }
}
