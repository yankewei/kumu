use std::collections::HashMap;
use std::path::Path;

use chrono::{TimeZone, Utc};
use futures::channel::mpsc::unbounded;
use nsh_engine::EngineConfig;

use super::view::{EscapeStep, escape_step, visible_row_keys};
use super::{
    SessionCounts, SessionFilter, SessionsAction, SessionsMount, SessionsSnapshot,
    WorkspaceSessions, build_session_groups, register_mount, relative_subdir, view,
};
use crate::agent::AgentState;
use crate::artifacts::{Artifact, ArtifactKind, ArtifactMeta};
use crate::db::AgentSessionRecord;
use crate::plugins::PaneTarget;

fn record(
    project_id: i64,
    agent: &str,
    session: &str,
    cwd: &str,
    title: &str,
    pinned: bool,
    last_active_at: &str,
) -> AgentSessionRecord {
    AgentSessionRecord {
        id: 0,
        project_id,
        agent: agent.into(),
        agent_session_id: session.into(),
        cwd: cwd.into(),
        title: title.into(),
        title_manual: false,
        pinned,
        created_at: last_active_at.into(),
        last_active_at: last_active_at.into(),
    }
}

fn pane(
    pane: u64,
    agent: &str,
    session: &str,
    title: &str,
    state: AgentState,
    focused: bool,
) -> PaneTarget {
    PaneTarget {
        pane,
        ordinal: 1,
        tab_name: "工作区 1".into(),
        title: title.into(),
        agent: Some(agent.into()),
        agent_session_id: Some(session.into()),
        state: Some(state),
        focused,
        unseen: false,
    }
}

#[test]
fn groups_pinned_open_and_closed_sessions_with_manual_title_and_subdir() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let root = Path::new("/repo/kumu");
    let mut records = vec![
        record(
            1,
            "claude",
            "ses_pinned",
            "/repo/kumu",
            "手动命名：OAuth 重构",
            true,
            "2026-11-28 10:00:00",
        ),
        record(
            1,
            "codex",
            "cdx_live",
            "/repo/kumu/crates/auth",
            "旧标题",
            false,
            "2026-11-30 07:55:00",
        ),
        record(
            1,
            "agy",
            "agy_earlier",
            "/repo/kumu",
            "终端渲染排查",
            false,
            "2026-11-25 12:00:00",
        ),
    ];
    // The user renamed the pinned one, so its title wins over the live pane's.
    records[0].title_manual = true;
    let panes = vec![
        pane(
            10,
            "claude",
            "ses_pinned",
            "来自终端的新标题",
            AgentState::Waiting,
            true,
        ),
        pane(
            11,
            "codex",
            "cdx_live",
            "审查 refresh 边界",
            AgentState::Running,
            false,
        ),
    ];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: root,
        records: &records,
        panes: &panes,
    };

    let (groups, counts) = build_session_groups(&current, &[], &[], SessionFilter::All, "", now);
    assert_eq!(
        counts,
        SessionCounts {
            all: 3,
            pinned: 1,
            with_artifacts: 0
        }
    );
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].title, "已置顶");
    assert_eq!(groups[0].rows[0].title, "手动命名：OAuth 重构");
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

/// A shell pane that adopted a reported conversation must merge with its
/// durable row, not appear twice (`plugins_host` reads `pane_conversation`).
#[test]
fn a_live_pane_merges_with_its_record_and_carries_unseen() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![record(
        1,
        "claude",
        "ses_shell",
        "/repo/kumu",
        "Shell 里恢复的会话",
        false,
        "2026-11-30 07:59:00",
    )];
    let mut live = pane(
        12,
        "claude",
        "ses_shell",
        "Shell 里恢复的会话",
        AgentState::Running,
        true,
    );
    live.unseen = true;
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &[live],
    };

    let (groups, _) = build_session_groups(&current, &[], &[], SessionFilter::All, "", now);
    let rows: Vec<_> = groups.iter().flat_map(|group| &group.rows).collect();
    assert_eq!(rows.len(), 1, "the live pane and its record are one row");
    assert!(rows[0].online);
    assert!(rows[0].unseen);
    assert_eq!(
        rows[0].session_key,
        crate::artifacts::session_key("claude", "ses_shell")
    );
    assert_eq!(rows[0].key, "1:claude:ses_shell");
    assert_eq!(groups[0].title, "当前打开");
}

