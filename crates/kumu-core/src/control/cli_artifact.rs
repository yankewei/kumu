//! `kumu artifact ...`: the CLI an agent calls to publish and open artifacts.
//!
//! An artifact belongs to the agent session that published it, so a publish
//! must run inside a Kumu agent pane: the pane supplies the agent, the agent's
//! conversation id, and the project the drawer scopes to. Files go to
//! `~/.kumu/artifacts`, never into the project tree.

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::json;

use super::cli::{call, caller_pane, print_json, runtime_error, usage_error};
use super::protocol::{ArtifactNotifyResult, PaneSummary, Request};
use crate::artifacts::{self, Artifact, ArtifactKind, Origin, PublishInput, PublishOptions};

const USAGE: &str = "\
usage:
  kumu artifact publish <FILE|-> [--title T] [--kind auto|markdown|html|text]
      [--entry FILE] [--replace ID] [--open] [--no-notify]
      [--tag T]... [--follow-symlinks] [--json]
  kumu artifact list [--json] [--limit N] [--session ID]
  kumu artifact path <ID>
  kumu artifact open <ID|PATH> [--json]
  kumu artifact remove <ID> [--force]

publish copies a Markdown/HTML/text file (or a directory with --entry) into
~/.kumu/artifacts/<agent>/<session>/<id>/ and records the agent, the agent's
conversation id, and the project it published from. It only works inside a Kumu
agent pane, because only the pane knows the session. `publish -` reads the
document from stdin. `--replace` updates an artifact of the same session in
place. `remove` moves it to the Trash; a non-interactive caller must pass
--force.";

pub(super) fn artifact_cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("publish") => publish(&args[1..]),
        Some("list") => list(&args[1..]),
        Some("path") => path(&args[1..]),
        Some("open") => open(&args[1..]),
        Some("remove") | Some("rm") => remove(&args[1..]),
        Some("-h" | "--help" | "help") | None => {
            println!("{USAGE}");
            0
        }
        Some(other) => usage_error(&format!("unknown artifact command {other}")),
    }
}

fn publish(args: &[String]) -> i32 {
    let mut title = None;
    let mut kind = None;
    let mut entry = None;
    let mut replace = None;
    let mut open_after = false;
    let mut notify = true;
    let mut tags = Vec::new();
    let mut follow_symlinks = false;
    let mut json = false;
    let mut source: Option<String> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--title" | "-t" => match iter.next() {
                Some(value) => title = Some(value.clone()),
                None => return usage_error("--title needs a value"),
            },
            "--kind" | "-k" => match iter.next().map(String::as_str) {
                Some(value) if value.eq_ignore_ascii_case("auto") => kind = None,
                Some(value) => match ArtifactKind::parse(value) {
                    Some(parsed) => kind = Some(parsed),
                    None => return usage_error("--kind must be auto, markdown, html, or text"),
                },
                None => return usage_error("--kind must be auto, markdown, html, or text"),
            },
            "--entry" => match iter.next() {
                Some(value) => entry = Some(value.clone()),
                None => return usage_error("--entry needs a path"),
            },
            "--replace" => match iter.next() {
                Some(value) => replace = Some(value.clone()),
                None => return usage_error("--replace needs an artifact id"),
            },
            "--open" => open_after = true,
            "--no-notify" => notify = false,
            "--tag" => match iter.next() {
                Some(value) => tags.push(value.clone()),
                None => return usage_error("--tag needs a value"),
            },
            "--follow-symlinks" => follow_symlinks = true,
            "--json" => json = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other if other.starts_with('-') && other != "-" => {
                return usage_error(&format!("unknown option {other}"));
            }
            other if source.is_none() => source = Some(other.to_string()),
            _ => return usage_error("publish takes one file, directory, or -"),
        }
    }
    let Some(source) = source else {
        return usage_error("name the file to publish, or - for stdin");
    };

    let origin = match publishing_origin() {
        Ok(origin) => origin,
        Err(error) => return runtime_error(&error),
    };

    let input = if source == "-" {
        let mut bytes = Vec::new();
        if let Err(error) = std::io::stdin().read_to_end(&mut bytes) {
            return runtime_error(&format!("cannot read stdin: {error}"));
        }
        if bytes.is_empty() {
            return runtime_error("stdin is empty");
        }
        PublishInput::Stdin(bytes)
    } else {
        let path = PathBuf::from(&source);
        if path.is_dir() {
            PublishInput::Directory(path)
        } else {
            PublishInput::File(path)
        }
    };

    let published = match artifacts::publish(PublishOptions {
        store: artifacts::store_root(),
        origin,
        input,
        title,
        kind,
        entry,
        replace,
        tags,
        follow_symlinks,
    }) {
        Ok(artifact) => artifact,
        Err(error) => return runtime_error(&error.to_string()),
    };

    if notify {
        // `--replace` keeps the artifact's original project, which can differ
        // from this pane's when the project moved; notify about the former.
        let project_path = published.meta.project_path.clone();
        let _ = notify_app(
            Request::ArtifactPublished {
                from: caller_pane(),
                project_path,
                artifact: published.id().to_string(),
            },
            false,
        );
    }
    if open_after
        && let Err(error) = notify_app(
            Request::ArtifactOpen {
                from: caller_pane(),
                project_path: published.meta.project_path.clone(),
                artifact: published.id().to_string(),
            },
            true,
        )
    {
        eprintln!("kumu: published, but could not open it: {error}");
    }

    if json {
        return print_json(&artifact_json(&published));
    }
    println!(
        "artifact {} · {} · {}",
        published.id(),
        published.meta.title,
        published.meta.kind.as_str()
    );
    println!("{}", published.entry_path().display());
    0
}

