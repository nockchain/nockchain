use std::collections::TryReserveError;
use std::convert::Infallible;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cbor4ii_transport::core::error::DecodeError;
use futures::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use libp2p::swarm::ConnectionId;
use libp2p::{request_response, PeerId, StreamProtocol};
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};

use super::TransportResponse;
use crate::messages::{NockchainRequest, NockchainResponse};

/// Sender-attributed inbound `read_request` failure reported directly from the
/// codec (because `libp2p-request-response` 0.30 drops `read_request` errors
/// before emitting `Event::InboundFailure`).
/// Uses a static reason string so the bounded channel never retains attacker-sized heap data.
#[derive(Debug, Clone, Copy)]
pub(crate) struct InboundReadFailure {
    pub(crate) peer: PeerId,
    pub(crate) connection_id: ConnectionId,
    pub(crate) kind: io::ErrorKind,
    pub(crate) reason: &'static str,
}

const MAX_CUSTOM_DECODE_ERROR_BYTES: usize = 256;

fn classify_sender_inbound_read_abuse(io_err: &io::Error) -> Option<&'static str> {
    match io_err.kind() {
        io::ErrorKind::TimedOut => {
            let msg = io_err.to_string();
            if msg.contains("codec receive chunk idle timeout exceeded") {
                Some("codec receive chunk idle timeout exceeded")
            } else if msg.contains("codec read deadline exceeded") {
                Some("codec read deadline exceeded")
            } else {
                None
            }
        }
        io::ErrorKind::InvalidData => Some("invalid CBOR payload"),
        io::ErrorKind::UnexpectedEof => Some("truncated inbound stream"),
        io::ErrorKind::Unsupported => Some("unsupported CBOR payload"),
        _ => None,
    }
}

const SMALL_READ_THRESHOLD_BYTES: usize = 64 * 1024;
const SMALL_INBOUND_READ_SLOTS: usize = 512;
const SMALL_OUTBOUND_READ_SLOTS: usize = 512;
const LARGE_INBOUND_READ_SLOTS: usize = 10;
const PER_CONNECTION_LARGE_INBOUND_SLOTS: usize = 2;
const LARGE_OUTBOUND_READ_SLOTS: usize = 12;
const LARGE_INBOUND_UPGRADE_WAITERS: usize = 16;
const LARGE_OUTBOUND_UPGRADE_WAITERS: usize = 32;
const MIN_CHUNK_PROGRESS_BYTES: usize = 16 * 1024;
const INBOUND_REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(15);
const OUTBOUND_RESPONSE_READ_TIMEOUT: Duration = Duration::from_secs(25);
const READ_CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const BUDGET_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

