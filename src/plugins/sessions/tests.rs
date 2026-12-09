use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{TimeZone, Utc};
use futures::channel::mpsc::unbounded;
use nsh_engine::EngineConfig;

use super::view::{EscapeStep, INITIAL_VISIBLE_ROWS, escape_step, visible_row_keys};
use super::{
    SessionCounts, SessionFilter, SessionsAction, SessionsMount, SessionsSnapshot,
    WorkspaceSessions, build_session_groups, register_mount, relative_subdir, view,
};
use crate::agent::AgentState;
use crate::artifacts::{Artifact, ArtifactKind, ArtifactMeta};
use crate::db::{AgentSessionRecord, Project};
use crate::plugins::{PaneTarget, PluginProject};

#[test]
fn branch_refresh_does_not_change_project_identity() {
    let project = Project {
        id: 1,
        name: "kumu".into(),
        path: "/repo/kumu".into(),
        parent_id: None,
    };
    let mut before = PluginProject::from(&project);
    before.branch_name = Some("main".into());
    let mut after = before.clone();
    after.branch_name = Some("feat/session-list".into());

    assert_eq!(before, after);
    after.path.push("different");
    assert_ne!(before, after);
}

#[test]
fn adding_or_removing_a_worktree_changes_the_artifact_scan_scope() {
    let project = |id, name: &str, path: &str, parent_id| {
        PluginProject::from(&Project {
            id,
            name: name.into(),
            path: path.into(),
            parent_id,
        })
    };
    let current = project(1, "kumu", "/repo/kumu", None);
    let first_worktree = project(2, "feat/one", "/repo/one", Some(1));
    let added_worktree = project(3, "feat/two", "/repo/two", Some(1));
    let previous = HashSet::from([current.id, first_worktree.id]);

    assert!(!super::artifact_scope_changed(
        &previous,
        &[current.clone(), first_worktree.clone()]
    ));
    assert!(super::artifact_scope_changed(
        &previous,
        &[current.clone(), first_worktree.clone(), added_worktree]
    ));
    assert!(super::artifact_scope_changed(&previous, &[current]));
}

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
        project_id,
        agent: agent.into(),
        agent_session_id: session.into(),
        cwd: cwd.into(),
        title: title.into(),
        title_manual: false,
        pinned,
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
        branch_name: Some("main"),
        records: &records,
        panes: &panes,
        artifacts: &[],
    };

    let (groups, counts) = build_session_groups(&current, &[], SessionFilter::All, "", now);
    assert_eq!(
        counts,
        SessionCounts {
            all: 3,
            pinned: 1,
            with_artifacts: 0
        }
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].title, "main");
    assert_eq!(groups[0].rows[0].title, "手动命名：OAuth 重构");
    assert!(groups[0].rows[0].online);
    assert_eq!(relative_subdir("/repo/kumu", root), None);

    assert_eq!(groups[0].rows[1].title, "审查 refresh 边界");
    assert_eq!(groups[0].rows[1].subdir.as_deref(), Some("./crates/auth"));

    assert_eq!(groups[0].rows[2].title, "终端渲染排查");
    assert!(!groups[0].rows[2].online);
    assert_eq!(
        groups[0].rows[2].resume_cmd,
        "agy --conversation agy_earlier"
    );

    // Pinned and artifact filters narrow the groups and preserve counts.
    let (pinned_groups, pinned_counts) =
        build_session_groups(&current, &[], SessionFilter::Pinned, "", now);
    assert_eq!(pinned_counts.pinned, 1);
    assert_eq!(pinned_groups[0].rows.len(), 1);
    assert_eq!(pinned_groups[0].rows[0].title, "手动命名：OAuth 重构");
    let (art_groups, _) =
        build_session_groups(&current, &[], SessionFilter::WithArtifacts, "", now);
    assert!(art_groups.is_empty());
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
        branch_name: Some("main"),
        records: &records,
        panes: &[live],
        artifacts: &[],
    };

    let (groups, _) = build_session_groups(&current, &[], SessionFilter::All, "", now);
    let rows: Vec<_> = groups.iter().flat_map(|group| &group.rows).collect();
    assert_eq!(rows.len(), 1, "the live pane and its record are one row");
    assert!(rows[0].online);
    assert!(rows[0].unseen);
    assert_eq!(
        rows[0].session_key,
        crate::artifacts::session_key("claude", "ses_shell")
    );
    assert_eq!(rows[0].key, "1:claude:ses_shell");
    assert_eq!(groups[0].title, "main");
}

