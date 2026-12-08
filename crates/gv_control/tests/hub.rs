//! Hub behaviour over the in-memory link: framing, hello, deferred matching, reconnect
//! semantics, log pushing, control.* methods. Runs natively and under node (`cargo wtest`).
use gv_control::{ControlConfig, Hub, HubOptions, mem};
use gv_core::{ApiError, App, Component, JsonSchema, Plugin, ReplyToken, Rng, Stage, Transform2D, codes, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

// ------------------------------------------------------------------------------------ fixtures

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[serde(deny_unknown_fields)]
struct Vel {
    v: [f32; 2],
}
impl Component for Vel {
    const NAME: &'static str = "ctltest.Vel";
}

#[derive(Default)]
struct Later(Vec<(ReplyToken, u32, Value)>);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LaterParams {
    frames: u32,
    #[serde(default)]
    value: Value,
    /// Seconds it may stay pending (`Api::set_lifetime`, as `agent.run` does).
    #[serde(default)]
    lifetime: Option<f64>,
}

/// Deterministic motion + a deferred method completed by a Frame system.
struct TestPlugin;
impl Plugin for TestPlugin {
    fn name(&self) -> &'static str {
        "ctltest"
    }
    fn build(&self, app: &mut App) {
        app.world.register::<Vel>("test velocity");
        app.world.insert_runtime(Later::default());
        app.add_system(Stage::Tick, "ctltest.integrate", 200, |app| {
            let dt = app.world.resource::<gv_core::Time>().dt;
            let mut rng = app.world.resource_mut::<Rng>();
            let vel = app.world.store::<Vel>();
            let mut tr = app.world.store_mut::<Transform2D>();
            for (e, v) in vel.iter() {
                if let Some(t) = tr.get_mut(e) {
                    t.pos[0] += v.v[0] * dt + rng.range_f32(-1e-3, 1e-3);
                    t.pos[1] += v.v[1] * dt;
                }
            }
        });
        app.add_system(Stage::Frame, "ctltest.complete", 0, |app| {
            let mut done = Vec::new();
            if let Some(mut l) = app.world.runtime_mut::<Later>() {
                l.0.retain_mut(|(tok, left, v)| {
                    *left = left.saturating_sub(1);
                    if *left == 0 {
                        done.push((*tok, v.clone()));
                    }
                    *left > 0
                });
            }
            for (tok, v) in done {
                app.api.complete(tok, Ok(json!({"value": v})));
            }
        });
        app.api.add_deferred("test.later", gv_core::spec("test", "deferred reply after N frames"), |app, p: LaterParams, tok| {
            if p.frames == 0 {
                return Err(ApiError::invalid("frames must be >= 1").hint("pass frames: 1"));
            }
            app.world.runtime_mut::<Later>().unwrap().0.push((tok, p.frames, p.value));
            if let Some(l) = p.lifetime {
                app.api.set_lifetime(tok, l);
            }
            Ok(())
        });
    }
}

fn app() -> App {
    gv_core::log::set_echo(None);
    let mut app = App::new();
    app.add_plugin(TestPlugin);
    app.seed(3);
    app
}

fn hub_with(opts: HubOptions, url: Option<&str>) -> (Hub, mem::MemPeer) {
    let (link, peer) = mem::pair();
    let cfg = ControlConfig { url: url.map(str::to_string), token: None, client_name: "test-engine".into() };
    (Hub::with_link(cfg, opts, Box::new(link)), peer)
}

fn quiet() -> HubOptions {
    HubOptions { push_level: None, ..HubOptions::default() }
}

/// Connect, pump, and return the hello params.
fn connect(hub: &mut Hub, peer: &mem::MemPeer, app: &mut App) -> Value {
    peer.connect();
    hub.pump(app);
    let msgs = peer.take();
    let hello = msgs.iter().find(|m| m["method"] == "engine.hello").cloned().expect("hello after connect");
    assert_eq!(msgs[0]["method"], "engine.hello", "hello must be the first frame: {msgs:?}");
    hello["params"].clone()
}

