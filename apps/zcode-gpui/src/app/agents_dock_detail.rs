use super::*;

impl RootView {
    pub(super) fn agent_detail(
        &self,
        workspace: &str,
        agent: &Agent,
        cx: &mut Context<Self>,
    ) -> Div {
        let native = crate::app::native_chat::is_native_id(&agent.parent);
        let owner = workspace.to_owned();
        let parent = agent.parent.clone();
        let child = agent.child.clone();
        let back = action("agent-detail-back", label("Back", "返回"))
            .icon(IconName::ArrowLeft)
            .on_click(cx.listener(|this, _, _, cx| {
                this.agent_dock.back();
                cx.notify();
            }));
        let row = agent.native_row;
        let open = action("agent-transcript", label("Open transcript", "打开对话")).on_click(
            cx.listener(move |this, _, window, cx| {
                if let Some(row) = row {
                    return this.open_native_worker(&owner, &parent, row, window, cx);
                }
                this.open_child_conversation(&owner, &parent, &child, window, cx)
            }),
        );
        let stop = agent
            .stop
            .clone()
            .and_then(|stop| self.subagent_stop_button("agents-stop".into(), stop, cx));
        let unavailable = label("Unavailable", "暂无数据");
        let mut detail = div()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(target("agent-detail-back", back))
                    .child(div().flex_1())
                    .children(stop)
                    .child(open),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(icon(IconName::Bot, 16., ACCENT))
                    .child(heading(agent.role.clone()).flex_1().min_w_0().truncate())
                    .child(status(agent)),
            )
            .when(!native, |el| {
                el.child(
                    div()
                        .text_size(px(ui_size(15.)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(agent.title.clone()),
                )
            });
        if native {
            if let Some(row) = agent.native_row
                && let Some(c) = self.state.read(cx).conversations.get(&agent.parent)
            {
                if agent.live()
                    && let Some(crate::conversation::model::Row::Subagent {
                        started_at: Some(start),
                        ..
                    }) = c.rows.get(&row)
                {
                    let elapsed = crate::shared::local_time::now_ms().saturating_sub(*start);
                    detail = detail.child(crate::conversation::turn_meta::format_duration(elapsed));
                }
                if let Some(progress) = c.worker_progress.get(&row) {
                    if !progress.activity.is_empty() {
                        detail = detail.child(heading(label("Activity", "活动"))).child(
                            div()
                                .text_color(rgb(MUTED))
                                .child(progress.activity_lines().join("\n")),
                        );
                    }
                    if !progress.reply.is_empty() {
                        detail = detail.child(heading(label("Response", "回复"))).child(
                            crate::shared::selectable::SelectableText::new(
                                gpui::ElementId::NamedInteger("worker-response".into(), row),
                                crate::shared::redact::scrub(&progress.reply),
                            ),
                        );
                    }
                    if let Some(id) = progress.handle.clone() {
                        detail = detail.child(self.agent_id_copy_chip(&id, cx));
                    }
                } else if agent.live() {
                    detail = detail.child(label("Waiting for the first update…", "等待首次更新…"));
                }
            }
            if let Some(task) = &agent.summary {
                detail = detail
                    .child(heading(label("Task", "任务")))
                    .child(task.clone());
            }
            return detail;
        }
        for (name, value) in [
            (
                label("Selected model", "所选模型"),
                agent.selected.as_deref(),
            ),
            (label("Actual model", "实际模型"), agent.actual.as_deref()),
            (
                label("Reasoning effort", "推理强度"),
                agent.effort.as_deref(),
            ),
        ] {
            detail = detail.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_none().text_color(rgb(MUTED)).child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_right()
                            .child(value.unwrap_or(unavailable).to_owned()),
                    ),
            );
        }
        if let Some(progress) = todo_progress(&agent.todos) {
            detail = detail.child(heading(format!(
                "{} · {}/{}",
                label("Tasks", "任务"),
                progress.completed,
                progress.total
            )));
            for item in &agent.todos {
                let done = item.status == "completed";
                detail = detail.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .text_color(rgb(if done { SUCCESS } else { MUTED }))
                                .child(if done { "✓" } else { "•" }),
                        )
                        .child(div().flex_1().min_w_0().child(item.content.clone())),
                );
            }
        }
        if let Some(summary) = &agent.summary {
            detail = detail
                .child(heading(label("Summary", "摘要")))
                .child(summary.clone());
        }
        if !agent.children.is_empty() {
            detail = detail.child(heading(label("Subagents", "子智能体")));
            for nested in &agent.children {
                detail = detail.child(self.inspect_row(workspace, nested, cx));
            }
        }
        detail
    }
}
