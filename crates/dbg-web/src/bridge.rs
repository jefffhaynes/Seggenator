//! Bridges one WebSocket to the JSON-RPC connection loop of `dbg_api::rpc`.
//!
//! The JSON-RPC loop reads and writes newline-delimited messages on a byte stream. Here
//! that stream is an in-memory pipe: each WebSocket message goes into the pipe followed by a
//! newline, and each line that comes out goes back as one WebSocket text message.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use dbg_api::Api;
use dbg_api::client::ClientInfo;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Size of each direction of the in-memory pipe.
const PIPE_BYTES: usize = 1 << 20;

pub(crate) async fn run(mut socket: WebSocket, api: Arc<dyn Api>, client: ClientInfo) {
    let (ours, theirs) = tokio::io::duplex(PIPE_BYTES);
    let (their_read, their_write) = tokio::io::split(theirs);
    let server = tokio::spawn(dbg_api::rpc::serve_connection(
        api,
        their_read,
        their_write,
        client,
    ));
    let (our_read, mut our_write) = tokio::io::split(ours);
    let mut lines = BufReader::new(our_read).lines();

    loop {
        tokio::select! {
            incoming = socket.recv() => {
                let bytes = match incoming {
                    Some(Ok(Message::Text(text))) => text.as_str().as_bytes().to_vec(),
                    Some(Ok(Message::Binary(bytes))) => bytes.to_vec(),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                };
                // A message is one line on the pipe, so a newline inside one would split it.
                // Outside strings a newline is only whitespace, and inside strings JSON
                // escapes it, so turning raw newlines into spaces keeps the meaning.
                let bytes: Vec<u8> = bytes
                    .into_iter()
                    .map(|b| if b == b'\n' || b == b'\r' { b' ' } else { b })
                    .collect();
                if our_write.write_all(&bytes).await.is_err()
                    || our_write.write_all(b"\n").await.is_err()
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
    // Calls still waiting (long polls) finish on their own; their answers have nowhere to go.
    server.abort();
}