fn replies(peer: &mem::MemPeer) -> Vec<Value> {
    peer.take().into_iter().filter(|m| m.get("id").is_some()).collect()
}

// ------------------------------------------------------------------------------------ tests

#[test]
fn hello_is_first_frame_and_describes_the_engine() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), Some("ws://127.0.0.1:1/engine/e9"));
    assert!(!hub.connected());
    let h = connect(&mut hub, &peer, &mut a);
    assert!(hub.connected());
    assert_eq!(h["protocol"], gv_core::app::PROTOCOL);
    assert_eq!(h["client_name"], "test-engine");
    assert_eq!(h["launch"], "e9");
    assert_eq!(h["instance"], hub.instance());
    assert!(h["pid"].is_u64());
    assert_eq!(h["engine"]["engine_version"], gv_core::ENGINE_VERSION);
    assert!(h["engine"]["plugins"].as_array().unwrap().iter().any(|p| p == "ctltest"));
}

#[test]
fn requests_get_replies_with_matching_ids() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "sim.step", json!({"ticks": 5}));
    peer.request("abc", "engine.info", json!({}));
    peer.send(r#"{"jsonrpc":"2.0","method":"sim.pause"}"#); // notification: executed, no reply
    peer.send("{not json");
    assert_eq!(hub.pump(&mut a), 4);
    let r = replies(&peer);
    assert_eq!(r.len(), 3, "{r:?}");
    assert_eq!(r[0]["id"], 1);
    assert_eq!(r[0]["result"]["ticks_run"], 5);
    assert_eq!(r[1]["id"], "abc");
    assert!(r[1]["result"]["methods"].as_u64().unwrap() > 10);
    assert_eq!(r[2]["id"], Value::Null);
    assert_eq!(r[2]["error"]["code"], codes::PARSE);
    assert!(a.control.paused, "notification must still execute");
    assert_eq!(a.world.tick, 5);
}

#[test]
fn structured_errors_pass_through_unchanged() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "sim.stepp", json!({}));
    peer.request(2, "sim.step", json!({"frames": 3}));
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!(r[0]["error"]["code"], codes::METHOD_NOT_FOUND);
    assert!(r[0]["error"]["data"]["similar"].as_array().unwrap().iter().any(|s| s == "sim.step"));
    assert!(r[0]["error"]["data"]["hint"].is_string());
    assert_eq!(r[1]["error"]["code"], codes::INVALID_PARAMS);
    assert!(r[1]["error"]["data"]["params_schema"]["properties"]["ticks"].is_object());
}

#[test]
fn deferred_reply_is_matched_to_its_request_id() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request("shot-1", "test.later", json!({"frames": 2, "value": "x"}));
    peer.request(7, "test.later", json!({"frames": 1, "value": "y"}));
    peer.request(8, "test.later", json!({"frames": 0}));
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!(r.len(), 1, "only the invalid one replies immediately: {r:?}");
    assert_eq!(r[0]["id"], 8);
    assert_eq!(r[0]["error"]["data"]["hint"], "pass frames: 1");
    assert_eq!(hub.pending_deferred(), 2);
    assert!(hub.busy());

    a.update(0.0); // frame 1: id 7 completes
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!(r.len(), 1);
    assert_eq!((r[0]["id"].clone(), r[0]["result"]["value"].clone()), (json!(7), json!("y")));

    a.update(0.0); // frame 2: shot-1 completes
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!((r[0]["id"].clone(), r[0]["result"]["value"].clone()), (json!("shot-1"), json!("x")));
    assert_eq!(hub.pending_deferred(), 0);
    assert!(!hub.busy());
    assert_eq!(hub.stats().deferred_completed, 2);
}

