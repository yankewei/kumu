# Artifacts publishing & management

Artifacts publishes Markdown, HTML, or text documents into the user-level store `$HOME/.kumu/artifacts/<agent>/<session>/<id>/`, binds each document to the agent conversation that published it, and lets the running Kumu window browse it in the Artifacts drawer.

## Sub-features

- `artifact-publish` copies a source document into `<store>/<agent>/<session>/<id>/` with metadata and notifies the running Kumu instance.
- `artifact-list` lists published artifacts, scoped to the calling pane's project (or the whole store outside a pane).
- `artifact-path` resolves the stored on-disk entry path for an artifact ID.
- `artifact-replace` updates an artifact in place inside its own session, preserving ID and origin.
- `artifact-remove` moves an artifact to the Trash and prunes empty session folders.

## How to get to it (user POV)

- An agent running in a Kumu pane calls `kumu artifact publish ...` (the pane supplies agent, session, and project).
- Run `kumu artifact list|path|open|remove ...` in a terminal.
- Open the right-hand **Artifacts** drawer in the Kumu window to browse documents by conversation.

## Driving it with kumu-verify.sh

Preconditions:

- `kumu-verify.sh doctor` succeeds.
- An agent pane in the isolated instance reports `agentSessionId` (poll `kumu-verify.sh cli panes --json`). A fresh isolated `HOME` has no agent login, so this usually needs `cli integration install <agent>` plus a signed-in agent CLI; if it never reports a session id, report the unmet precondition.

- **Prove the guard rail.** Publish with a shell pane id:
  `env -u KUMU_APP_PID HOME="$KUMU_VERIFY_HOME" KUMU_CONTROL_SOCKET="$KUMU_VERIFY_SOCKET" KUMU_PANE=<shell-pane> "$KUMU_VERIFY_BIN" artifact publish "$FILE" --title "Verify"`.
  Exit code `1`, stderr contains `plain shell has no session`, and `$KUMU_VERIFY_HOME/.kumu/artifacts` does not appear.
- **Publish.** With an agent pane that reports a session, run the same command with `KUMU_PANE=<agent-pane>` (the CLI does not need to be a child of that pane; it only reads the pane summary). Exit code `0`; JSON includes `agent`, `sessionId`, `projectPath`, and a `dir` under `$KUMU_VERIFY_HOME/.kumu/artifacts/<agent>/<session>/<id>`.
- **Confirm via list (second view).** `kumu-verify.sh cli artifact list --json` from a shell is not scoped to a project, so pass the agent pane id the same way and expect the published `id` and title.
- **Confirm on-disk side effect.** `kumu-verify.sh cli artifact path <ID>` returns a file that exists and contains the published body; the project directory has no new files.
- **Replace in place.** Publish again with `--replace <ID>`. The `id` and `createdAt` stay the same; the on-disk body changes. Replacing an id owned by another session fails with `belongs to another agent session`.
- **Remove.** `kumu-verify.sh cli artifact remove <ID> --force` reports a Trash path, a follow-up list no longer contains the id, and the agent/session folders disappear when empty.

## Gotchas

- There is no `--project`, `--agent`, or `--session`: identity comes from the Kumu pane named by `KUMU_PANE`, so the CLI and the target instance must agree on `KUMU_CONTROL_SOCKET`.
- Never reuse the outer session's `KUMU_PANE` value; it names a pane in the user's live instance, not the isolated one.
- Publishing writes nothing into the project directory; checking for `.kumu/artifacts` inside the project is a regression, not proof.
- `artifact remove` requires `--force` when stdin is not a TTY.
- `--replace` only reaches artifacts of the same `(agent, sessionId)`; cross-session ids are rejected.
- `--open` opens the reading sheet in the running Kumu window; pair it with `screencapture -x` if verifying visual rendering.
