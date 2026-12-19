//! The pure kernels of the bridge: the text of a prompt, the title and the
//! kind of a tool call, and the end of an answer that the stream missed.

use crate::schema::{ContentBlock, ToolKind};

/// The most characters of an argument in a tool title.
pub const MAX_TITLE_ARGUMENT: usize = 80;

/// The text of a prompt of the editor.
///
/// Text blocks keep their text. A link to a file or a page becomes a
/// markdown link, so the assistant can read it. The bridge offers no
/// image, audio or embedded file, so another block is only named.
#[must_use]
pub fn prompt_text(blocks: &[ContentBlock]) -> String {
    let parts: Vec<String> = blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::ResourceLink { name, uri } => format!("[{name}]({uri})"),
            ContentBlock::Image {} => String::from("(an image that this assistant cannot see)"),
            ContentBlock::Audio {} => String::from("(audio that this assistant cannot hear)"),
            ContentBlock::Resource {} | ContentBlock::Unknown => {
                String::from("(an attachment that this assistant cannot read)")
            }
        })
        .collect();
    parts.join("\n")
}

/// `text`, cut to `max` characters, with a mark when it was cut.
#[must_use]
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The argument keys that name what a call acts on, in the order the
/// title prefers them.
const NAMING_KEYS: [&str; 9] = [
    "path", "url", "query", "name", "project", "title", "pattern", "runtime", "command",
];

/// The title of a call of `tool` with the compact JSON `input`: the tool,
/// and the first argument that names what it acts on.
#[must_use]
pub fn title(tool: &str, input: Option<&str>) -> String {
    let named = input
        .and_then(|input| serde_json::from_str::<serde_json::Value>(input).ok())
        .and_then(|value| {
            NAMING_KEYS.iter().find_map(|key| {
                value
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
        })
        .map(|named| named.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|named| !named.is_empty());
    named.map_or_else(
        || tool.to_owned(),
        |named| format!("{tool}: {}", clip(&named, MAX_TITLE_ARGUMENT)),
    )
}

/// The kind of a call of `tool` with `effect`, as the editor shows it.
#[must_use]
pub fn kind(tool: &str, effect: &str) -> ToolKind {
    let words = |any: &[&str]| any.iter().any(|word| tool.contains(word));
    if words(&["run_code", "run_script", "start_job", "editor_run"]) {
        ToolKind::Execute
    } else if words(&["fetch", "browse"]) {
        ToolKind::Fetch
    } else if words(&["search", "grep", "recall", "find", "discover"]) {
        ToolKind::Search
    } else {
        match effect {
            "read_only" => ToolKind::Read,
            "write" | "internal" => ToolKind::Edit,
            _ => ToolKind::Other,
        }
    }
}

/// The text of one answer as the stream showed it, so the bridge can add
/// what the stream missed.
///
/// A stream is a preview: a piece that a slow reader misses is lost. The
/// response line holds the text of the last model call, which is the
/// answer that counts. Each model call shows as its own paragraph.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Answer {
    /// The text of the current model call.
    current: String,
    /// Whether any text went to the editor in this turn.
    shown: bool,
    /// Whether a new model call started since the last text.
    restarted: bool,
}

/// The paragraph break between two model calls.
pub const BREAK: &str = "\n\n";

impl Answer {
    /// A model call starts.
    pub const fn restart(&mut self) {
        self.restarted = true;
    }

    /// The model wrote `text`. Returns the text to show, with a break
    /// before it when it starts a new call after shown text.
    pub fn delta(&mut self, text: &str) -> String {
        let mut out = String::new();
        if self.restarted {
            if self.shown && !self.current.is_empty() {
                out.push_str(BREAK);
            }
            self.current.clear();
            self.restarted = false;
        }
        out.push_str(text);
        self.current.push_str(text);
        self.shown |= !text.is_empty();
        out
    }

    /// The text to show at the end, when the answer is `last`. `None` when
    /// the stream showed all of it.
    #[must_use]
    pub fn missing(&self, last: &str) -> Option<String> {
        let current = if self.restarted { "" } else { &self.current };
        if let Some(rest) = last.strip_prefix(current) {
            if rest.is_empty() {
                return None;
            }
            if current.is_empty() && self.shown {
                return Some(format!("{BREAK}{rest}"));
            }
            return Some(rest.to_owned());
        }
        Some(format!("{BREAK}{last}"))
    }
}

#[cfg(test)]
mod tests;
