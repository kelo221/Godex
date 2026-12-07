//! Settings › Storage (docs/superpowers/specs/2026-12-07-storage-retention-and-compaction.md):
//! retention periods for idle subagent transcripts and idle tasks, "Clean up now", the
//! database size and "Compact database". `AppState.storage` owns the runs; this pane only
//! renders that state and forwards clicks. Desktop only; the phone build hides the section.

use crate::app::root::RootView;
use crate::app::settings_rows::{ControlWidth, settings_card, settings_row};
use crate::app::storage_maintenance::{StorageJobKind, StorageMaintenance};
use crate::shared::i18n::label;
use crate::shared::preferences::{PreferenceChange, Preferences};
use crate::shared::settings::AppSettings;
use crate::shared::storage_retention_setting::{RetentionDays, SUBAGENT_CHOICES, TASK_CHOICES};
use crate::shared::theme::active_theme;
use ely_gpui_component::buttons::Button;
use ely_gpui_component::forms::{Choice, Select};
use gpui::{AnyElement, Context, IntoElement, SharedString, div, prelude::*};

/// Sizes with one decimal from KB up (the DB is measured in GB).
pub(crate) fn format_storage_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn day_choices(choices: &[RetentionDays]) -> Vec<Choice> {
    choices
        .iter()
        .map(|choice| {
            let text = match choice {
                RetentionDays::Days(days) => format!("{days} {}", label("days", "天")),
                RetentionDays::Off => label("Off", "关闭").to_owned(),
            };
            Choice::new(choice.as_arg(), text)
        })
        .collect()
}

fn parse_choice(value: &str, choices: &[RetentionDays]) -> Option<RetentionDays> {
    choices.iter().copied().find(|c| c.as_arg() == value)
}

/// One line summarizing the running or last retention run.
pub(crate) fn retention_status(storage: &StorageMaintenance) -> Option<String> {
    if let Some(job) = storage
        .job
        .as_ref()
        .filter(|job| job.kind == StorageJobKind::Retention)
    {
        return Some(match job.progress {
            Some((done, total)) if total > 0 => {
                format!("{} {done}/{total}", label("Cleaning up…", "正在清理…"))
            }
            _ => label("Cleaning up…", "正在清理…").to_owned(),
        });
    }
    let report = storage.last_retention.as_ref()?;
    Some(match (report.status.as_str(), report.reason.as_deref()) {
        ("skipped", Some("recent")) => {
            label("Already cleaned up recently.", "最近已清理过。").to_owned()
        }
        ("skipped", Some("running")) => {
            label("Another cleanup is running.", "另一个清理正在运行。").to_owned()
        }
        ("skipped", _) => label("Cleanup is off.", "清理已关闭。").to_owned(),
        // 引用扫描一直拿不到读锁时 CLI 报 failed/busy，没有删除任何东西，下次启动重试（规格 §4）。
        ("failed", Some("busy")) => label(
            "Cleanup paused: the database was busy. It will retry on the next start.",
            "清理已暂停：数据库正忙，下次启动时重试。",
        )
        .to_owned(),
        ("failed", _) => label(
            "Cleanup stopped: another maintenance run took over.",
            "清理已停止：另一个维护任务接管了。",
        )
        .to_owned(),
        _ => format!(
            "{} {} · {} {} · {} {}{}",
            report.deleted_tasks,
            label("tasks", "个任务"),
            report.deleted_subagents,
            label("subagent transcripts", "个子智能体记录"),
            format_storage_bytes(report.file_bytes),
            label("of files removed", "文件已删除"),
            if report.failed.is_empty() {
                String::new()
            } else {
                format!(
                    " · {} {}",
                    report.failed.len(),
                    label("kept for the next run", "项留待下次")
                )
            }
        ),
    })
}

