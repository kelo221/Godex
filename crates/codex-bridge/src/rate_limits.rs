use serde_json::Value;
use std::io::{Error, Result};

/// Included Codex usage only. Neither percentages nor reset times authorize work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateLimits {
    pub primary: Option<RateLimitWindow>,
    pub secondary: Option<RateLimitWindow>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RateLimitWindow {
    pub used_percent: i32,
    pub window_duration_mins: Option<i64>,
    /// UTC Unix seconds, independent of the window duration.
    pub resets_at: Option<i64>,
}

impl RateLimits {
    pub fn parse(result: &Value) -> Result<Self> {
        let buckets = &result["rateLimitsByLimitId"];
        let legacy = &result["rateLimits"];
        // 上游缺少 codex 时会把其他产品的第一个快照放进 rateLimits。
        // 多桶响应必须按 ID 选择，只有旧版单桶响应才允许省略 limitId。
        let snapshot = match buckets.get("codex") {
            Some(codex) => codex,
            None if buckets.is_null() || legacy["limitId"] == "codex" => legacy,
            None => return Err(Error::other("Codex usage unavailable")),
        };
        if !snapshot.is_object()
            || !(snapshot["limitId"].is_null() || snapshot["limitId"] == "codex")
        {
            return Err(Error::other("Invalid Codex usage snapshot"));
        }
        Ok(Self {
            primary: RateLimitWindow::parse(&snapshot["primary"]),
            secondary: RateLimitWindow::parse(&snapshot["secondary"]),
        })
    }

    pub fn weekly(&self) -> Option<RateLimitWindow> {
        [self.primary, self.secondary]
            .into_iter()
            .flatten()
            .find(|window| window.window_duration_mins == Some(7 * 24 * 60))
    }
}

impl RateLimitWindow {
    fn parse(value: &Value) -> Option<Self> {
        let used_percent = i32::try_from(value["usedPercent"].as_u64()?).ok()?;
        Some(Self {
            used_percent,
            window_duration_mins: value["windowDurationMins"].as_i64().filter(|n| *n > 0),
            resets_at: value["resetsAt"].as_i64().filter(|n| *n > 0),
        })
    }

    pub fn remaining_percent(&self) -> i32 {
        100 - self.used_percent.clamp(0, 100)
    }
}
