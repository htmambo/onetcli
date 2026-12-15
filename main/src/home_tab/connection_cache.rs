use super::*;

impl HomePage {
    pub(super) fn match_connection_type(&self, conn: &StoredConnection) -> bool {
        match self.selected_filter {
            ConnectionType::All => true,
            filter_type => conn.connection_type == filter_type,
        }
    }

    /// 刷新连接派生数据缓存：移除已删除的连接，重建名称/类型/参数发生变化的连接。
    ///
    /// 每帧重绘前调用一次，指纹比对是纯内存操作，远快于重新解析 `params` JSON。
    pub(super) fn refresh_connection_render_cache(&mut self) {
        // 复用缓冲区，避免每帧新建 HashSet
        self.live_connection_ids.clear();
        self.live_connection_ids
            .extend(self.connections.iter().filter_map(|conn| conn.id));
        self.connection_render_cache
            .retain(|id, _| self.live_connection_ids.contains(id));

        for conn in self.connections.iter() {
            let Some(id) = conn.id else {
                continue;
            };
            let fingerprint = connection_render_fingerprint(conn);
            let expired = self
                .connection_render_cache
                .get(&id)
                .map(|entry| entry.fingerprint != fingerprint)
                .unwrap_or(true);
            if expired {
                self.connection_render_cache
                    .insert(id, build_connection_render_entry(conn));
            }
        }
    }

    /// 取连接的派生渲染数据；缓存缺失时即时构建。
    ///
    /// 缓存由 [`HomePage::refresh_connection_render_cache`] 在每次重绘前刷新，
    /// 因此这里直接命中即可。
    pub(super) fn connection_render_entry(
        &self,
        conn: &StoredConnection,
    ) -> Cow<'_, ConnectionRenderEntry> {
        if let Some(id) = conn.id {
            if let Some(entry) = self.connection_render_cache.get(&id) {
                return Cow::Borrowed(entry);
            }
        }
        Cow::Owned(build_connection_render_entry(conn))
    }

    /// 按 ID 回查连接。
    ///
    /// 渲染期不深拷贝连接对象，需要完整连接数据的交互（打开、复制、编辑）
    /// 在点击时回查即可。
    pub(super) fn find_connection(&self, id: Option<i64>) -> Option<StoredConnection> {
        let id = id?;
        self.connections
            .iter()
            .find(|conn| conn.id == Some(id))
            .cloned()
    }

    /// 连接搜索匹配。
    ///
    /// `query_lower` 必须已转成小写（调用方在 [`HomePage::render_content_area`] 统一处理），
    /// 缓存中的 `search_fields` 同样已是小写，直接做子串比较即可。
    pub(super) fn match_connection(&self, conn: &StoredConnection, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }

        // 名称与各类型参数的关键字段已在缓存中转成小写，直接做子串比较
        let entry = self.connection_render_entry(conn);
        entry
            .search_fields
            .iter()
            .any(|field| field.contains(query_lower))
    }

    pub(super) fn render_content_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // 先刷新派生数据缓存，后续渲染直接命中，避免每帧重复解析 `params` JSON
        self.refresh_connection_render_cache();
        let search_query = self.search_query.read(cx).to_lowercase();
        let selected_id = self.selected_connection_id;
        self.render_workspace_view(&search_query, selected_id, cx)
            .into_any_element()
    }
}
