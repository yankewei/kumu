use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Default fg/bg/cursor and the 16 ANSI colors Ghostty paints with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TermColors {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    /// Background for the mouse selection highlight.
    pub selection: Rgb,
    pub palette: [Rgb; 16],
}

impl Default for TermColors {
    fn default() -> Self {
        Self {
            fg: Rgb(0xdd, 0xdd, 0xdd),
            bg: Rgb(0x1e, 0x1e, 0x1e),
            cursor: Rgb(0xf5, 0xf5, 0xf5),
            selection: Rgb(0x3a, 0x5f, 0x8a),
            palette: [
                Rgb(0x1e, 0x1e, 0x1e),
                Rgb(0xe0, 0x4b, 0x4b),
                Rgb(0x6a, 0xc4, 0x6a),
                Rgb(0xe0, 0xc4, 0x4b),
                Rgb(0x4b, 0x8a, 0xe0),
                Rgb(0xc4, 0x6a, 0xc4),
                Rgb(0x4b, 0xc4, 0xc4),
                Rgb(0xdd, 0xdd, 0xdd),
                Rgb(0x80, 0x80, 0x80),
                Rgb(0xff, 0x6b, 0x6b),
                Rgb(0x8a, 0xe0, 0x8a),
                Rgb(0xff, 0xe0, 0x6b),
                Rgb(0x6b, 0xaa, 0xff),
                Rgb(0xe0, 0x8a, 0xe0),
                Rgb(0x6b, 0xe0, 0xe0),
                Rgb(0xff, 0xff, 0xff),
            ],
        }
    }
}

/// One step of a mouse selection gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectStep {
    Press,
    Drag,
    Release,
}

/// Keyboard modifiers held during a mouse event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseMods {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

/// A mouse event for a program that tracks the mouse.
#[derive(Clone, Copy, Debug)]
pub struct MouseInput {
    pub action: MouseAction,
    pub button: Option<MouseButton>,
    pub x: f32,
    pub y: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub any_pressed: bool,
    pub mods: MouseMods,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// Empty for a blank cell and for the second column of a wide character.
    pub text: String,
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: bool,
    pub strike: bool,
    pub wide: bool,
    /// The cell carries an OSC 8 hyperlink URI.
    pub hyperlink: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub shape: CursorShape,
    pub color: Rgb,
}

/// DEC private input modes a remote terminal emulator has to mirror so mouse,
/// cursor-key and paste semantics stay identical to the host.
///
/// This is the exact set Kumu mirrors, not "every DEC mode": querying a mode
/// the host terminal does not implement reads as `false`, so a mode left out
/// stays off on the remote side instead of being wrongly enabled.
///
/// Focus reporting (`?1004`) is deliberately absent. The desktop answers the
/// program's VT queries, and mirroring the mode would leave a TUI waiting for
/// focus events the phone never sends — worse than never advertising it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteModes {
    /// `?9` — X10 mouse reports (press only).
    pub mouse_x10: bool,
    /// `?1000` — VT200 mouse reports (press/release).
    pub mouse_normal: bool,
    /// `?1002` — button-event tracking (press/release/drag).
    pub mouse_button: bool,
    /// `?1003` — any-event tracking (adds motion).
    pub mouse_any: bool,
    /// `?1005` — UTF-8 coordinate encoding.
    pub mouse_utf8: bool,
    /// `?1015` — URXVT coordinate encoding.
    pub mouse_urxvt: bool,
    /// `?1006` — SGR coordinate encoding.
    pub mouse_sgr: bool,
    /// `?1016` — SGR-Pixels coordinate encoding.
    pub mouse_sgr_pixels: bool,
    /// `?1007` — alternate scroll sends arrow keys on the alt screen.
    pub alternate_scroll: bool,
    /// `?1` — DECCKM application cursor keys.
    pub cursor_keys: bool,
    /// `?2004` — bracketed paste.
    pub bracketed_paste: bool,
}

impl RemoteModes {
    /// Encode the modes as an idempotent VT sequence.
    ///
    /// Every mouse tracking and coordinate format is reset first, so
    /// re-attaching from a mouse-enabled TUI to a plain shell cannot leave
    /// stale modes behind. Tracking then goes out lowest capability first and
    /// encodings legacy first, so if the host ever reports more than one bit
    /// the broadest, most modern one wins on the remote side too.
    pub fn ansi(&self) -> String {
        use std::fmt::Write as _;

        let mut out = String::from(
            "\x1b[?9l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?1015l\x1b[?1016l",
        );
        for (mode, enabled) in [
            (9u16, self.mouse_x10),
            (1000, self.mouse_normal),
            (1002, self.mouse_button),
            (1003, self.mouse_any),
        ] {
            if enabled {
                let _ = write!(out, "\x1b[?{mode}h");
            }
        }
        for (mode, enabled) in [
            (1005u16, self.mouse_utf8),
            (1015, self.mouse_urxvt),
            (1006, self.mouse_sgr),
            (1016, self.mouse_sgr_pixels),
        ] {
            if enabled {
                let _ = write!(out, "\x1b[?{mode}h");
            }
        }
        // Explicit booleans: the remote needs the "off" too, because it may
        // still carry the mode from the pane it showed before this one.
        for (mode, enabled) in [
            (1007u16, self.alternate_scroll),
            (1, self.cursor_keys),
            (2004, self.bracketed_paste),
        ] {
            let suffix = if enabled { 'h' } else { 'l' };
            let _ = write!(out, "\x1b[?{mode}{suffix}");
        }
        out
    }
}

