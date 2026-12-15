//! Length-prefixed binary `postcard` framing over QUIC streams + datagram helpers.
//!
//! Uses bounded incremental reads (`read_exact_incremental`) so an untrusted 4-byte length header
//! can never force multi-megabyte upfront heap allocations before payload bytes actually arrive.

use crate::NetError;
use bytes::Bytes;
use iroh::endpoint::{Connection, RecvStream, SendStream};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub const MAX_HELLO_FRAME_BYTES: usize = 4 * 1024;
const MAX_STREAM_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_BULK_FRAME_BYTES: usize = 64 * 1024 * 1024;
const BULK_WRITE_SLICE: usize = 16 * 1024;
const INCREMENTAL_READ_CHUNK: usize = 64 * 1024;

async fn read_exact_incremental(
    stream: &mut RecvStream,
    total_len: usize,
) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::with_capacity(total_len.min(INCREMENTAL_READ_CHUNK));
    let mut scratch = [0u8; 16 * 1024];
    while out.len() < total_len {
        let want = (total_len - out.len()).min(scratch.len());
        let got = stream
            .read(&mut scratch[..want])
            .await
            .map_err(|e| NetError::Connect(e.to_string()))?;
        let Some(n) = got else {
            return Err(NetError::Connect("unexpected EOF reading frame".into()));
        };
        if n == 0 {
            return Err(NetError::Connect("unexpected 0-byte read on stream".into()));
        }
        out.extend_from_slice(&scratch[..n]);
    }
    Ok(out)
}

pub async fn write_frame<T: Serialize>(stream: &mut SendStream, msg: &T) -> Result<(), NetError> {
    let payload = postcard::to_stdvec(msg).map_err(|e| NetError::Codec(e.to_string()))?;
    if payload.len() > MAX_STREAM_FRAME_BYTES {
        return Err(NetError::Codec(format!(
            "frame too large ({} bytes)",
            payload.len()
        )));
    }
    let len_bytes = (payload.len() as u32).to_le_bytes();
    stream
        .write_all(&len_bytes)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    stream
        .write_all(&payload)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    Ok(())
}

/// Send a bulk payload on a dedicated low-priority QUIC unidirectional stream (`priority = -100`),
/// writing in 16 KiB slices so live control streams (`priority = +100`) and datagrams are never blocked.
pub async fn send_bulk_uni<T: Serialize>(conn: &Connection, msg: &T) -> Result<(), NetError> {
    let payload = postcard::to_stdvec(msg).map_err(|e| NetError::Codec(e.to_string()))?;
    if payload.len() > MAX_BULK_FRAME_BYTES {
        return Err(NetError::Codec(format!(
            "bulk payload too large ({} bytes)",
            payload.len()
        )));
    }
    let mut send = conn
        .open_uni()
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    let _ = send.set_priority(-100);
    let len_bytes = (payload.len() as u32).to_le_bytes();
    send.write_all(&len_bytes)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    for chunk in payload.chunks(BULK_WRITE_SLICE) {
        send.write_all(chunk)
            .await
            .map_err(|e| NetError::Connect(e.to_string()))?;
        tokio::task::yield_now().await;
    }
    send.finish()
        .map_err(|e| NetError::Connect(e.to_string()))?;
    Ok(())
}

pub async fn read_bulk_uni<T: DeserializeOwned>(mut recv: RecvStream) -> Result<T, NetError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_BULK_FRAME_BYTES {
        return Err(NetError::Codec(format!(
            "incoming bulk frame too large ({len} B)"
        )));
    }
    let buf = read_exact_incremental(&mut recv, len).await?;
    postcard::from_bytes(&buf).map_err(|e| NetError::Codec(e.to_string()))
}

/// Pre-authentication handshake reader capped strictly at `MAX_HELLO_FRAME_BYTES` (4 KiB).
pub async fn read_hello_frame<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<T, NetError> {
    read_frame_bounded(stream, MAX_HELLO_FRAME_BYTES).await
}

pub async fn read_frame<T: DeserializeOwned>(stream: &mut RecvStream) -> Result<T, NetError> {
    read_frame_bounded(stream, MAX_STREAM_FRAME_BYTES).await
}

async fn read_frame_bounded<T: DeserializeOwned>(
    stream: &mut RecvStream,
    max_bytes: usize,
) -> Result<T, NetError> {
    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| NetError::Connect(e.to_string()))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > max_bytes {
        return Err(NetError::Codec(format!(
            "incoming frame too large ({len} B > max {max_bytes} B)"
        )));
    }
    let buf = read_exact_incremental(stream, len).await?;
    postcard::from_bytes(&buf).map_err(|e| NetError::Codec(e.to_string()))
}

pub fn send_datagram_msg<T: Serialize>(conn: &Connection, msg: &T) -> Result<(), NetError> {
    let payload = postcard::to_stdvec(msg).map_err(|e| NetError::Codec(e.to_string()))?;
    if let Some(max) = conn.max_datagram_size()
        && payload.len() > max
    {
        return Err(NetError::Codec(format!(
            "datagram payload ({}) exceeds path max ({max})",
            payload.len()
        )));
    }
    conn.send_datagram(Bytes::from(payload))
        .map_err(|e| NetError::Connect(e.to_string()))
}

pub fn decode_datagram_msg<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, NetError> {
    postcard::from_bytes(bytes).map_err(|e| NetError::Codec(e.to_string()))
}