#[test]
fn reconnect_drops_old_deferred_and_ignores_stale_requests() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "test.later", json!({"frames": 1}));
    hub.pump(&mut a);
    assert_eq!(hub.pending_deferred(), 1);
    // A request sent on generation 1 but not yet pumped when generation 2 starts.
    peer.request(2, "entity.spawn", json!({"name": "ghost"}));
    peer.connect();
    let entities = a.world.entity_count();
    hub.pump(&mut a);
    let msgs = peer.take();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0]["method"], "engine.hello");
    assert_eq!(a.world.entity_count(), entities, "stale request must not execute");
    assert_eq!(hub.stats().stale_ignored, 1);
    assert_eq!(hub.pending_deferred(), 0, "deferred of the old connection is forgotten");
    a.update(0.0);
    hub.pump(&mut a);
    assert!(replies(&peer).is_empty(), "late completion of an old request must not be sent");
    assert_eq!(hub.stats().connects, 2);
}

#[test]
fn deferred_timeout_sends_an_actionable_error() {
    let mut a = app();
    let (mut hub, peer) = hub_with(HubOptions { deferred_timeout: Duration::ZERO, ..quiet() }, None);
    connect(&mut hub, &peer, &mut a);
    peer.request(5, "test.later", json!({"frames": 100}));
    hub.pump(&mut a);
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["id"], 5);
    assert_eq!(r[0]["error"]["code"], codes::BAD_STATE);
    assert!(r[0]["error"]["message"].as_str().unwrap().contains("test.later"));
    assert!(r[0]["error"]["data"]["hint"].is_string());
    assert_eq!(hub.stats().deferred_expired, 1);
}

/// The token of the one `test.later` request waiting.
fn later_token(a: &App) -> ReplyToken {
    let l = a.world.runtime::<Later>().unwrap();
    assert_eq!(l.0.len(), 1);
    l.0[0].0
}

#[test]
fn a_deferred_request_whose_requester_left_is_abandoned() {
    // Closed link: whoever works on the reply (an agent program) learns nobody will read it.
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "test.later", json!({"frames": 100}));
    hub.pump(&mut a);
    let tok = later_token(&a);
    assert!(!a.api.is_abandoned(tok));
    peer.disconnect();
    hub.pump(&mut a);
    assert!(a.api.is_abandoned(tok), "a closed link abandons its pending requests");
    a.api.complete(tok, Ok(json!(1)));
    assert!(!a.api.is_abandoned(tok), "completing forgets it");

    // A new connection abandons what the old one left (the bridge failed those already).
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "test.later", json!({"frames": 100}));
    hub.pump(&mut a);
    let tok = later_token(&a);
    peer.connect();
    hub.pump(&mut a);
    assert!(a.api.is_abandoned(tok));
}

#[test]
fn a_request_may_stay_pending_longer_than_the_default_and_expiring_abandons_it() {
    let mut a = app();
    let (mut hub, peer) = hub_with(HubOptions { deferred_timeout: Duration::ZERO, ..quiet() }, None);
    connect(&mut hub, &peer, &mut a);
    peer.request(5, "test.later", json!({"frames": 100, "lifetime": 3600.0}));
    hub.pump(&mut a);
    let tok = later_token(&a);
    hub.pump(&mut a);
    hub.pump(&mut a);
    assert!(replies(&peer).is_empty(), "its own lifetime, not the default, decides");
    assert_eq!(hub.pending_deferred(), 1);
    assert!(!a.api.is_abandoned(tok));
    // Shorter than the default never shortens it; without one the default expires it.
    a.api.set_lifetime(tok, 0.0);
    hub.pump(&mut a);
    let r = replies(&peer);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0]["error"]["code"], codes::BAD_STATE);
    assert!(a.api.is_abandoned(tok), "an expired request is abandoned: its producer may stop");
}

