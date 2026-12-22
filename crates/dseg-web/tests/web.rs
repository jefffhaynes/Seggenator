//! The app server end to end: the API over a WebSocket, the socket's guards, and the
//! static files.

use std::sync::Arc;

use dseg_api::methods::probe::{ProbeInfo, ProbeList, Probes};
use dseg_api::methods::session::{SessionList, Sessions};
use dseg_api::{Ctx, ProbeHandle, Reply, Router};
use dseg_web::{WebOptions, serve};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

fn api() -> Arc<dyn dseg_api::Api> {
    Arc::new(
        Router::new(())
            .route(|_: (), ctx: Ctx, _: ProbeList| async move {
                Ok(Reply::new(
                    format!("1 probe, asked by {}.", ctx.client.label()),
                    Probes {
                        probes: vec![ProbeInfo {
                            probe: ProbeHandle::new("sim-1"),
                            name: "simulated probe".into(),
                            serial: "sim-1".into(),
                            kind: "sim".into(),
                            firmware: None,
                            vtref_v: Some(3.3),
                            capabilities: vec![],
                            session: None,
                            note: None,
                        }],
                    },
                ))
            })
            .route(|_: (), _: Ctx, _: SessionList| async move {
                // Slow enough that a later fast call overtakes it.
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Ok(Reply::new("No sessions.", Sessions { sessions: vec![] }))
            }),
    )
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(url: &str, origin: Option<&str>) -> Result<Socket, String> {
    let mut request = url.into_client_request().unwrap();
    if let Some(o) = origin {
        request
            .headers_mut()
            .insert("origin", HeaderValue::from_str(o).unwrap());
    }
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(s, _)| s)
        .map_err(|e| e.to_string())
}

async fn call(socket: &mut Socket, id: u64, method: &str, params: Value) -> Value {
    let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .send(Message::Text(request.to_string().into()))
        .await
        .unwrap();
    loop {
        let message = socket.next().await.unwrap().unwrap();
        if let Message::Text(text) = message {
            let value: Value = serde_json::from_str(&text).unwrap();
            if value["id"] == json!(id) {
                return value;
            }
        }
    }
}

#[tokio::test]
async fn the_api_answers_over_the_socket_and_hello_names_the_caller() {
    let server = serve(api(), WebOptions::default()).await.unwrap();
    let origin = format!("http://{}", server.local_addr());
    let mut socket = connect(&server.rpc_url(), Some(&origin)).await.unwrap();

    let reply = call(&mut socket, 1, "probe.list", json!({})).await;
    assert_eq!(reply["result"]["probes"][0]["probe"], "probe:sim-1");
    assert!(
        reply["result"]["summary"]
            .as_str()
            .unwrap()
            .contains("app (person)")
    );

    let hello = call(
        &mut socket,
        2,
        "client.hello",
        json!({"name": "dseg-app", "kind": "person", "version": "test"}),
    )
    .await;
    assert_eq!(hello["result"]["client"]["name"], "dseg-app");
    let reply = call(&mut socket, 3, "probe.list", json!({})).await;
    assert!(
        reply["result"]["summary"]
            .as_str()
            .unwrap()
            .contains("dseg-app (person)")
    );

    let missing = call(&mut socket, 4, "probe.lsit", json!({})).await;
    assert_eq!(missing["error"]["data"]["kind"], "method_not_found");
    server.shutdown().await;
}