/// One published screen. Rows that libghostty kept clean reuse the same [`Arc`].
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub rows: u16,
    pub bg: Rgb,
    /// Default foreground, for text the UI adds on top of the cells (the IME
    /// preview where a hidden cursor leaves no color behind).
    pub fg: Rgb,
    pub cells: Vec<Arc<Vec<Cell>>>,
    /// Whether each row continues on the next one (soft wrap), so a URL split
    /// across rows can be read as one line.
    pub wrap: Vec<bool>,
    pub cursor: Option<Cursor>,
    /// Cursor cell even when the program hides it — where the IME preview is
    /// painted and its candidate window anchors.
    pub cursor_cell: Option<(u16, u16)>,
    pub command: String,
    pub cwd: String,
    /// The title the program set with OSC 0/2, empty when it set none.
    pub title: String,
    pub exited: bool,
    pub spawn_error: Option<String>,
    /// The program asked for mouse reports (click goes to it unless Shift).
    pub mouse_tracking: bool,
    /// The terminal is currently displaying the alternate screen buffer (CSI ?1049h).
    pub alt_screen: bool,
    /// Input modes a remote emulator must mirror to render this screen with the
    /// host's click, scroll, cursor-key and paste behaviour. Carried on the
    /// snapshot so every attach path gets them, including the one that only has
    /// the last published screen and no live terminal to query.
    pub remote_modes: RemoteModes,
    /// Find bar results, present only while a search has a needle.
    pub search: Option<SearchView>,
}

/// One visible search match: a run of cells on one viewport row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub row: u16,
    /// First cell of the run (inclusive).
    pub from: u16,
    /// Cell after the run (exclusive).
    pub to: u16,
    /// Whether this run belongs to the match the find bar selected.
    pub selected: bool,
}

/// What the find bar reads from a terminal: how many matches there are, which
/// one is selected, and the visible runs to highlight.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchView {
    /// The query these results answer. The find bar compares it with what it
    /// sent, because a frame can cross from the session thread before the
    /// results for the newest keystroke exist.
    pub needle: String,
    /// Matches on the active screen, scrollback included.
    pub total: usize,
    /// 0-based index of the selected match, newest first.
    pub selected: Option<usize>,
    /// Viewport rows and columns to paint under the text.
    pub hits: Vec<SearchHit>,
}

/// An OSC 8 hyperlink the program wrote, as one row's run of cells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hyperlink {
    pub row: u16,
    /// First cell of the run (inclusive).
    pub from: u16,
    /// Cell after the run (exclusive).
    pub to: u16,
    pub uri: String,
}

impl Snapshot {
    /// What the program calls itself: its OSC title (an agent TUI names itself
    /// there), else the command it was launched as, else an empty string.
    /// Titles are untrusted text the program wrote, so control characters are
    /// dropped before the label leaves the terminal.
    pub fn label(&self) -> String {
        let title: String = self.title.chars().filter(|ch| !ch.is_control()).collect();
        let title = title.trim();
        if !title.is_empty() {
            return title.to_string();
        }
        self.command.clone()
    }