#[test]
fn new_log_records_are_pushed_as_batched_notifications() {
    let mut a = app();
    let (mut hub, peer) = hub_with(HubOptions { push_level: Some(log::Level::Info), push_backlog: 0, ..HubOptions::default() }, None);
    connect(&mut hub, &peer, &mut a);
    log::info!(target: "ctltest", "marker-push-1");
    log::debug!(target: "ctltest", "marker-debug-not-pushed");
    log::warn!(target: "ctltest", "marker-push-2");
    hub.pump(&mut a);
    let logs: Vec<Value> = peer.take().into_iter().filter(|m| m["method"] == "log").collect();
    assert!(!logs.is_empty());
    let records: Vec<Value> = logs.iter().flat_map(|l| l["params"]["records"].as_array().unwrap().clone()).collect();
    let msgs: Vec<&str> = records.iter().filter_map(|r| r["msg"].as_str()).collect();
    assert!(msgs.contains(&"marker-push-1") && msgs.contains(&"marker-push-2"), "{msgs:?}");
    assert!(!msgs.contains(&"marker-debug-not-pushed"));
    let r = records.iter().find(|r| r["msg"] == "marker-push-2").unwrap();
    assert_eq!((r["level"].as_str(), r["target"].as_str()), (Some("warn"), Some("ctltest")));
    assert!(r["seq"].is_u64() && r["tick"].is_u64());
    // Nothing new → nothing pushed (the cursor advanced).
    hub.pump(&mut a);
    let again: Vec<Value> = peer.take().into_iter().filter(|m| m["method"] == "log").collect();
    assert!(again.iter().all(|l| !l["params"]["records"].as_array().unwrap().iter().any(|r| r["msg"] == "marker-push-1")));
}

#[test]
fn log_push_is_rate_limited_and_reports_dropped() {
    let mut a = app();
    let (mut hub, peer) =
        hub_with(HubOptions { push_level: Some(log::Level::Info), push_max_per_sec: 10, push_backlog: 0, ..HubOptions::default() }, None);
    connect(&mut hub, &peer, &mut a);
    for i in 0..100 {
        log::info!(target: "ctltest", "flood {i}");
    }
    hub.pump(&mut a);
    let logs: Vec<Value> = peer.take().into_iter().filter(|m| m["method"] == "log").collect();
    let sent: usize = logs.iter().map(|l| l["params"]["records"].as_array().unwrap().len()).sum();
    let dropped: u64 = logs.iter().map(|l| l["params"]["dropped"].as_u64().unwrap()).sum();
    assert!(sent <= 10, "sent {sent}");
    assert!(dropped >= 90, "dropped {dropped}");
    assert!(hub.stats().logs_dropped >= 90);
}

#[test]
fn oversized_replies_become_errors_and_the_link_stays_up() {
    // security-2: a reply over the link limit would make the bridge reset the connection
    // (failing every call in flight); the hub answers that request with an error instead.
    let mut a = app();
    let (mut hub, peer) = hub_with(HubOptions { max_message_bytes: 4096, ..quiet() }, None);
    connect(&mut hub, &peer, &mut a);
    peer.request(1, "rpc.discover", json!({"types": true}));
    peer.request(2, "sim.status", json!({}));
    peer.request(3, "test.later", json!({"frames": 1, "value": "x".repeat(10_000)}));
    hub.pump(&mut a);
    a.update(0.0);
    hub.pump(&mut a);
    let raw = peer.take_raw();
    assert!(raw.iter().all(|m| m.len() <= 4096), "{:?}", raw.iter().map(String::len).collect::<Vec<_>>());
    let r: Vec<Value> = raw.iter().map(|m| serde_json::from_str::<Value>(m).unwrap()).filter(|m| m.get("id").is_some()).collect();
    assert_eq!(r.len(), 3, "{r:?}");
    assert_eq!(r[0]["id"], 1);
    assert_eq!(r[0]["error"]["code"], codes::INVALID_PARAMS);
    assert!(r[0]["error"]["message"].as_str().unwrap().contains("rpc.discover"), "{}", r[0]);
    assert_eq!(r[0]["error"]["data"]["max_bytes"], 4096);
    assert!(r[0]["error"]["data"]["hint"].is_string());
    assert!(r[1]["result"].is_object(), "small replies still go through: {}", r[1]);
    assert_eq!(r[2]["id"], 3, "deferred replies are checked too");
    assert!(r[2]["error"]["message"].as_str().unwrap().contains("test.later"), "{}", r[2]);
}