async fn read_bounded_with_budget<T>(
    io: &mut T,
    max_bytes: u64,
    small_slots: &Arc<Semaphore>,
    large_slots: &Arc<Semaphore>,
    large_waiters: &Arc<Semaphore>,
    per_conn_large_slots: Option<&Arc<Semaphore>>,
    read_timeout: Duration,
    first_byte_timeout: Duration,
    idle_timeout: Duration,
) -> io::Result<(
    Vec<u8>,
    Option<OwnedSemaphorePermit>,
    Option<OwnedSemaphorePermit>,
)>
where
    T: AsyncRead + Unpin + Send,
{
    let mut limited = io.take(max_bytes);
    let mut buffer = Vec::new();
    let mut permit: Option<OwnedSemaphorePermit> = None;
    let mut conn_large_permit: Option<OwnedSemaphorePermit> = None;
    let mut holding_large_slot = false;
    let mut progress_window_start: Option<tokio::time::Instant> = None;
    let mut progress_window_bytes: usize = 0;
    let mut chunk = [0u8; 16 * 1024];

    // Wait for the first byte under `first_byte_timeout` before starting the body
    // download deadline (`read_timeout`) so slow responder computation does not
    // starve transferring a full legitimate response body.
    let first_n = tokio::time::timeout(first_byte_timeout, limited.read(&mut chunk))
        .await
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "codec receive chunk idle timeout exceeded",
            )
        })??;
    if first_n == 0 {
        return Ok((buffer, None, None));
    }

    let mut awaiting_local_budget: Option<&'static str> = None;

    let read_fut = async {
        let mut pending_n = Some(first_n);
        loop {
            let n = match pending_n.take() {
                Some(n) => n,
                None => {
                    let chunk_timeout = if let Some(window_start) = progress_window_start {
                        let elapsed =
                            tokio::time::Instant::now().saturating_duration_since(window_start);
                        if elapsed >= idle_timeout {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "codec receive chunk idle timeout exceeded",
                            ));
                        }
                        idle_timeout.saturating_sub(elapsed)
                    } else {
                        idle_timeout
                    };
                    tokio::time::timeout(chunk_timeout, limited.read(&mut chunk))
                        .await
                        .map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "codec receive chunk idle timeout exceeded",
                            )
                        })??
                }
            };
            if n == 0 {
                break;
            }
            let now = tokio::time::Instant::now();
            match progress_window_start {
                None => {
                    progress_window_start = Some(now);
                    progress_window_bytes = n;
                }
                Some(_) => {
                    progress_window_bytes = progress_window_bytes.saturating_add(n);
                }
            }
            if progress_window_bytes >= MIN_CHUNK_PROGRESS_BYTES {
                progress_window_start = Some(now);
                progress_window_bytes = 0;
            }
            let new_len = buffer.len().saturating_add(n);
            if new_len > SMALL_READ_THRESHOLD_BYTES {
                if !holding_large_slot {
                    // Release the small-read slot BEFORE enforcing per-connection and global
                    // large-read budgets so there is never hold-and-wait deadlock and small
                    // slots are never held while waiting or rejected.
                    permit = None;
                    if let Some(conn_slots) = per_conn_large_slots {
                        let conn_permit =
                            Arc::clone(conn_slots).try_acquire_owned().map_err(|_| {
                                io::Error::other("per-connection codec large-read limit exceeded")
                            })?;
                        conn_large_permit = Some(conn_permit);
                    }
                    let _upgrade_waiter =
                        Arc::clone(large_waiters).try_acquire_owned().map_err(|_| {
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "global codec large-read upgrade queue full",
                            )
                        })?;
                    awaiting_local_budget = Some("global codec large-read budget exhausted");
                    let large = tokio::time::timeout(
                        BUDGET_ACQUIRE_TIMEOUT,
                        Arc::clone(large_slots).acquire_owned(),
                    )
                    .await
                    .map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "global codec large-read budget exhausted",
                        )
                    })?
                    .map_err(|_| io::Error::other("codec large-read budget closed"))?;
                    awaiting_local_budget = None;
                    permit = Some(large);
                    holding_large_slot = true;
                    // Reset sender progress window after waiting for local large-slot admission
                    // so local queueing delay is not charged against the peer's throughput window.
                    progress_window_start = Some(tokio::time::Instant::now());
                    progress_window_bytes = 0;
                }
            } else if permit.is_none() {
                awaiting_local_budget = Some("global codec small-read budget exhausted");
                let small = tokio::time::timeout(
                    BUDGET_ACQUIRE_TIMEOUT,
                    Arc::clone(small_slots).acquire_owned(),
                )
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "global codec small-read budget exhausted",
                    )
                })?
                .map_err(|_| io::Error::other("codec small-read budget closed"))?;
                awaiting_local_budget = None;
                permit = Some(small);
                progress_window_start = Some(tokio::time::Instant::now());
                progress_window_bytes = 0;
            }
            buffer.extend_from_slice(&chunk[..n]);
        }
        Ok::<(), io::Error>(())
    };

    tokio::time::timeout(read_timeout, read_fut)
        .await
        .map_err(|_| {
            let msg = awaiting_local_budget.unwrap_or("codec read deadline exceeded");
            io::Error::new(io::ErrorKind::TimedOut, msg)
        })??;

    Ok((buffer, permit, conn_large_permit))
}

enum CodecScope {
    /// Root template stored on `request_response::Behaviour`; each clone allocates
    /// a dedicated per-connection large-inbound semaphore and captures the
    /// `(PeerId, ConnectionId)` context prepared by `CodecReportingRequestResponse`.
    GlobalTemplate {
        next_connection_context: Option<Arc<Mutex<Option<(PeerId, ConnectionId)>>>>,
        failure_tx: Option<mpsc::Sender<InboundReadFailure>>,
    },
    /// Connection/stream scope sharing that connection's large-inbound semaphore
    /// and sender attribution context.
    Connection {
        large_inbound_slots: Arc<Semaphore>,
        peer_context: Option<(PeerId, ConnectionId)>,
        failure_tx: Option<mpsc::Sender<InboundReadFailure>>,
    },
}

