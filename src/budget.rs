//! Truncation shared by every command that prints file content.
//!
//! Characters are Unicode scalar values, never bytes.

use std::borrow::Cow;
use std::fmt;

use crate::config::Config;

/// The part of a line that is shown. `Display` appends the truncation marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClippedLine<'a> {
    pub text: &'a str,
    pub truncated_chars: usize,
}

impl fmt::Display for ClippedLine<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text)?;
        if self.truncated_chars > 0 {
            write!(f, "... [truncated {} chars]", self.truncated_chars)?;
        }
        Ok(())
    }
}

/// Keeps the first `max_chars` characters. The marker is not part of that
/// count, so the first hidden column is always `max_chars + 1`.
pub fn clip_line(line: &str, max_chars: usize) -> ClippedLine<'_> {
    let end = line
        .char_indices()
        .nth(max_chars)
        .map_or(line.len(), |(index, _)| index);
    ClippedLine {
        text: &line[..end],
        truncated_chars: line[end..].chars().count(),
    }
}

/// Characters the truncation marker can take, with room to spare.
const MARKER_ROOM: usize = 64;

/// Shortens `text` to at most `max_chars` characters by replacing its middle
/// with `...`. Meant for paths in headers, where both ends matter.
pub fn elide_middle(text: &str, max_chars: usize) -> Cow<'_, str> {
    const MARK: &str = "...";
    let total = text.chars().count();
    if total <= max_chars {
        return Cow::Borrowed(text);
    }
    let Some(kept) = max_chars.checked_sub(MARK.len()) else {
        return Cow::Borrowed(clip_line(text, max_chars).text);
    };
    let head = kept / 2;
    let tail_start = total - (kept - head);
    let shortened = text.chars().take(head).chain(MARK.chars());
    Cow::Owned(shortened.chain(text.chars().skip(tail_start)).collect())
}

/// Hands out one character budget line by line.
///
/// A line costs what it takes in text output: prefix, content, truncation
/// marker and newline. JSON output uses the same cost, so both formats stop at
/// the same line and suggest the same next command.
#[derive(Debug, Clone)]
pub struct Budget {
    max_chars: usize,
    max_line_len: usize,
    used: usize,
    exhausted: bool,
    truncated: bool,
}

impl Budget {
    pub fn new(config: &Config) -> Self {
        Self {
            max_chars: config.max_chars.get(),
            max_line_len: config.max_line_len.get(),
            used: 0,
            exhausted: false,
            truncated: false,
        }
    }

    /// A budget for reading on inside one line: the line limit does not apply.
    pub fn without_line_limit(config: &Config) -> Self {
        Self {
            max_line_len: usize::MAX,
            ..Self::new(config)
        }
    }

    /// How much of a line `admit_head` needs to see. A reader keeps this many
    /// characters and only counts the others, so a huge line takes no memory.
    pub fn head_chars(&self) -> usize {
        self.max_line_len
            .min(self.max_chars.saturating_add(MARKER_ROOM))
    }