#[test]
fn sibling_worktrees_are_one_foldable_group_open_only_when_this_one_is_empty() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let empty: Vec<AgentSessionRecord> = Vec::new();
    let main_records = vec![record(
        1,
        "claude",
        "main_ses",
        "/repo/kumu",
        "主干会话",
        false,
        "2026-11-30 07:00:00",
    )];
    let worktree_records = vec![record(
        2,
        "codex",
        "wt_ses",
        "/repo/kumu-wt",
        "分支上的会话",
        false,
        "2026-11-29 07:00:00",
    )];
    let main = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &main_records,
        panes: &[],
    };
    let worktree = WorkspaceSessions {
        project_id: 2,
        project_name: "kumu-wt",
        project_root: Path::new("/repo/kumu-wt"),
        records: &worktree_records,
        panes: &[],
    };

    let (groups, _) = build_session_groups(
        &main,
        std::slice::from_ref(&worktree),
        &[],
        SessionFilter::All,
        "",
        now,
    );
    let siblings = groups.last().expect("sibling group");
    assert_eq!(siblings.title, "同仓库其它工作区");
    assert!(siblings.collapsible);
    assert!(!siblings.default_expanded);
    assert_eq!(siblings.rows[0].workspace.as_deref(), Some("kumu-wt"));
    // The sibling row's cwd is that worktree's own root, so it has no subdir.
    assert_eq!(siblings.rows[0].subdir, None);
    assert_eq!(siblings.rows[0].project_id, 2);

    // An empty current workspace opens the sibling group so a fresh worktree
    // can hand off from the main line immediately.
    let blank = WorkspaceSessions {
        project_id: 3,
        project_name: "kumu-blank",
        project_root: Path::new("/repo/kumu-blank"),
        records: &empty,
        panes: &[],
    };
    let (groups, _) = build_session_groups(
        &blank,
        std::slice::from_ref(&main),
        &[],
        SessionFilter::All,
        "",
        now,
    );
    assert_eq!(groups.len(), 1);
    assert!(groups[0].default_expanded);
}

#[test]
fn only_a_closed_session_can_be_dismissed() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![
        record(
            1,
            "claude",
            "live",
            "/repo/kumu",
            "在线",
            false,
            "2026-11-30 07:00:00",
        ),
        record(
            1,
            "codex",
            "closed",
            "/repo/kumu",
            "离线",
            false,
            "2026-11-29 07:00:00",
        ),
    ];
    let panes = vec![pane(9, "claude", "live", "在线", AgentState::Running, true)];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &panes,
    };
    let (groups, _) = build_session_groups(&current, &[], &[], SessionFilter::All, "", now);
    let rows: Vec<_> = groups.iter().flat_map(|group| &group.rows).collect();
    assert!(rows.iter().all(|row| row.online || row.can_dismiss()));
    assert!(
        !rows
            .iter()
            .find(|row| row.session_id == "live")
            .unwrap()
            .can_dismiss()
    );
    assert!(
        rows.iter()
            .find(|row| row.session_id == "closed")
            .unwrap()
            .can_dismiss()
    );
}

#[test]
fn sibling_rows_are_ordered_by_activity_across_worktrees() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let current_records = vec![record(
        1,
        "claude",
        "here",
        "/repo/kumu",
        "当前工作区",
        false,
        "2026-11-30 07:00:00",
    )];
    let alpha_records = vec![record(
        2,
        "claude",
        "old",
        "/repo/alpha",
        "旧会话",
        false,
        "2026-11-01 07:00:00",
    )];
    let zeta_records = vec![record(
        3,
        "codex",
        "recent",
        "/repo/zeta",
        "刚聊过",
        false,
        "2026-11-30 07:59:00",
    )];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &current_records,
        panes: &[],
    };
    let alpha = WorkspaceSessions {
        project_id: 2,
        project_name: "alpha",
        project_root: Path::new("/repo/alpha"),
        records: &alpha_records,
        panes: &[],
    };
    let zeta = WorkspaceSessions {
        project_id: 3,
        project_name: "zeta",
        project_root: Path::new("/repo/zeta"),
        records: &zeta_records,
        panes: &[],
    };

    // The caller lists siblings alphabetically; the newest conversation must
    // still come first so truncation never drops it.
    let (groups, _) =
        build_session_groups(&current, &[alpha, zeta], &[], SessionFilter::All, "", now);
    let siblings = groups.last().expect("sibling group");
    assert_eq!(siblings.rows.len(), 2);
    assert_eq!(siblings.rows[0].session_id, "recent");
    assert_eq!(siblings.rows[1].session_id, "old");
}