/// Uses the pinned transport CBOR semantics, retaining the bounded receive buffer's length.
pub(crate) struct NockchainCodec {
    request_size_maximum: u64,
    response_size_maximum: u64,
    outbound_response_read_timeout: Duration,
    small_inbound_slots: Arc<Semaphore>,
    large_inbound_slots: Arc<Semaphore>,
    large_inbound_waiters: Arc<Semaphore>,
    small_outbound_slots: Arc<Semaphore>,
    large_outbound_slots: Arc<Semaphore>,
    large_outbound_waiters: Arc<Semaphore>,
    scope: CodecScope,
}

impl Clone for NockchainCodec {
    fn clone(&self) -> Self {
        let scope = match &self.scope {
            CodecScope::GlobalTemplate {
                next_connection_context,
                failure_tx,
            } => {
                let peer_context = next_connection_context.as_ref().and_then(|slot| {
                    slot.lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take()
                });
                CodecScope::Connection {
                    large_inbound_slots: Arc::new(Semaphore::new(
                        PER_CONNECTION_LARGE_INBOUND_SLOTS,
                    )),
                    peer_context,
                    failure_tx: failure_tx.clone(),
                }
            }
            CodecScope::Connection {
                large_inbound_slots,
                peer_context,
                failure_tx,
            } => CodecScope::Connection {
                large_inbound_slots: Arc::clone(large_inbound_slots),
                peer_context: *peer_context,
                failure_tx: failure_tx.clone(),
            },
        };
        Self {
            request_size_maximum: self.request_size_maximum,
            response_size_maximum: self.response_size_maximum,
            outbound_response_read_timeout: self.outbound_response_read_timeout,
            small_inbound_slots: Arc::clone(&self.small_inbound_slots),
            large_inbound_slots: Arc::clone(&self.large_inbound_slots),
            large_inbound_waiters: Arc::clone(&self.large_inbound_waiters),
            small_outbound_slots: Arc::clone(&self.small_outbound_slots),
            large_outbound_slots: Arc::clone(&self.large_outbound_slots),
            large_outbound_waiters: Arc::clone(&self.large_outbound_waiters),
            scope,
        }
    }
}

impl Default for NockchainCodec {
    fn default() -> Self {
        Self {
            request_size_maximum: 1024 * 1024,
            response_size_maximum: 10 * 1024 * 1024,
            outbound_response_read_timeout: OUTBOUND_RESPONSE_READ_TIMEOUT,
            small_inbound_slots: Arc::new(Semaphore::new(SMALL_INBOUND_READ_SLOTS)),
            large_inbound_slots: Arc::new(Semaphore::new(LARGE_INBOUND_READ_SLOTS)),
            large_inbound_waiters: Arc::new(Semaphore::new(LARGE_INBOUND_UPGRADE_WAITERS)),
            small_outbound_slots: Arc::new(Semaphore::new(SMALL_OUTBOUND_READ_SLOTS)),
            large_outbound_slots: Arc::new(Semaphore::new(LARGE_OUTBOUND_READ_SLOTS)),
            large_outbound_waiters: Arc::new(Semaphore::new(LARGE_OUTBOUND_UPGRADE_WAITERS)),
            scope: CodecScope::GlobalTemplate {
                next_connection_context: None,
                failure_tx: None,
            },
        }
    }
}

impl NockchainCodec {
    pub(crate) fn set_request_size_maximum(mut self, maximum: u64) -> Self {
        self.request_size_maximum = maximum;
        self
    }

    pub(crate) fn set_response_size_maximum(mut self, maximum: u64) -> Self {
        self.response_size_maximum = maximum;
        self
    }

    pub(crate) fn set_outbound_response_read_timeout(mut self, timeout: Duration) -> Self {
        self.outbound_response_read_timeout = timeout.max(OUTBOUND_RESPONSE_READ_TIMEOUT);
        self
    }

