use super::*;

impl DataGrid {
    pub(super) fn load_data_with_clauses(&self, page: usize, cx: &mut App) {
        let generation = self.table_data_info.update(cx, |info, cx| {
            info.count_known = false;
            info.has_next_page = false;
            info.error_message = None;
            cx.notify();
            info.page_load.begin()
        });
        self.table.update(cx, |state, cx| {
            state.delegate_mut().set_loading(true);
            state.delegate_mut().set_editable(false);
            cx.notify();
        });

        let global = cx.global::<GlobalDbState>().clone();
        let connection = self.config.connection_id.clone();
        let order = self.filter_editor.read(cx).get_order_by_clause(cx);
        let mut request =
            TableDataRequest::new(&self.config.database_name, &self.config.table_name)
                .with_page(page, self.table_data_info.read(cx).page_size)
                .with_where_clause(self.filter_editor.read(cx).get_where_clause(cx))
                .with_order_by_clause(&order);
        request.schema.clone_from(&self.config.schema_name);
        let Some(grid) = self.self_entity.clone() else {
            return;
        };
        cx.spawn(async move |cx: &mut AsyncApp| {
            let result = global
                .query_table_page(cx, connection.clone(), request.clone())
                .await;
            let accepted = grid.update(cx, |grid, cx| {
                if !grid.table_data_info.read(cx).page_load.accepts(generation) {
                    return false;
                }
                match result {
                    Ok(response) => grid.publish_page(response, &order, cx),
                    Err(error) => {
                        grid.publish_page_error(error, cx);
                        return false;
                    }
                }
                true
            });
            if !matches!(accepted, Ok(true)) {
                return;
            }

            let columns = global
                .list_columns(
                    cx,
                    connection.clone(),
                    request.database.clone(),
                    request.schema.clone(),
                    request.table.clone(),
                )
                .await;
            if !matches!(
                grid.update(cx, |grid, cx| grid
                    .publish_metadata(generation, columns, cx)),
                Ok(true)
            ) {
                return;
            }
            let count = global.count_table_rows(cx, connection, request).await;
            let _ = grid.update(cx, |grid, cx| grid.publish_count(generation, count, cx));
        })
        .detach();
    }

    fn publish_page(
        &mut self,
        response: db::TableDataResponse,
        order: &str,
        cx: &mut Context<Self>,
    ) {
        let result = response.query_result;
        let has_rowid = result
            .columns
            .first()
            .is_some_and(|column| column == "__rowid__");
        let columns = result
            .columns
            .into_iter()
            .skip(usize::from(has_rowid))
            .map(|name| Column::new(name.clone(), name))
            .collect();
        let mut rowids = Vec::new();
        let mut rows = result.rows;
        if has_rowid {
            for row in &mut rows {
                if !row.is_empty() {
                    rowids.push(row.remove(0).unwrap_or_default());
                }
            }
        }
        let column_meta = result
            .column_meta
            .into_iter()
            .skip(usize::from(has_rowid))
            .map(|column| ColumnInfo {
                name: column.name,
                data_type: column.db_type,
                is_nullable: column.nullable,
                is_primary_key: false,
                is_generated: false,
                default_value: None,
                comment: None,
                charset: None,
                collation: None,
                enum_values: None,
            })
            .collect::<Vec<_>>();
        self.table_data_info.update(cx, |info, cx| {
            info.total_count = 0;
            info.has_next_page = response.page_size > 0 && rows.len() == response.page_size;
            info.current_sql = result.sql;
            info.duration = response.duration;
            info.current_page = response.page;
            info.columns.clear();
            info.index_infos.clear();
            cx.notify();
        });
        self.load_hidden_columns(cx);
        self.table.update(cx, |state, cx| {
            let delegate = state.delegate_mut();
            delegate.set_loading(false);
            delegate.set_column_meta(column_meta);
            delegate.update_data(columns, rows, rowids, cx);
            delegate.apply_order_by_clause(order);
            delegate.update_visible_columns(&self.hidden_columns);
            state.refresh(cx);
        });
        cx.notify();
    }

    fn load_hidden_columns(&mut self, cx: &App) {
        if self.column_visibility_loaded {
            return;
        }
        self.column_visibility_loaded = true;
        self.hidden_columns = cx
            .try_global::<one_core::storage::GlobalStorageState>()
            .and_then(|storage| {
                storage
                    .storage
                    .get::<one_core::storage::KeyValueRepository>()
            })
            .and_then(|repo| {
                repo.get_by_key(&self.column_visibility_key())
                    .ok()
                    .flatten()
            })
            .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
            .unwrap_or_default()
            .into_iter()
            .map(SharedString::from)
            .collect();
    }

    fn publish_page_error(&self, error: anyhow::Error, cx: &mut Context<Self>) {
        self.table_data_info.update(cx, |info, cx| {
            info.error_message =
                Some(t!("TableDataGrid.load_data_failed", error = error).to_string());
            cx.notify();
        });
        self.table.update(cx, |state, cx| {
            state.delegate_mut().set_loading(false);
            state.delegate_mut().update_data(vec![], vec![], vec![], cx);
            state.refresh(cx);
        });
        cx.notify();
    }

    fn publish_metadata(
        &self,
        generation: u64,
        columns: anyhow::Result<Vec<ColumnInfo>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let columns = columns.ok().and_then(|mut metadata| {
            let table = self.table.read(cx);
            let columns = &table.delegate().columns;
            let aligned = columns
                .iter()
                .map(|column| {
                    let index = metadata
                        .iter()
                        .position(|meta| meta.name == column.name.as_ref())?;
                    Some(metadata.swap_remove(index))
                })
                .collect::<Option<Vec<_>>>()?;
            // SELECT * can omit invisible columns. An omitted key prevents safe row editing.
            (!metadata.iter().any(|column| column.is_primary_key)).then_some(aligned)
        });
        let accepted = self.table_data_info.update(cx, |info, _| {
            info.page_load.apply_metadata(generation, columns.is_some())
        });
        if !accepted {
            return false;
        }
        let Some(columns) = columns else { return true };
        self.table_data_info.update(cx, |info, cx| {
            info.columns.clone_from(&columns);
            cx.notify();
        });
        self.filter_editor.update(cx, |editor, cx| {
            editor.set_schema(
                TableSchema {
                    columns: columns.clone(),
                },
                cx,
            );
        });
        self.table.update(cx, |state, cx| {
            state.delegate_mut().set_column_meta(columns);
            state.delegate_mut().set_editable(self.config.editable);
            state.refresh(cx);
        });
        cx.notify();
        true
    }

    fn publish_count(&self, generation: u64, count: anyhow::Result<usize>, cx: &mut Context<Self>) {
        let Ok(count) = count else { return };
        self.table_data_info.update(cx, |info, cx| {
            if info.page_load.accepts(generation) {
                info.total_count = count;
                info.count_known = true;
                info.has_next_page =
                    info.page_size > 0 && info.current_page < count.div_ceil(info.page_size);
                cx.notify();
            }
        });
        cx.notify();
    }
}
