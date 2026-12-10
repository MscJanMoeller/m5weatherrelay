//! A ring of the most recent log lines, which services read to forward them elsewhere.
//!
//! The ring keeps whole lines of a bounded length. A reader follows it with a cursor of its own,
//! so any number of readers can follow at their own pace; one that falls behind by more than the
//! ring holds is told how many lines it lost.

use core::fmt::{self, Write as _};

use heapless::String;

/// The longest line the ring keeps, in bytes; a longer one is cut.
pub const LINE_CAPACITY: usize = 160;

/// How serious a log line is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warn,
    Info,
}

/// A log line without the time since boot, as forwarded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub level: Level,
    pub text: String<LINE_CAPACITY>,
}

impl Line {
    pub const EMPTY: Self = Self {
        level: Level::Info,
        text: String::new(),
    };

    /// Formats `args`, cutting what does not fit at a character boundary.
    pub fn new(level: Level, args: fmt::Arguments<'_>) -> Self {
        let mut line = Self {
            level,
            text: String::new(),
        };
        // The writer never fails; formatting errors of the arguments themselves only shorten the line.
        let _ = Cutting(&mut line.text).write_fmt(args);
        line
    }
}

/// Writes as much as fits, then ignores the rest.
struct Cutting<'a>(&'a mut String<LINE_CAPACITY>);

impl fmt::Write for Cutting<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let room = LINE_CAPACITY - self.0.len();
        let end = if text.len() <= room {
            text.len()
        } else {
            (0..=room)
                .rev()
                .find(|&end| text.is_char_boundary(end))
                .unwrap_or(0)
        };
        // Cannot fail: `end` bytes fit.
        let _ = self.0.push_str(&text[..end]);
        Ok(())
    }
}

/// What a reader finds next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// The reader fell behind: this many lines were overwritten before it read them.
    Lost(u64),
    /// The next line, which was copied to the reader's buffer.
    Line,
}

/// The last `LINES` lines logged.
pub struct Ring<const LINES: usize> {
    lines: [Line; LINES],
    /// The number of lines ever pushed; the line with this number goes next.
    head: u64,
}

impl<const LINES: usize> Ring<LINES> {
    pub const fn new() -> Self {
        Self {
            lines: [const { Line::EMPTY }; LINES],
            head: 0,
        }
    }

    /// The number of the next line; a reader that starts here sees only later lines.
    pub fn head(&self) -> u64 {
        self.head
    }

    pub fn push(&mut self, line: Line) -> u64 {
        self.lines[(self.head % LINES as u64) as usize] = line;
        self.head += 1;
        self.head
    }

    /// Copies the line at `cursor` to `out` and moves the cursor past it. Returns `None` when
    /// the reader has seen all lines. A reader that lost lines is told once, and its cursor
    /// moves to the oldest line left.
    pub fn next(&self, cursor: &mut u64, out: &mut Line) -> Option<Next> {
        let oldest = self.head.saturating_sub(LINES as u64);
        if *cursor < oldest {
            let lost = oldest - *cursor;
            *cursor = oldest;
            return Some(Next::Lost(lost));
        }
        if *cursor >= self.head {
            return None;
        }
        out.clone_from(&self.lines[(*cursor % LINES as u64) as usize]);
        *cursor += 1;
        Some(Next::Line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        Line::new(Level::Info, format_args!("{text}"))
    }

    fn read_all<const N: usize>(
        ring: &Ring<N>,
        cursor: &mut u64,
    ) -> std::vec::Vec<std::string::String> {
        let mut out = Line::EMPTY;
        let mut seen = std::vec::Vec::new();
        while let Some(next) = ring.next(cursor, &mut out) {
            seen.push(match next {
                Next::Lost(count) => std::format!("lost {count}"),
                Next::Line => out.text.as_str().into(),
            });
        }
        seen
    }

    #[test]
    fn readers_follow_the_lines_pushed_after_their_start() {
        let mut ring = Ring::<4>::new();
        ring.push(line("before"));
        let mut cursor = ring.head();
        assert!(read_all(&ring, &mut cursor).is_empty());
        ring.push(line("one"));
        ring.push(Line::new(Level::Warn, format_args!("two {}", 2)));
        assert_eq!(read_all(&ring, &mut cursor), ["one", "two 2"]);
        assert!(read_all(&ring, &mut cursor).is_empty());
    }

    #[test]
    fn lines_keep_their_level() {
        let mut ring = Ring::<2>::new();
        ring.push(Line::new(Level::Error, format_args!("bad")));
        let mut out = Line::EMPTY;
        assert_eq!(ring.next(&mut 0, &mut out), Some(Next::Line));
        assert_eq!((out.level, out.text.as_str()), (Level::Error, "bad"));
    }

    #[test]
    fn a_slow_reader_is_told_how_many_lines_it_lost() {
        let mut ring = Ring::<3>::new();
        let mut cursor = ring.head();
        for n in 0..5 {
            ring.push(line(&std::format!("line {n}")));
        }
        assert_eq!(
            read_all(&ring, &mut cursor),
            ["lost 2", "line 2", "line 3", "line 4"]
        );
        // A reader that starts at the oldest line loses nothing.
        let mut cursor = 2;
        assert_eq!(read_all(&ring, &mut cursor), ["line 2", "line 3", "line 4"]);
    }

    #[test]
    fn readers_do_not_disturb_each_other() {
        let mut ring = Ring::<4>::new();
        let (mut first, mut second) = (ring.head(), ring.head());
        ring.push(line("a"));
        assert_eq!(read_all(&ring, &mut first), ["a"]);
        ring.push(line("b"));
        assert_eq!(read_all(&ring, &mut second), ["a", "b"]);
        assert_eq!(read_all(&ring, &mut first), ["b"]);
    }

    #[test]
    fn long_lines_are_cut_at_a_character_boundary() {
        let long = "ä".repeat(LINE_CAPACITY);
        let line = Line::new(Level::Info, format_args!("{long}"));
        assert_eq!(line.text.len(), LINE_CAPACITY);
        assert!(line.text.chars().all(|c| c == 'ä'));

        // A multi-byte character that straddles the limit is dropped whole.
        let odd = Line::new(Level::Info, format_args!("x{}", "ä".repeat(LINE_CAPACITY)));
        assert_eq!(odd.text.len(), LINE_CAPACITY - 1);

        let pieces = Line::new(
            Level::Info,
            format_args!("{}{}", "a".repeat(LINE_CAPACITY - 1), "bcd"),
        );
        assert_eq!(pieces.text.len(), LINE_CAPACITY);
        assert!(pieces.text.ends_with("ab"));
    }
}