#[test]
fn keyboard_order_follows_visual_order_and_skips_folded_groups() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![record(
        1,
        "claude",
        "open",
        "/repo/kumu",
        "打开的",
        false,
        "2026-11-30 07:00:00",
    )];
    let panes = vec![pane(
        9,
        "claude",
        "open",
        "打开的",
        AgentState::Running,
        true,
    )];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &panes,
    };
    let sibling_records = vec![record(
        2,
        "codex",
        "wt",
        "/repo/kumu-wt",
        "分支上的",
        false,
        "2026-11-29 07:00:00",
    )];
    let sibling = WorkspaceSessions {
        project_id: 2,
        project_name: "kumu-wt",
        project_root: Path::new("/repo/kumu-wt"),
        records: &sibling_records,
        panes: &[],
    };
    let (groups, counts) = build_session_groups(
        &current,
        std::slice::from_ref(&sibling),
        &[],
        SessionFilter::All,
        "",
        now,
    );
    let snapshot = SessionsSnapshot {
        project_id: Some(1),
        loaded: true,
        filter: SessionFilter::All,
        groups,
        counts,
        total: counts.all,
        installed_agents: Vec::new(),
    };

    // The sibling group starts folded, so its row is not in the keyboard walk.
    assert_eq!(
        visible_row_keys(&snapshot, &HashMap::new()),
        vec!["1:claude:open".to_string()]
    );
    // Opened by the user, it joins the walk after the current workspace.
    let mut folded = HashMap::new();
    folded.insert("siblings".to_string(), true);
    assert_eq!(
        visible_row_keys(&snapshot, &folded),
        vec!["1:claude:open".to_string(), "2:codex:wt".to_string()]
    );
}

fn artifact(id: &str, session: &str, title: &str) -> Artifact {
    Artifact {
        meta: ArtifactMeta {
            version: 1,
            id: id.into(),
            title: title.into(),
            kind: ArtifactKind::Markdown,
            entry: "index.md".into(),
            created_at: "2026-11-29 10:00:00".into(),
            updated_at: "2026-11-29 10:00:00".into(),
            source: None,
            tags: Vec::new(),
            agent: "claude".into(),
            session_id: session.into(),
            project_path: "/repo/kumu".into(),
        },
        dir: std::path::PathBuf::from("/tmp").join(id),
    }
}

/// At the panel's minimum width the row keeps its pointer target and the
/// title column still has room (it truncates instead of collapsing).
#[test]
fn a_narrow_drawer_keeps_the_row_target_and_a_usable_title_column() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![record(
        1,
        "claude",
        "ses_narrow",
        "/repo/kumu",
        "一个很长很长的会话标题用来验证窄抽屉里的截断行为",
        false,
        "2026-11-29 10:00:00",
    )];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &[],
    };
    let (groups, counts) = build_session_groups(&current, &[], &[], SessionFilter::All, "", now);
    let (_events_tx, events_rx) = unbounded();
    let (actions_tx, _actions_rx) = unbounded();
    let mount_id = register_mount(SessionsMount {
        initial: SessionsSnapshot {
            project_id: Some(1),
            loaded: true,
            filter: SessionFilter::All,
            groups,
            counts,
            total: counts.all,
            installed_agents: Vec::new(),
        },
        events_rx,
        actions_tx,
    });
    let root =
        nsh_core::element::Root::new::<view::SessionsRoot>(move || view::SessionsRootProps {
            mount_id: mount_id.into(),
        });
    let mut config = EngineConfig::new(root);
    config.viewport = nsh_core::geometry::Size::new(
        nsh_core::geometry::Points(240.0),
        nsh_core::geometry::Points(700.0),
    );
    let mut app = nsh_testing::Headless::start(config).expect("start sessions NSH");
    app.wait_for("更早").expect("group renders");
    app.wait_for("一个很长很长的会话标题用来验证窄抽屉里的截断行为")
        .expect("title renders");
    let title = app
        .screen()
        .layout("label:一个很长很长的会话标题用来验证窄抽屉里的截断行为")
        .expect("title selector")
        .expect("title layout");
    assert!(title.bounds.size.height.0 >= 10.0, "the title keeps a line");
    assert!(
        title.bounds.size.width.0 > 40.0,
        "the title column is not squeezed away"
    );
}

