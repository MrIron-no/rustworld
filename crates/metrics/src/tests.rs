#![allow(clippy::unwrap_used)]

use super::*;

fn metrics() -> Metrics {
    Metrics::new(BuildInfo {
        version: "1.2.3".into(),
        ircu3_rev: "a82a832".into(),
        start_unix_secs: 1_700_000_000.0,
    })
}

/// The lines of `text` that start with `prefix`.
fn lines<'a>(text: &'a str, prefix: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.starts_with(prefix)).collect()
}

#[test]
fn render_has_the_build_info_start_time_and_eof() {
    let text = metrics().render(ScrapeView::default());
    assert!(text.contains("# TYPE rustworld_build info"), "{text}");
    assert!(
        text.contains(r#"rustworld_build_info{version="1.2.3",ircu3_rev="a82a832"} 1"#),
        "{text}"
    );
    assert!(
        text.contains("rustworld_process_start_time_seconds 1700000000.0"),
        "{text}"
    );
    assert!(text.ends_with("# EOF\n"), "{text}");
    // Core families are there from the start, before anything happened.
    assert!(
        text.contains("# TYPE rustworld_mesh_linked gauge"),
        "{text}"
    );
    assert!(text.contains("rustworld_mesh_lost_total 0"), "{text}");
}

#[test]
fn core_counters_are_labelled_by_kind_and_outcome() {
    let m = metrics();
    m.core().action_submitted("kick");
    m.core().action_submitted("kick");
    m.core().action_outcome("kick", "confirmed");
    m.core().event_delivered("join");
    m.core().link_up(false);
    m.core().link_lost();
    m.core().link_up(true);
    let text = m.render(ScrapeView::default());
    assert!(
        text.contains(r#"rustworld_actions_submitted_total{kind="kick"} 2"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_action_outcomes_total{kind="kick",outcome="confirmed"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_events_delivered_total{kind="join"} 1"#),
        "{text}"
    );
    assert!(text.contains("rustworld_mesh_linked 1"), "{text}");
    assert!(text.contains("rustworld_mesh_relinks_total 1"), "{text}");
    assert!(text.contains("rustworld_mesh_lost_total 1"), "{text}");
}

#[test]
fn api_requests_count_by_route_and_status_class() {
    let m = metrics();
    m.api().request("/api/core/status", 200, 0.002);
    m.api().request("/api/core/status", 503, 0.002);
    m.api().request("/api/core/status", 204, 0.002);
    let text = m.render(ScrapeView::default());
    assert!(
        text.contains(r#"rustworld_api_requests_total{route="/api/core/status",status="2xx"} 2"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_api_requests_total{route="/api/core/status",status="5xx"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_api_request_duration_seconds_count{route="/api/core/status"} 3"#
        ),
        "{text}"
    );
}

#[test]
fn upgrade_and_host_families() {
    let m = metrics();
    m.upgrade().succeeded(0.012);
    m.upgrade().failed();
    m.host().loaded("debug", "debug");
    m.host().reloaded("debug", "debug");
    m.host().failed("debug", "debug", FailureReason::Panic);
    let text = m.render(ScrapeView::default());
    assert!(
        text.contains(r#"rustworld_upgrades_total{result="succeeded"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_upgrades_total{result="failed"} 1"#),
        "{text}"
    );
    assert!(
        text.contains("rustworld_upgrade_last_freeze_seconds 0.012"),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_upgrade_freeze_seconds_bucket{le="0.025"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_loads_total{instance="debug",kind="debug"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_module_failures_total{instance="debug",kind="debug",reason="panic"} 1"#
        ),
        "{text}"
    );
}

#[test]
fn the_scrape_view_and_network_size_are_encoded() {
    let m = metrics();
    m.set_network_source(|| NetworkSize {
        users: 7,
        channels: 3,
        servers: 4,
        servers_linked: 2,
    });
    let view = ScrapeView {
        modules: vec![ModuleView {
            instance: "cc".into(),
            kind: "ccontrol".into(),
            state: "failed",
            inbox_depth: 5,
            inbox_capacity: 1024,
            dropped: 2,
            ..ModuleView::default()
        }],
        pools: vec![PoolView {
            name: "main".into(),
            size: 4,
            idle: 1,
            healthy: true,
        }],
        audit: Some(AuditView {
            queued: 9,
            written: 11,
            ..AuditView::default()
        }),
        log: Some(LogView {
            irc_dropped: 3,
            file_dropped: 0,
            irc_sent: 12,
        }),
    };
    let text = m.render(view);
    for want in [
        "rustworld_network_users 7",
        "rustworld_network_channels 3",
        "rustworld_network_servers 4",
        "rustworld_network_servers_linked 2",
        r#"rustworld_module_state{instance="cc",kind="ccontrol",state="failed"} 1"#,
        r#"rustworld_module_state{instance="cc",kind="ccontrol",state="running"} 0"#,
        r#"rustworld_module_inbox_depth{instance="cc",kind="ccontrol"} 5"#,
        r#"rustworld_module_events_dropped_total{instance="cc",kind="ccontrol"} 2"#,
        r#"rustworld_db_pool_connections{pool="main",state="in_use"} 3"#,
        r#"rustworld_db_pool_healthy{pool="main"} 1"#,
        "rustworld_audit_queue_depth 9",
        "rustworld_audit_records_written_total 11",
        r#"rustworld_log_lines_dropped_total{sink="irc"} 3"#,
        "rustworld_log_irc_lines_sent_total 12",
    ] {
        assert!(text.contains(want), "missing {want}:\n{text}");
    }
    // Without them, the sections are left out.
    let text = m.render(ScrapeView::default());
    assert!(!text.contains("rustworld_audit_queue_depth"), "{text}");
    assert!(!text.contains("rustworld_module_state"), "{text}");
}

#[test]
fn a_module_family_gets_the_kind_prefix_and_the_instance_label() {
    let m = metrics();
    let mm = m.modules().attach("cc", "ccontrol");
    let cmds = mm
        .counter("commands", "Commands run", &["command", "outcome"])
        .unwrap();
    cmds.inc(&["gline", "ok"]);
    cmds.inc(&["gline", "ok"]);
    let opers = mm.gauge("opers", "Opers by level", &["level"]).unwrap();
    opers.set(&["admin"], 3);
    let lat = mm
        .histogram("lookup_seconds", "Lookups", &[], &[0.1, 1.0])
        .unwrap();
    lat.observe(&[], 0.05);
    let text = m.render(ScrapeView::default());
    assert!(
        text.contains("# TYPE rustworld_module_ccontrol_commands counter"),
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_module_ccontrol_commands_total{instance="cc",command="gline",outcome="ok"} 2"#
        ),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_ccontrol_opers{instance="cc",level="admin"} 3"#),
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_module_ccontrol_lookup_seconds_bucket{le="0.1",instance="cc"} 1"#
        ),
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_module_metric_series_overflow_total{instance="cc",kind="ccontrol"} 0"#
        ),
        "{text}"
    );
}

#[test]
fn registering_again_returns_the_same_family_and_a_new_shape_conflicts() {
    let m = metrics();
    let mm = m.modules().attach("cc", "ccontrol");
    let a = mm.counter("commands", "Commands", &["command"]).unwrap();
    let b = mm.counter("commands", "Commands", &["command"]).unwrap();
    a.inc(&["x"]);
    b.inc(&["x"]);
    assert_eq!(a.with(&["x"]).get(), 2);
    assert!(matches!(
        mm.counter("commands", "Commands", &["other"]),
        Err(MetricsError::Conflict(_))
    ));
    assert!(matches!(
        mm.gauge("commands", "Commands", &["command"]),
        Err(MetricsError::Conflict(_))
    ));
}

#[test]
fn names_labels_and_buckets_are_checked() {
    let mm = ModuleMetrics::detached("cc", "ccontrol");
    for bad in [
        "",
        "Commands",
        "1x",
        "a-b",
        "x_total",
        "x_count",
        "x_bucket",
        &"a".repeat(49),
    ] {
        assert!(
            matches!(mm.counter(bad, "h", &[]), Err(MetricsError::InvalidName(_))),
            "{bad:?}"
        );
    }
    for bad in ["instance", "le", "Bad", ""] {
        assert!(
            matches!(
                mm.counter("x", "h", &[bad]),
                Err(MetricsError::InvalidLabel(_))
            ),
            "{bad:?}"
        );
    }
    assert!(matches!(
        mm.counter("x", "h", &["a", "a"]),
        Err(MetricsError::InvalidLabel(_))
    ));
    assert_eq!(
        mm.counter("x", "h", &["a", "b", "c", "d", "e"])
            .unwrap_err(),
        MetricsError::TooManyLabels
    );
    for bad in [
        &[][..],
        &[1.0, 1.0],
        &[2.0, 1.0],
        &[f64::INFINITY],
        &[0.5; 33],
    ] {
        assert!(
            matches!(
                mm.histogram("h", "h", &[], bad),
                Err(MetricsError::InvalidBuckets(_))
            ),
            "{bad:?}"
        );
    }
    for i in 0..MAX_FAMILIES {
        mm.gauge(&format!("g{i}"), "h", &[]).unwrap();
    }
    assert_eq!(
        mm.gauge("one_more", "h", &[]).unwrap_err(),
        MetricsError::TooManyFamilies
    );
}

#[test]
fn a_name_of_the_core_is_refused() {
    // A kind whose prefix would land on a core family.
    let mm = ModuleMetrics::detached("x", "inbox");
    assert!(matches!(
        mm.gauge("depth", "h", &[]),
        Err(MetricsError::Conflict(_))
    ));
}

#[test]
fn series_past_the_bound_and_wrong_arity_are_counted_not_exported() {
    let m = metrics();
    let mm = m.modules().attach("cc", "ccontrol");
    let c = mm.counter("things", "h", &["what"]).unwrap();
    for i in 0..MAX_SERIES + 3 {
        c.inc(&[&format!("v{i}")]);
    }
    c.inc(&[]);
    c.inc(&["a", "b"]);
    let text = m.render(ScrapeView::default());
    assert_eq!(
        lines(&text, "rustworld_module_ccontrol_things_total{").len(),
        MAX_SERIES,
        "{text}"
    );
    assert!(
        text.contains(
            r#"rustworld_module_metric_series_overflow_total{instance="cc",kind="ccontrol"} 5"#
        ),
        "{text}"
    );
}

#[test]
fn a_reload_replaces_the_families_and_an_unload_removes_them() {
    let m = metrics();
    let first = m.modules().attach("cc", "ccontrol");
    let old = first.counter("commands", "h", &["command"]).unwrap();
    old.inc(&["a"]);
    // Reload: a fresh set, nothing of the old load exported, no duplicate family.
    let second = m.modules().attach("cc", "ccontrol");
    let new = second.counter("commands", "h", &["command"]).unwrap();
    new.inc(&["b"]);
    old.inc(&["a"]);
    let text = m.render(ScrapeView::default());
    assert_eq!(
        lines(&text, "# TYPE rustworld_module_ccontrol_commands").len(),
        1,
        "{text}"
    );
    assert!(!text.contains(r#"command="a""#), "{text}");
    assert!(text.contains(r#"command="b"} 1"#), "{text}");
    // A different shape is fine after a reload: the old family is gone.
    let third = m.modules().attach("cc", "ccontrol");
    third.gauge("commands", "h", &[]).unwrap();
    assert_eq!(
        m.modules().family_names(),
        ["rustworld_module_ccontrol_commands"]
    );
    m.modules().detach("cc");
    assert!(m.modules().family_names().is_empty());
    let text = m.render(ScrapeView::default());
    assert!(!text.contains("rustworld_module_ccontrol"), "{text}");
    assert!(
        !text.contains("rustworld_module_metric_series_overflow"),
        "{text}"
    );
}

#[test]
fn instances_of_one_kind_share_a_family_and_must_agree_on_its_shape() {
    let m = metrics();
    let a = m.modules().attach("cc1", "ccontrol");
    let b = m.modules().attach("cc2", "ccontrol");
    a.counter("commands", "h", &["command"])
        .unwrap()
        .inc(&["x"]);
    b.counter("commands", "h", &["command"])
        .unwrap()
        .inc(&["y"]);
    assert!(matches!(
        b.counter("commands_other", "h", &[]).map(|_| ()),
        Ok(())
    ));
    let other = m.modules().attach("dbg", "debug");
    // Another kind has its own prefix: no conflict.
    other.gauge("commands", "h", &[]).unwrap();
    let c = m.modules().attach("cc3", "ccontrol");
    assert!(matches!(
        c.gauge("commands", "h", &["command"]),
        Err(MetricsError::Conflict(_))
    ));
    let text = m.render(ScrapeView::default());
    assert_eq!(
        lines(&text, "# TYPE rustworld_module_ccontrol_commands counter").len(),
        1,
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_ccontrol_commands_total{instance="cc1",command="x"} 1"#),
        "{text}"
    );
    assert!(
        text.contains(r#"rustworld_module_ccontrol_commands_total{instance="cc2",command="y"} 1"#),
        "{text}"
    );
    assert!(
        text.contains("# TYPE rustworld_module_debug_commands gauge"),
        "{text}"
    );
}

#[test]
fn user_pool_families_count_by_instance_kind_and_reason() {
    let m = metrics();
    let core = m.core();
    core.pool_spawned("cloner", "cloner");
    core.pool_spawned("cloner", "cloner");
    core.pool_refused("cloner", "cloner");
    core.pool_gone("cloner", "cloner", "killed");
    core.pool_users("cloner", "cloner", 1);
    let text = m.render(ScrapeView::default());
    for line in [
        r#"rustworld_pool_spawned_total{instance="cloner",kind="cloner"} 2"#,
        r#"rustworld_pool_refused_total{instance="cloner",kind="cloner"} 1"#,
        r#"rustworld_pool_gone_total{instance="cloner",kind="cloner",reason="killed"} 1"#,
        r#"rustworld_pool_users{instance="cloner",kind="cloner"} 1"#,
    ] {
        assert!(text.contains(line), "{line} in {text}");
    }
}

#[test]
fn concurrent_renders_each_encode_their_own_view() {
    let m = metrics();
    // Both renders meet in the network source, inside their encoding, so each has handed over its view before
    // either reads one.
    let meet = Arc::new(std::sync::Barrier::new(2));
    let gate = Arc::clone(&meet);
    m.set_network_source(move || {
        gate.wait();
        NetworkSize::default()
    });
    let view = |instance: &str| ScrapeView {
        modules: vec![ModuleView {
            instance: instance.into(),
            kind: "debug".into(),
            state: "running",
            ..ModuleView::default()
        }],
        ..ScrapeView::default()
    };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| m.render(view("alpha")));
        let b = s.spawn(|| m.render(view("beta")));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert!(a.contains(r#"instance="alpha""#), "{a}");
    assert!(!a.contains(r#"instance="beta""#), "{a}");
    assert!(b.contains(r#"instance="beta""#), "{b}");
    assert!(!b.contains(r#"instance="alpha""#), "{b}");
}