#[test]
fn huge_log_records_are_cut_and_batches_bounded() {
    // security-2: one 17 MiB log line (a mod can log anything) must not produce a message the
    // bridge refuses; records are cut and batches deferred, none lost.
    let mut a = app();
    let opts = HubOptions {
        push_level: Some(log::Level::Info),
        push_backlog: 0,
        push_max_per_sec: 10_000,
        push_max_batch_bytes: 40 << 10,
        ..HubOptions::default()
    };
    let (mut hub, peer) = hub_with(opts, None);
    connect(&mut hub, &peer, &mut a);
    let big = "y".repeat(17 << 20);
    log::info!(target: "ctltest", "hugeline-0 {big}");
    for i in 1..5 {
        log::info!(target: "ctltest", "hugeline-{i} {}", "z".repeat(20_000));
    }
    let mut seen = Vec::new();
    for _ in 0..20 {
        hub.pump(&mut a);
        for m in peer.take_raw() {
            assert!(m.len() < (40 << 10) + (17 << 10) + 4096, "notification of {} bytes", m.len());
            let v: Value = serde_json::from_str(&m).unwrap();
            if v["method"] == "log" {
                seen.extend(
                    v["params"]["records"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|r| r["msg"].as_str().unwrap_or("").starts_with("hugeline-"))
                        .cloned(),
                );
            }
        }
    }
    assert_eq!(
        seen.len(),
        5,
        "every record arrives: {:?}",
        seen.iter().map(|r| r["msg"].as_str().unwrap()[..10].to_string()).collect::<Vec<_>>()
    );
    let first = &seen[0];
    assert!(first["msg"].as_str().unwrap().starts_with("hugeline-0 yyy"));
    assert!(first["msg"].as_str().unwrap().len() <= (16 << 10) + 3);
    assert_eq!(first["truncated"], "hugeline-0 ".len() + (17 << 20));
    assert!(seen[1..].iter().all(|r| r["truncated"].as_u64() == Some(20_000 + "hugeline-1 ".len() as u64)));
}

#[test]
fn backlog_is_resent_on_connect() {
    let mut a = app();
    log::info!(target: "ctltest", "marker-before-connect");
    let (mut hub, peer) = hub_with(HubOptions { push_level: Some(log::Level::Info), push_backlog: 200, ..HubOptions::default() }, None);
    peer.connect();
    hub.pump(&mut a);
    let mut msgs = peer.take();
    assert_eq!(msgs[0]["method"], "engine.hello");
    // Other tests log concurrently into the same global ring; keep pumping a few batches.
    for _ in 0..10 {
        hub.pump(&mut a);
        msgs.extend(peer.take());
    }
    let found = msgs
        .iter()
        .filter(|m| m["method"] == "log")
        .flat_map(|l| l["params"]["records"].as_array().unwrap().clone())
        .any(|r| r["msg"] == "marker-before-connect");
    assert!(found, "records from before the connection are pushed as backlog");
}

#[test]
fn control_methods_report_status_quit_and_set_push_level() {
    let mut a = app();
    let (mut hub, peer) = hub_with(HubOptions { push_level: Some(log::Level::Info), push_backlog: 0, ..HubOptions::default() }, None);
    connect(&mut hub, &peer, &mut a);
    peer.request(0, "engine.info", json!({}));
    peer.request(1, "control.status", json!({}));
    peer.request(2, "control.log_push", json!({"level": "off"}));
    peer.request(3, "control.log_push", json!({"level": "loud"}));
    hub.pump(&mut a);
    let r = replies(&peer)[1..].to_vec();
    assert_eq!(r[0]["result"]["connected"], true);
    assert_eq!(r[0]["result"]["client_name"], "test-engine");
    assert!(r[0]["result"]["stats"]["requests"].as_u64().unwrap() >= 1);
    assert_eq!(r[1]["result"]["push_level"], "off");
    assert_eq!(r[2]["error"]["code"], codes::INVALID_PARAMS);
    assert!(r[2]["error"]["data"]["hint"].as_str().unwrap().contains("warn"));
    log::warn!(target: "ctltest", "marker-after-off");
    hub.pump(&mut a);
    assert!(peer.take().iter().all(|m| m["method"] != "log"), "push disabled");

    let d = a.call("rpc.discover", json!({"group": "control"})).unwrap();
    let names: Vec<&str> = d["methods"].as_array().unwrap().iter().filter_map(|m| m["name"].as_str()).collect();
    assert_eq!(names, ["control.log_push", "control.quit", "control.status"]);
    assert!(d["methods"].as_array().unwrap().iter().all(|m| m["scriptable"] == false), "control.* is not callable from Lua");

    assert!(!hub.quit_requested());
    peer.request(4, "control.quit", json!({}));
    hub.pump(&mut a);
    assert!(hub.quit_requested());
    assert_eq!(replies(&peer)[0]["result"]["quitting"], true);
}

