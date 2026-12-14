//! Desktop preview. Inspecting an agent does not move the center transcript.
#[path = "agents_dock_model.rs"]
mod model;
use crate::app::root::RootView;
use crate::review::{
    agent_card::{summary_preview, todo_progress},
    agents_section::format_agent_title,
    may_nest,
};
use crate::shared::{
    i18n::label,
    theme::{ACCENT, BORDER, DANGER, HOVER, MUTED, SUCCESS, TEXT, WARNING, icon, ui_size},
    theme_colors::color as rgb,
};
use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    primitives::IconName,
    theme::ControlSize,
};
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px};
pub(crate) use model::AgentDock;
use model::{Agent, project};

fn status(agent: &Agent) -> Div {
    let color = match agent.status.as_str() {
        "running" => ACCENT,
        "blocked" | "waiting" => WARNING,
        "failed" | "error" | "lost" => DANGER,
        "success" | "completed" => SUCCESS,
        _ => MUTED,
    };
    div()
        .flex_none()
        .text_color(rgb(color))
        .text_size(px(ui_size(12.)))
        .child(agent.status_label().to_owned())
}

fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(ui_size(13.)))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}

fn action(id: &'static str, text: impl Into<SharedString>) -> Button {
    Button::new(id, text.into())
        .variant(ButtonVariant::Ghost)
        .size(ControlSize::Sm)
}

fn target(id: &str, el: impl IntoElement) -> Div {
    let wrapper = div().min_w_0().flex_none().child(el);
    #[cfg(test)]
    return crate::app::test_support::track_children(wrapper, vec![id.to_owned()]);
    #[cfg(not(test))]
    {
        let _ = id;
        wrapper
    }
}