    pub(crate) fn with_inbound_failure_reporter(
        mut self,
        next_connection_context: Arc<Mutex<Option<(PeerId, ConnectionId)>>>,
        failure_tx: mpsc::Sender<InboundReadFailure>,
    ) -> Self {
        self.scope = CodecScope::GlobalTemplate {
            next_connection_context: Some(next_connection_context),
            failure_tx: Some(failure_tx),
        };
        self
    }
}

impl request_response::Codec for NockchainCodec {
    type Protocol = StreamProtocol;
    type Request = NockchainRequest;
    type Response = TransportResponse;

    async fn read_request<T>(&mut self, _: &Self::Protocol, io: &mut T) -> io::Result<Self::Request>
    where
        T: AsyncRead + Unpin + Send,
    {
        let per_conn_large_slots = match &self.scope {
            CodecScope::GlobalTemplate { .. } => None,
            CodecScope::Connection {
                large_inbound_slots,
                ..
            } => Some(large_inbound_slots),
        };
        let result = async {
            let (buffer, _permit, _conn_permit) = read_bounded_with_budget(
                io, self.request_size_maximum, &self.small_inbound_slots,
                &self.large_inbound_slots, &self.large_inbound_waiters, per_conn_large_slots,
                INBOUND_REQUEST_READ_TIMEOUT, READ_CHUNK_IDLE_TIMEOUT, READ_CHUNK_IDLE_TIMEOUT,
            )
            .await?;
            cbor4ii_transport::serde::from_slice(buffer.as_slice()).map_err(decode_into_io_error)
        }
        .await;
        if let Err(err) = &result {
            if let Some(reason) = classify_sender_inbound_read_abuse(err) {
                if let CodecScope::Connection {
                    peer_context: Some((peer, connection_id)),
                    failure_tx: Some(tx),
                    ..
                } = &self.scope
                {
                    let _ = tx.try_send(InboundReadFailure {
                        peer: *peer,
                        connection_id: *connection_id,
                        kind: err.kind(),
                        reason,
                    });
                }
            }
        }
        result
    }

    async fn read_response<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
    ) -> io::Result<Self::Response>
    where
        T: AsyncRead + Unpin + Send,
    {
        // Preserve take(max): do not probe or drain bytes beyond the existing read cap.
        // Allow full response deadline before the first byte arrives (no buffer/permit is held
        // while the remote responder processes peeks/CBOR), then apply per-chunk idle timeout.
        let (buffer, _permit, _conn_permit) = read_bounded_with_budget(
            io, self.response_size_maximum, &self.small_outbound_slots, &self.large_outbound_slots,
            &self.large_outbound_waiters, None, self.outbound_response_read_timeout,
            self.outbound_response_read_timeout, READ_CHUNK_IDLE_TIMEOUT,
        )
        .await?;
        let message: NockchainResponse = cbor4ii_transport::serde::from_slice(buffer.as_slice())
            .map_err(decode_into_io_error)?;
        Ok(TransportResponse {
            message,
            received_bytes: Some(buffer.len()),
        })
    }

    async fn write_request<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
        request: Self::Request,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        let data =
            cbor4ii_transport::serde::to_vec(Vec::new(), &request).map_err(encode_into_io_error)?;
        io.write_all(data.as_ref()).await?;
        Ok(())
    }

    async fn write_response<T>(
        &mut self,
        _: &Self::Protocol,
        io: &mut T,
        response: Self::Response,
    ) -> io::Result<()>
    where
        T: AsyncWrite + Unpin + Send,
    {
        let data = cbor4ii_transport::serde::to_vec(Vec::new(), &response.message)
            .map_err(encode_into_io_error)?;
        io.write_all(data.as_ref()).await?;
        Ok(())
    }
}

fn decode_into_io_error(error: cbor4ii_transport::serde::DecodeError<Infallible>) -> io::Error {
    match error {
        cbor4ii_transport::serde::DecodeError::Core(DecodeError::Read(error)) => {
            io::Error::other(error)
        }
        cbor4ii_transport::serde::DecodeError::Core(error @ DecodeError::Unsupported { .. }) => {
            io::Error::new(io::ErrorKind::Unsupported, error)
        }
        cbor4ii_transport::serde::DecodeError::Core(error @ DecodeError::Eof { .. }) => {
            io::Error::new(io::ErrorKind::UnexpectedEof, error)
        }
        cbor4ii_transport::serde::DecodeError::Core(error) => {
            io::Error::new(io::ErrorKind::InvalidData, error)
        }
        cbor4ii_transport::serde::DecodeError::Custom(error) => {
            let raw = error.to_string();
            let bounded = if raw.len() > MAX_CUSTOM_DECODE_ERROR_BYTES {
                let mut end = MAX_CUSTOM_DECODE_ERROR_BYTES;
                while end > 0 && !raw.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}...(truncated)", &raw[..end])
            } else {
                raw
            };
            io::Error::new(io::ErrorKind::InvalidData, bounded)
        }
    }
}

