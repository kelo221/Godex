//! Subscription limits belong to the desktop account, independent of chat context.
use super::{root::RootView, settings::SettingsSection, settings_godex::Action};
use crate::shared::{
    i18n::label,
    theme::{ACCENT, MUTED, SELECTED, icon, ui_size},
    theme_colors::color as rgb,
};
use ely_gpui_component::primitives::{IconName, Tooltip};
use godex_codex_bridge::{RateLimitWindow, RateLimits};
use gpui::{AnyElement, Context, div, prelude::*, px, relative};
use jiff::{Timestamp, tz::TimeZone};

fn balance(window: RateLimitWindow, now: i64) -> Option<i32> {
    if window.resets_at.is_some_and(|at| at <= now) {
        return None;
    }
    Some(window.remaining_percent())
}

fn sidebar_balance(limits: Option<&RateLimits>, now: i64) -> Option<i32> {
    balance(limits?.weekly()?, now)
}

fn reset_time(seconds: Option<i64>, zone: &TimeZone) -> Option<String> {
    let timestamp = Timestamp::from_second(seconds?).ok()?;
    Some(
        timestamp
            .to_zoned(zone.clone())
            .strftime(if timestamp.as_second() % 60 == 0 {
                "%Y-%m-%d %H:%M (UTC%:z)"
            } else {
                "%Y-%m-%d %H:%M:%S (UTC%:z)"
            })
            .to_string(),
    )
}

fn period(minutes: Option<i64>) -> String {
    match minutes {
        Some(10_080) => label("Weekly limit", "每周限额").into(),
        Some(n) if n > 0 && n % 60 == 0 => {
            format!("{}{}", n / 60, label("-hour limit", " 小时限额"))
        }
        Some(n) if n > 0 => format!("{n}{}", label("-minute limit", " 分钟限额")),
        _ => label("Codex limit", "Codex 限额").into(),
    }
}

pub(super) fn rows(limits: &RateLimits) -> Vec<String> {
    let now = Timestamp::now().as_second();
    let zone = TimeZone::try_system().unwrap_or(TimeZone::UTC);
    usage_lines(limits, now, &zone, false)
}

pub(super) fn countdown(seconds: i64) -> String {
    let (d, h, m) = (label("d", "天"), label("h", "小时"), label("m", "分钟"));
    let hours = seconds / 3600;
    let minutes = seconds / 60;
    if hours >= 24 {
        format!("{}{d} {}{h}", hours / 24, hours % 24)
    } else if hours > 0 {
        format!("{hours}{h} {}{m}", minutes % 60)
    } else if minutes > 0 {
        format!("{minutes}{m}")
    } else {
        label("<1m", "少于1分钟").into()
    }
}

fn usage_lines(limits: &RateLimits, now: i64, zone: &TimeZone, hover: bool) -> Vec<String> {
    let mut windows: Vec<_> = [limits.primary, limits.secondary]
        .into_iter()
        .flatten()
        .collect();
    windows.sort_by_key(|window| window.window_duration_mins != Some(10_080));
    windows
        .into_iter()
        .map(|window| {
            let name = period(window.window_duration_mins);
            let Some(left) = balance(window, now) else {
                return format!(
                    "{name} · {}",
                    label(
                        "Reset time passed. Refresh usage.",
                        "已到重置时间，请刷新用量。"
                    )
                );
            };
            let summary = format!("{name} · {left}% {}", label("remaining", "剩余"));
            let missing = label("Reset time unavailable", "暂无重置时间");
            let Some((at, time)) = window.resets_at.zip(reset_time(window.resets_at, zone)) else {
                return format!("{summary} · {missing}");
            };
            if hover {
                let wait = countdown(at.saturating_sub(now));
                let relative =
                    label(&format!("Resets in {wait}"), &format!("{wait}后重置")).to_owned();
                format!("{summary}\n{relative}\n{time}")
            } else {
                format!("{summary} · {} {time}", label("Resets", "重置时间"))
            }
        })
        .collect()
}

fn bar_fraction(balance: Option<i32>) -> Option<f32> {
    balance.map(|percent| percent.clamp(0, 100) as f32 / 100.)
}

impl RootView {
    pub(crate) fn godex_usage_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let limits = self.state.read(cx).native.account.limits().copied();
        let remaining = sidebar_balance(limits.as_ref(), Timestamp::now().as_second());
        let title = if remaining.is_some() {
            label("Weekly limit", "每周限额")
        } else {
            label("Codex usage", "Codex 用量")
        };
        let meter = div()
            .w_full()
            .h(px(5.))
            .rounded_full()
            .overflow_hidden()
            .bg(rgb(SELECTED))
            .when_some(bar_fraction(remaining), |track, fraction| {
                track.child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(rgb(ACCENT)),
                )
            });
        let heading = div()
            .flex()
            .w_full()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when_some(remaining, |row, left| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(ui_size(12.)))
                        .text_color(rgb(MUTED))
                        .child(format!("{left}% {}", label("left", "剩余"))),
                )
            });
        let row = crate::sessions::items::nav_row("godex-usage".into(), false)
            .h(px(46.))
            .pr_3()
            .tooltip(Tooltip::rich(move |_, _| {
                let zone = TimeZone::try_system().unwrap_or(TimeZone::UTC);
                let details = limits
                    .as_ref()
                    .map(|l| usage_lines(l, Timestamp::now().as_second(), &zone, true))
                    .unwrap_or_default();
                let tip = if details.is_empty() {
                    label(
                        "Check Codex usage and reset times",
                        "查看 Codex 用量和重置时间",
                    )
                    .to_owned()
                } else {
                    details.join("\n\n")
                };
                div().child(tip).into_any_element()
            }))
            .child(icon(IconName::ChartColumn, 16., MUTED))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(heading)
                    .child(meter),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.open_settings_section(SettingsSection::General, window, cx);
                this.start_preview(Action::Check, cx);
            }));
        #[cfg(test)]
        let row =
            crate::app::test_support::track_children(div().child(row), vec!["godex-usage".into()]);
        row.into_any_element()
    }
}

#[cfg(test)]
#[path = "godex_usage_tests.rs"]
mod tests;
