//! Terminal window-title normalization shared by pane chrome and agent title
//! tracking.
//!
//! Spinner frames and blinking status marks change many times per second while
//! the meaningful title stays the same. Normalizing them here keeps title
//! comparisons stable and gives pane headers the same spelling as agent lists.

/// A window title as shown: control characters removed, transient spinner and
/// status prefixes dropped, and whitespace collapsed. Paths, generic program
/// names, brackets, status icons such as `✓`, and emoji are kept for the pane
/// header; agent-list policy rejects those separately.
pub fn shown_title(raw: &str) -> String {
    let mut text: String = raw.chars().filter(|ch| !ch.is_control()).collect();
    loop {
        let previous = text.clone();
        let trimmed = text.trim();
        let stripped = strip_leading_status_glyphs(trimmed);
        let stripped = strip_leading_separators(stripped);
        let stripped = strip_codex_status_marker(stripped);
        let stripped = strip_transient_status_prefix(stripped);
        text = strip_prefixed_spinner(stripped);
        if text == previous {
            break;
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_braille(ch: char) -> bool {
    matches!(ch, '\u{2800}'..='\u{28FF}')
}

fn is_status_glyph(ch: char) -> bool {
    matches!(
        ch,
        '\u{2800}'..='\u{28FF}'
            | '\u{25D0}'..='\u{25D3}'
            | '✳'
            | '✽'
            | '✻'
            | '✶'
            | '✢'
            | '✷'
            | '✸'
            | '✹'
            | '✦'
            | '✧'
            | '·'
            | '•'
            | '●'
            | '○'
            | '◆'
            | '◇'
            | '▶'
            | '▸'
            | '›'
            | '»'
            | '✋'
            | '⏳'
            | '⚡'
    )
}

fn strip_leading_status_glyphs(mut text: &str) -> &str {
    loop {
        let mut chars = text.chars();
        let Some(first) = chars.next() else {
            return text;
        };
        if is_status_glyph(first) {
            text = chars.as_str().trim_start();
        } else {
            return text;
        }
    }
}

fn strip_leading_separators(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_start();
        let Some(rest) = ["- ", "| ", ": ", "– ", "— "]
            .iter()
            .find_map(|separator| trimmed.strip_prefix(separator))
        else {
            return trimmed;
        };
        text = rest;
    }
}

/// Codex blinks a `[ ! ]` / `[ . ]` mark in front of its window title. Only
/// that exact marker is removed, so a title that starts with `[` (for example
/// `[herdr] config`) keeps its opening bracket.
fn strip_codex_status_marker(mut text: &str) -> &str {
    loop {
        let trimmed = text.trim_start();
        let Some(rest) = ["[ ! ]", "[ . ]", "[!]", "[.]"]
            .iter()
            .find_map(|marker| trimmed.strip_prefix(marker))
        else {
            return trimmed;
        };
        text = rest.trim_start();
    }
}

fn strip_transient_status_prefix(text: &str) -> &str {
    const PREFIX: &str = "Action Required";
    if text.len() >= PREFIX.len()
        && text.is_char_boundary(PREFIX.len())
        && text[..PREFIX.len()].eq_ignore_ascii_case(PREFIX)
    {
        let rest = text[PREFIX.len()..].trim_start();
        if let Some(rest) = rest.strip_prefix('|') {
            return rest.trim_start();
        }
    }
    text
}

/// Pi/OMP put a short prefix in front of their braille spinner
/// (`π ⠹ task`). Keep the prefix, drop only the spinning frame.
fn strip_prefixed_spinner(text: &str) -> String {
    let mut words = text.split_whitespace();
    let Some(prefix) = words.next() else {
        return String::new();
    };
    let Some(frame) = words.next() else {
        return prefix.to_string();
    };
    if prefix.chars().count() <= 3
        && !prefix.chars().all(is_braille)
        && !frame.is_empty()
        && frame.chars().all(is_braille)
    {
        let rest = words.collect::<Vec<_>>().join(" ");
        if rest.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix} {rest}")
        }
    } else {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::shown_title;

    #[test]
    fn shown_title_strips_transient_prefixes_but_keeps_task_names() {
        assert_eq!(
            shown_title("✳  Implement AgentStatus OSC"),
            "Implement AgentStatus OSC"
        );
        assert_eq!(
            shown_title("⠋ [herdr] config | herdr-app"),
            "[herdr] config | herdr-app"
        );
        assert_eq!(
            shown_title("[ ! ] Action Required | [herdr] config | herdr-app"),
            "[herdr] config | herdr-app"
        );
        assert_eq!(
            shown_title("● [ ! ] Action Required | herdr-app"),
            "herdr-app"
        );
        assert_eq!(shown_title("π ⠹ fix the tests"), "π fix the tests");
        assert_eq!(
            shown_title("⠋ - Thinking - [herdr] config - grok"),
            "Thinking - [herdr] config - grok"
        );
        assert_eq!(shown_title("✓ build"), "✓ build");
        assert_eq!(shown_title("[herdr] config"), "[herdr] config");
        assert_eq!(shown_title("🔴 login"), "🔴 login");
        assert_eq!(shown_title("~/src/api"), "~/src/api");
    }

    #[test]
    fn spinner_and_blink_frames_normalize_to_the_same_title() {
        assert_eq!(shown_title("⠋ Fix tests"), shown_title("⠹ Fix tests"));
        assert_eq!(shown_title("✳ Fix tests"), shown_title("◐ Fix tests"));
        assert_eq!(
            shown_title("[ ! ] Action Required | [herdr] config | app"),
            shown_title("[ . ] Action Required | [herdr] config | app")
        );
        assert_eq!(
            shown_title("[ ! ] Action Required | [herdr] config | app"),
            shown_title("⠋ [herdr] config | app")
        );
    }
}