fn encode_into_io_error(
    error: cbor4ii_transport::serde::EncodeError<TryReserveError>,
) -> io::Error {
    io::Error::other(error)
}

#[cfg(test)]
mod tests {
    use futures::io::Cursor;
    use libp2p::request_response::Codec;

    use super::*;

    fn protocol() -> StreamProtocol {
        StreamProtocol::new("/codec-test")
    }

    #[tokio::test]
    async fn response_read_counts_alternate_encoding_unknown_fields_and_padding() {
        // {"Ack": {"acked": true, "extra": 0}}, with an overlong inner map length.
        let mut bytes = b"\xa1\x63Ack\xb8\x02\x65acked\xf5\x65extra\x00".to_vec();
        bytes.extend_from_slice(&[0xff, 0x00, 0x00]);
        let expected_len = bytes.len();
        let stock_response = libp2p::request_response::cbor::codec::Codec::<
            NockchainRequest,
            NockchainResponse,
        >::default()
        .read_response(&protocol(), &mut Cursor::new(bytes.as_slice()))
        .await
        .expect("fixture must be accepted by the pinned stock codec");
        assert_eq!(stock_response, NockchainResponse::Ack { acked: true });
        let response = NockchainCodec::default()
            .read_response(&protocol(), &mut Cursor::new(bytes))
            .await
            .expect("custom codec must accept stock fixture");
        assert_eq!(response.message, NockchainResponse::Ack { acked: true });
        assert_eq!(response.received_bytes, Some(expected_len));
    }

    #[tokio::test]
    async fn response_read_cap_accepts_complete_prefix_but_rejects_truncated_value() {
        let message = NockchainResponse::Ack { acked: true };
        let canonical = cbor4ii_transport::serde::to_vec(Vec::new(), &message)
            .expect("canonical CBOR encoding must succeed");
        let mut codec = NockchainCodec::default().set_response_size_maximum(canonical.len() as u64);
        let mut exact = Cursor::new(canonical.clone());
        assert_eq!(
            codec
                .read_response(&protocol(), &mut exact)
                .await
                .expect("exact-sized response must decode")
                .received_bytes,
            Some(canonical.len())
        );

        let cap = canonical.len() + 2;
        let mut padded = canonical.clone();
        padded.resize(cap + 8, 0xff);
        let mut stream = Cursor::new(padded);
        let response = NockchainCodec::default()
            .set_response_size_maximum(cap as u64)
            .read_response(&protocol(), &mut stream)
            .await
            .expect("complete prefix within cap must decode");
        assert_eq!(response.message, message);
        assert_eq!(response.received_bytes, Some(cap));
        assert_eq!(stream.position(), cap as u64);

        let error = NockchainCodec::default()
            .set_response_size_maximum((canonical.len() - 1) as u64)
            .read_response(&protocol(), &mut Cursor::new(canonical))
            .await
            .expect_err("truncated response must fail");
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn response_write_matches_stock_codec_without_metadata() {
        let message = NockchainResponse::Ack { acked: true };
        let mut expected = Cursor::new(Vec::new());
        libp2p::request_response::cbor::codec::Codec::<NockchainRequest, NockchainResponse>::default()
            .write_response(&protocol(), &mut expected, message.clone())
            .await
            .expect("stock codec write must succeed");
        for received_bytes in [None, Some(12345)] {
            let mut actual = Cursor::new(Vec::new());
            NockchainCodec::default()
                .write_response(
                    &protocol(),
                    &mut actual,
                    TransportResponse {
                        message: message.clone(),
                        received_bytes,
                    },
                )
                .await
                .expect("custom codec write must succeed");
            assert_eq!(actual.into_inner(), *expected.get_ref());
        }
    }

    #[tokio::test]
    async fn read_bounded_with_budget_rejects_when_large_budget_exhausted_and_releases_small() {
        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(0));
        let waiters = Arc::new(Semaphore::new(1));
        let payload = vec![0x42u8; SMALL_READ_THRESHOLD_BYTES + 1024];
        let err = read_bounded_with_budget(
            &mut Cursor::new(payload),
            (SMALL_READ_THRESHOLD_BYTES * 4) as u64,
            &small,
            &large,
            &waiters,
            None,
            Duration::from_millis(50),
            Duration::from_millis(50),
            Duration::from_millis(50),
        )
        .await
        .expect_err("large read with zero available large slots must fail");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(
            small.available_permits(),
            1,
            "small slot must be released before awaiting large slot and on error"
        );
        assert_eq!(
            waiters.available_permits(),
            1,
            "upgrade waiter slot must be released on timeout"
        );
    }