/// The agent session a publish belongs to, taken from the calling pane.
///
/// Succeeding is all-or-nothing: without a live Kumu pane there is no agent and
/// no conversation id, and an artifact with neither cannot be grouped.
fn publishing_origin() -> Result<Origin, String> {
    let pane = caller_pane().and_then(control_pane).ok_or_else(|| {
        "publish must run inside a Kumu agent pane: Kumu is not running, \
             or KUMU_PANE is missing from this shell"
            .to_string()
    })?;
    let agent = pane
        .agent
        .clone()
        .filter(|agent| !agent.trim().is_empty())
        .ok_or_else(|| {
            "publish must run inside an agent pane; a plain shell has no session".to_string()
        })?;
    let session_id = pane
        .agent_session_id
        .clone()
        .filter(|session| !session.trim().is_empty())
        .ok_or_else(|| {
            "the agent has not reported its conversation id yet; retry after the conversation starts"
                .to_string()
        })?;
    if pane.project_path.trim().is_empty() {
        return Err("this pane is not attached to a project".to_string());
    }
    Ok(Origin::new(agent, session_id, pane.project_path))
}

fn list(args: &[String]) -> i32 {
    let mut json = false;
    let mut limit = None;
    let mut session = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--limit" | "-n" => match iter.next().and_then(|value| value.parse::<usize>().ok()) {
                Some(value) => limit = Some(value),
                None => return usage_error("--limit needs a number"),
            },
            "--session" => match iter.next() {
                Some(value) => session = Some(value.clone()),
                None => return usage_error("--session needs an id"),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other => return usage_error(&format!("unknown option {other}")),
        }
    }
    let store = artifacts::store_root();
    let pane = caller_pane().and_then(control_pane);
    let mut found = match pane.as_ref().map(|pane| pane.project_path.as_str()) {
        Some(path) if !path.is_empty() => artifacts::scan(&store, Path::new(path)),
        _ => artifacts::scan_all(&store),
    };
    if let Some(session) = session {
        found.retain(|artifact| artifact.meta.session_id == session);
    }
    if let Some(limit) = limit {
        found.truncate(limit);
    }
    if json {
        let rows: Vec<_> = found.iter().map(artifact_json).collect();
        return print_json(&rows);
    }
    if found.is_empty() {
        println!("no artifacts in {}", store.display());
        return 0;
    }
    for artifact in found {
        println!(
            "{}  {:<8}  {:<8}  {}",
            artifact.id(),
            artifact.meta.kind.as_str(),
            artifact.meta.agent,
            artifact.meta.title
        );
    }
    0
}

fn path(args: &[String]) -> i32 {
    let id = match single_id(args, "path") {
        Ok(id) => id,
        Err(code) => return code,
    };
    match artifacts::find(&artifacts::store_root(), &id) {
        Some(artifact) => {
            println!("{}", artifact.entry_path().display());
            0
        }
        None => runtime_error(&format!("artifact {id} does not exist")),
    }
}

