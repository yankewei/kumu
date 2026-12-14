# Kumu UI Design Notes

## Project sessions drawer

**Scope:** Desktop/macOS Sessions panel. The panel represents one repository project;
its worktrees are grouped inside it. The selected worktree is first, each session
retains its originating worktree, and a branch label is shown on every session row.
The selected worktree is expanded by default; other groups expand on demand, and
expanded groups reveal 30 sessions at a time. Keep the existing Kumu theme, keyboard
access, and light/dark appearances.

### Motion inventory

| Change | Motion |
|---|---|
| Session-row and worktree-header hover/selection | Quiet Kumu accent wash, `MOTION_QUICK_MS` (120 ms) ease-out; no size or position change. |
| Session row pressed | Deepen the row wash only; rows do not scale or move. |
| Worktree disclosure | Chevron glyph changes; up to 30 rows appear/disappear immediately. Worktree groups can be large, so avoid animating their full layout and keep disclosure responsive. |
| Show more sessions | Adds the next 30 rows immediately; keep the list position stable and do not animate each row. |
| Search and filter results | Update immediately without entrance motion; this keeps typing responsive and avoids moving the reader during incremental filtering. |
| Sessions arriving from live panes or history scans | No entrance/reorder animation; preserve stable row identity and avoid distracting movement during background refresh. |
| Refresh action | No continuous spinner; the existing scan remains background work and the list updates when results arrive. |
| Reduced motion | Omit hover/selection transitions; disclosure and progressive loading remain immediate. |

## Mobile connect screen

**Scope:** iOS app pairing screen and the manual pairing sheet. The screen has two mutually exclusive states: first-run pairing (mascot, three-step guide, one scan CTA) and a saved-host state (host card, connect CTA, replace-pairing actions). Keep the existing Kumu tokens, light/dark appearances, and Dynamic Type support.

### Motion inventory

| Change | Motion |
|---|---|
| Screen mount | No entrance animation; every control is immediately interactive. |
| Primary and secondary buttons | Opacity-only press feedback (0.86); no scale, lift, or layout shift. |
| Manual-sheet channel picker | Accent capsule crossfades in 160 ms ease-out; switches instantly with Reduce Motion. |
| Errors and connection state | Appear in place above the actions; no slide or bounce. |
| Dot-grid backdrop | Static; painted once per size/appearance, never animated. |
| Reduced motion | Omit the channel-picker transition; all state changes remain immediate. |

## Mobile inbox, settings & terminal chrome

**Scope:** iOS inbox list, connection/settings sheet, and the terminal screen's mode bar, contextual reply chips, developer key bar, and compose bar. Keyboard panel structure, bar heights, and PTY resize behavior are unchanged; this pass is visual only. Keep the shared card material (`KumuCardModifier`) and light/dark appearances.

### Motion inventory

| Change | Motion |
|---|---|
| Inbox filter chips | Fill color crossfades in 150 ms ease-in-out; instant with Reduce Motion. |
| Project group collapse | Rows appear/disappear with a 160 ms ease-in-out layout transition; instant with Reduce Motion. |
| Pane navigation and swipe actions | System navigation/swipe behavior, unchanged. |
| Terminal mode switch | Existing 140 ms ease-in-out segment crossfade, unchanged. |
| Waiting reply chips / key bar / compose bar | No new animation; existing panel-mode opacity transitions only. |
| Reduced motion | Omit chip and collapse transitions; disclosure state still updates immediately. |

## Mobile connect dialog

**Scope:** Desktop/macOS modal dialog opened from the sidebar smartphone trigger to pair Kumu Mobile via QR code or deep link and configure relay/residency options. Keep the existing Kumu theme tokens, strict two-step type scale (`14px` / `12px`), keyboard navigation, and light/dark appearances.

### Motion inventory

| Change | Motion |
|---|---|
| Dialog open / close | Mounts/unmounts immediately over the dimmed backdrop, consistent with other Kumu modal dialogs (`TextInput`, `Confirm`, `WorktreePicker`). |
| Button hover and pressed | Quiet color/opacity transition (`MOTION_QUICK_MS`, 120 ms) on hover; pressed deepens opacity (0.75) without size or layout shift. |
| Relay settings disclosure | Chevron icon swaps between right/down; settings section appears/disappears immediately so focus and scroll height stay predictable. |
| Auto-start / prevent-sleep switches | Native `kumu_switch_bare` track color and thumb translation state update. |
| Copy link / save / rotate feedback | Immediate toast confirmation via existing `ToastOverlay`; no extra modal animation. |
| Reduced motion | Omit hover/color transitions; disclosure and switch state updates remain immediate. |
