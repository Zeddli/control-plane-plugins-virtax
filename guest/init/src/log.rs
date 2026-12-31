use std::collections::VecDeque;
use std::io;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use tokio::sync::watch;
use virtax_init_proto::init::{Line, Stream};

pub const KEPT: usize = 10_000;
pub const LONGEST: usize = 16 * 1024;

pub struct Log {
    lines: Mutex<Kept>,
    /// The number the next line written will have: a follower waits on it.
    written: watch::Sender<u64>,
}

/// The lines the log keeps, and the number the next one written will have:
/// the first kept is numbered `next - lines.len()`.
struct Kept {
    lines: VecDeque<Line>,
    next: u64,
}

/// How many lines a follower takes from the log at once, and how many bytes
/// of their text at most (one line always, whatever its length): what a slow
/// follower holds of the machine's memory while its caller takes them.
const TAKEN_AT_ONCE: usize = 256;
const TAKEN_BYTES_AT_ONCE: usize = 256 << 10;

/// What a follower of the log is handed next.
pub enum Followed {
    /// The lines written after the last it was handed, in order.
    Lines(Vec<Line>),
    /// How many lines were written after the last it was handed that the log
    /// no longer keeps: it goes on from the first kept.
    LeftOut(u64),
    /// The log is gone: nothing more is written to it.
    Closed,
}

/// One reader of the lines as they are written, at its own pace: it takes
/// them from those the log keeps, so it misses only what the log no longer
/// keeps by the time it reads, and is told how many.
pub struct Following {
    log: std::sync::Weak<Log>,
    next: u64,
    written: watch::Receiver<u64>,
}

impl Following {
    pub async fn next(&mut self) -> Followed {
        loop {
            self.written.borrow_and_update();
            let Some(log) = self.log.upgrade() else {
                return Followed::Closed;
            };
            {
                let kept = log.lines.lock().unwrap_or_else(PoisonError::into_inner);
                let first = kept.next - kept.lines.len() as u64;
                if self.next < first {
                    let left_out = first - self.next;
                    self.next = first;
                    return Followed::LeftOut(left_out);
                }
                if self.next < kept.next {
                    let from = usize::try_from(self.next - first).unwrap_or(usize::MAX);
                    let mut bytes = 0;
                    let lines: Vec<Line> = kept
                        .lines
                        .iter()
                        .skip(from)
                        .take(TAKEN_AT_ONCE)
                        .take_while(|line| {
                            let first = bytes == 0;
                            bytes += line.line.len().max(1);
                            first || bytes <= TAKEN_BYTES_AT_ONCE
                        })
                        .cloned()
                        .collect();
                    self.next += lines.len() as u64;
                    return Followed::Lines(lines);
                }
            }
            drop(log);
            if self.written.changed().await.is_err() {
                return Followed::Closed;
            }
        }
    }
}

impl Log {
    pub fn new(kept: Vec<Line>) -> Arc<Self> {
        let mut lines: VecDeque<Line> = kept.into();
        while lines.len() > KEPT {
            lines.pop_front();
        }
        let next = lines.len() as u64;
        Arc::new(Self {
            lines: Mutex::new(Kept { lines, next }),
            written: watch::Sender::new(next),
        })
    }

    pub fn write(&self, stream: Stream, text: &[u8]) {
        let line = Line {
            at: Some(prost_types::Timestamp::from(SystemTime::now())),
            stream: stream.into(),
            line: String::from_utf8_lossy(text).into_owned(),
        };
        tracing::debug!(?stream, line = %line.line, "the command wrote");
        let next = {
            let mut kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
            if kept.lines.len() == KEPT {
                kept.lines.pop_front();
            }
            kept.lines.push_back(line);
            kept.next += 1;
            kept.next
        };
        self.written.send_replace(next);
    }

    /// The lines kept, or only the last `tail` of them, and a follower that
    /// goes on from just after them.
    pub fn read(self: &Arc<Self>, tail: Option<u64>) -> (Vec<Line>, Following) {
        let kept = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let skip = tail
            .and_then(|tail| usize::try_from(tail).ok())
            .map_or(0, |tail| kept.lines.len().saturating_sub(tail));
        (
            kept.lines.iter().skip(skip).cloned().collect(),
            Following {
                log: Arc::downgrade(self),
                next: kept.next,
                written: self.written.subscribe(),
            },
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

    /// A follower that reads nothing while 5,000 lines are written, fewer
    /// than the log keeps, gets every one of them, in order, when it reads
    /// again (public 3176).
    #[tokio::test]
    async fn a_slow_follower_gets_every_line_the_log_still_keeps() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        for number in 0..5_000 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        let mut came = Vec::new();
        while came.len() < 5_000 {
            match tokio::time::timeout(std::time::Duration::from_secs(1), following.next()).await {
                Ok(Followed::Lines(lines)) => came.extend(lines.into_iter().map(|line| line.line)),
                Ok(Followed::LeftOut(left_out)) => {
                    panic!("{left_out} lines left out after {} came", came.len())
                }
                Ok(Followed::Closed) => panic!("the follow ended after {} lines", came.len()),
                Err(_) => panic!("the follow stood still after {} lines", came.len()),
            }
        }
        let written: Vec<String> = (0..5_000).map(|number: u32| number.to_string()).collect();
        assert_eq!(came, written);
    }

    #[tokio::test]
    async fn a_follower_gets_what_is_written_after_it_read() {
        let log = Log::new(Vec::new());
        log.write(Stream::Output, b"before");
        let (before, mut after) = log.read(None);
        log.write(Stream::Errors, b"after");
        assert_eq!(before.len(), 1);
        let Followed::Lines(lines) =
            tokio::time::timeout(std::time::Duration::from_secs(1), after.next())
                .await
                .expect("at once")
        else {
            panic!("no line");
        };
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].line, "after");
        assert_eq!(lines[0].stream, i32::from(Stream::Errors));
    }

    /// A follower that falls further behind than the log keeps is told how
    /// many lines it missed, and goes on from the first kept: never a gap it
    /// is not told of.
    #[tokio::test]
    async fn a_follower_behind_by_more_than_the_log_keeps_is_told_how_many_it_missed() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        for number in 0..KEPT + 7 {
            log.write(Stream::Output, number.to_string().as_bytes());
        }
        assert!(matches!(following.next().await, Followed::LeftOut(7)));
        let Followed::Lines(lines) = following.next().await else {
            panic!("no lines after the left out");
        };
        assert_eq!(lines[0].line, "7");
    }

    /// A follower's batch holds no more than its bytes of long lines, and
    /// one line however long: N slow followers hold N batches at most.
    #[tokio::test]
    async fn a_follower_takes_no_more_than_its_bytes_at_once() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        let long = vec![b'x'; 16 * 1024];
        for _ in 0..100 {
            log.write(Stream::Output, &long);
        }
        let mut came = 0;
        while came < 100 {
            let Followed::Lines(lines) = following.next().await else {
                panic!("no lines after {came}");
            };
            let bytes: usize = lines.iter().map(|line| line.line.len()).sum();
            assert!(!lines.is_empty());
            assert!(
                bytes <= TAKEN_BYTES_AT_ONCE,
                "a batch of {bytes} bytes, {} lines",
                lines.len()
            );
            came += lines.len();
        }
        assert_eq!(came, 100);
    }

    /// A follow ends once the log is gone, as the machine's end drops it.
    #[tokio::test]
    async fn a_follow_ends_with_its_log() {
        let log = Log::new(Vec::new());
        let (_, mut following) = log.read(None);
        drop(log);
        assert!(matches!(following.next().await, Followed::Closed));
    }
}