fn open(args: &[String]) -> i32 {
    let mut json = false;
    let mut target = None;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown option {other}"));
            }
            other if target.is_none() => target = Some(other.to_string()),
            _ => return usage_error("open takes one artifact id or path"),
        }
    }
    let Some(target) = target else {
        return usage_error("name the artifact to open");
    };
    let store = artifacts::store_root();
    let found = artifacts::artifact_at(&store, Path::new(&target))
        .or_else(|| artifacts::find(&store, &target));
    let Some(artifact) = found else {
        return runtime_error(&format!("artifact {target} does not exist"));
    };
    let id = artifact.id().to_string();
    match notify_app(
        Request::ArtifactOpen {
            from: caller_pane(),
            project_path: artifact.meta.project_path,
            artifact: id.clone(),
        },
        true,
    ) {
        Ok(result) => {
            if json {
                print_json(&result)
            } else {
                println!("opened {id}");
                0
            }
        }
        Err(error) => runtime_error(&error),
    }
}

fn remove(args: &[String]) -> i32 {
    let mut force = false;
    let mut id = None;
    for arg in args {
        match arg.as_str() {
            "--force" | "-f" => force = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return 0;
            }
            other if other.starts_with('-') => {
                return usage_error(&format!("unknown option {other}"));
            }
            other if id.is_none() => id = Some(other.to_string()),
            _ => return usage_error("remove takes one artifact id"),
        }
    }
    let Some(id) = id else {
        return usage_error("name the artifact id");
    };
    let store = artifacts::store_root();
    let Some(artifact) = artifacts::find(&store, &id) else {
        return runtime_error(&format!("artifact {id} does not exist"));
    };
    if !force {
        if !std::io::stdin().is_terminal() {
            return runtime_error("refusing to remove without --force in a non-interactive shell");
        }
        eprint!(
            "Move artifact {} ({}) to the Trash? [y/N] ",
            id, artifact.meta.title
        );
        let _ = std::io::stderr().flush();
        let mut answer = String::new();
        if std::io::stdin().read_line(&mut answer).is_err() {
            return runtime_error("could not read the confirmation");
        }
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            eprintln!("cancelled");
            return 1;
        }
    }
    match artifacts::move_to_trash(&store, &id) {
        Ok(path) => {
            println!("moved to Trash: {}", path.display());
            0
        }
        Err(error) => runtime_error(&error.to_string()),
    }
}

fn single_id(args: &[String], command: &str) -> Result<String, i32> {
    let mut id = None;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Err(0);
            }
            other if other.starts_with('-') => {
                return Err(usage_error(&format!("unknown option {other}")));
            }
            other if id.is_none() => id = Some(other.to_string()),
            _ => return Err(usage_error(&format!("{command} takes one artifact id"))),
        }
    }
    id.ok_or_else(|| usage_error("name the artifact id"))
}

pub(super) fn control_pane(pane: u64) -> Option<PaneSummary> {
    let value = call(&Request::Panes).ok()?;
    let panes: Vec<PaneSummary> = serde_json::from_value(value.get("panes")?.clone()).ok()?;
    panes.into_iter().find(|candidate| candidate.id == pane)
}

pub(super) fn notify_app(request: Request, required: bool) -> Result<ArtifactNotifyResult, String> {
    match call(&request) {
        Ok(value) => serde_json::from_value(value).map_err(|error| error.to_string()),
        // The snapshot is on disk either way; only "refresh now" is lost when
        // Kumu stopped between the pane query and this call.
        Err(error) if !required && error.kind == "unavailable" => {
            Ok(ArtifactNotifyResult::default())
        }
        Err(error) => Err(format!("{}: {}", error.kind, error.message)),
    }
}

pub(super) fn artifact_json(artifact: &Artifact) -> serde_json::Value {
    json!({
        "id": artifact.id(),
        "title": artifact.meta.title,
        "kind": artifact.meta.kind.as_str(),
        "entry": artifact.entry_path(),
        "dir": artifact.dir,
        "createdAt": artifact.meta.created_at,
        "updatedAt": artifact.meta.updated_at,
        "source": artifact.meta.source,
        "tags": artifact.meta.tags,
        "agent": artifact.meta.agent,
        "sessionId": artifact.meta.session_id,
        "projectPath": artifact.meta.project_path,
    })
}