#[test]
fn the_artifact_chip_filters_the_drawer_by_conversation_key() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![record(
        1,
        "claude",
        "ses_abc",
        "/repo/kumu",
        "带产物的会话",
        false,
        "2026-11-29 10:00:00",
    )];
    let artifacts = vec![artifact("a1", "ses_abc", "方案文档")];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &[],
    };
    let (groups, counts) =
        build_session_groups(&current, &[], &artifacts, SessionFilter::All, "", now);
    assert_eq!(counts.with_artifacts, 1);
    let (_events_tx, events_rx) = unbounded();
    let (actions_tx, mut actions_rx) = unbounded();
    let mount_id = register_mount(SessionsMount {
        initial: SessionsSnapshot {
            project_id: Some(1),
            loaded: true,
            filter: SessionFilter::All,
            groups,
            counts,
            total: counts.all,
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
    app.wait_for("1 产物").expect("artifact chip renders");
    app.press("1 产物").expect("press artifact chip");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(SessionsAction::OpenArtifacts { key }) if key == "1:claude:ses_abc"
    ));
}

#[test]
fn filters_narrow_groups_and_report_counts() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![
        record(
            1,
            "claude",
            "a",
            "/repo/kumu",
            "置顶会话",
            true,
            "2026-11-30 07:00:00",
        ),
        record(
            1,
            "codex",
            "b",
            "/repo/kumu",
            "普通会话",
            false,
            "2026-11-30 06:00:00",
        ),
    ];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &[],
    };

    let (groups, counts) = build_session_groups(&current, &[], &[], SessionFilter::Pinned, "", now);
    assert_eq!(counts.pinned, 1);
    let rows: Vec<_> = groups.iter().flat_map(|group| &group.rows).collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "置顶会话");

    let (groups, counts) =
        build_session_groups(&current, &[], &[], SessionFilter::WithArtifacts, "", now);
    assert_eq!(counts.with_artifacts, 0);
    assert!(groups.is_empty());
}

#[test]
fn sessions_drawer_renders_and_dispatches_row_activation() {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let records = vec![record(
        1,
        "claude",
        "ses_abc",
        "/repo/kumu/crates/ui",
        "重构侧边栏焦点",
        false,
        "2026-11-29 10:00:00",
    )];
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        records: &records,
        panes: &[],
    };
    let (groups, counts) = build_session_groups(&current, &[], &[], SessionFilter::All, "", now);
    let (_events_tx, events_rx) = unbounded();
    let (actions_tx, mut actions_rx) = unbounded();
    let mount_id = register_mount(SessionsMount {
        initial: SessionsSnapshot {
            project_id: Some(1),
            loaded: true,
            filter: SessionFilter::All,
            groups,
            counts,
            total: counts.all,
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
        Some(SessionsAction::ActivateRow { key, new_tab: false }) if key == "1:claude:ses_abc"
    ));

    // Escape unwinds one layer at a time (the headless window has no focused
    // field after the platform blurs one, so its key path is unit-tested).
    assert_eq!(escape_step(true, true, "abc"), EscapeStep::CancelRename);
    assert_eq!(escape_step(false, true, "abc"), EscapeStep::CancelRemove);
    assert_eq!(escape_step(false, false, "abc"), EscapeStep::ClearQuery);
    assert_eq!(escape_step(false, false, "  "), EscapeStep::ClosePanel);
}