impl RootView {
    pub(crate) fn open_native_worker(
        &mut self,
        ws: &str,
        parent: &str,
        row: u64,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .state
            .update(cx, |s, cx| s.enter_worker(ws, parent, row, cx))
        {
            window.focus(&self.settings.focus, cx);
        }
    }
    pub(crate) fn agents_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.agents_content(false, cx)
    }
    pub(crate) fn agents_content(&mut self, embedded: bool, cx: &mut Context<Self>) -> AnyElement {
        let state = self.state.read(cx);
        let Some((workspace, root)) = state.active_ws_key().zip(state.active.clone()) else {
            self.agent_dock = Default::default();
            return div()
                .p_4()
                .text_color(rgb(MUTED))
                .child(label("No agents in this conversation", "此对话暂无智能体"))
                .into_any_element();
        };
        self.agent_dock.sync(&workspace, &root);
        let native = crate::app::native_chat::is_native_id(&root);
        if !native {
            self.state
                .update(cx, |s, cx| s.ensure_subagent_directory(false, false, cx));
        }
        let agents = project(self.state.read(cx), &workspace, &root);
        for agent in &agents {
            if !native && may_nest(&agent.role) {
                self.state.update(cx, |s, cx| {
                    s.ensure_nested_subagents(&agent.child, agent.live(), cx)
                });
            }
        }
        let selected = self
            .agent_dock
            .selected
            .as_ref()
            .and_then(|(parent, child)| {
                agents
                    .iter()
                    .flat_map(|a| std::iter::once(a).chain(&a.children))
                    .find(|a| &a.parent == parent && &a.child == child)
            });
        let content = if let Some(agent) = selected {
            self.agent_detail(&workspace, agent, cx)
        } else {
            self.agent_dock.selected = None;
            self.agent_list(&workspace, &root, &agents, cx)
        };
        if embedded {
            return content
                .flex_none()
                .w_full()
                .text_color(rgb(TEXT))
                .text_size(px(ui_size(13.)))
                .into_any_element();
        }
        div()
            .id(SharedString::from(format!(
                "agents-scroll-{}",
                selected.map_or("list", |a| &a.child)
            )))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .text_color(rgb(TEXT))
            .text_size(px(ui_size(13.)))
            .child(content)
            .into_any_element()
    }

    fn agent_list(
        &self,
        workspace: &str,
        root: &str,
        agents: &[Agent],
        cx: &mut Context<Self>,
    ) -> Div {
        let native = crate::app::native_chat::is_native_id(root);
        let directory = self
            .state
            .read(cx)
            .ws(workspace)
            .filter(|_| !native)
            .and_then(|ws| ws.subagent_directories.get(root));
        let loading = directory.is_some_and(|d| d.loading);
        let more = directory.is_some_and(|d| d.next_cursor.is_some());
        let completed = agents.iter().filter(|a| a.in_history()).count();
        let mut list = div()
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .child(heading(if native && !agents.is_empty() {
                        format!(
                            "{} · {} {}",
                            label("Agent activity", "智能体活动"),
                            agents.iter().filter(|a| a.live()).count(),
                            label("running", "运行中")
                        )
                    } else {
                        label("Agent activity", "智能体活动").to_string()
                    }))
                    .when(!native, |el| {
                        el.child(
                            action("agents-refresh", label("Refresh", "刷新"))
                                .disabled(loading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.state.update(cx, |s, cx| {
                                        s.ensure_subagent_directory(true, false, cx)
                                    })
                                })),
                        )
                    }),
            )
            .when_some(directory.and_then(|d| d.error.clone()), |el, error| {
                el.child(div().px_2().text_color(rgb(DANGER)).child(error))
            })
            .when(loading, |el| {
                el.child(
                    div()
                        .px_2()
                        .text_color(rgb(MUTED))
                        .child(label("Loading…", "加载中…")),
                )
            })
            .when(agents.is_empty() && !loading, |el| {
                el.child(div().px_2().py_4().text_color(rgb(MUTED)).child(
                    if root.starts_with("godex-agy:") {
                        label(
                            "Direct Antigravity chats do not provide subagent history.",
                            "Antigravity 未提供子智能体活动记录。",
                        )
                    } else if native {
                        label(
                            "No agent activity recorded in this chat",
                            "当前聊天没有智能体活动记录",
                        )
                    } else {
                        label("No agents in this conversation", "此对话暂无智能体")
                    },
                ))
            });
        for agent in agents.iter().filter(|a| !a.in_history()) {
            list = list.child(self.agent_group(workspace, agent, cx));
        }
        if completed > 0 {
            let expanded = self.agent_dock.completed;
            let mut title = format!("{} · {completed}", label("Finished", "已结束"));
            let failed = agents
                .iter()
                .filter(|a| a.native_row.is_some() && a.failed())
                .count();
            if failed > 0 {
                title.push_str(&format!(" · {failed} {}", label("failed", "失败")));
            }
            list = list.child(
                div().border_t_1().border_color(rgb(BORDER)).pt_1().child(
                    action("agents-completed", title)
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.agent_dock.completed = !this.agent_dock.completed;
                            cx.notify();
                        })),
                ),
            );
            if expanded {
                for agent in agents.iter().filter(|a| a.in_history()) {
                    list = list.child(self.agent_group(workspace, agent, cx));
                }
            }
        }
        list.when(more, |el| {
            el.child(
                action("agents-more", label("Load more", "加载更多"))
                    .disabled(loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.state
                            .update(cx, |s, cx| s.ensure_subagent_directory(false, true, cx))
                    })),
            )
        })
    }

    fn agent_group(&self, workspace: &str, agent: &Agent, cx: &mut Context<Self>) -> Div {
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.inspect_row(workspace, agent, cx))
            .when(!agent.children.is_empty(), |el| {
                el.child(
                    div()
                        .ml_4()
                        .pl_2()
                        .border_l_1()
                        .border_color(rgb(BORDER))
                        .children(
                            agent
                                .children
                                .iter()
                                .map(|child| self.inspect_row(workspace, child, cx)),
                        ),
                )
            })
    }

    fn inspect_row(&self, workspace: &str, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let workspace = workspace.to_owned();
        let root = self.state.read(cx).active.clone();
        let selection = (agent.parent.clone(), agent.child.clone());
        let id = format!("inspect-{}", agent.child);
        let title = format_agent_title(&agent.title, &agent.role).to_owned();
        let subtitle = todo_progress(&agent.todos)
            .and_then(|p| p.current)
            .or_else(|| summary_preview(agent.summary.as_deref(), 110))
            .or_else(|| agent.actual.clone())
            .unwrap_or_else(|| agent.role.clone());
        target(
            &id,
            div()
                .id(SharedString::from(id.clone()))
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .px_2()
                .py_2()
                .rounded_lg()
                .cursor_pointer()
                .hover(|style| style.bg(rgb(HOVER)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let state = this.state.read(cx);
                    if state.active == root && state.active_ws_key().as_ref() == Some(&workspace) {
                        this.agent_dock.selected = Some(selection.clone());
                        cx.notify();
                    }
                }))
                .child(icon(IconName::Bot, 16., MUTED))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(title),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(ui_size(12.)))
                                .text_color(rgb(MUTED))
                                .child(subtitle),
                        ),
                )
                .child(status(agent))
                .child(icon(IconName::ChevronRight, 13., MUTED)),
        )
    }
}
#[path = "agents_dock_detail.rs"]
mod detail;
#[cfg(test)]
#[path = "agents_dock_tests.rs"]
mod tests;
