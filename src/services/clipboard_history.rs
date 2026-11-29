//! Bounded in-memory clipboard history.

use std::collections::VecDeque;

/// Default number of clipboard entries kept in memory.
pub const DEFAULT_CLIPBOARD_HISTORY_CAPACITY: usize = 32;

/// Maximum size of one clipboard entry.
pub const MAX_CLIPBOARD_ENTRY_BYTES: usize = 256 * 1024;

/// Runtime state of the optional clipboard history service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardStatus {
    /// The user has not enabled clipboard history.
    Disabled,

    /// The compositor clipboard worker is starting.
    Starting,

    /// The compositor clipboard worker is available.
    Ready,

    /// The compositor does not expose the required clipboard protocol.
    Unavailable(String),

    /// The worker remains available, but one clipboard transfer failed.
    TransferFailed(String),
}

impl ClipboardStatus {
    /// A short label for the shell and diagnostics views.
    pub fn label(&self) -> &str {
        match self {
            Self::Disabled => "Disabled",
            Self::Starting => "Starting",
            Self::Ready => "Ready",
            Self::Unavailable(_) => "Unavailable",
            Self::TransferFailed(_) => "Transfer error",
        }
    }

    /// The detailed status, when one is available.
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Unavailable(message) | Self::TransferFailed(message) => Some(message),
            _ => None,
        }
    }
}

/// One text clipboard entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardEntry {
    text: String,
}

impl ClipboardEntry {
    /// The full clipboard text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// A bounded one-line preview for the history window.
    pub fn preview(&self, max_chars: usize) -> String {
        let mut preview: String = self.text.chars().take(max_chars).collect();
        if self.text.chars().count() > max_chars {
            preview.push_str("...");
        }
        preview.replace(['\n', '\r'], " ")
    }
}

/// Bounded clipboard history with newest entries first.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardHistory {
    capacity: usize,
    entries: VecDeque<ClipboardEntry>,
}

impl ClipboardHistory {
    /// Build a history with the given entry limit.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: VecDeque::new(),
        }
    }

    /// Add one text entry.
    ///
    /// Empty and oversized entries are ignored. A repeated value moves to the
    /// front instead of consuming another history slot.
    pub fn insert(&mut self, text: impl Into<String>) -> bool {
        let text = text.into().replace("\r\n", "\n");
        if text.is_empty() || text.len() > MAX_CLIPBOARD_ENTRY_BYTES {
            return false;
        }
        if self.entries.front().is_some_and(|entry| entry.text == text) {
            return false;
        }

        self.entries.retain(|entry| entry.text != text);
        self.entries.push_front(ClipboardEntry { text });
        while self.entries.len() > self.capacity {
            self.entries.pop_back();
        }
        true
    }

    /// Remove every entry.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// The entries, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &ClipboardEntry> {
        self.entries.iter()
    }

    /// The number of stored entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl Default for ClipboardHistory {
    fn default() -> Self {
        Self::new(DEFAULT_CLIPBOARD_HISTORY_CAPACITY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_is_bounded_and_keeps_newest_entries() {
        let mut history = ClipboardHistory::new(2);
        assert!(history.insert("one"));
        assert!(history.insert("two"));
        assert!(history.insert("three"));

        let texts: Vec<_> = history.entries().map(ClipboardEntry::text).collect();
        assert_eq!(texts, vec!["three", "two"]);
    }

    #[test]
    fn a_repeated_value_moves_to_the_front_without_growing() {
        let mut history = ClipboardHistory::new(3);
        history.insert("one");
        history.insert("two");
        history.insert("three");
        assert!(history.insert("one"));

        let texts: Vec<_> = history.entries().map(ClipboardEntry::text).collect();
        assert_eq!(texts, vec!["one", "three", "two"]);
        assert_eq!(history.len(), 3);
    }

    #[test]
    fn empty_and_oversized_entries_are_ignored() {
        let mut history = ClipboardHistory::default();
        assert!(!history.insert(""));
        assert!(!history.insert("x".repeat(MAX_CLIPBOARD_ENTRY_BYTES + 1)));
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn windows_line_endings_are_normalized() {
        let mut history = ClipboardHistory::default();
        assert!(history.insert("one\r\ntwo"));
        assert_eq!(
            history.entries().next().map(ClipboardEntry::text),
            Some("one\ntwo")
        );
    }

    #[test]
    fn entries_can_be_cleared() {
        let mut history = ClipboardHistory::default();
        history.insert("one");
        history.insert("two");

        history.clear();
        assert_eq!(history.len(), 0);
    }

    #[test]
    fn previews_are_bounded_and_single_line() {
        let entry = ClipboardEntry {
            text: "one\ntwo".to_owned(),
        };
        assert_eq!(entry.preview(5), "one t...");
    }
}