#[test]
fn paused_start_and_launch_id_come_from_the_url() {
    let mut a = app();
    assert!(!a.control.paused);
    let (mut hub, peer) = hub_with(quiet(), Some("ws://127.0.0.1:47999/engine/e4?paused=1"));
    hub.pump(&mut a); // first pump pauses even before the connection exists
    assert!(a.control.paused);
    assert_eq!(a.update(1.0), 0, "paused: no ticks");
    let h = connect(&mut hub, &peer, &mut a);
    assert_eq!(h["launch"], "e4");
}

#[test]
fn disabled_hub_is_inert() {
    let mut a = app();
    let mut hub = Hub::start(ControlConfig::default());
    assert!(!hub.enabled() && !hub.connected() && !hub.busy());
    assert_eq!(hub.pump(&mut a), 0);
    assert!(a.api.info("control.status").is_none(), "no control.* methods without a hub link");
    // Non-loopback targets are refused (the control plane is local-only).
    let remote = Hub::start(ControlConfig { url: Some("ws://example.com:47800/engine".into()), token: None, client_name: "x".into() });
    assert!(!remote.enabled());
    let bad = Hub::start(ControlConfig { url: Some("http://127.0.0.1/".into()), token: None, client_name: "x".into() });
    assert!(!bad.enabled());
}

#[test]
fn config_from_args() {
    let a = |v: &[&str]| ControlConfig::from_env_and_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let c = a(&["game", "--control=ws://127.0.0.1:5/engine", "--control-token=tok", "--control-name=web"]);
    assert_eq!((c.url.as_deref(), c.token.as_deref(), c.client_name.as_str()), (Some("ws://127.0.0.1:5/engine"), Some("tok"), "web"));
    let c = a(&["game", "--control", "ws://127.0.0.1:6/engine", "--control-token", "t2"]);
    assert_eq!((c.url.as_deref(), c.token.as_deref()), (Some("ws://127.0.0.1:6/engine"), Some("t2")));
    let c = a(&["game", "--control", "--mode=nogpu"]);
    assert!(c.is_auto());
    let c = a(&["game", "--control=auto"]);
    assert!(c.is_auto());
}

