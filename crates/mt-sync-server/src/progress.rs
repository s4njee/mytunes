//! Live progress of the sync in flight, for the desktop's sync view. It mirrors
//! what the phone's sync screen shows (ADR-0035), measured from the server's
//! side: the plan gives the totals, streamed file bytes move the counters, and
//! the phone's progress and commit calls mark albums and completion.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde::Serialize;
use tokio::io::{AsyncRead, ReadBuf};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};
use uuid::Uuid;

use crate::routes::AppState;

/// Where the sync is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncStage {
    /// The phone has started a session; the plan isn't known yet.
    Preparing,
    /// Files are being copied.
    Copying,
    /// The phone committed the sync.
    Complete,
    /// The desktop owner ended the session.
    Disconnected,
    /// The phone ended the session without completing it.
    Stopped,
}

/// A snapshot of the running (or last) sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncProgress {
    /// The syncing phone.
    pub device_id: Uuid,
    /// Its name, as shown in Devices.
    pub device_name: String,
    /// Where the sync is.
    pub stage: SyncStage,
    /// Files fully sent.
    pub files_done: u64,
    /// Files in the plan.
    pub files_total: u64,
    /// Bytes sent so far (capped at the total).
    pub bytes_done: u64,
    /// Bytes in the plan.
    pub bytes_total: u64,
    /// Albums the phone has published (ready to play).
    pub albums_done: u64,
    /// Albums in the plan.
    pub albums_total: u64,
    /// Tracks the plan removes from the phone.
    pub removed: u64,
    /// Title of the track being sent.
    pub current_title: Option<String>,
    /// Its artist.
    pub current_artist: Option<String>,
    /// Unix milliseconds of the last change; a copying sync that stops
    /// changing has lost its phone.
    pub updated_ms: i64,
}

impl SyncProgress {
    pub(crate) fn preparing(device_id: Uuid, device_name: String, now_ms: i64) -> Self {
        Self {
            device_id,
            device_name,
            stage: SyncStage::Preparing,
            files_done: 0,
            files_total: 0,
            bytes_done: 0,
            bytes_total: 0,
            albums_done: 0,
            albums_total: 0,
            removed: 0,
            current_title: None,
            current_artist: None,
            updated_ms: now_ms,
        }
    }
}

/// Counts the bytes of one file response into the device's progress, in
/// steps of [`STEP`] so the desktop isn't woken for every chunk.
pub(crate) struct CountingReader<R> {
    inner: R,
    state: Arc<AppState>,
    device: Uuid,
    session: String,
    cancelled: Pin<Box<WaitForCancellationFutureOwned>>,
    length: u64,
    read: u64,
    unreported: u64,
}

const STEP: u64 = 1 << 20;

impl<R> CountingReader<R> {
    pub(crate) fn new(
        inner: R,
        state: Arc<AppState>,
        device: Uuid,
        session: String,
        cancel: CancellationToken,
        length: u64,
    ) -> Self {
        Self {
            inner,
            state,
            device,
            session,
            cancelled: Box::pin(cancel.cancelled_owned()),
            length,
            read: 0,
            unreported: 0,
        }
    }

    fn report(&mut self, finished: bool) {
        let bytes = std::mem::take(&mut self.unreported);
        self.state.record_bytes(self.device, &self.session, |p| {
            p.bytes_done = p.bytes_done.saturating_add(bytes).min(p.bytes_total);
            if finished {
                p.files_done = (p.files_done + 1).min(p.files_total);
            }
        });
    }
}

impl<R: AsyncRead + Unpin> AsyncRead for CountingReader<R> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "sync session ended",
            )));
        }
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = poll {
            let n = (buf.filled().len() - before) as u64;
            self.read += n;
            self.unreported += n;
            // EOF after the whole requested range: the file went out in full.
            let finished = n == 0 && self.read == self.length;
            if finished || self.unreported >= STEP || (n == 0 && self.unreported > 0) {
                self.report(finished);
                // Count a file once even if the stream is polled after EOF.
                if finished {
                    self.length = u64::MAX;
                }
            }
        }
        poll
    }
}
