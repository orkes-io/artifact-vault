//! Body stream that detects a transfer which delivered its last byte.
//!
//! `on_complete` fires exactly once when the response's final byte has been
//! handed to the connection: either the inner stream ends with `sent ==
//! expect_len`, or (hyper may stop polling once Content-Length is satisfied)
//! the stream is dropped with `sent == expect_len`. Short or long inner streams
//! yield an io error so the connection aborts and no short 200 is ever seen.

use bytes::Bytes;
use futures::stream::BoxStream;
use futures::Stream;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

pub struct CompletionStream {
    inner: BoxStream<'static, Result<Bytes, io::Error>>,
    expect_len: u64,
    sent: u64,
    on_complete: Option<Box<dyn FnOnce() + Send + 'static>>,
    finished: bool,
    failed: bool,
}

impl CompletionStream {
    pub fn new(
        inner: BoxStream<'static, Result<Bytes, io::Error>>,
        expect_len: u64,
        on_complete: impl FnOnce() + Send + 'static,
    ) -> Self {
        CompletionStream {
            inner,
            expect_len,
            sent: 0,
            on_complete: Some(Box::new(on_complete)),
            finished: false,
            failed: false,
        }
    }

    fn fire(&mut self) {
        if self.failed {
            return;
        }
        if let Some(f) = self.on_complete.take() {
            f();
        }
    }

    fn fail(&mut self, kind: io::ErrorKind, msg: &'static str) -> Poll<Option<Result<Bytes, io::Error>>> {
        self.failed = true;
        self.finished = true;
        self.on_complete = None;
        Poll::Ready(Some(Err(io::Error::new(kind, msg))))
    }
}

impl Stream for CompletionStream {
    type Item = Result<Bytes, io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.finished {
            return Poll::Ready(None);
        }
        match this.inner.as_mut().poll_next(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(Ok(chunk))) => {
                this.sent = this.sent.saturating_add(chunk.len() as u64);
                if this.sent > this.expect_len {
                    return this.fail(io::ErrorKind::InvalidData, "object longer than expected");
                }
                Poll::Ready(Some(Ok(chunk)))
            }
            Poll::Ready(Some(Err(e))) => {
                this.failed = true;
                this.finished = true;
                this.on_complete = None;
                Poll::Ready(Some(Err(e)))
            }
            Poll::Ready(None) => {
                if this.sent == this.expect_len {
                    this.finished = true;
                    this.fire();
                    Poll::Ready(None)
                } else {
                    this.fail(io::ErrorKind::UnexpectedEof, "object shorter than expected")
                }
            }
        }
    }
}

impl Drop for CompletionStream {
    fn drop(&mut self) {
        if !self.failed && self.sent == self.expect_len {
            self.fire();
        }
    }
}