    #[tokio::test]
    async fn read_bounded_with_budget_rejects_when_upgrade_waiter_queue_full() {
        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(0));
        let waiters = Arc::new(Semaphore::new(0));
        let payload = vec![0x42u8; SMALL_READ_THRESHOLD_BYTES + 1024];
        let err = read_bounded_with_budget(
            &mut Cursor::new(payload),
            (SMALL_READ_THRESHOLD_BYTES * 4) as u64,
            &small,
            &large,
            &waiters,
            None,
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await
        .expect_err("large upgrade with full waiter queue must fail immediately");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(err.to_string().contains("upgrade queue full"));
        assert_eq!(small.available_permits(), 1);
    }

    #[tokio::test]
    async fn read_bounded_with_budget_releases_small_slot_upon_large_upgrade() {
        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(1));
        let waiters = Arc::new(Semaphore::new(1));
        let per_conn = Arc::new(Semaphore::new(1));
        let payload = vec![0x55u8; SMALL_READ_THRESHOLD_BYTES + 4096];
        let (buf, permit, conn_permit) = read_bounded_with_budget(
            &mut Cursor::new(payload.clone()),
            (SMALL_READ_THRESHOLD_BYTES * 4) as u64,
            &small,
            &large,
            &waiters,
            Some(&per_conn),
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await
        .expect("large read must succeed with one small and one large slot");
        assert_eq!(buf.len(), payload.len());
        assert_eq!(small.available_permits(), 1);
        assert_eq!(waiters.available_permits(), 1);
        assert_eq!(large.available_permits(), 0);
        assert_eq!(per_conn.available_permits(), 0);
        drop(permit);
        drop(conn_permit);
        assert_eq!(large.available_permits(), 1);
        assert_eq!(per_conn.available_permits(), 1);
    }

    #[tokio::test]
    async fn read_bounded_with_budget_enforces_per_connection_large_cap_without_using_global() {
        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(2));
        let waiters = Arc::new(Semaphore::new(2));
        let per_conn = Arc::new(Semaphore::new(0));
        let payload = vec![0x33u8; SMALL_READ_THRESHOLD_BYTES + 1024];
        let err = read_bounded_with_budget(
            &mut Cursor::new(payload),
            (SMALL_READ_THRESHOLD_BYTES * 4) as u64,
            &small,
            &large,
            &waiters,
            Some(&per_conn),
            Duration::from_secs(2),
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .await
        .expect_err("per-connection large cap exhaustion must reject immediately");
        assert!(err.to_string().contains("per-connection codec large-read"));
        assert_eq!(small.available_permits(), 1);
        assert_eq!(large.available_permits(), 2);
        assert_eq!(waiters.available_permits(), 2);
    }

    #[test]
    fn codec_clone_scopes_per_connection_large_inbound_semaphore() {
        let root = NockchainCodec::default();
        let conn_a = root.clone();
        let conn_a_stream = conn_a.clone();
        let conn_b = root.clone();

        let (
            CodecScope::Connection {
                large_inbound_slots: a1,
                ..
            },
            CodecScope::Connection {
                large_inbound_slots: a2,
                ..
            },
            CodecScope::Connection {
                large_inbound_slots: b1,
                ..
            },
        ) = (&conn_a.scope, &conn_a_stream.scope, &conn_b.scope)
        else {
            panic!("clones of global template must carry connection scope");
        };
        assert!(
            Arc::ptr_eq(a1, a2),
            "streams on one connection must share cap"
        );
        assert!(
            !Arc::ptr_eq(a1, b1),
            "distinct connections must have distinct caps"
        );
        assert_eq!(a1.available_permits(), PER_CONNECTION_LARGE_INBOUND_SLOTS);
    }

