use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use futures::channel::mpsc::unbounded;
use nsh_core::element::Root;
use nsh_engine::EngineConfig;

use super::{
    ArtifactFilter, ArtifactGroup, ArtifactRow, ArtifactsAction, ArtifactsMount, ArtifactsSnapshot,
    group_artifacts, register_mount, view,
};
use crate::agent::AgentState;
use crate::artifacts::{Artifact, ArtifactKind, ArtifactMeta, META_VERSION, session_key};
use crate::plugins::PaneTarget;

fn artifact(id: &str, agent: &str, session_id: &str, updated_at: &str, title: &str) -> Artifact {
    Artifact {
        meta: ArtifactMeta {
            version: META_VERSION,
            id: id.into(),
            title: title.into(),
            kind: ArtifactKind::Markdown,
            entry: "index.md".into(),
            created_at: updated_at.into(),
            updated_at: updated_at.into(),
            source: None,
            tags: Vec::new(),
            agent: agent.into(),
            session_id: session_id.into(),
            project_path: "/repo".into(),
        },
        dir: PathBuf::from("/tmp/store")
            .join(agent)
            .join(session_id)
            .join(id),
    }
}

fn pane(id: u64, session: &str, title: &str, focused: bool) -> PaneTarget {
    PaneTarget {
        pane: id,
        ordinal: id as usize,
        tab_name: "主工作区".into(),
        title: title.into(),
        agent: Some("claude".into()),
        agent_session_id: Some(session.into()),
        state: Some(AgentState::Running),
        focused,
        unseen: false,
    }
}

fn shell_pane(id: u64, focused: bool) -> PaneTarget {
    PaneTarget {
        pane: id,
        ordinal: id as usize,
        tab_name: "主工作区".into(),
        title: "终端".into(),
        agent: None,
        agent_session_id: None,
        state: None,
        focused,
        unseen: false,
    }
}

fn live_keys(panes: &[PaneTarget]) -> HashSet<String> {
    panes
        .iter()
        .filter_map(|pane| {
            let agent = pane.agent.as_deref()?;
            let session = pane.agent_session_id.as_deref()?;
            Some(session_key(agent, session))
        })
        .collect()
}

#[test]
fn groups_order_current_then_live_then_ended() {
    let artifacts = vec![
        artifact("a", "claude", "ended", "2026-01-01T00:00:00Z", "ended"),
        artifact("c", "claude", "current", "2025-12-31T00:00:00Z", "current"),
        artifact("d", "claude", "other", "2026-01-03T00:00:00Z", "other"),
    ];
    let panes = vec![
        pane(7, "current", "当前", true),
        pane(8, "other", "其它", false),
    ];
    let live = live_keys(&panes);
    let current = session_key("claude", "current");
    let groups = group_artifacts(
        &artifacts,
        &panes,
        Some(&current),
        &live,
        &HashMap::new(),
        ArtifactFilter::All,
        "",
    );
    let titles: Vec<_> = groups.iter().map(|group| group.title.as_str()).collect();
    assert_eq!(titles, ["当前", "其它", "Claude Code · ended"]);
    assert!(groups[0].current);
    assert!(groups[2].ended);

    // A recorded conversation title wins over the agent-name fallback.
    let mut titles = HashMap::new();
    titles.insert(
        ("claude".to_string(), "ended".to_string()),
        "历史方案".to_string(),
    );
    let groups = group_artifacts(
        &artifacts,
        &panes,
        Some(&current),
        &live,
        &titles,
        ArtifactFilter::All,
        "",
    );
    assert_eq!(groups[2].title, "历史方案");
}

#[test]
fn current_session_filter_and_search_narrow_the_list() {
    let artifacts = vec![
        artifact(
            "a",
            "claude",
            "current",
            "2026-01-01T00:00:00Z",
            "登录页方案",
        ),
        artifact("b", "codex", "other", "2026-01-02T00:00:00Z", "支付流程"),
    ];
    let panes = vec![pane(7, "current", "当前", true)];
    let live = live_keys(&panes);
    let current = session_key("claude", "current");
    let groups = group_artifacts(
        &artifacts,
        &panes,
        Some(&current),
        &live,
        &HashMap::new(),
        ArtifactFilter::CurrentSession,
        "",
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].rows[0].title, "登录页方案");

    // No focused agent pane means no current session, not "everything".
    let groups = group_artifacts(
        &artifacts,
        &[],
        None,
        &live,
        &HashMap::new(),
        ArtifactFilter::CurrentSession,
        "",
    );
    assert!(groups.is_empty());

    // A focused shell pane must not borrow the unfocused agent pane's session.
    let shell_focused = vec![shell_pane(9, true), pane(7, "current", "当前", false)];
    let groups = group_artifacts(
        &artifacts,
        &shell_focused,
        None,
        &live_keys(&shell_focused),
        &HashMap::new(),
        ArtifactFilter::CurrentSession,
        "",
    );
    assert!(groups.is_empty());

    let groups = group_artifacts(
        &artifacts,
        &panes,
        Some(&current),
        &live,
        &HashMap::new(),
        ArtifactFilter::All,
        "支付",
    );
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].rows[0].title, "支付流程");
}

