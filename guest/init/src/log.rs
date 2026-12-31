use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use tokio::sync::broadcast;
use virtax_init_proto::init::{Line, Stream};

pub const KEPT: usize = 10_000;
/// The most of the lines' text the log keeps, all of them together: the
/// oldest are let go until both bounds hold, so that a command that writes
/// long lines costs its machine no more than one that writes short ones
/// (public 3177). The bound of a kept command's own output.
pub const KEPT_BYTES: usize = 4 << 20;
/// The longest line kept, in bytes of its text: longer ones are cut there,
/// after they are made text, so that bytes that are no text, each made three,
/// are bounded as text is.
pub const LONGEST: usize = 16 * 1024;

pub struct Log {
    lines: Mutex<Kept>,
    written: broadcast::Sender<Line>,
}

/// The lines kept, and how many bytes of text they hold.
struct Kept {
    lines: VecDeque<Line>,
    bytes: usize,
}

impl Kept {
    fn push(&mut self, line: Line) {
        self.bytes += line.line.len();
        self.lines.push_back(line);
        while self.lines.len() > KEPT || self.bytes > KEPT_BYTES {
            let Some(oldest) = self.lines.pop_front() else {
                break;
            };
            self.bytes -= oldest.line.len();
        }
    }
}

/// `text` as kept: made text, and cut to [`LONGEST`] bytes at a character's
/// edge.
fn kept_text(text: &[u8]) -> String {
    let mut text = String::from_utf8_lossy(text).into_owned();
    if text.len() > LONGEST {
        let mut edge = LONGEST;
        while !text.is_char_boundary(edge) {
            edge -= 1;
        }
        text.truncate(edge);
    }
    text
}

impl Log {
    pub fn new(kept: Vec<Line>) -> Arc<Self> {
        let mut lines = Kept {
            lines: VecDeque::new(),
            bytes: 0,
        };
        for mut line in kept {
            if line.line.len() > LONGEST {
                line.line = kept_text(line.line.as_bytes());
            }
            lines.push(line);
        }
        Arc::new(Self {
            lines: Mutex::new(lines),
            written: broadcast::channel(1024).0,
        })
    }

    pub fn write(&self, stream: Stream, text: &[u8]) {
        let line = Line {
            at: Some(prost_types::Timestamp::from(SystemTime::now())),
            stream: stream.into(),
            line: kept_text(text),
        };
        tracing::debug!(?stream, line = %line.line, "the command wrote");
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        lines.push(line.clone());
        let _ = self.written.send(line);
    }

    pub fn read(&self, tail: Option<u64>) -> (Vec<Line>, broadcast::Receiver<Line>) {
        let kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = tail
            .and_then(|tail| usize::try_from(tail).ok())
            .map_or(0, |tail| kept.lines.len().saturating_sub(tail));
        (
            kept.lines.iter().skip(skip).cloned().collect(),
            self.written.subscribe(),
        )
    }

    pub fn kept(&self) -> Vec<Line> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lines
            .iter()
            .cloned()
            .collect()
    }
}

pub fn pump(
    log: Arc<Log>,
    stream: Stream,
    from: OwnedFd,
) -> io::Result<tokio::task::JoinHandle<()>> {
    let from = crate::channel::own(from)?;
    Ok(tokio::spawn(async move {
        let mut pending = Vec::new();
        let mut buffer = vec![0u8; 8192];
        loop {
            match crate::channel::read(&from, &mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    pending.extend_from_slice(buffer.get(..read).unwrap_or_default());
                    while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                        let line: Vec<u8> = pending.drain(..=end).collect();
                        log.write(stream, line.get(..end).unwrap_or_default());
                    }
                    while pending.len() >= LONGEST {
                        let line: Vec<u8> = pending.drain(..LONGEST).collect();
                        log.write(stream, &line);
                    }
                }
            }
        }
        if !pending.is_empty() {
            log.write(stream, &pending);
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_last_lines_and_tails_them() {
        let log = Log::new(Vec::new());
        for number in 0..KEPT + 5 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        let (all, _) = log.read(None);
        assert_eq!(all.len(), KEPT);
        assert_eq!(all.first().map(|line| line.line.as_str()), Some("5"));
        let (last, _) = log.read(Some(2));
        let last: Vec<_> = last.into_iter().map(|line| line.line).collect();
        assert_eq!(last, vec![(KEPT + 3).to_string(), (KEPT + 4).to_string()]);
    }

    fn kept_bytes(log: &Log) -> usize {
        log.read(None).0.iter().map(|line| line.line.len()).sum()
    }

    /// Long lines are kept within the log's bytes, not 10,000 of them
    /// whatever their length (public 3177).
    #[test]
    fn the_log_keeps_no_more_than_its_bytes_of_long_lines() {
        let log = Log::new(Vec::new());
        let long = vec![b'x'; LONGEST];
        for _ in 0..KEPT {
            log.write(Stream::Output, &long);
        }
        assert!(
            kept_bytes(&log) <= KEPT_BYTES,
            "{} bytes kept",
            kept_bytes(&log)
        );
        assert_eq!(log.read(None).0.len(), KEPT_BYTES / LONGEST);
    }

    /// Bytes that are no text are kept as text no longer than a line may be.
    #[test]
    fn a_line_of_bytes_that_are_no_text_is_kept_no_longer_than_the_longest() {
        let log = Log::new(Vec::new());
        log.write(Stream::Output, &[0xff; LONGEST]);
        let (lines, _) = log.read(None);
        assert!(
            lines[0].line.len() <= LONGEST,
            "{} bytes",
            lines[0].line.len()
        );
        assert!(lines[0].line.starts_with('\u{fffd}'));
    }

    /// Short lines are still kept 10,000 deep.
    #[test]
    fn short_lines_are_still_kept_ten_thousand_deep() {
        let log = Log::new(Vec::new());
        for number in 0..KEPT + 1 {
            log.write(Stream::Output, format!("{number:0>100}").as_bytes());
        }
        assert_eq!(log.read(None).0.len(), KEPT);
    }

    /// Lines handed over by another library are bounded as written ones are.
    #[test]
    fn lines_handed_over_are_kept_within_the_same_bounds() {
        let handed: Vec<Line> = (0..KEPT)
            .map(|_| Line {
                line: "y".repeat(3 * LONGEST),
                ..Line::default()
            })
            .collect();
        let log = Log::new(handed);
        assert!(kept_bytes(&log) <= KEPT_BYTES);
        assert!(
            log.read(None)
                .0
                .iter()
                .all(|line| line.line.len() <= LONGEST)
        );
    }

    #[test]
    fn a_follower_gets_what_is_written_after_it_read() {
        let log = Log::new(Vec::new());
        log.write(Stream::Output, b"before");
        let (before, mut after) = log.read(None);
        log.write(Stream::Errors, b"after");
        assert_eq!(before.len(), 1);
        let line = after.try_recv().unwrap();
        assert_eq!(line.line, "after");
        assert_eq!(line.stream, i32::from(Stream::Errors));
    }
}