    #[tokio::test]
    async fn custom_cbor_decode_error_maps_to_invalid_data() {
        for spoofed_variant in [
            "global codec budget exhausted", "global codec large-read upgrade queue full",
            "max sub-stream",
        ] {
            let mut map = std::collections::BTreeMap::new();
            map.insert(spoofed_variant, ());
            let bytes =
                cbor4ii_transport::serde::to_vec(Vec::new(), &map).expect("encode spoofed cbor");
            let err = NockchainCodec::default()
                .read_response(&protocol(), &mut Cursor::new(bytes))
                .await
                .expect_err("unknown variant must fail CBOR decoding");
            assert_eq!(
                err.kind(),
                io::ErrorKind::InvalidData,
                "custom serde decode errors must map to InvalidData for {spoofed_variant}"
            );
        }

        // Large unknown-variant keys must not produce unbounded error strings or channel payloads.
        let oversized_key = "a".repeat(8 * 1024);
        let mut map = std::collections::BTreeMap::new();
        map.insert(oversized_key.as_str(), ());
        let bytes =
            cbor4ii_transport::serde::to_vec(Vec::new(), &map).expect("encode oversized cbor");
        let context = Arc::new(Mutex::new(Some((
            PeerId::random(),
            ConnectionId::new_unchecked(42),
        ))));
        let (tx, mut rx) = mpsc::channel(4);
        let mut conn_codec = NockchainCodec::default()
            .with_inbound_failure_reporter(context, tx)
            .clone();
        let err = conn_codec
            .read_request(&protocol(), &mut Cursor::new(bytes))
            .await
            .expect_err("oversized unknown variant must fail CBOR decoding");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            err.to_string().len() <= MAX_CUSTOM_DECODE_ERROR_BYTES + 32,
            "custom CBOR decode error message must be bounded"
        );
        let reported = rx
            .try_recv()
            .expect("oversized CBOR decode failure must report static InboundReadFailure");
        assert_eq!(reported.kind, io::ErrorKind::InvalidData);
        assert_eq!(reported.reason, "invalid CBOR payload");
    }

    #[tokio::test]
    async fn read_bounded_with_budget_aborts_slow_drip_below_minimum_progress() {
        struct TrickleReader {
            remaining: usize,
            sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
        }

        impl AsyncRead for TrickleReader {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &mut [u8],
            ) -> std::task::Poll<io::Result<usize>> {
                if self.remaining == 0 {
                    return std::task::Poll::Ready(Ok(0));
                }
                if self.sleep.is_none() {
                    self.sleep = Some(Box::pin(tokio::time::sleep(Duration::from_millis(15))));
                }
                if let Some(sleep) = self.sleep.as_mut() {
                    match sleep.as_mut().poll(cx) {
                        std::task::Poll::Pending => return std::task::Poll::Pending,
                        std::task::Poll::Ready(()) => {
                            self.sleep = None;
                        }
                    }
                }
                self.remaining -= 1;
                buf[0] = 0x41;
                std::task::Poll::Ready(Ok(1))
            }
        }

        use std::future::Future;

        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(1));
        let waiters = Arc::new(Semaphore::new(1));
        let mut reader = TrickleReader {
            remaining: 1024,
            sleep: None,
        };
        let err = read_bounded_with_budget(
            &mut reader,
            1024 * 1024,
            &small,
            &large,
            &waiters,
            None,
            Duration::from_secs(5),
            Duration::from_millis(80),
            Duration::from_millis(80),
        )
        .await
        .expect_err("1-byte trickle below minimum progress rate must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(err
            .to_string()
            .contains("codec receive chunk idle timeout exceeded"));
        assert_eq!(small.available_permits(), 1);
    }

    #[tokio::test]
    async fn read_bounded_with_budget_slow_first_byte_does_not_starve_body_download() {
        struct DelayedBodyReader {
            first_byte_sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
            body_chunks_remaining: usize,
            chunk_sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
        }

        impl AsyncRead for DelayedBodyReader {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &mut [u8],
            ) -> std::task::Poll<io::Result<usize>> {
                use std::future::Future;
                if let Some(sleep) = self.first_byte_sleep.as_mut() {
                    match sleep.as_mut().poll(cx) {
                        std::task::Poll::Pending => return std::task::Poll::Pending,
                        std::task::Poll::Ready(()) => {
                            self.first_byte_sleep = None;
                        }
                    }
                }
                if self.body_chunks_remaining == 0 {
                    return std::task::Poll::Ready(Ok(0));
                }
                if self.chunk_sleep.is_none() {
                    self.chunk_sleep =
                        Some(Box::pin(tokio::time::sleep(Duration::from_millis(25))));
                }
                if let Some(sleep) = self.chunk_sleep.as_mut() {
                    match sleep.as_mut().poll(cx) {
                        std::task::Poll::Pending => return std::task::Poll::Pending,
                        std::task::Poll::Ready(()) => {
                            self.chunk_sleep = None;
                        }
                    }
                }
                self.body_chunks_remaining -= 1;
                let n = buf.len().min(16 * 1024);
                buf[..n].fill(0x5a);
                std::task::Poll::Ready(Ok(n))
            }
        }

        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(1));
        let waiters = Arc::new(Semaphore::new(1));
        // First byte waits 80ms; body takes 3 * 25ms = 75ms (total 155ms > read_timeout 120ms).
        // Because first_byte_timeout is separate from read_timeout, the body still succeeds.
        let mut reader = DelayedBodyReader {
            first_byte_sleep: Some(Box::pin(tokio::time::sleep(Duration::from_millis(80)))),
            body_chunks_remaining: 3,
            chunk_sleep: None,
        };
        let (buf, _permit, _conn_permit) = read_bounded_with_budget(
            &mut reader,
            1024 * 1024,
            &small,
            &large,
            &waiters,
            None,
            Duration::from_millis(120),
            Duration::from_millis(120),
            Duration::from_millis(80),
        )
        .await
        .expect("slow first byte must not starve subsequent body download");
        assert_eq!(buf.len(), 3 * 16 * 1024);
    }

    #[test]
    fn outbound_response_read_timeout_honors_operator_config_floor() {
        let codec_short =
            NockchainCodec::default().set_outbound_response_read_timeout(Duration::from_secs(5));
        assert_eq!(
            codec_short.outbound_response_read_timeout,
            OUTBOUND_RESPONSE_READ_TIMEOUT
        );
        let codec_long =
            NockchainCodec::default().set_outbound_response_read_timeout(Duration::from_secs(90));
        assert_eq!(
            codec_long.outbound_response_read_timeout,
            Duration::from_secs(90)
        );
        assert_eq!(
            codec_long.clone().outbound_response_read_timeout,
            Duration::from_secs(90)
        );
    }

    #[tokio::test]
    async fn outer_read_timeout_during_local_large_slot_wait_is_not_classified_as_sender_abuse() {
        let small = Arc::new(Semaphore::new(1));
        let large = Arc::new(Semaphore::new(1));
        let waiters = Arc::new(Semaphore::new(1));
        // Exhaust the sole large-read slot so upgrading past 64 KiB waits locally.
        let _held_large = Arc::clone(&large).acquire_owned().await.expect("large");

        let payload = vec![0x42u8; SMALL_READ_THRESHOLD_BYTES + 1024];
        let mut reader = futures::io::Cursor::new(payload);
        // Outer read_timeout (100ms) fires strictly BEFORE BUDGET_ACQUIRE_TIMEOUT (5s).
        let err = read_bounded_with_budget(
            &mut reader,
            1024 * 1024,
            &small,
            &large,
            &waiters,
            None,
            Duration::from_millis(100),
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await
        .expect_err("outer read_timeout during local large-slot wait must time out");

        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(
            err.to_string()
                .contains("global codec large-read budget exhausted"),
            "expected local backpressure message, got: {err}"
        );
        assert_eq!(
            classify_sender_inbound_read_abuse(&err),
            None,
            "local large-slot backpressure must NOT be classified as sender abuse"
        );
        assert_eq!(small.available_permits(), 1);
    }
}
