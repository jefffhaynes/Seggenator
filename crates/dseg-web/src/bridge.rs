//! Bridges one WebSocket to a newline-delimited JSON-RPC stream.
//!
//! Each WebSocket message goes onto the stream followed by a newline, and each line that
//! comes back goes to the socket as one text message. The stream is either an in-memory
//! pipe to `dseg_api::rpc::serve_connection` running in this process, or a connection of the
//! socket's own to a debug server elsewhere.

use std::sync::Arc;

use axum::extract::ws::{CloseFrame, Message, WebSocket, close_code};
use dseg_api::Api;
use dseg_api::client::ClientInfo;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::Connector;

/// Size of each direction of the in-memory pipe.
const PIPE_BYTES: usize = 1 << 20;

/// Serves the socket from an API in this process, as the client `client`.
pub(crate) async fn run_local(socket: WebSocket, api: Arc<dyn Api>, client: ClientInfo) {
    let (ours, theirs) = tokio::io::duplex(PIPE_BYTES);
    let (their_read, their_write) = tokio::io::split(theirs);
    let server = tokio::spawn(dseg_api::rpc::serve_connection(
        api,
        their_read,
        their_write,
        client,
    ));
    let (our_read, our_write) = tokio::io::split(ours);
    relay(socket, our_read, our_write).await;
    // Calls still waiting (long polls) finish on their own; their answers have nowhere to go.
    server.abort();
}

/// Serves the socket over a connection of its own to a debug server elsewhere. The server
/// sees the socket as one client, and notices it leave when the connection closes.
pub(crate) async fn run_remote(mut socket: WebSocket, connect: Connector) {
    match (connect.0)().await {
        Ok((reader, writer)) => relay(socket, reader, writer).await,
        Err(e) => {
            tracing::warn!("cannot reach the debug server: {e}");
            // Close reasons are limited to 123 bytes.
            let mut reason = format!("cannot reach the debug server: {e}");
            while reason.len() > 123 {
                reason.pop();
            }
            let _ = socket
                .send(Message::Close(Some(CloseFrame {
                    code: close_code::AGAIN,
                    reason: reason.into(),
                })))
                .await;
        }
    }
}

async fn relay<R, W>(mut socket: WebSocket, reader: R, mut writer: W)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = BufReader::new(reader).lines();
    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let bytes = match incoming {
                    Some(Ok(Message::Text(text))) => text.as_str().as_bytes().to_vec(),
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                };
                // A message is one line on the stream, so a newline inside one would split
                // it. Outside strings a newline is only whitespace, and inside strings JSON
                // escapes it, so turning raw newlines into spaces keeps the meaning.
                let bytes: Vec<u8> = bytes
                    .into_iter()
                    .map(|b| if b == b'\n' || b == b'\r' { b' ' } else { b })
                    .collect();
                if writer.write_all(&bytes).await.is_err()
                    || writer.write_all(b"\n").await.is_err()
                    || writer.flush().await.is_err()
                {
                    break;
                }
            }
            outgoing = lines.next_line() => {
                match outgoing {
                    Ok(Some(line)) => {
                        if socket.send(Message::Text(line.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
        }
    }
    let _ = writer.shutdown().await;
}