    /// Returns the line to print, or `None` once the budget is spent. After the
    /// first `None` every call returns `None`, so output never skips a long
    /// line and resumes at a shorter one.
    ///
    /// A first line that exceeds the budget is clipped to fit it, which spends
    /// the budget. At least one character is always shown, so a budget too small
    /// for the truncation marker (about 40 characters) is overrun.
    ///
    /// Call this only for lines that exist: a refused line marks the output as
    /// truncated.
    pub fn admit<'a>(&mut self, prefix_chars: usize, line: &'a str) -> Option<ClippedLine<'a>> {
        self.admit_head(prefix_chars, line, 0)
    }

    /// Like `admit`, for a line of which only the first `head_chars()`
    /// characters were kept and `dropped_chars` more were counted.
    pub fn admit_head<'a>(
        &mut self,
        prefix_chars: usize,
        head: &'a str,
        dropped_chars: usize,
    ) -> Option<ClippedLine<'a>> {
        let chars = head.chars().count() + dropped_chars;
        let shown = self.admit_chars(prefix_chars, chars)?;
        let mut line = clip_line(head, shown);
        line.truncated_chars += dropped_chars;
        Some(line)
    }

    /// Like `admit`, for a line of `line_chars` characters. Returns how many of
    /// them to show.
    pub fn admit_chars(&mut self, prefix_chars: usize, line_chars: usize) -> Option<usize> {
        if self.exhausted {
            self.truncated = true;
            return None;
        }
        let cost_of = |shown: usize| {
            let marker = ClippedLine {
                text: "",
                truncated_chars: line_chars - shown,
            };
            prefix_chars + shown + marker.to_string().len() + 1
        };
        let mut shown = line_chars.min(self.max_line_len);
        let mut cost = cost_of(shown);
        if self.used == 0 && cost > self.max_chars {
            self.exhausted = true;
            // Reserve the marker at its widest: every character truncated.
            let room = self.max_chars.saturating_sub(cost_of(0)).max(1);
            let fitted = room.min(shown);
            // Clipping a short line can cost more than showing it whole.
            if cost_of(fitted) < cost {
                shown = fitted;
                cost = cost_of(fitted);
            }
        }
        let used = self.used.saturating_add(cost);
        if self.used > 0 && used > self.max_chars {
            self.exhausted = true;
            self.truncated = true;
            return None;
        }
        self.used = used;
        self.truncated |= shown < line_chars;
        Some(shown)
    }

    /// Takes characters for text that was fitted by other means.
    pub fn spend(&mut self, chars: usize) {
        self.used = self.used.saturating_add(chars);
        self.exhausted |= self.used >= self.max_chars;
    }

    /// Like `admit_chars`, for text of several lines, to which the line limit does
    /// not apply.
    pub fn admit_block(&mut self, prefix_chars: usize, chars: usize) -> Option<usize> {
        let max_line_len = std::mem::replace(&mut self.max_line_len, usize::MAX);
        let shown = self.admit_chars(prefix_chars, chars);
        self.max_line_len = max_line_len;
        shown
    }

    /// The same budget for one line, of which this many characters are wanted.
    pub fn for_line(&self, chars: usize) -> Self {
        Self {
            max_line_len: chars,
            ..self.clone()
        }
    }

    /// Goes on after what another one has handed out.
    pub fn after(self, other: &Self) -> Self {
        Self {
            max_line_len: self.max_line_len,
            ..other.clone()
        }
    }

    /// Refuses everything from now on, to stop at a better place than the end.
    pub fn exhaust(&mut self) {
        self.exhausted = true;
        self.truncated = true;
    }

    /// Characters handed out so far.
    pub fn used(&self) -> usize {
        self.used
    }

    /// Whether the budget is spent, so that no further line is admitted.
    pub fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    /// Whether anything was left out: a refused line or the end of a long one.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OnInvalid, Overrides};

    fn budget(max_chars: usize, max_line_len: usize) -> Budget {
        let overrides = Overrides {
            max_chars: max_chars.try_into().ok(),
            max_line_len: max_line_len.try_into().ok(),
            max_matches: None,
            no_line_numbers: false,
            raw: false,
        };
        Budget::new(&Config::resolve(&overrides, OnInvalid::Reject, |_| None).unwrap())
    }

    #[test]
    fn clipping_counts_characters_not_bytes() {
        // 1, 2, 3 and 4 bytes in UTF-8.
        let line = "aé漢🦀";
        assert_eq!(clip_line(line, 4).to_string(), line);
        assert_eq!(
            clip_line(line, 3).to_string(),
            "aé漢... [truncated 1 chars]"
        );
        assert_eq!(clip_line(line, 1).to_string(), "a... [truncated 3 chars]");
        assert_eq!(clip_line("", 1).to_string(), "");
        // "e" followed by a combining accent is two scalar values.
        assert_eq!(clip_line("e\u{301}", 1).truncated_chars, 1);
    }

    #[test]
    fn stops_at_a_line_boundary_when_the_next_line_does_not_fit() {
        let mut budget = budget(10, 300);
        assert_eq!(budget.admit(0, "abcd").unwrap().text, "abcd");
        assert_eq!(budget.admit(0, "漢字漢字").unwrap().text, "漢字漢字");
        assert_eq!(budget.used(), 10);
        assert!(!budget.is_truncated(), "an exact fit leaves nothing out");
        assert_eq!(budget.admit(0, ""), None);
        assert!(budget.is_exhausted() && budget.is_truncated());
    }

    #[test]
    fn a_short_line_after_a_refused_one_is_refused_too() {
        let mut budget = budget(10, 300);
        assert!(budget.admit(0, "abc").is_some());
        assert!(budget.admit(0, "much too long").is_none());
        assert!(budget.admit(0, "x").is_none());
        assert_eq!(budget.used(), 4);
    }

    #[test]
    fn prefixes_and_empty_lines_use_up_the_budget() {
        let mut budget = budget(24, 300);
        let admitted = (0..100).take_while(|_| budget.admit(7, "").is_some());
        assert_eq!(admitted.count(), 3);
    }

    #[test]
    fn first_line_over_budget_is_clipped_to_fit_it() {
        let line = "漢".repeat(100_000);
        for max_chars in [50, 100, 299, 12_000] {
            let mut budget = budget(max_chars, 1_000_000);
            let shown = budget.admit(7, &line).unwrap();
            let body = 7 + shown.to_string().chars().count() + 1;
            assert_eq!(budget.used(), body);
            // The marker is reserved at its widest, which may waste a digit.
            assert!((max_chars - 1..=max_chars).contains(&body), "{body}");
            assert_eq!(shown.text.chars().count() + shown.truncated_chars, 100_000);
            assert!(budget.is_exhausted() && budget.is_truncated());
            assert!(budget.admit(0, "").is_none());
        }
    }

    #[test]
    fn the_smaller_of_line_limit_and_budget_applies_to_the_first_line() {
        let line = "x".repeat(1000);
        let mut roomy = budget(100, 20);
        assert_eq!(roomy.admit(0, &line).unwrap().text.len(), 20);
        assert!(!roomy.is_exhausted());

        let mut tight = budget(100, 300);
        let shown = tight.admit(0, &line).unwrap();
        assert!(shown.to_string().len() < 100, "{shown}");
    }

    #[test]
    fn a_tiny_budget_still_shows_one_character() {
        let line = "漢".repeat(1000);
        let shown = budget(1, 300).admit(7, &line).unwrap();
        assert_eq!(shown.to_string(), "漢... [truncated 999 chars]");
    }

    #[test]
    fn a_short_line_that_clipping_would_lengthen_is_shown_whole() {
        let mut budget = budget(5, 20);
        assert_eq!(budget.admit(0, "0123456789").unwrap().text, "0123456789");
        assert!(!budget.is_truncated(), "nothing is left out yet");
        assert!(budget.admit(0, "").is_none());
        assert!(budget.is_truncated());
    }

    #[test]
    fn a_clipped_line_counts_its_marker_and_sets_truncated() {
        let mut budget = budget(1000, 3);
        let shown = budget.admit(0, "abcdef").unwrap().to_string();
        assert_eq!(shown, "abc... [truncated 3 chars]");
        assert_eq!(budget.used(), shown.len() + 1);
        assert!(budget.is_truncated() && !budget.is_exhausted());
    }

    #[test]
    fn a_counted_tail_gives_the_same_result_as_the_whole_line() {
        let line = "漢x".repeat(500);
        for (max_chars, max_line_len) in [(1, 300), (50, 300), (400, 300), (5000, 7), (90, 1)] {
            for limited in [true, false] {
                let config = budget(max_chars, max_line_len);
                let new = || Budget {
                    max_line_len: if limited { max_line_len } else { usize::MAX },
                    ..config
                };
                let kept = clip_line(&line, new().head_chars());
                let (mut whole, mut counted) = (new(), new());
                assert_eq!(
                    counted.admit_head(7, kept.text, kept.truncated_chars),
                    whole.admit(7, &line),
                );
                assert_eq!(counted.used(), whole.used());
                assert_eq!(counted.is_exhausted(), whole.is_exhausted());
            }
        }
    }

    #[test]
    fn eliding_keeps_both_ends_within_the_limit() {
        assert_eq!(elide_middle("src/a.rs", 8), "src/a.rs");
        assert_eq!(elide_middle("目录/很长的路径/文件.rs", 10), "目录/...件.rs");
        assert_eq!(elide_middle("abcdef", 3), "...");
        assert_eq!(elide_middle("abcdef", 2), "ab");
        assert_eq!(elide_middle("abcdef", 0), "");
    }
}
