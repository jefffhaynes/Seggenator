//! Several clients on one simulated target at once: control of a session while a long
//! call runs, a person taking over, a client that disconnects mid-call, two clients
//! opening the same probe together, and repeated calls with idempotency keys.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dseg_api::{Api, ApiResult, Call, ClientInfo, ClientKind, ErrorKind};
use dseg_engine::sim::SimTarget;
use dseg_server::sim::{Demo, Scenario};
use dseg_server::{Server, ServerConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn call(
    server: &Server,
    who: &Arc<ClientInfo>,
    method: &str,
    params: Value,
) -> ApiResult<Value> {
    server.call(Call::json(who.clone(), method, params)?).await
}

fn client(id: u64, name: &str, kind: ClientKind) -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(id, name, kind))
}

/// A server on the steady demo board, which logs but never faults or resets, so nothing
/// but the clients ends a wait.
fn steady(lease_idle: Duration) -> (Demo, Server) {
    let demo = Demo::start(Scenario::Steady);
    let server = Server::new(
        demo.engine.clone(),
        ServerConfig {
            lease_idle,
            ..Default::default()
        },
    );
    (demo, server)
}

/// A wait that nothing in the steady demo ends.
fn never(timeout_ms: u32) -> Value {
    json!({"until": [{"rtt": {"match": "a line the firmware never logs"}}], "timeout_ms": timeout_ms})
}