fn drawer_snapshot(rows: usize) -> ArtifactsSnapshot {
    let rows: Vec<ArtifactRow> = (0..rows)
        .map(|index| {
            let (id, title) = if index == 0 {
                ("20261128-153012-a1b2".to_string(), "登录页方案".to_string())
            } else {
                (
                    format!("20261128-153012-a1b{}", index + 2),
                    format!("补充方案 {index}"),
                )
            };
            ArtifactRow {
                id,
                title,
                kind: ArtifactKind::Markdown,
                updated_at: "2026-11-28T07:30:12Z".into(),
                updated: "刚刚".into(),
                size: "1.2 KB".into(),
                entry: PathBuf::from("/tmp/store/claude/sess/index.md"),
                dir: PathBuf::from("/tmp/store/claude/sess"),
            }
        })
        .collect();
    ArtifactsSnapshot {
        project_id: Some(1),
        loaded: true,
        error: None,
        filter: ArtifactFilter::All,
        total: rows.len(),
        session_focus: None,
        groups: vec![ArtifactGroup {
            key: session_key("claude", "sess"),
            title: "登录页重构".into(),
            meta: "Claude Code".into(),
            current: true,
            ended: false,
            rank: 0,
            rows,
        }],
    }
}

type Drawer = (
    nsh_testing::Headless,
    futures::channel::mpsc::UnboundedReceiver<ArtifactsAction>,
    futures::channel::mpsc::UnboundedSender<ArtifactsSnapshot>,
);

fn drawer_app(rows: usize) -> Drawer {
    let (events_tx, events_rx) = unbounded();
    let (actions_tx, actions_rx) = unbounded();
    let mount_id = register_mount(ArtifactsMount {
        initial: drawer_snapshot(rows),
        events_rx,
        actions_tx,
    });
    let root = Root::new::<view::ArtifactsRoot>(move || view::ArtifactsRootProps {
        mount_id: mount_id.into(),
    });
    let app = nsh_testing::Headless::start(EngineConfig::new(root)).expect("start artifacts NSH");
    (app, actions_rx, events_tx)
}

#[test]
fn the_drawer_draws_a_group_and_opens_its_row() {
    let (mut app, mut actions_rx, _events) = drawer_app(1);
    app.wait_for("登录页重构").expect("shows the session group");
    app.wait_for("登录页方案").expect("shows the artifact row");
    app.press("登录页方案").expect("press the artifact row");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(ArtifactsAction::Open(id)) if id == "20261128-153012-a1b2"
    ));
}

#[test]
fn the_drawer_confirms_a_removal_in_place() {
    let (mut app, mut actions_rx, _events) = drawer_app(1);
    app.wait_for("登录页方案").expect("shows the artifact row");

    app.press("label:移入废纸篓 >> nth=0")
        .expect("press the row's trash icon");
    app.wait_for("移入废纸篓？").expect("confirms on the row");
    app.wait_for("text:/可在废纸篓恢复/")
        .expect("says the artifact can be restored");

    app.press("text:取消").expect("cancel the removal");
    app.wait_for_gone("移入废纸篓？", Duration::from_secs(2))
        .expect("the confirmation closes");
    assert!(actions_rx.try_recv().is_err(), "cancel removes nothing");

    app.press("label:移入废纸篓 >> nth=0")
        .expect("press the row's trash icon again");
    app.press("label:确认移入废纸篓，登录页方案")
        .expect("commit the removal");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(ArtifactsAction::Remove(id)) if id == "20261128-153012-a1b2"
    ));
}

#[test]
fn opening_another_row_closes_the_confirmation() {
    let (mut app, mut actions_rx, _events) = drawer_app(2);
    app.wait_for("补充方案 1").expect("shows the second row");

    app.press("label:移入废纸篓 >> nth=0")
        .expect("press the first row's trash icon");
    app.wait_for("移入废纸篓？")
        .expect("confirms on the first row");

    app.press("补充方案 1")
        .expect("press the other row while confirming");
    app.wait_for_gone("移入废纸篓？", Duration::from_secs(2))
        .expect("the confirmation closes");
    assert!(
        matches!(
            actions_rx.try_recv().ok(),
            Some(ArtifactsAction::Open(id)) if id == "20261128-153012-a1b3"
        ),
        "the press still opens the row it landed on"
    );
}

#[test]
fn a_row_filtered_out_does_not_keep_a_hidden_confirmation() {
    let (mut app, mut actions_rx, events_tx) = drawer_app(2);
    app.wait_for("补充方案 1").expect("shows the second row");

    app.press("label:移入废纸篓 >> nth=0")
        .expect("press the first row's trash icon");
    app.wait_for("移入废纸篓？")
        .expect("confirms on the first row");

    // A filter or search hides the confirming row: its confirmation must go
    // with it, so the next press is not swallowed as a cancel.
    let mut filtered = drawer_snapshot(2);
    filtered.groups[0].rows.remove(0);
    filtered.total = 1;
    events_tx
        .unbounded_send(filtered)
        .expect("push the filtered snapshot");

    app.wait_for_gone("移入废纸篓？", Duration::from_secs(2))
        .expect("the confirmation goes with its row");
    app.press("补充方案 1").expect("press the remaining row");
    assert!(matches!(
        actions_rx.try_recv().ok(),
        Some(ArtifactsAction::Open(id)) if id == "20261128-153012-a1b3"
    ));
}
