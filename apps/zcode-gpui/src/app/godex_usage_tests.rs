use super::*;
use godex_codex_bridge::RateLimitWindow;

fn weekly(reset: Option<i64>) -> RateLimitWindow {
    RateLimitWindow {
        used_percent: 3,
        window_duration_mins: Some(10_080),
        resets_at: reset,
    }
}

#[test]
fn hover_uses_live_time_and_distinguishes_zero_from_unknown() {
    let week = RateLimits {
        primary: Some(weekly(Some(590_400))),
        secondary: None,
    };
    let tip = |now| usage_lines(&week, now, &TimeZone::UTC, true).join(" ");
    assert!(tip(0).contains(label("6d 20h", "6天 20小时")));
    assert!(tip(0).contains("1970-01-07 20:00"));
    assert!(tip(590_400 - 3660).contains(label("1h 1m", "1小时 1分钟")));
    assert!(tip(590_400 - 120).contains(label("2m", "2分钟")));
    assert!(tip(590_399).contains(label("<1m", "少于1分钟")));
    assert!(!tip(590_400).contains("97%"));
    assert_eq!(bar_fraction(Some(0)), Some(0.));
    assert_eq!(bar_fraction(Some(97)), Some(0.97));
    assert_eq!(bar_fraction(Some(100)), Some(1.));
    assert_eq!(bar_fraction(None), None);
}

#[test]
fn weekly_balance_expires_at_the_reported_second() {
    let quota = weekly(Some(1234));
    assert_eq!(balance(quota, 1233), Some(97));
    assert_eq!(balance(quota, 1234), None);
    assert_eq!(balance(weekly(None), 1234), Some(97));
    assert!(reset_time(None, &TimeZone::UTC).is_none());
    assert!(reset_time(Some(i64::MAX), &TimeZone::UTC).is_none());
    assert_eq!(
        reset_time(Some(1234), &TimeZone::UTC).unwrap(),
        "1970-01-01 00:20:34 (UTC+00:00)"
    );
}

#[test]
fn reset_clock_uses_the_offsets_at_the_two_reset_instants() {
    let zone = TimeZone::get("America/New_York").unwrap();
    let at = |s: &str| Some(s.parse::<Timestamp>().unwrap().as_second());
    assert_eq!(
        reset_time(at("2026-03-08T06:30:00Z"), &zone).unwrap(),
        "2026-03-08 01:30 (UTC-05:00)"
    );
    assert_eq!(
        reset_time(at("2026-03-08T07:30:00Z"), &zone).unwrap(),
        "2026-03-08 03:30 (UTC-04:00)"
    );
}

#[test]
fn sidebar_shows_only_a_real_weekly_balance() {
    let mut limits = RateLimits {
        primary: Some(RateLimitWindow {
            window_duration_mins: Some(300),
            ..weekly(None)
        }),
        secondary: None,
    };
    assert_eq!(sidebar_balance(Some(&limits), 0), None);
    assert_eq!(rows(&limits).len(), 1);
    limits.secondary = Some(weekly(Some(2000)));
    assert_eq!(sidebar_balance(Some(&limits), 1999), Some(97));
    assert_eq!(sidebar_balance(Some(&limits), 2000), None);
    assert_eq!(rows(&limits).len(), 2);
}
