//! Chips described by CMSIS-Packs, through the API: chip.search finds chip names in a
//! pack, session.open takes a pack for a chip outside the built-in families, and
//! chip.info says where the description came from. The pack is dseg-pack's test fixture,
//! a cut-down Keil.STM32F4xx_DFP; the target is a simulated STM32F407.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use dseg_api::{Api, ApiResult, Call, ClientInfo, ClientKind, ErrorKind};
use dseg_engine::sim::{RunMode, SimChip, SimTarget, Stm32F4Sim};
use dseg_engine::{Engine, EngineConfig};
use dseg_server::{Server, ServerConfig};
use serde_json::{Value, json};

const PACK_ID: &str = "Keil.STM32F4xx_DFP 3.1.2-dev";

async fn call(
    server: &Server,
    who: &Arc<ClientInfo>,
    method: &str,
    params: Value,
) -> ApiResult<Value> {
    server.call(Call::json(who.clone(), method, params)?).await
}

fn agent() -> Arc<ClientInfo> {
    Arc::new(ClientInfo::new(1, "test-agent", ClientKind::Agent))
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../dseg-pack/tests/fixture/Keil.STM32F4xx_DFP")
}

/// A server with one simulated STM32F407, which runs the code it is given as flash
/// algorithms need.
fn server(config: ServerConfig) -> Server {
    let engine = Engine::new(EngineConfig {
        usb: false,
        ..Default::default()
    });
    let mut sim = SimTarget::with_chip(SimChip::Stm32F4(Stm32F4Sim::stm32f407()));
    sim.run_mode = RunMode::Execute;
    engine.add_simulator(sim);
    Server::new(
        engine,
        ServerConfig {
            rtt: false,
            ..config
        },
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_finds_chips_in_a_pack_and_suggests_opening_one() {
    let server = server(ServerConfig::default());
    let agent = agent();
    let pack = fixture().display().to_string();

    let found = call(
        &server,
        &agent,
        "chip.search",
        json!({"query": "STM32F407VG", "pack": pack}),
    )
    .await
    .unwrap();
    let chips = found["chips"].as_array().unwrap();
    let chip = chips
        .iter()
        .find(|c| c["pack"] == PACK_ID)
        .unwrap_or_else(|| panic!("{found}"));
    assert!(
        chip["name"].as_str().unwrap().starts_with("STM32F407VG"),
        "{found}"
    );
    assert_eq!(chip["vendor"], "STMicroelectronics");
    assert_eq!(chip["cores"], json!(["Cortex-M4"]));
    assert_eq!(chip["flash"], 1024 * 1024);
    assert_eq!(found["searched"][0], pack);
    assert_eq!(found["next"][0]["method"], "session.open");
    assert_eq!(found["next"][0]["params"]["pack"], pack);
    // STM32F4 chips work without a pack, and the answer says so.
    assert!(
        found["summary"]
            .as_str()
            .unwrap()
            .contains("STM32F4 chips are built in"),
        "{found}"
    );

    let none = call(
        &server,
        &agent,
        "chip.search",
        json!({"query": "NOSUCHCHIP42", "pack": pack}),
    )
    .await
    .unwrap();
    assert_eq!(none["chips"], json!([]));
    assert!(
        none["summary"].as_str().unwrap().contains("cpackget"),
        "{none}"
    );

    let e = call(
        &server,
        &agent,
        "chip.search",
        json!({"query": "stm32", "pack": "/no/such/pack.pack"}),
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidParams);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_opens_on_a_chip_from_the_servers_packs() {
    let server = server(ServerConfig {
        packs: vec![fixture()],
        ..Default::default()
    });
    let agent = agent();

    let opened = call(
        &server,
        &agent,
        "session.open",
        json!({"chip": "STM32F407VG", "connect": "halt"}),
    )
    .await
    .unwrap();
    assert_eq!(opened["chip"]["name"], "STM32F407VG", "{opened}");

    let info = call(&server, &agent, "chip.info", json!({})).await.unwrap();
    assert_eq!(info["source"], format!("CMSIS-Pack {PACK_ID}"), "{info}");
    assert!(
        info["summary"]
            .as_str()
            .unwrap()
            .ends_with(&format!("Described by CMSIS-Pack {PACK_ID}.")),
        "{info}"
    );
    let flash: Vec<&Value> = info["memory"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["kind"] == "flash")
        .collect();
    assert!(!flash.is_empty(), "{info}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pack_given_to_session_open_is_used() {
    let server = server(ServerConfig::default());
    let agent = agent();
    let opened = call(
        &server,
        &agent,
        "session.open",
        json!({"chip": "STM32F407VGT6", "pack": fixture().display().to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(opened["chip"]["name"], "STM32F407VGTx", "{opened}");
    let info = call(&server, &agent, "chip.info", json!({})).await.unwrap();
    assert_eq!(info["source"], format!("CMSIS-Pack {PACK_ID}"), "{info}");
}