#[tokio::test]
async fn calls_run_concurrently_on_one_socket() {
    let server = serve(api(), WebOptions::default()).await.unwrap();
    let mut socket = connect(&server.rpc_url(), None).await.unwrap();
    let slow = json!({"jsonrpc": "2.0", "id": 1, "method": "session.list", "params": {}});
    let fast = json!({"jsonrpc": "2.0", "id": 2, "method": "probe.list", "params": {}});
    socket
        .send(Message::Text(slow.to_string().into()))
        .await
        .unwrap();
    socket
        .send(Message::Text(fast.to_string().into()))
        .await
        .unwrap();
    let mut order = Vec::new();
    while order.len() < 2 {
        if let Message::Text(text) = socket.next().await.unwrap().unwrap() {
            let v: Value = serde_json::from_str(&text).unwrap();
            order.push(v["id"].as_u64().unwrap());
        }
    }
    assert_eq!(
        order,
        vec![2, 1],
        "the fast call must not wait behind the slow one"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn sockets_without_the_token_or_from_other_sites_are_refused() {
    let server = serve(api(), WebOptions::default()).await.unwrap();
    let addr = server.local_addr();

    let no_token = format!("ws://{addr}/rpc");
    assert!(connect(&no_token, None).await.unwrap_err().contains("403"));

    let wrong = format!("ws://{addr}/rpc?token=0000");
    assert!(connect(&wrong, None).await.unwrap_err().contains("403"));

    let err = connect(&server.rpc_url(), Some("https://evil.example"))
        .await
        .unwrap_err();
    assert!(err.contains("403"), "{err}");
    server.shutdown().await;
}

#[tokio::test]
async fn extra_origins_are_admitted() {
    let options = WebOptions {
        extra_origins: vec!["http://localhost:5173".into()],
        ..WebOptions::default()
    };
    let server = serve(api(), options).await.unwrap();
    let mut socket = connect(&server.rpc_url(), Some("http://localhost:5173"))
        .await
        .unwrap();
    let reply = call(&mut socket, 1, "probe.list", json!({})).await;
    assert!(reply["result"].is_object());
    server.shutdown().await;
}

async fn get(addr: std::net::SocketAddr, path: &str, host: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn pages_are_served_with_a_content_security_policy() {
    let dir = std::env::temp_dir().join(format!("dseg-web-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("index.html"), "<!DOCTYPE html><title>app</title>").unwrap();
    std::fs::write(dir.join("assets/app-1234.js"), "console.log(1)").unwrap();
    let options = WebOptions {
        assets_dir: Some(dir.clone()),
        ..WebOptions::default()
    };
    let server = serve(api(), options).await.unwrap();
    let addr = server.local_addr();
    let host = addr.to_string();

    let index = get(addr, "/", &host).await;
    assert!(index.starts_with("HTTP/1.1 200"), "{index}");
    assert!(index.contains("<title>app</title>"));
    let lower = index.to_ascii_lowercase();
    assert!(lower.contains("content-security-policy: default-src 'self'"));
    assert!(lower.contains(&format!("connect-src 'self' ws://{host}")));
    assert!(lower.contains("cache-control: no-cache"));

    let route = get(addr, "/debug/registers", &host).await;
    assert!(
        route.contains("<title>app</title>"),
        "app routes get index.html"
    );

    let script = get(addr, "/assets/app-1234.js", &host).await;
    assert!(script.to_ascii_lowercase().contains("immutable"));
    assert!(script.to_ascii_lowercase().contains("text/javascript"));

    assert!(
        get(addr, "/assets/missing.js", &host)
            .await
            .starts_with("HTTP/1.1 404")
    );
    std::fs::write(dir.with_extension("secret"), "secret").unwrap();
    let escape = format!(
        "/../{}",
        dir.with_extension("secret")
            .file_name()
            .unwrap()
            .to_string_lossy()
    );
    assert!(
        get(addr, &escape, &host).await.starts_with("HTTP/1.1 404"),
        "paths cannot leave the assets directory"
    );
    let _ = std::fs::remove_file(dir.with_extension("secret"));
    assert!(
        get(addr, "/", "evil.example")
            .await
            .starts_with("HTTP/1.1 421"),
        "pages are only served to this server's own host names"
    );

    server.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

async fn post(
    addr: std::net::SocketAddr,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn files_are_kept_where_the_debug_server_can_open_them() {
    let server = serve(api(), WebOptions::default()).await.unwrap();
    let addr = server.local_addr();
    let token = server.token().to_owned();
    let own = format!("http://{addr}");

    let response = post(
        addr,
        "/files?name=build%2Fmotor.elf",
        &[("x-dseg-token", &token), ("origin", &own)],
        b"\x7fELF firmware",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    let body = response.split("\r\n\r\n").nth(1).unwrap();
    let answer: Value = serde_json::from_str(body).unwrap();
    let path = std::path::PathBuf::from(answer["path"].as_str().unwrap());
    assert_eq!(path.file_name().unwrap(), "motor.elf");
    assert_eq!(std::fs::read(&path).unwrap(), b"\x7fELF firmware");

    let refused = [
        post(addr, "/files?name=a.elf", &[], b"x").await,
        post(addr, "/files?name=a.elf", &[("x-dseg-token", "0000")], b"x").await,
        post(
            addr,
            "/files?name=a.elf",
            &[("x-dseg-token", &token), ("origin", "https://evil.example")],
            b"x",
        )
        .await,
    ];
    for r in refused {
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    }

    server.shutdown().await;
    assert!(!path.exists(), "files are removed when the server stops");
}

#[tokio::test]
async fn closing_a_socket_reports_the_client() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let options = WebOptions {
        on_disconnect: Some(dseg_web::OnDisconnect(Arc::new(move |id| {
            let _ = tx.send(id);
        }))),
        ..WebOptions::default()
    };
    let server = serve(api(), options).await.unwrap();
    let mut socket = connect(&server.rpc_url(), None).await.unwrap();
    let hello = call(
        &mut socket,
        1,
        "client.hello",
        json!({"name": "t", "kind": "person"}),
    )
    .await;
    let id = hello["result"]["client"]["id"].as_u64().unwrap();
    socket.close(None).await.unwrap();
    let gone = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gone, id);
    server.shutdown().await;
}

#[tokio::test]
async fn open_pages_count_the_sockets_open_now() {
    let server = serve(api(), WebOptions::default()).await.unwrap();
    let pages = server.open_pages();
    assert_eq!(*pages.borrow(), 0);
    let wait_for = |pages: &tokio::sync::watch::Receiver<usize>, n: usize| {
        let mut pages = pages.clone();
        async move {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                pages.wait_for(|&open| open == n),
            )
            .await
            .expect("the count changes")
            .expect("the server is running");
        }
    };

    let mut first = connect(&server.rpc_url(), None).await.unwrap();
    // A call answered means the socket is being served, so it has been counted.
    call(&mut first, 1, "probe.list", json!({})).await;
    let mut second = connect(&server.rpc_url(), None).await.unwrap();
    call(&mut second, 1, "probe.list", json!({})).await;
    wait_for(&pages, 2).await;

    first.close(None).await.unwrap();
    wait_for(&pages, 1).await;
    second.close(None).await.unwrap();
    wait_for(&pages, 0).await;
    server.shutdown().await;
}

#[tokio::test]
async fn sockets_can_be_relayed_to_a_separate_debug_server() {
    // A stand-in for `dseg daemon`: each connection is one client of `api()`, and a report
    // goes out when a connection closes.
    let (gone_tx, mut gone_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
    let connector = dseg_web::Connector(Arc::new(move || {
        let gone_tx = gone_tx.clone();
        Box::pin(async move {
            let (near, far) = tokio::io::duplex(1 << 16);
            tokio::spawn(async move {
                let (r, w) = tokio::io::split(far);
                let id = dseg_api::rpc::next_client_id();
                let client = dseg_api::client::ClientInfo::new(
                    id,
                    format!("client-{id}"),
                    dseg_api::client::ClientKind::Agent,
                );
                let _ = dseg_api::rpc::serve_connection(api(), r, w, client).await;
                let _ = gone_tx.send(id);
            });
            let (r, w) = tokio::io::split(near);
            Ok((
                Box::new(r) as Box<dyn tokio::io::AsyncRead + Send + Unpin>,
                Box::new(w) as Box<dyn tokio::io::AsyncWrite + Send + Unpin>,
            ))
        })
    }));
    let server = serve(dseg_web::Backend::Remote(connector), WebOptions::default())
        .await
        .unwrap();

    let mut first = connect(&server.rpc_url(), None).await.unwrap();
    let mut second = connect(&server.rpc_url(), None).await.unwrap();
    let hello = call(
        &mut first,
        1,
        "client.hello",
        json!({"name": "dseg-app", "kind": "person"}),
    )
    .await;
    let first_id = hello["result"]["client"]["id"].as_u64().unwrap();
    let answer = call(&mut first, 2, "probe.list", json!({})).await;
    assert_eq!(
        answer["result"]["summary"],
        "1 probe, asked by dseg-app (person)."
    );
    // Each socket is a client of its own on the server.
    let answer = call(&mut second, 1, "probe.list", json!({})).await;
    assert!(
        answer["result"]["summary"]
            .as_str()
            .unwrap()
            .contains("client-")
    );

    first.close(None).await.unwrap();
    let gone = tokio::time::timeout(std::time::Duration::from_secs(5), gone_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(gone, first_id);
    server.shutdown().await;
}

#[tokio::test]
async fn a_socket_is_closed_when_the_debug_server_cannot_be_reached() {
    let connector = dseg_web::Connector(Arc::new(|| {
        Box::pin(async { Err(std::io::Error::other("no daemon")) })
    }));
    let server = serve(dseg_web::Backend::Remote(connector), WebOptions::default())
        .await
        .unwrap();
    let mut socket = connect(&server.rpc_url(), None).await.unwrap();
    let message = socket.next().await.unwrap().unwrap();
    let Message::Close(Some(frame)) = message else {
        panic!("expected a close frame, got {message:?}");
    };
    assert!(frame.reason.contains("no daemon"));
    server.shutdown().await;
}

#[tokio::test]
async fn only_loopback_addresses_are_accepted() {
    let options = WebOptions {
        addr: "0.0.0.0:0".parse().unwrap(),
        ..WebOptions::default()
    };
    let err = serve(api(), options).await.unwrap_err();
    assert!(err.to_string().contains("loopback"), "{err}");
}