async fn wait_for_rtt(server: &Server, who: &Arc<ClientInfo>) {
    for _ in 0..100 {
        let s = call(server, who, "session.status", json!({}))
            .await
            .unwrap();
        if s["rtt"]["attached"] == true {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("RTT never attached");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_holder_busy_in_a_long_call_keeps_control_until_a_person_takes_it() {
    let (_demo, server) = steady(Duration::from_millis(500));
    let a = client(1, "agent-a", ClientKind::Agent);
    let b = client(2, "agent-b", ClientKind::Agent);
    let jeff = client(3, "jeff", ClientKind::Person);
    call(&server, &a, "session.open", json!({})).await.unwrap();
    wait_for_rtt(&server, &a).await;
    call(&server, &a, "core.halt", json!({})).await.unwrap();

    let waiting = tokio::spawn({
        let (server, a) = (server.clone(), a.clone());
        async move { call(&server, &a, "core.run_until", never(20_000)).await }
    });
    // Well past the idle time: the holder is busy, not idle.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let e = call(&server, &b, "core.halt", json!({})).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::LeaseHeld, "{e}");
    assert!(e.message.contains("busy with a call"), "{}", e.message);
    let lease = call(&server, &b, "lease.status", json!({})).await.unwrap();
    assert!(lease.get("idle_s").is_none(), "{lease}");

    // A person takes control; the agent's wait ends at once instead of running on.
    let started = Instant::now();
    call(&server, &jeff, "core.halt", json!({})).await.unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("run_until ends when its caller loses control")
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    let e = ended.unwrap_err();
    assert_eq!(e.kind, ErrorKind::LeaseHeld, "{e}");
    assert!(e.message.contains("jeff (person)"), "{}", e.message);

    // The person can step at once: the agent's wait no longer holds run control.
    let stepped = tokio::time::timeout(
        Duration::from_secs(5),
        call(&server, &jeff, "core.step", json!({"mode": "instruction"})),
    )
    .await
    .expect("stepping is not held up by the ended wait");
    stepped.unwrap();
    let listed = call(&server, &jeff, "breakpoint.list", json!({}))
        .await
        .unwrap();
    assert_eq!(
        listed["breakpoints"].as_array().map_or(0, Vec::len),
        0,
        "{listed}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_reset_is_let_go_by_resume_and_run_until() {
    let (demo, server) = steady(Duration::from_secs(120));
    let a = client(1, "agent-a", ClientKind::Agent);
    call(&server, &a, "session.open", json!({})).await.unwrap();
    let held = || demo.simulator.sim.lock().reset_asserted();

    let r = call(&server, &a, "core.reset", json!({"mode": "hold"}))
        .await
        .unwrap();
    assert_eq!(r["state"]["run"], "in_reset", "{r}");
    assert!(held());
    let e = call(&server, &a, "core.registers", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotHalted);
    assert!(e.message.contains("held in reset"), "{}", e.message);
    let r = call(&server, &a, "core.resume", json!({})).await.unwrap();
    assert!(!held());
    assert_eq!(r["state"]["run"], "running", "{r}");
    assert!(r["summary"].as_str().unwrap().contains("reset"), "{r}");

    // run_until lets go of the reset too, and doesn't take that for the reset it waits for.
    call(&server, &a, "core.reset", json!({"mode": "hold"}))
        .await
        .unwrap();
    let r = call(
        &server,
        &a,
        "core.run_until",
        json!({"until": [{"reset": true}], "timeout_ms": 500, "on_timeout": "keep_running"}),
    )
    .await
    .unwrap();
    assert!(!held());
    assert_eq!(r["stopped_by"], "timeout", "{r}");
    assert_eq!(r["state"]["run"], "running", "{r}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_until_does_not_stop_at_a_reset_from_before_the_call() {
    let (_demo, server) = steady(Duration::from_secs(120));
    let a = client(1, "agent-a", ClientKind::Agent);
    call(&server, &a, "session.open", json!({})).await.unwrap();
    // The reset's event reaches the event log on a task of its own, sometimes only after
    // run_until has started, so one round would seldom catch run_until taking it.
    for round in 0..40 {
        call(&server, &a, "core.reset", json!({"mode": "run"}))
            .await
            .unwrap();
        let r = call(
            &server,
            &a,
            "core.run_until",
            json!({"until": [{"reset": true}], "timeout_ms": 20, "on_timeout": "keep_running"}),
        )
        .await
        .unwrap();
        assert_eq!(r["stopped_by"], "timeout", "round {round}: {r}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_target_that_loses_power_shows_as_detached_until_it_answers_again() {
    let (demo, server) = steady(Duration::from_secs(120));
    let a = client(1, "agent-a", ClientKind::Agent);
    call(&server, &a, "session.open", json!({})).await.unwrap();
    let latest = call(&server, &a, "events.wait", json!({"timeout_ms": 0})).await;
    let after = latest.unwrap()["latest"].clone();
    let event = |kind: &str, after: serde_json::Value| {
        let params = json!({"kinds": [kind], "after": after, "timeout_ms": 5000});
        let (server, a) = (server.clone(), a.clone());
        async move {
            let r = call(&server, &a, "events.wait", params).await.unwrap();
            assert!(r["event"].is_object(), "{r}");
            r["event"].clone()
        }
    };

    demo.simulator.sim.lock().power_off();
    let lost = event("power", after).await;
    assert_eq!(lost["detail"]["answers"], false, "{lost}");
    let status = call(&server, &a, "session.status", json!({})).await;
    assert_eq!(status.unwrap()["state"]["run"], "detached");
    for (method, params) in [("core.registers", json!({})), ("core.halt", json!({}))] {
        let e = call(&server, &a, method, params).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::TargetNotResponding, "{method}: {e}");
    }

    demo.simulator.sim.lock().power_on();
    let found = event("power", lost["seq"].clone()).await;
    assert_eq!(found["detail"]["answers"], true, "{found}");
    let reset = event("reset", lost["seq"].clone()).await;
    assert_eq!(reset["detail"]["by_client"], false, "{reset}");
    let status = call(&server, &a, "session.status", json!({})).await;
    assert_eq!(status.unwrap()["state"]["run"], "running");
    call(&server, &a, "core.halt", json!({})).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_disconnects_mid_call_gives_up_control_at_once() {
    let (_demo, server) = steady(Duration::from_secs(120));
    let b = client(2, "agent-b", ClientKind::Agent);
    call(&server, &b, "session.open", json!({})).await.unwrap();
    wait_for_rtt(&server, &b).await;

    // Agent A talks JSON-RPC over a stream, as socket clients do.
    let (mut a_end, server_end) = tokio::io::duplex(1 << 16);
    let (sr, sw) = tokio::io::split(server_end);
    let api: Arc<dyn Api> = Arc::new(server.clone());
    let gone = server.clone();
    tokio::spawn(dseg_api::rpc::serve_connection_with(
        api,
        sr,
        sw,
        ClientInfo::new(10, "agent-a", ClientKind::Agent),
        move || gone.client_gone(10),
    ));
    let halt = json!({"jsonrpc": "2.0", "id": 1, "method": "core.halt"});
    a_end
        .write_all(format!("{halt}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    BufReader::new(&mut a_end)
        .read_line(&mut line)
        .await
        .unwrap();
    assert!(line.contains("\"result\""), "{line}");
    let run =
        json!({"jsonrpc": "2.0", "id": 2, "method": "core.run_until", "params": never(60_000)});
    a_end
        .write_all(format!("{run}\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let e = call(&server, &b, "core.halt", json!({})).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::LeaseHeld);

    drop(a_end);
    let started = Instant::now();
    loop {
        match call(&server, &b, "core.halt", json!({})).await {
            Ok(_) => break,
            Err(e) if e.kind == ErrorKind::LeaseHeld => {}
            Err(e) => panic!("{e}"),
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "control was not released when its holder disconnected"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let lease = call(&server, &b, "lease.status", json!({})).await.unwrap();
    assert_eq!(lease["yours"], true, "{lease}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_opening_one_probe_together_share_one_session() {
    let (_demo, server) = steady(Duration::from_secs(120));
    let mut opens = Vec::new();
    for id in 1..=4 {
        let server = server.clone();
        let who = client(id, &format!("agent-{id}"), ClientKind::Agent);
        opens.push(tokio::spawn(async move {
            call(&server, &who, "session.open", json!({})).await
        }));
    }
    let mut sessions = Vec::new();
    let mut opened = 0;
    for open in opens {
        let answer = open.await.unwrap().expect("every client gets the session");
        if answer["opened"] == true {
            opened += 1;
        }
        sessions.push(answer["session"].clone());
    }
    assert_eq!(opened, 1, "one client opens it, the others join");
    assert!(sessions.iter().all(|s| *s == sessions[0]), "{sessions:?}");

    // Asking to halt or reset while joining says that it did not happen.
    let joined = call(
        &server,
        &client(9, "agent-9", ClientKind::Agent),
        "session.open",
        json!({"connect": "reset_halt"}),
    )
    .await
    .unwrap();
    assert!(
        joined["summary"].as_str().unwrap().contains("not reset"),
        "{joined}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_run_ends_at_once_and_leaves_the_core_running() {
    let (_demo, server) = steady(Duration::from_millis(500));
    let b = client(2, "agent-b", ClientKind::Agent);
    call(&server, &b, "session.open", json!({})).await.unwrap();
    wait_for_rtt(&server, &b).await;

    let (a_end, server_end) = tokio::io::duplex(1 << 16);
    let (sr, sw) = tokio::io::split(server_end);
    tokio::spawn(dseg_api::rpc::serve_connection(
        Arc::new(server.clone()),
        sr,
        sw,
        ClientInfo::new(1, "agent-a", ClientKind::Agent),
    ));
    let (ar, mut aw) = tokio::io::split(a_end);
    let mut answers = BufReader::new(ar).lines();
    let run = |id: u32| json!({"jsonrpc": "2.0", "id": id, "method": "core.run_until", "params": never(20_000)});
    let cancel = |id: u32| json!({"jsonrpc": "2.0", "method": "rpc.cancel", "params": {"id": id}});

    // Two runs, of which the second waits for the first. Sent in one write, so that the last
    // cancel can arrive before the run it is for has begun.
    let started = Instant::now();
    let lines = format!("{}\n{}\n{}\n{}\n", run(1), run(2), run(3), cancel(3));
    aw.write_all(lines.as_bytes()).await.unwrap();
    let mut answered = Vec::new();
    for id in [3, 2, 1] {
        if id != 3 {
            aw.write_all(format!("{}\n", cancel(id)).as_bytes())
                .await
                .unwrap();
        }
        let line = tokio::time::timeout(Duration::from_secs(5), answers.next_line())
            .await
            .expect("a cancelled run answers at once")
            .unwrap()
            .unwrap();
        let answer: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(answer["result"]["stopped_by"], "cancelled", "{answer}");
        answered.push(answer["id"].as_u64().unwrap());
    }
    assert_eq!(answered, [3, 2, 1]);
    assert!(started.elapsed() < Duration::from_secs(10));

    // Nothing halts the core later, and the client is idle rather than busy with a call.
    let lease = call(&server, &b, "lease.status", json!({})).await.unwrap();
    assert!(lease["idle_s"].is_number(), "{lease}");
    let status = call(&server, &b, "session.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["state"]["run"], "running", "{status}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_idempotent_retry_on_a_new_connection_does_not_run_twice() {
    let (_demo, server) = steady(Duration::from_secs(120));
    // The same agent before and after reconnecting: same name and kind, new client id.
    let before = client(1, "agent-a", ClientKind::Agent);
    let after = client(2, "agent-a", ClientKind::Agent);
    call(&server, &before, "session.open", json!({}))
        .await
        .unwrap();
    call(&server, &before, "core.halt", json!({}))
        .await
        .unwrap();
    let pc = |v: &Value| v["state"]["pc"]["address"].clone();
    let start = call(&server, &before, "session.status", json!({}))
        .await
        .unwrap();

    let step = json!({"mode": "instruction", "_meta": {"idempotency_key": "4b1d6c1e"}});
    let first = call(&server, &before, "core.step", step.clone())
        .await
        .unwrap();
    assert_ne!(pc(&first), pc(&start), "the first call steps");
    server.client_gone(1);
    let repeat = call(&server, &after, "core.step", step).await.unwrap();
    assert_eq!(repeat["summary"], first["summary"]);
    let now = call(&server, &after, "session.status", json!({}))
        .await
        .unwrap();
    assert_eq!(pc(&now), pc(&first), "the repeat must not step again");

    // The same key for a different call is an error, not the first call's answer.
    let e = call(
        &server,
        &after,
        "core.step",
        json!({"mode": "instruction", "count": 2, "_meta": {"idempotency_key": "4b1d6c1e"}}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams, "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn writes_past_the_end_of_the_address_space_are_refused() {
    let (_demo, server) = steady(Duration::from_secs(120));
    let a = client(1, "agent-a", ClientKind::Agent);
    call(&server, &a, "session.open", json!({})).await.unwrap();
    let e = call(
        &server,
        &a,
        "mem.write",
        json!({"address": "0xffffffffffffffff", "hex": "0000"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::OutOfRange, "{e}");
    let e = call(
        &server,
        &a,
        "mem.read",
        json!({"address": "0xfffffffffffffff0", "length": 64}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::OutOfRange, "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opening_after_the_probe_dropped_out_starts_a_new_session() {
    let (demo, server) = steady(Duration::from_secs(120));
    let a = client(1, "agent-a", ClientKind::Agent);
    let first = call(&server, &a, "session.open", json!({})).await.unwrap();
    let old = first["session"].as_str().unwrap().to_owned();

    demo.simulator.sim.lock().unplugged = true;
    let e = call(&server, &a, "core.halt", json!({})).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::ProbeDisconnected, "{e}");
    let s = call(&server, &a, "session.status", json!({}))
        .await
        .unwrap();
    assert_eq!(s["state"]["run"], "detached", "{s}");

    // Plugged in again, the probe is offered as free although the old session is listed.
    demo.simulator.sim.lock().unplugged = false;
    let probes = call(&server, &a, "probe.list", json!({})).await.unwrap();
    assert_eq!(probes["next"][0]["method"], "session.open", "{probes}");

    let second = call(&server, &a, "session.open", json!({})).await.unwrap();
    assert_eq!(second["opened"], true, "{second}");
    assert_ne!(second["session"], old.as_str(), "{second}");
    assert_eq!(second["state"]["run"], "running", "{second}");
    let sessions = call(&server, &a, "session.list", json!({})).await.unwrap();
    assert_eq!(
        sessions["sessions"].as_array().map(Vec::len),
        Some(1),
        "the dead session is closed: {sessions}"
    );
    // The new session works without naming it.
    call(&server, &a, "core.halt", json!({})).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_call_that_names_no_session_ends_its_hold_when_a_second_session_opens() {
    let (demo, server) = steady(Duration::from_millis(300));
    let a = client(1, "agent-a", ClientKind::Agent);
    let b = client(2, "agent-b", ClientKind::Agent);
    let first = call(&server, &a, "session.open", json!({})).await.unwrap();
    wait_for_rtt(&server, &a).await;

    // The call goes to the only session, and is still running when a second one opens.
    let waiting = tokio::spawn({
        let (server, a) = (server.clone(), a.clone());
        async move { call(&server, &a, "core.run_until", never(700)).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let other = demo.engine.add_simulator(SimTarget::free_running());
    call(
        &server,
        &b,
        "session.open",
        json!({"probe": format!("probe:{}", other.id)}),
    )
    .await
    .unwrap();
    waiting.await.unwrap().unwrap();

    // Once the holder has been idle for long enough, another agent can take over.
    tokio::time::sleep(Duration::from_millis(500)).await;
    call(
        &server,
        &b,
        "core.halt",
        json!({"session": first["session"]}),
    )
    .await
    .expect("the first session is idle, not busy with a call that has ended");
}