#[test]
fn each_worktree_has_its_own_group_and_keeps_its_branch_identity() {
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
        branch_name: Some("main"),
        records: &main_records,
        panes: &[],
        artifacts: &[],
    };
    let worktree = WorkspaceSessions {
        project_id: 2,
        project_name: "kumu-wt",
        project_root: Path::new("/repo/kumu-wt"),
        branch_name: Some("feat/login"),
        records: &worktree_records,
        panes: &[],
        artifacts: &[],
    };

    let (groups, _) = build_session_groups(
        &main,
        std::slice::from_ref(&worktree),
        SessionFilter::All,
        "",
        now,
    );
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].title, "main");
    assert!(groups[0].is_current);
    assert_eq!(groups[1].title, "feat/login");
    assert!(!groups[1].is_current);
    assert!(!groups[1].default_expanded);
    assert_eq!(groups[1].rows[0].branch_name.as_deref(), Some("feat/login"));
    // The worktree row's cwd is its own root, so it has no subdir.
    assert_eq!(groups[1].rows[0].subdir, None);
    assert_eq!(groups[1].rows[0].project_id, 2);

    // Keep an empty current worktree visible so the user can identify scope.
    let blank = WorkspaceSessions {
        project_id: 3,
        project_name: "kumu-blank",
        project_root: Path::new("/repo/kumu-blank"),
        branch_name: Some("feat/blank"),
        records: &empty,
        panes: &[],
        artifacts: &[],
    };
    let (groups, _) = build_session_groups(
        &blank,
        std::slice::from_ref(&main),
        SessionFilter::All,
        "",
        now,
    );
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].title, "feat/blank");
    assert!(groups[0].is_current);
    assert!(groups[0].rows.is_empty());
    assert_eq!(groups[1].title, "main");
    assert!(!groups[1].default_expanded);
    assert!(!groups[1].is_current);

    // Missing branch falls back to project name without branch metadata.
    let no_branch = WorkspaceSessions {
        branch_name: None,
        ..main
    };
    let (groups, _) = build_session_groups(&no_branch, &[], SessionFilter::All, "", now);
    assert_eq!(groups[0].title, "kumu");
    assert!(!groups[0].has_branch);
    assert_eq!(groups[0].rows[0].branch_name, None);
}

#[test]
fn keyboard_order_follows_worktree_groups_and_skips_folded_rows() {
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
        branch_name: Some("main"),
        records: &records,
        panes: &panes,
        artifacts: &[],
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
        branch_name: Some("feat/session"),
        records: &sibling_records,
        panes: &[],
        artifacts: &[],
    };
    let (groups, counts) = build_session_groups(
        &current,
        std::slice::from_ref(&sibling),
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
        workspace_count: 2,
        total: counts.all,
        installed_agents: Vec::new(),
    };

    // The current group is open by default; sibling groups are disclosed on demand.
    assert_eq!(
        visible_row_keys(&snapshot, &HashMap::new(), &HashMap::new()),
        vec!["1:claude:open".to_string()]
    );
    // Opening the sibling puts its rows after the current worktree.
    let mut folded = HashMap::new();
    folded.insert("worktree:2".to_string(), true);
    assert_eq!(
        visible_row_keys(&snapshot, &folded, &HashMap::new()),
        vec!["1:claude:open".to_string(), "2:codex:wt".to_string()]
    );
    // Folding it again removes only those rows from keyboard traversal.
    folded.insert("worktree:2".to_string(), false);
    assert_eq!(
        visible_row_keys(&snapshot, &folded, &HashMap::new()),
        vec!["1:claude:open".to_string()]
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

fn start_drawer(
    records: &[AgentSessionRecord],
    artifacts: &[Artifact],
) -> (
    nsh_testing::Headless,
    futures::channel::mpsc::UnboundedReceiver<SessionsAction>,
) {
    let now = Utc.with_ymd_and_hms(2026, 11, 30, 8, 0, 0).unwrap();
    let current = WorkspaceSessions {
        project_id: 1,
        project_name: "kumu",
        project_root: Path::new("/repo/kumu"),
        branch_name: Some("main"),
        records,
        panes: &[],
        artifacts,
    };
    let (groups, counts) = build_session_groups(&current, &[], SessionFilter::All, "", now);
    let (_events_tx, events_rx) = unbounded();
    let (actions_tx, actions_rx) = unbounded();
    let mount_id = register_mount(SessionsMount {
        initial: SessionsSnapshot {
            project_id: Some(1),
            loaded: true,
            filter: SessionFilter::All,
            groups,
            counts,
            workspace_count: 1,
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
    let app = nsh_testing::Headless::start(EngineConfig::new(root)).expect("start sessions NSH");
    (app, actions_rx)
}

#[test]
fn sessions_drawer_dispatches_filter_row_artifact_chip_and_escape_steps() {
    let records = vec![record(
        1,
        "claude",
        "ses_abc",
        "/repo/kumu/crates/ui",
        "重构侧边栏焦点",
        false,
        "2026-11-29 10:00:00",
    )];
    let artifacts = vec![artifact("a1", "ses_abc", "方案文档")];
    let (mut app, mut actions_rx) = start_drawer(&records, &artifacts);

    app.wait_for("重构侧边栏焦点").expect("session row renders");
    app.wait_for("1 产物").expect("artifact chip renders");
    app.press("1 产物").expect("press artifact chip");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(SessionsAction::OpenArtifacts { key }) if key == "1:claude:ses_abc"
    ));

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

    assert_eq!(escape_step(true, true, "abc"), EscapeStep::CancelRename);
    assert_eq!(escape_step(false, true, "abc"), EscapeStep::CancelRemove);
    assert_eq!(escape_step(false, false, "abc"), EscapeStep::ClearQuery);
    assert_eq!(escape_step(false, false, "  "), EscapeStep::ClosePanel);
}

#[test]
fn session_groups_reveal_more_rows_progressively() {
    let records: Vec<_> = (0..=INITIAL_VISIBLE_ROWS)
        .map(|index| {
            record(
                1,
                "claude",
                &format!("session-{index}"),
                "/repo/kumu",
                &format!("会话 {index:02}"),
                false,
                "2026-11-30 07:00:00",
            )
        })
        .collect();
    let (mut app, _actions_rx) = start_drawer(&records, &[]);
    let more_label = "显示更多（还有 1 条）";
    let final_title = format!("会话 {:02}", INITIAL_VISIBLE_ROWS);
    app.wait_for(more_label)
        .expect("progressive disclosure renders");
    assert!(!app.screen().shows(&final_title));

    app.press(more_label).expect("show more sessions");
    app.wait_for(&final_title)
        .expect("the next page of rows renders");
}