/// Golden: a scripted control session through the hub gives the same state hash natively and
/// under wasm/node, and the same as calling the API directly. The session covers spawns, a
/// batch, steps, snapshot.save/load, an INVALID_PARAMS reply, a failing atomic batch (rolled
/// back), a deferred call completed by a frame, and a final hashed step.
#[test]
fn golden_hash_of_a_scripted_session() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    let mut id = 0;
    let mut req = |m: &str, p: Value| {
        id += 1;
        peer.request(id, m, p);
    };
    req("sim.pause", json!({}));
    for i in 0..8 {
        req(
            "entity.spawn",
            json!({"name": format!("b{i}"), "components": {"core.Transform2D": {"pos": [i as f32, 0.5]}, "ctltest.Vel": {"v": [0.25 * i as f32, -1.0]}}}),
        );
    }
    req("rpc.batch", json!({"calls": [{"method": "sim.step", "params": {"ticks": 60}}, {"method": "sim.seed", "params": {"seed": 11}}]}));
    req("sim.step", json!({"ticks": 120}));
    req("snapshot.save", json!({"slot": "g"})); // id 12
    req("sim.step", json!({"ticks": 30}));
    req("sim.step", json!({"ticks": "many"})); // id 14: INVALID_PARAMS, no effect
    let failing = json!({"atomic": true, "calls": [
        {"method": "sim.step", "params": {"ticks": 10}},
        {"method": "entity.get", "params": {"entity": "999v9"}},
    ]});
    req("rpc.batch", failing); // id 15: rolled back
    req("snapshot.load", json!({"slot": "g"})); // back to tick 180
    req("test.later", json!({"frames": 1, "value": "d"})); // id 17: deferred
    hub.pump(&mut a);
    a.update(0.0); // paused: no tick, the Frame system completes the deferred call
    hub.pump(&mut a);
    req("sim.step", json!({"ticks": 90, "hash": true})); // id 18
    hub.pump(&mut a);
    let r = replies(&peer);
    let by_id = |n: u64| r.iter().find(|m| m["id"] == n).unwrap_or_else(|| panic!("no reply {n}: {r:?}"));
    for m in &r {
        if ![14, 15].contains(&m["id"].as_u64().unwrap()) {
            assert!(m.get("error").is_none(), "{m}");
        }
    }
    assert_eq!(by_id(14)["error"]["code"], codes::INVALID_PARAMS);
    assert!(by_id(14)["error"]["data"]["hint"].is_string(), "{}", by_id(14));
    assert_eq!((by_id(15)["result"]["failed"].clone(), by_id(15)["result"]["rolled_back"].clone()), (json!(1), json!(true)));
    assert_eq!(by_id(17)["result"]["value"], "d");
    assert_eq!(by_id(18)["result"]["tick"], 270, "{}", by_id(18));
    let hash = by_id(18)["result"]["hash"].as_str().unwrap().to_string();

    // The same calls made directly.
    let mut b = app();
    b.call("sim.pause", json!({})).unwrap();
    for i in 0..8 {
        b.call(
            "entity.spawn",
            json!({"name": format!("b{i}"), "components": {"core.Transform2D": {"pos": [i as f32, 0.5]}, "ctltest.Vel": {"v": [0.25 * i as f32, -1.0]}}}),
        )
        .unwrap();
    }
    b.step(60);
    b.seed(11);
    b.step(120);
    b.call("snapshot.save", json!({"slot": "g"})).unwrap();
    b.step(30);
    b.call("snapshot.load", json!({"slot": "g"})).unwrap();
    b.step(90);
    assert_eq!(b.state_hash_hex(), hash, "hub path and direct calls must agree");
    eprintln!("golden control hash = {hash}");
    // `cargo xtask golden --update` (GV_UPDATE_GOLDEN=1) rewrites the expected value natively.
    #[cfg(not(target_os = "emscripten"))]
    if std::env::var_os("GV_UPDATE_GOLDEN").is_some() {
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden/control_session.hash"), format!("{hash}\n")).unwrap();
        return;
    }
    assert_eq!(hash, GOLDEN.trim(), "golden changed: if intended, run `cargo xtask golden --update`");
}
const GOLDEN: &str = include_str!("golden/control_session.hash");

/// Cost of the per-frame pump when nothing arrives, and of one request through the hub
/// (dispatch + JSON in/out) without a transport. Numbers go to docs/systems/control.md.
#[test]
fn pump_costs() {
    let mut a = app();
    let (mut hub, peer) = hub_with(quiet(), None);
    connect(&mut hub, &peer, &mut a);
    let n = 20_000u32;
    let t0 = gv_core::perf::now();
    for _ in 0..n {
        hub.pump(&mut a);
    }
    let idle_us = (gv_core::perf::now() - t0) * 1e6 / n as f64;
    let m = 2_000u64;
    let t0 = gv_core::perf::now();
    for i in 0..m {
        peer.request(i + 1, "sim.status", json!({}));
        hub.pump(&mut a);
        peer.take_raw();
    }
    let req_us = (gv_core::perf::now() - t0) * 1e6 / m as f64;
    eprintln!("idle pump {idle_us:.2} us; sim.status through the hub {req_us:.1} us");
    assert!(idle_us < 200.0 && req_us < 5_000.0, "idle {idle_us} us, request {req_us} us");
}