    /// Encode the visible screen as an ANSI/VT redraw sequence so a remote
    /// terminal emulator can render the current state on attach before live
    /// PTY bytes start streaming.
    pub fn to_ansi(&self) -> Vec<u8> {
        use std::fmt::Write as _;

        #[derive(Clone, Copy, PartialEq, Eq)]
        struct Style {
            fg: Rgb,
            bg: Option<Rgb>,
            bold: bool,
            italic: bool,
            faint: bool,
            underline: bool,
            strike: bool,
        }

        let mut out = String::with_capacity(self.cells.len() * 64);
        // Cancel any lingering synchronized-output hold, match the host's
        // screen buffer (alt vs primary), reset scroll margins and origin mode
        // on the active buffer, then repaint each row at an explicit cursor
        // row with autowrap disabled so full-width TUI rows can never
        // cascade-wrap or scroll the viewport.
        out.push_str("\x1b[?2026l");
        if self.alt_screen {
            out.push_str("\x1b[?1049h");
        } else {
            out.push_str("\x1b[?1049l");
        }
        out.push_str("\x1b[r\x1b[?6l\x1b[?25l\x1b[0m\x1b[2J\x1b[?7l");

        for (row_idx, row) in self.cells.iter().enumerate() {
            // Trim trailing blank cells that carry no background fill so narrow
            // viewports don't wrap trailing whitespace unnecessarily.
            let last_meaningful = row
                .iter()
                .rposition(|cell| !cell.text.is_empty() || cell.bg.is_some());
            let Some(end_idx) = last_meaningful else {
                continue;
            };

            let _ = write!(out, "\x1b[0m\x1b[{};1H", row_idx + 1);
            let mut current: Option<Style> = None;
            let mut skip_wide_tail = false;

            for cell in &row[..=end_idx] {
                if skip_wide_tail {
                    skip_wide_tail = false;
                    if cell.text.is_empty() {
                        continue;
                    }
                }
                let style = Style {
                    fg: cell.fg,
                    bg: cell.bg,
                    bold: cell.bold,
                    italic: cell.italic,
                    faint: cell.faint,
                    underline: cell.underline,
                    strike: cell.strike,
                };
                if current != Some(style) {
                    out.push_str("\x1b[0");
                    if style.bold {
                        out.push_str(";1");
                    }
                    if style.faint {
                        out.push_str(";2");
                    }
                    if style.italic {
                        out.push_str(";3");
                    }
                    if style.underline {
                        out.push_str(";4");
                    }
                    if style.strike {
                        out.push_str(";9");
                    }
                    if style.fg != self.fg {
                        let _ = write!(out, ";38;2;{};{};{}", style.fg.0, style.fg.1, style.fg.2);
                    }
                    if let Some(bg) = style.bg {
                        let _ = write!(out, ";48;2;{};{};{}", bg.0, bg.1, bg.2);
                    }
                    out.push('m');
                    current = Some(style);
                }

                if cell.text.is_empty() {
                    out.push(' ');
                } else {
                    out.push_str(&cell.text);
                }
                if cell.wide {
                    skip_wide_tail = true;
                }
            }
        }

        out.push_str("\x1b[0m\x1b[?7h");
        if let Some(cursor) = self.cursor {
            let _ = write!(out, "\x1b[{};{}H\x1b[?25h", cursor.y + 1, cursor.x + 1);
        } else if let Some((x, y)) = self.cursor_cell {
            let _ = write!(out, "\x1b[{};{}H", y + 1, x + 1);
        } else {
            out.push_str("\x1b[H");
        }
        // Last, so the repaint above cannot be interpreted under a half-set
        // mode, and so a remote that reattaches mid-session ends up with this
        // pane's input modes rather than the previous pane's.
        out.push_str(&self.remote_modes.ansi());
        out.into_bytes()
    }

    pub fn blank(command: &str, cwd: &str) -> Self {
        let colors = TermColors::default();
        Self::blank_with(command, cwd, colors.fg, colors.bg)
    }

    pub fn blank_with(command: &str, cwd: &str, fg: Rgb, bg: Rgb) -> Self {
        Self {
            rows: 24,
            bg,
            fg,
            cells: Vec::new(),
            wrap: Vec::new(),
            cursor: None,
            cursor_cell: None,
            command: command.to_string(),
            cwd: cwd.to_string(),
            title: String::new(),
            exited: false,
            spawn_error: None,
            mouse_tracking: false,
            alt_screen: false,
            remote_modes: RemoteModes::default(),
            search: None,
        }
    }

    /// The visible screen as plain text, one line per row.
    #[cfg(test)]
    pub fn plain_text(&self) -> String {
        self.cells
            .iter()
            .map(|row| row_text(row))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// One row as plain text: cell text concatenated, preserving interior blank
/// cells as spaces while skipping wide-character spacer tails.
#[cfg(test)]
fn row_text(row: &[Cell]) -> String {
    let mut text = String::new();
    let mut prev_wide = false;
    for cell in row {
        if std::mem::take(&mut prev_wide) && cell.text.is_empty() {
            continue;
        }
        if cell.text.is_empty() {
            text.push(' ');
        } else {
            text.push_str(&cell.text);
        }
        prev_wide = cell.wide;
    }
    text.trim_end().to_string()
}

pub(super) fn blank_cell(fg: Rgb) -> Cell {
    Cell {
        text: String::new(),
        fg,
        bg: None,
        bold: false,
        italic: false,
        faint: false,
        underline: false,
        strike: false,
        wide: false,
        hyperlink: false,
    }
}

/// What the UI asks the session thread to encode. The encoder has to see the
/// terminal's current keyboard mode, so this stays data until that thread.
#[derive(Clone, Debug)]
pub struct KeyInput {
    pub key: String,
    pub key_char: Option<String>,
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

/// A terminal's explicit request for the user's attention.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TermNotification {
    pub title: String,
    pub body: String,
}

/// High-level state reported via the OSC 7501 Program Status Protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Clear,
}

/// What a blocked program needs from the user (`kind=` in OSC 7501).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramBlockKind {
    Permission,
    Question,
    Auth,
}

