#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overnight_window_belongs_to_the_day_it_started_and_respects_a_lower_manual_limit() {
        let rule = Window {
            days: "fri".into(),
            start: "22:00".into(),
            end: "06:00".into(),
            rate: "1MB/s".into(),
        };
        let plan = Plan {
            windows: vec![rule],
            ..Plan::default()
        };
        // 1970-01-02 was Friday.
        for (hour, on) in [
            (21, false),
            (22, true),
            (29, true),
            (30, false),
            (46, false),
        ] {
            let policy = plan
                .policy(Timestamp::from_secs(86400 + hour * 3600), &[])
                .unwrap();
            assert_eq!(policy.rate.is_some(), on);
            assert_eq!(policy.limit(ByteRate::new(100)), ByteRate::new(100));
            assert_eq!(
                policy.limit(None),
                if on { ByteRate::new(1_000_000) } else { None }
            );
        }
    }

    #[test]
    fn providers_and_the_global_quota_reset_on_their_own_calendar_boundaries() {
        let mut plan = Plan {
            period: "month".into(),
            quota: "2MB".into(),
            ..Plan::default()
        };
        plan.providers.insert("a".into(), "1MB".into());
        let mut days = vec![DayCount {
            server: "a".into(),
            day: "1970-01-01".into(),
            bytes: 1_000_000,
            tried: 2,
            ok: 1,
        }];
        let now = Timestamp::from_secs(86_400);
        let policy = plan.policy(now, &days).unwrap();
        assert!(policy.blocked.contains("a"));
        assert!(!policy.quota);
        days.push(DayCount {
            server: "b".into(),
            ..days[0].clone()
        });
        assert!(plan.policy(now, &days).unwrap().quota);
        assert_eq!(
            plan.policy(Timestamp::from_secs(31 * 86400), &days)
                .unwrap(),
            Policy::default()
        );
        plan.period = "day".into();
        assert_eq!(plan.policy(now, &days).unwrap(), Policy::default());
    }
}
