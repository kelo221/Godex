//! The window holds a single immutable comparison while the worker runs.
//! Never send memory text, filenames or errors to logs or the legacy backend.
use super::{root::RootView, settings_godex::data_dir};
use crate::godex_memory::{Entry, Paths, Status};
use crate::shared::i18n::label;
use gpui::Context;
use std::{io, path::PathBuf};

#[derive(Default)]
pub(super) struct Parity {
    pub busy: bool,
    pub startup: bool,
    pub report: Option<Vec<Entry>>,
    pub message: Option<String>,
    pub project: Option<String>,
    pub reviewing: bool,
    pub selected: Option<usize>,
}

pub(super) enum Action {
    Check,
    Startup(bool),
    Project(Option<String>),
    ImportMissing,
    Review,
    Select(usize),
    Apply(usize),
}

enum Work {
    Launch,
    Preference(bool),
    Compare,
    Write(Vec<Entry>),
}

fn profiles() -> io::Result<Paths> {
    let source = if let Some(profile) = crate::shared::isolation::active() {
        profile.home().join(".codex")
    } else {
        std::env::var_os("CODEX_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|p| p.join(".codex")))
            .ok_or_else(|| io::Error::other("No Codex home"))?
    };
    Ok(Paths {
        source,
        data: data_dir()?,
    })
}

fn failure(error: io::Error) -> String {
    use io::ErrorKind::*;
    match error.kind() {
        WouldBlock => label(
            "Codex is updating memory. Check again when it finishes.",
            "Codex 正在更新记忆，请稍后重试。",
        ),
        NotFound => label(
            "No Codex v2 memories found. Check the source profile.",
            "找不到 Codex v2 记忆，请检查来源配置。",
        ),
        AlreadyExists => label(
            "The comparison changed. Check parity again before importing.",
            "比较结果已变化，请重新检查差异。",
        ),
        InvalidData => label(
            "Check memory files for invalid data, size limits or linked paths.",
            "请检查记忆文件的数据、大小和链接路径。",
        ),
        _ => label(
            "Couldn’t finish. Check local access and run Check parity again.",
            "未能完成。请检查本地权限并重新比较。",
        ),
    }
    .into()
}

impl Parity {
    fn matches(&self, e: &Entry) -> bool {
        self.project
            .as_ref()
            .is_none_or(|p| p == e.project.as_deref().unwrap_or_default())
    }
    fn selected_entry(&self, i: usize) -> Option<&Entry> {
        self.report
            .as_ref()?
            .get(i)
            .filter(|e| self.reviewing && self.matches(e) && e.status != Status::Imported)
    }
    fn prepare(&mut self, action: Action) -> Option<Work> {
        if self.busy {
            return None;
        }
        match action {
            Action::Check => return Some(Work::Compare),
            Action::Startup(on) => return Some(Work::Preference(on)),
            Action::Project(project) => {
                self.project = project;
                self.selected = None;
                self.reviewing = false;
            }
            Action::Review => {
                self.reviewing = !self.reviewing;
                self.selected = None;
            }
            Action::Select(index) => {
                self.selected = self.selected_entry(index).map(|_| index);
            }
            Action::Apply(i) if self.selected == Some(i) => {
                return Some(Work::Write(vec![self.selected_entry(i)?.clone()]));
            }
            Action::Apply(_) => {}
            Action::ImportMissing => {
                let entries: Vec<_> = self
                    .report
                    .as_ref()?
                    .iter()
                    .filter(|e| self.matches(e) && e.status == Status::Missing)
                    .cloned()
                    .collect();
                if !entries.is_empty() {
                    return Some(Work::Write(entries));
                }
            }
        }
        None
    }
}

impl RootView {
    pub(crate) fn start_memory_check(&mut self, cx: &mut Context<Self>) {
        self.memory_worker(Work::Launch, cx);
    }

    pub(super) fn memory_action(&mut self, action: Action, cx: &mut Context<Self>) {
        if !self.desktop_tools(cx) {
            return;
        }
        if let Some(work) = self.settings.parity.prepare(action) {
            self.memory_worker(work, cx);
        }
        cx.notify();
    }

    fn memory_worker(&mut self, work: Work, cx: &mut Context<Self>) {
        let state = &mut self.settings.parity;
        if state.busy {
            return;
        }
        state.busy = true;
        state.message = None;
        let writing = matches!(work, Work::Write(_));
        let preference = matches!(work, Work::Preference(_));
        let task = cx.background_executor().spawn(async move {
            let paths = profiles()?;
            if let Work::Preference(on) = work {
                paths.set_startup(on)?;
                return Ok((on, None));
            }
            let startup = paths.startup()?;
            let report = match work {
                Work::Launch if !startup => None,
                Work::Write(entries) => Some(paths.apply(&entries)),
                _ => Some(paths.check()),
            };
            Ok::<_, io::Error>((startup, report))
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                let state = &mut view.settings.parity;
                state.busy = false;
                if !preference {
                    state.selected = None;
                    state.reviewing = false;
                    state.report = None;
                }
                match outcome {
                    Ok((startup, report)) => {
                        state.startup = startup;
                        match report {
                            Some(Ok(entries)) => {
                                if !entries.iter().any(|e| state.matches(e)) {
                                    state.project = None;
                                }
                                state.report = Some(entries);
                                if writing {
                                    state.message = Some(
                                        label(
                                            "Imported into Godex. The source is unchanged.",
                                            "已导入 Godex。来源未更改。",
                                        )
                                        .into(),
                                    );
                                }
                            }
                            Some(Err(error)) => state.message = Some(failure(error)),
                            None => {}
                        }
                    }
                    Err(error) => state.message = Some(failure(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_visible_reviewed_change_can_replace_a_note() {
        let mut state = Parity {
            project: Some("A".into()),
            report: Some(vec![
                Entry {
                    project: Some("A".into()),
                    status: Status::Conflict,
                    ..Default::default()
                },
                Entry {
                    project: Some("A".into()),
                    ..Default::default()
                },
                Entry {
                    project: Some("B".into()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };
        assert!(state.prepare(Action::Apply(0)).is_none());
        let Some(Work::Write(batch)) = state.prepare(Action::ImportMissing) else {
            panic!()
        };
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].status, Status::Missing);
        assert_eq!(batch[0].project.as_deref(), Some("A"));
        state.prepare(Action::Review);
        state.prepare(Action::Select(2));
        assert!(state.selected.is_none());
        state.prepare(Action::Select(0));
        assert!(matches!(
            state.prepare(Action::Apply(0)),
            Some(Work::Write(_))
        ));
        state.busy = true;
        assert!(state.prepare(Action::Apply(0)).is_none());
        assert!(state.prepare(Action::ImportMissing).is_none());
        state.busy = false;
        state.prepare(Action::Project(Some("B".into())));
        assert!(state.prepare(Action::Apply(0)).is_none());
    }
}
