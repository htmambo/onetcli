use super::*;

impl HomePage {
    /// 显示冲突解决对话框
    pub(super) fn show_conflict_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_conflicts.is_empty() {
            return;
        }

        let conflicts = self.pending_conflicts.clone();
        let view = cx.entity().clone();

        // 为每个冲突创建默认策略（使用建议的策略）
        let mut default_strategies = std::collections::HashMap::new();
        for conflict in &conflicts {
            let suggested = match conflict.conflict_type {
                one_core::cloud_sync::ConflictType::BothModified => ConflictResolution::KeepBoth,
                one_core::cloud_sync::ConflictType::LocalDeletedCloudModified => {
                    ConflictResolution::UseCloud
                }
                one_core::cloud_sync::ConflictType::LocalModifiedCloudDeleted => {
                    ConflictResolution::UseLocal
                }
            };
            default_strategies.insert(conflict.cloud.id.clone(), suggested);
        }

        // 创建策略选择状态
        let strategies = cx.new(|_| default_strategies);

        // 构造全选按钮：当前所有冲突均为该策略时高亮，点击批量写入
        fn select_all_button(
            strategies: Entity<HashMap<String, ConflictResolution>>,
            all_ids: &[String],
            cx: &mut App,
            resolution: ConflictResolution,
            id_str: &'static str,
            label: String,
        ) -> Button {
            let all_set = {
                let map = strategies.read(cx);
                !all_ids.is_empty() && all_ids.iter().all(|id| map.get(id) == Some(&resolution))
            };
            let ids = all_ids.to_vec();
            Button::new(ElementId::Name(id_str.into()))
                .label(label)
                .with_variant(if all_set {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .xsmall()
                .on_click(move |_, _, cx| {
                    strategies.update(cx, |s, cx| {
                        for id in &ids {
                            s.insert(id.clone(), resolution);
                        }
                        cx.notify();
                    });
                })
        }

        window.open_dialog(cx, move |dialog, _window, cx| {
            let conflicts_count = conflicts.len();
            let conflict_items: Vec<AnyElement> = conflicts
                .iter()
                .map(|conflict| {
                    let local_name = conflict.local.name.clone();
                    let conflict_type = format!("{}", conflict.conflict_type);
                    let cloud_id = conflict.cloud.id.clone();
                    let strategies_clone = strategies.clone();

                    // 获取当前选择的策略
                    let current_strategy = strategies
                        .read(cx)
                        .get(&cloud_id)
                        .copied()
                        .unwrap_or(ConflictResolution::UseCloud);

                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .bg(gpui::hsla(0.0, 0.0, 0.5, 0.1))
                        .rounded_md()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("📄 {}", local_name)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(gpui::hsla(0.0, 0.0, 0.5, 1.0))
                                .child(
                                    t!("Home.sync_conflict_type", conflict_type = conflict_type)
                                        .to_string(),
                                ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .mt_2()
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("use_cloud_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_use_cloud"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::UseCloud {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let cloud_id = cloud_id.clone();
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::UseCloud,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("use_local_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_use_local"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::UseLocal {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let cloud_id = cloud_id.clone();
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::UseLocal,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                )
                                .child(
                                    Button::new(ElementId::Name(
                                        format!("keep_both_{}", cloud_id).into(),
                                    ))
                                    .label(t!("Home.sync_conflict_keep_both"))
                                    .with_variant(
                                        if current_strategy == ConflictResolution::KeepBoth {
                                            ButtonVariant::Primary
                                        } else {
                                            ButtonVariant::Ghost
                                        },
                                    )
                                    .xsmall()
                                    .on_click({
                                        let strategies = strategies_clone.clone();
                                        move |_, _, cx| {
                                            strategies.update(cx, |s, cx| {
                                                s.insert(
                                                    cloud_id.clone(),
                                                    ConflictResolution::KeepBoth,
                                                );
                                                cx.notify();
                                            });
                                        }
                                    }),
                                ),
                        )
                        .into_any_element()
                })
                .collect();

            let view_clone = view.clone();
            let strategies_for_ok = strategies.clone();

            // 全选操作栏：一键将所有冲突设为同一策略（置于滚动容器外，常驻可见）
            let all_cloud_ids: Vec<String> = conflicts.iter().map(|c| c.cloud.id.clone()).collect();

            let select_all_bar = h_flex()
                .gap_2()
                .justify_end()
                .pb_2()
                .border_b_1()
                .border_color(gpui::hsla(0.0, 0.0, 0.5, 0.15))
                .child(
                    div()
                        .text_xs()
                        .text_color(gpui::hsla(0.0, 0.0, 0.5, 0.8))
                        .child(t!("Home.sync_conflict_select_all_label").to_string()),
                )
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::UseCloud,
                    "select_all_cloud",
                    t!("Home.sync_conflict_select_all_cloud").to_string(),
                ))
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::UseLocal,
                    "select_all_local",
                    t!("Home.sync_conflict_select_all_local").to_string(),
                ))
                .child(select_all_button(
                    strategies.clone(),
                    &all_cloud_ids,
                    cx,
                    ConflictResolution::KeepBoth,
                    "select_all_both",
                    t!("Home.sync_conflict_select_all_both").to_string(),
                ));

            dialog
                .title(
                    t!("Home.sync_conflict_dialog_title", count = conflicts_count)
                        .to_string()
                        .into_any_element(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(select_all_bar)
                        .child(
                            div()
                                .id("conflict_items")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .max_h(px(400.0))
                                .overflow_y_scroll()
                                .children(conflict_items)
                                .into_any_element(),
                        )
                        .into_any_element(),
                )
                .confirm()
                .button_props(
                    gpui_component::dialog::DialogButtonProps::default()
                        .ok_text(t!("Home.sync_conflict_apply_strategy")),
                )
                .on_ok(move |_event, _window, cx| {
                    let selected_strategies = strategies_for_ok.read(cx).clone();
                    view_clone.update(cx, |this, cx| {
                        this.resolve_conflicts_individually(selected_strategies, cx);
                    });
                    true
                })
        });
    }
}
