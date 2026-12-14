use godex_codex_bridge::RateLimits;
use serde_json::json;

#[test]
fn selects_codex_and_preserves_reset_seconds_for_each_window() {
    let other = json!({
        "limitId":"codex_other",
        "primary":{"usedPercent":97,"windowDurationMins":10080,"resetsAt":1900000000_i64}
    });
    let result = json!({
        "ordinaryUsageAllowed":null,
        "rateLimits":other,
        "rateLimitsByLimitId":{
            "codex_other":other,
            "codex":{
                "limitId":"codex","limitName":null,"planType":"plus",
                "primary":{"usedPercent":42,"windowDurationMins":300,"resetsAt":1800000001_i64},
                "secondary":{"usedPercent":15,"windowDurationMins":10080,"resetsAt":1800345678_i64},
                "credits":null,"individualLimit":{"remainingPercent":3,"resetsAt":1800000002_i64}
            }
        }
    });
    let limits = RateLimits::parse(&result).unwrap();
    let short = limits.primary.unwrap();
    assert_eq!(short.remaining_percent(), 58);
    assert_eq!(short.resets_at, Some(1800000001));
    let weekly = limits.weekly().unwrap();
    assert_eq!(weekly, limits.secondary.unwrap());
    assert_eq!(weekly.remaining_percent(), 85);
    assert_eq!(weekly.resets_at, Some(1800345678));
}

#[test]
fn identifies_weekly_by_duration_without_guessing_resets() {
    let limits = RateLimits::parse(&json!({
        "rateLimitsByLimitId":null,
        "rateLimits":{
            "limitId":null,
            "primary":{"usedPercent":110,"windowDurationMins":10080,"resetsAt":null},
            "secondary":{"usedPercent":0,"windowDurationMins":null,"resetsAt":1800000001_i64}
        }
    }))
    .unwrap();
    assert_eq!(limits.weekly().unwrap().remaining_percent(), 0);
    assert_eq!(limits.weekly().unwrap().resets_at, None);
    assert_eq!(limits.secondary.unwrap().remaining_percent(), 100);
    assert_eq!(limits.secondary.unwrap().window_duration_mins, None);
    let daily = RateLimits::parse(&json!({
        "rateLimits":{"limitId":"codex","primary":null,"secondary":{"usedPercent":5,"windowDurationMins":1440}}
    })).unwrap();
    assert_eq!(daily.weekly(), None);
}

#[test]
fn unrelated_or_malformed_usage_never_becomes_a_weekly_percentage() {
    let other = json!({"limitId":"gateway","primary":{"usedPercent":1,"windowDurationMins":10080}});
    for result in [
        json!({}),
        json!({"rateLimits":other}),
        json!({"rateLimitsByLimitId":{"gateway":other},"rateLimits":other}),
        json!({"rateLimitsByLimitId":{"codex":other}}),
        json!({"rateLimits":{"secondary":{"windowDurationMins":10080}}}),
        json!({"rateLimits":{"secondary":{"usedPercent":5,"windowDurationMins":null}}}),
    ] {
        assert!(
            RateLimits::parse(&result)
                .ok()
                .and_then(|limits| limits.weekly())
                .is_none()
        );
    }
}