/// Aggregated OSC 7501 status emitted by a terminal after applying a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TermProgramStatus {
    pub state: ProgramState,
    pub kind: Option<ProgramBlockKind>,
    pub app: String,
    pub title: String,
    pub progress: Option<u8>,
    pub message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_to_ansi_encodes_colors_wide_chars_and_cursor() {
        let mut snap = Snapshot::blank("claude", "/tmp");
        let green = Rgb(0x6a, 0xc4, 0x6a);
        let highlight = Rgb(0x3a, 0x5f, 0x8a);
        let mut c1 = blank_cell(green);
        c1.text = "Y".into();
        c1.bold = true;
        c1.bg = Some(highlight);
        let mut wide = blank_cell(snap.fg);
        wide.text = "中".into();
        wide.wide = true;
        let tail = blank_cell(snap.fg);
        let trailing = blank_cell(snap.fg);
        snap.cells = vec![Arc::new(vec![c1, wide, tail, trailing])];
        snap.cursor = Some(Cursor {
            x: 3,
            y: 0,
            shape: CursorShape::Block,
            color: snap.fg,
        });

        let ansi = String::from_utf8(snap.to_ansi()).expect("utf8");
        assert!(
            ansi.starts_with("\x1b[?2026l\x1b[?1049l\x1b[r\x1b[?6l\x1b[?25l\x1b[0m\x1b[2J\x1b[?7l")
        );
        assert!(ansi.contains("\x1b[0m\x1b[1;1H"));
        assert!(ansi.contains("\x1b[0;1;38;2;106;196;106;48;2;58;95;138mY"));
        assert!(ansi.contains("中"));
        assert!(ansi.contains("\x1b[0m\x1b[?7h\x1b[1;4H\x1b[?25h"));
        // A blank snapshot carries no program-set modes, so every boolean
        // mode is reset explicitly rather than left to the remote's default.
        assert!(ansi.ends_with("\x1b[?1007l\x1b[?1l\x1b[?2004l"));
    }

    #[test]
    fn snapshot_to_ansi_carries_remote_input_modes() {
        // The modes ride on the snapshot so the attach path that only has a
        // published screen still tells the remote how clicks and keys behave.
        let mut snap = Snapshot::blank("opencode", "/tmp");
        snap.remote_modes = RemoteModes {
            mouse_button: true,
            mouse_sgr: true,
            cursor_keys: true,
            bracketed_paste: true,
            ..RemoteModes::default()
        };

        let ansi = String::from_utf8(snap.to_ansi()).expect("utf8");
        assert!(ansi.contains("\x1b[?1002h"), "{ansi:?}");
        assert!(ansi.contains("\x1b[?1006h"), "{ansi:?}");
        assert!(ansi.contains("\x1b[?1h"), "{ansi:?}");
        assert!(ansi.contains("\x1b[?2004h"), "{ansi:?}");
        // Stale tracking from the previous pane is cleared first.
        assert!(ansi.contains("\x1b[?1000l\x1b[?1002l"), "{ansi:?}");
    }

    #[test]
    fn snapshot_to_ansi_enters_alt_screen_and_uses_explicit_row_positions() {
        let mut snap = Snapshot::blank("opencode", "/tmp");
        snap.alt_screen = true;
        let mut r0 = blank_cell(snap.fg);
        r0.text = "A".into();
        let mut r2 = blank_cell(snap.fg);
        r2.text = "B".into();
        snap.cells = vec![
            Arc::new(vec![r0]),
            Arc::new(vec![blank_cell(snap.fg)]),
            Arc::new(vec![r2]),
        ];

        let ansi = String::from_utf8(snap.to_ansi()).expect("utf8");
        assert!(
            ansi.starts_with("\x1b[?2026l\x1b[?1049h\x1b[r\x1b[?6l\x1b[?25l\x1b[0m\x1b[2J\x1b[?7l")
        );
        assert!(ansi.contains("\x1b[0m\x1b[1;1H"));
        assert!(ansi.contains("\x1b[0m\x1b[3;1H"));
        assert!(!ansi.contains("\r\n"));
        assert!(ansi.contains("\x1b[0m\x1b[?7h\x1b[H"));
        assert!(ansi.ends_with("\x1b[?1007l\x1b[?1l\x1b[?2004l"));
    }
}
