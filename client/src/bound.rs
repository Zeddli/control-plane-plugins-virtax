//! A call whose answer is due at once is answered within 60 s, or fails as its connection lost and is given up: a
//! stream lost while its connection lives (pings answered, the socket open) is otherwise waited on for ever. An upload
//! has the 60 s from the last piece it sent, a stream of answers due at once each of its answers from when it is
//! asked for, and a call both ways its headers from its first message. A call that waits by design, a wait, a follow,
//! an exec or a tunnel, has no such bound of its own.

use std::fmt::Write as _;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use http_body::{Body as HttpBody, Frame, SizeHint};
use prost::bytes::Bytes;
use tokio::sync::watch;
use tokio::time::{Instant, Sleep};
use tonic::Status;
use tonic::body::Body;
use tonic::codegen::StdError;
use tonic::codegen::http::{HeaderMap, HeaderValue, Request, Response};

pub const ANSWER_WITHIN: Duration = Duration::from_secs(60);

static WITHIN_MILLIS: AtomicU64 = AtomicU64::new(0);

/// Sets the bound for every client in this program, or puts it back to [`ANSWER_WITHIN`]; for tests, which cannot
/// wait a minute for a call lost unheard.
#[doc(hidden)]
pub fn answer_within_up_to(within: Option<Duration>) {
    let millis = within.map_or(0, |within| {
        u64::try_from(within.as_millis()).unwrap_or(u64::MAX)
    });
    WITHIN_MILLIS.store(millis, Ordering::SeqCst);
}

pub(crate) fn within() -> Duration {
    match WITHIN_MILLIS.load(Ordering::SeqCst) {
        0 => ANSWER_WITHIN,
        millis => Duration::from_millis(millis),
    }
}

/// Marks a call of a stream whose answers are due at once, such as a file's read: each of its answers, and its end,
/// within the bound from when the caller asks for it. A stream that is not marked waits by design.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DueAtOnce;

/// The calls of one answer that answer when something is done, however long that takes.
pub const WAITS: [&str; 5] = [
    "/virtax.control.access.Access/Paired",
    "/virtax.control.certificate.Certificate/Ready",
    "/virtax.control.disk.Disk/Ready",
    "/virtax.control.host.Host/Ready",
    "/virtax.control.point.Point/Ready",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bound {
    /// It waits by design.
    None,
    /// One answer, whole within the bound from the call.
    Whole,
    /// One answer to many pieces, whole within the bound from the last piece sent.
    FromLastSent,
    /// Many answers, each and the end within the bound from when it is asked for.
    Each,
    /// Both ways: its headers within the bound from its first message.
    Headers,
}

impl Bound {
    pub(crate) fn of(request: &Request<Body>) -> Self {
        let path = request.uri().path();
        let Some((many_sent, many_answered)) = crate::shape::streaming(path) else {
            return Self::None;
        };
        match (many_sent, many_answered) {
            (false, false) if WAITS.contains(&path) => Self::None,
            (false, false) => Self::Whole,
            (true, false) => Self::FromLastSent,
            (false, true) if request.extensions().get::<DueAtOnce>().is_some() => Self::Each,
            (false, true) => Self::None,
            (true, true) => Self::Headers,
        }
    }
}

/// When the call began and when it sent its first and its last piece.
#[derive(Clone, Copy)]
struct Sent {
    began: Instant,
    first: Option<Instant>,
    last: Option<Instant>,
}

struct Clock {
    bound: Bound,
    within: Duration,
    sent: watch::Sender<Sent>,
}

impl Clock {
    /// When the answer, or for [`Bound::Headers`] its headers, is due; none while it is not due yet.
    fn due(&self) -> Option<Instant> {
        let sent = *self.sent.borrow();
        let from = match self.bound {
            Bound::None => return None,
            Bound::Whole | Bound::Each => sent.began,
            Bound::FromLastSent => sent.last.unwrap_or(sent.began),
            Bound::Headers => sent.first?,
        };
        Some(from + self.within)
    }
}

/// A request's body, which says when its pieces are sent.
struct Told {
    inner: Body,
    sent: watch::Sender<Sent>,
}

impl HttpBody for Told {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let polled = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(Some(Ok(_)) | None) = &polled {
            let now = Instant::now();
            self.sent.send_modify(|sent| {
                sent.first.get_or_insert(now);
                sent.last = Some(now);
            });
        }
        polled
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

fn lost(silent: &str, within: Duration) -> Status {
    Status::unavailable(format!(
        "{silent} did not answer within {} s, so the call is taken as its connection lost and given up",
        within.as_secs_f64()
    ))
}

/// A status as a server's trailers say it: its code, and its message written as gRPC writes one, each byte outside
/// printable ASCII and every percent sign as a percent sign and two hex digits.
fn trailers(status: &Status) -> Option<HeaderMap> {
    let mut message = String::new();
    for byte in status.message().bytes() {
        if (0x20..0x7f).contains(&byte) && byte != b'%' {
            message.push(char::from(byte));
        } else {
            let _ = write!(message, "%{byte:02X}");
        }
    }
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from(i32::from(status.code())));
    trailers.insert("grpc-message", HeaderValue::from_str(&message).ok()?);
    Some(trailers)
}

/// The call, sent by `send`, given up as its connection lost once its bound has passed with no answer.
pub(crate) async fn answered<F>(
    bound: Bound,
    silent: &str,
    request: Request<Body>,
    send: impl FnOnce(Request<Body>) -> F,
) -> Result<Response<Body>, StdError>
where
    F: Future<Output = Result<Response<Body>, StdError>>,
{
    if bound == Bound::None {
        return send(request).await;
    }
    let (sent, mut told) = watch::channel(Sent {
        began: Instant::now(),
        first: None,
        last: None,
    });
    let clock = Clock {
        bound,
        within: within(),
        sent,
    };
    let request = request.map(|inner| {
        Body::new(Told {
            inner,
            sent: clock.sent.clone(),
        })
    });
    let sending = send(request);
    tokio::pin!(sending);
    let response = loop {
        let due = clock.due();
        tokio::select! {
            response = &mut sending => break response?,
            _ = told.changed(), if due.is_none() => {}
            () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                if clock.due().is_some_and(|due| due <= Instant::now()) {
                    return Err(Box::new(lost(silent, clock.within)));
                }
            }
        }
    };
    Ok(match bound {
        Bound::None | Bound::Headers => response,
        Bound::Whole | Bound::FromLastSent | Bound::Each => response.map(|inner| {
            Body::new(Bounded {
                inner,
                clock,
                silent: silent.to_owned(),
                asked: None,
                sleep: None,
                over: false,
            })
        }),
    })
}