/// One line for the running or last compaction.
pub(crate) fn compaction_status(storage: &StorageMaintenance) -> Option<String> {
    if storage.compacting() {
        return Some(
            label(
                "Compacting… agents are paused; this can take several minutes.",
                "正在压缩…Agent 已暂停，可能需要几分钟。",
            )
            .to_owned(),
        );
    }
    let report = storage.last_compaction.as_ref()?;
    Some(match report.status.as_str() {
        "compacted" => format!(
            "{} {} → {}",
            label("Compacted:", "已压缩："),
            format_storage_bytes(report.before_bytes),
            format_storage_bytes(report.after_bytes)
        ),
        "busy" => label(
            "The database is in use by another process. Try again later.",
            "数据库正被其他进程使用，请稍后再试。",
        )
        .to_owned(),
        "incomplete" => format!(
            "{} {} → {}",
            label(
                "Compacted; the file shrinks once another process releases the log:",
                "已压缩；其他进程释放日志后文件才会变小：",
            ),
            format_storage_bytes(report.before_bytes),
            format_storage_bytes(report.after_bytes)
        ),
        "insufficient-disk" => format!(
            "{} {} / {}",
            if report.volume.as_deref() == Some("temp") {
                label(
                    "Not enough free space in the temporary folder:",
                    "临时目录可用空间不足：",
                )
            } else {
                label("Not enough free disk space:", "可用磁盘空间不足：")
            },
            format_storage_bytes(report.disk_free_bytes.unwrap_or(0)),
            format_storage_bytes(report.required_bytes.unwrap_or(0))
        ),
        _ => report
            .message
            .clone()
            .unwrap_or_else(|| label("Compaction failed.", "压缩失败。").to_owned()),
    })
}

fn with_status(description: &str, status: Option<String>) -> SharedString {
    match status {
        Some(status) => format!("{description}\n{status}").into(),
        None => SharedString::from(description.to_owned()),
    }
}

impl RootView {
    pub(crate) fn storage_pane(
        &mut self,
        settings: &AppSettings,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let policy = settings.storage_retention();
        let state = self.state.read(cx);
        let storage = &state.storage;
        // A compaction left by an earlier GPUI owns the DB like a job of this one: "Clean up
        // now" and "Refresh" stay disabled until it ends (review 3 P3-2; Compact is blocked
        // through `compaction_blocker`).
        let job_running = storage.job.is_some() || storage.external.is_some();
        let compaction_blocker = state.compaction_blocker();
        let stats = storage.stats.clone();
        let error = storage.error.clone();
        let retention_line = retention_status(storage);
        let compaction_line = compaction_status(storage);
        let compacting = storage.compacting();
        let cleaning = storage
            .job
            .as_ref()
            .is_some_and(|job| job.kind == StorageJobKind::Retention);

        let select = |id: &'static str, choices: &[RetentionDays], selected: RetentionDays| {
            let all: Vec<RetentionDays> = choices.to_vec();
            let control = div().w_full().child(
                Select::new(id, day_choices(choices))
                    .selected(selected.as_arg())
                    .disabled(blocked)
                    .on_change(move |value, _, cx| {
                        let Some(choice) = parse_choice(value, &all) else {
                            return;
                        };
                        let mut next = policy;
                        if id == "settings-storage-subagent-days" {
                            next.subagent = choice;
                        } else {
                            next.task = choice;
                        }
                        Preferences::enqueue(PreferenceChange::StorageRetention(next), cx)
                    }),
            );
            #[cfg(test)]
            let control = crate::app::test_support::track_children(control, vec![id.into()]);
            control
        };
        let subagent_select = select(
            "settings-storage-subagent-days",
            &SUBAGENT_CHOICES,
            policy.subagent,
        );
        let task_select = select("settings-storage-task-days", &TASK_CHOICES, policy.task);

