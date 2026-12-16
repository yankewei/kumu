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