/// An answer's body, given up as its connection lost once its bound has passed with nothing more of it.
struct Bounded {
    inner: Body,
    clock: Clock,
    silent: String,
    /// For [`Bound::Each`]: when the caller asked for what it has not yet been given.
    asked: Option<Instant>,
    sleep: Option<Pin<Box<Sleep>>>,
    over: bool,
}

impl Bounded {
    fn due(&mut self) -> Option<Instant> {
        if self.clock.bound == Bound::Each {
            return Some(*self.asked.get_or_insert_with(Instant::now) + self.clock.within);
        }
        self.clock.due()
    }
}

impl HttpBody for Bounded {
    type Data = Bytes;
    type Error = Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.over {
            return Poll::Ready(None);
        }
        if let Poll::Ready(polled) = Pin::new(&mut self.inner).poll_frame(cx) {
            self.asked = None;
            return Poll::Ready(polled);
        }
        let Some(due) = self.due() else {
            return Poll::Pending;
        };
        match &mut self.sleep {
            Some(sleep) => sleep.as_mut().reset(due),
            None => self.sleep = Some(Box::pin(tokio::time::sleep_until(due))),
        }
        let Some(sleep) = self.sleep.as_mut() else {
            return Poll::Pending;
        };
        if sleep.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        self.over = true;
        // Ended as a server ends a call it fails, with the status in its trailers: the call fails once, with it.
        let status = lost(&self.silent, self.clock.within);
        Poll::Ready(Some(match trailers(&status) {
            Some(trailers) => Ok(Frame::trailers(trailers)),
            None => Err(status),
        }))
    }

    fn is_end_stream(&self) -> bool {
        self.over || self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_that_wait_by_design_are_the_ones_of_one_answer_that_answer_once_something_is_done()
    {
        for path in WAITS {
            assert_eq!(
                crate::shape::streaming(path),
                Some((false, false)),
                "{path} is a call of one answer"
            );
        }
        let readies: Vec<String> = crate::shape::methods()
            .filter(|(path, many_sent, many_answered)| {
                !many_sent
                    && !many_answered
                    && (path.ends_with("/Ready") || path.ends_with("/Paired"))
            })
            .map(|(path, ..)| path)
            .collect();
        assert_eq!(readies, WAITS.map(str::to_owned));
    }

    #[test]
    fn a_status_is_said_in_trailers_as_a_server_says_it() {
        let said = trailers(&Status::unavailable("50% in 0.4 s, é")).expect("trailers");
        assert_eq!(said["grpc-status"], "14");
        assert_eq!(said["grpc-message"], "50%25 in 0.4 s, %C3%A9");
    }
}
