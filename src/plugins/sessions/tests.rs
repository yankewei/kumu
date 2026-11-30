use std::path::Path;

use chrono::{TimeZone, Utc};
use futures::channel::mpsc::unbounded;
use nsh_engine::EngineConfig;

use super::{
    SessionFilter, SessionsAction, SessionsMount, SessionsSnapshot, build_session_groups,
    register_mount, relative_subdir, view,
};
use crate::agent::AgentState;
use crate::db::AgentSessionRecord;
use crate::plugins::PaneTarget;

#[test]
fn groups_pinned_open_and_closed_sessions_with_manual_title_and_subdir() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let root = Path::new("/repo/kumu");
    let records = vec![
        AgentSessionRecord {
            id: 1,
            project_id: 1,
            agent: "claude".into(),
            agent_session_id: "ses_pinned".into(),
            cwd: "/repo/kumu".into(),
            title: "手动命名：OAuth 重构".into(),
            title_manual: true,
            pinned: true,
            created_at: "2026-11-28 10:00:00".into(),
            last_active_at: "2026-11-28 10:00:00".into(),
        },
        AgentSessionRecord {
            id: 2,
            project_id: 1,
            agent: "codex".into(),
            agent_session_id: "cdx_live".into(),
            cwd: "/repo/kumu/crates/auth".into(),
            title: "旧标题".into(),
            title_manual: false,
            pinned: false,
            created_at: "2026-11-30 07:55:00".into(),
            last_active_at: "2026-11-30 07:55:00".into(),
        },
        AgentSessionRecord {
            id: 3,
            project_id: 1,
            agent: "agy".into(),
            agent_session_id: "agy_earlier".into(),
            cwd: "/repo/kumu".into(),
            title: "终端渲染排查".into(),
            title_manual: false,
            pinned: false,
            created_at: "2026-11-25 12:00:00".into(),
            last_active_at: "2026-11-25 12:00:00".into(),
        },
    ];
    let panes = vec![
        PaneTarget {
            pane: 10,
            ordinal: 1,
            tab_name: "工作区 1".into(),
            title: "来自终端的新标题".into(),
            agent: Some("claude".into()),
            agent_session_id: Some("ses_pinned".into()),
            state: Some(AgentState::Waiting),
            focused: true,
        },
        PaneTarget {
            pane: 11,
            ordinal: 2,
            tab_name: "工作区 2".into(),
            title: "审查 refresh 边界".into(),
            agent: Some("codex".into()),
            agent_session_id: Some("cdx_live".into()),
            state: Some(AgentState::Running),
            focused: false,
        },
    ];

    let (groups, total) =
        build_session_groups(1, root, &records, &panes, &[], SessionFilter::All, "", now);
    assert_eq!(total, 3);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].title, "已置顶");
    assert_eq!(
        groups[0].rows[0].title, "手动命名：OAuth 重构",
        "manual title must win over live pane title"
    );
    assert!(groups[0].rows[0].online);
    assert_eq!(relative_subdir("/repo/kumu", root), None);

    assert_eq!(groups[1].title, "当前打开");
    assert_eq!(groups[1].rows[0].title, "审查 refresh 边界");
    assert_eq!(groups[1].rows[0].subdir.as_deref(), Some("./crates/auth"));

    assert_eq!(groups[2].title, "更早");
    assert!(!groups[2].rows[0].online);
    assert_eq!(
        groups[2].rows[0].resume_cmd,
        "agy --conversation agy_earlier"
    );
}

#[test]
fn sessions_drawer_renders_and_dispatches_row_activation() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![AgentSessionRecord {
        id: 1,
        project_id: 1,
        agent: "claude".into(),
        agent_session_id: "ses_abc".into(),
        cwd: "/repo/kumu/crates/ui".into(),
        title: "重构侧边栏焦点".into(),
        title_manual: false,
        pinned: false,
        created_at: "2026-11-29 10:00:00".into(),
        last_active_at: "2026-11-29 10:00:00".into(),
    }];
    let (groups, total) = build_session_groups(
        1,
        Path::new("/repo/kumu"),
        &records,
        &[],
        &[],
        SessionFilter::All,
        "",
        now,
    );
    let (_events_tx, events_rx) = unbounded();
    let (actions_tx, mut actions_rx) = unbounded();
    let mount_id = register_mount(SessionsMount {
        initial: SessionsSnapshot {
            project_id: Some(1),
            loaded: true,
            filter: SessionFilter::All,
            groups,
            total,
            installed_agents: Vec::new(),
        },
        events_rx,
        actions_tx,
    });

    let root =
        nsh_core::element::Root::new::<view::SessionsRoot>(move || view::SessionsRootProps {
            mount_id: mount_id.into(),
        });
    let mut app =
        nsh_testing::Headless::start(EngineConfig::new(root)).expect("start sessions NSH");
    app.wait_for("重构侧边栏焦点").expect("session row renders");
    app.press("已置顶").expect("press pinned filter");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(SessionsAction::SetFilter(SessionFilter::Pinned))
    ));
    app.press("重构侧边栏焦点").expect("press session row");

    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(SessionsAction::ActivateRow { key, new_tab: false }) if key == "claude:ses_abc"
    ));
}
