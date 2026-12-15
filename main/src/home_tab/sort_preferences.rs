use super::*;

impl HomePage {
    /// 按当前排序设置对连接排序。
    ///
    /// 只排序引用，不复制连接对象。
    pub(super) fn sort_connections_for_display<'a>(
        &self,
        mut connections: Vec<&'a StoredConnection>,
        cx: &App,
    ) -> Vec<&'a StoredConnection> {
        let sort_field = Self::connection_list_sort_field(cx);
        let sort_order = Self::connection_list_sort_order(cx);
        connections.sort_by(|a, b| compare_connections(a, b, sort_field, sort_order));
        connections
    }

    pub(super) fn connection_list_sort_field(cx: &App) -> ConnectionListSortField {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_sort_field
        } else {
            ConnectionListSortField::default()
        }
    }

    pub(super) fn connection_list_sort_order(cx: &App) -> ConnectionListSortOrder {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_sort_order
        } else {
            ConnectionListSortOrder::default()
        }
    }

    pub(super) fn connection_list_view_mode(cx: &App) -> ConnectionListViewMode {
        if cx.has_global::<AppSettings>() {
            AppSettings::global(cx).connection_list_view_mode
        } else {
            ConnectionListViewMode::default()
        }
    }

    pub(super) fn connection_sort_field_label(sort_field: ConnectionListSortField) -> String {
        match sort_field {
            ConnectionListSortField::Name => t!("Home.sort_by_name").to_string(),
            ConnectionListSortField::CreatedAt => t!("Home.sort_by_created_at").to_string(),
            ConnectionListSortField::Manual => t!("Home.sort_by_manual").to_string(),
            ConnectionListSortField::UpdatedAt => t!("Home.sort_by_updated_at").to_string(),
        }
    }

    pub(super) fn connection_sort_order_label(sort_order: ConnectionListSortOrder) -> String {
        match sort_order {
            ConnectionListSortOrder::Ascending => t!("Home.sort_order_ascending").to_string(),
            ConnectionListSortOrder::Descending => t!("Home.sort_order_descending").to_string(),
        }
    }

    pub(super) fn update_connection_list_preferences(
        &mut self,
        update: impl FnOnce(&mut AppSettings),
        cx: &mut Context<Self>,
    ) {
        cx.update_global::<AppSettings, _>(|settings, _| {
            update(settings);
            settings.save();
        });
        cx.notify();
    }

    pub(super) fn set_connection_list_sort_field(
        &mut self,
        sort_field: ConnectionListSortField,
        cx: &mut Context<Self>,
    ) {
        self.update_connection_list_preferences(
            move |settings| {
                settings.connection_list_sort_field = sort_field;
            },
            cx,
        );
    }

    pub(super) fn set_connection_list_view_mode(
        &mut self,
        view_mode: ConnectionListViewMode,
        cx: &mut Context<Self>,
    ) {
        self.update_connection_list_preferences(
            move |settings| {
                settings.connection_list_view_mode = view_mode;
            },
            cx,
        );
    }
}