        let clean = Button::new(
            "settings-storage-clean-now",
            label("Clean up now", "立即清理"),
        )
        .disabled(job_running || policy.is_off())
        .loading(cleaning)
        .on_click(cx.listener(|this, _, _, cx| {
            this.state.update(cx, |s, cx| s.start_retention(true, cx));
        }));
        let refresh = Button::new("settings-storage-refresh", label("Refresh", "刷新"))
            .disabled(job_running)
            .on_click(cx.listener(|this, _, _, cx| {
                this.state.update(cx, |s, cx| s.refresh_storage_stats(cx));
            }));
        let nothing_to_reclaim = stats
            .as_ref()
            .is_some_and(|s| s.db_bytes == 0 || s.reclaimable_bytes == 0);
        let compact = Button::new(
            "settings-storage-compact",
            label("Compact database", "压缩数据库"),
        )
        .disabled(compaction_blocker.is_some() || nothing_to_reclaim)
        .loading(compacting)
        .on_click(cx.listener(|this, _, _, cx| {
            this.state.update(cx, |s, cx| s.start_compaction(cx));
        }));
        #[cfg(test)]
        let (clean, refresh, compact) = (
            crate::app::test_support::track_children(
                div().child(clean),
                vec!["settings-storage-clean-now".into()],
            ),
            crate::app::test_support::track_children(
                div().child(refresh),
                vec!["settings-storage-refresh".into()],
            ),
            crate::app::test_support::track_children(
                div().child(compact),
                vec!["settings-storage-compact".into()],
            ),
        );

        let size_line = match &stats {
            Some(s) => format!(
                "{} · {} {} · {} {}",
                format_storage_bytes(s.db_bytes + s.wal_bytes),
                format_storage_bytes(s.reclaimable_bytes),
                label("reclaimable", "可回收"),
                format_storage_bytes(s.disk_free_bytes),
                label("free on disk", "磁盘可用"),
            ),
            None => label("Not measured yet", "尚未统计").to_owned(),
        };
        let compact_hint = match (compaction_blocker, nothing_to_reclaim) {
            (Some(reason), _) if !compacting => Some(reason.to_owned()),
            (None, true) => {
                Some(label("Nothing to reclaim right now.", "当前没有可回收的空间。").to_owned())
            }
            _ => None,
        };
        let theme = active_theme();
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(settings_card([
                settings_row(
                    label("Subagent transcripts", "子智能体记录"),
                    Some(label(
                        "Delete subagent transcripts idle for longer than this. The parent task keeps the agent's summary.",
                        "删除闲置超过此时长的子智能体记录。父任务保留该智能体的摘要。",
                    ).into()),
                    subagent_select,
                    ControlWidth::Default,
                ),
                settings_row(
                    label("Tasks", "任务"),
                    Some(label(
                        "Delete tasks, with their subagents, idle for longer than this. Running or open tasks are never deleted. Cleanup runs shortly after GCode starts.",
                        "删除闲置超过此时长的任务及其子智能体。运行中或已打开的任务不会被删除。GCode 启动后不久自动清理。",
                    ).into()),
                    task_select,
                    ControlWidth::Default,
                ),
                settings_row(
                    label("Clean up now", "立即清理"),
                    Some(with_status(
                        label(
                            "Apply these periods now instead of waiting for the next start.",
                            "立即按上述时长清理，无需等待下次启动。",
                        ),
                        retention_line,
                    )),
                    clean,
                    ControlWidth::Default,
                ),
            ]))
            .child(settings_card([
                settings_row(
                    label("Database size", "数据库大小"),
                    Some(size_line.into()),
                    refresh,
                    ControlWidth::Default,
                ),
                settings_row(
                    label("Compact database", "压缩数据库"),
                    Some(with_status(
                        label(
                            "Deleted data leaves free space inside the database file. Compacting returns it to the disk. All agents pause while it runs.",
                            "删除的数据会在数据库文件中留下空闲空间，压缩会把它还给磁盘。压缩期间所有 Agent 暂停。",
                        ),
                        compaction_line.or(compact_hint),
                    )),
                    compact,
                    ControlWidth::Default,
                ),
            ]))
            .children(error.map(|error| div().text_color(theme.destructive).child(error)))
            .into_any_element()
    }
}
