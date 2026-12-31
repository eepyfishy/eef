use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Value, json};
use tokio::sync::RwLock;
use tokio::task::JoinHandle;

use crate::event::{Event, EventBus};

pub struct WorldState {
    state: RwLock<State>,
    started: Instant,
}

#[derive(Default)]
struct State {
    event_loss_count: u64,
    applications: BTreeMap<String, Value>,
    nodes: BTreeMap<String, Value>,
    /// The owner's display names (crate::node_names), over each eef node's own.
    display_names: BTreeMap<String, String>,
    tasks: BTreeMap<String, Value>,
    sensors: BTreeMap<String, Value>,
    gpio: BTreeMap<String, Value>,
    services: BTreeMap<String, Value>,
    clipboard: Option<String>,
    screen_content: Option<String>,
    network_status: String,
}

impl WorldState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: RwLock::new(State {
                network_status: "unknown".into(),
                ..State::default()
            }),
            started: Instant::now(),
        })
    }

    /// Whether this node already said the same a moment ago.
    pub(crate) async fn leaves(&self, id: &str, leaving: &eefn::leaving::Leaving) -> bool {
        let state = self.state.read().await;
        let said = state.nodes.get(id).map_or(&Value::Null, |n| &n["leaving"]);
        let at = eefn::protocol::now_ms() + u64::from(leaving.in_s) * 1000;
        let same = said["at_ms"]
            .as_u64()
            .is_some_and(|old| at.abs_diff(old) < 30_000);
        same && said["why"] == json!(leaving.why)
    }

    pub fn start(self: &Arc<Self>, bus: &EventBus) -> JoinHandle<()> {
        self.event_listener(bus.subscribe())
    }

    pub(crate) fn event_listener(
        self: &Arc<Self>,
        mut events: tokio::sync::broadcast::Receiver<Event>,
    ) -> JoinHandle<()> {
        let world = self.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => world.apply(event).await,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(count)) => {
                        let mut state = world.state.write().await;
                        state.event_loss_count = state.event_loss_count.saturating_add(count);
                        tracing::warn!(count, "world observer missed events; state may be stale");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    pub(crate) async fn apply(&self, event: Event) {
        let mut state = self.state.write().await;
        match event.topic.as_str() {
            "application.launched" => {
                if let Some(name) = event.data.get("name").and_then(Value::as_str) {
                    state.applications.insert(
                        name.into(),
                        json!({"name": name, "pid": event.data.get("pid"), "running": true}),
                    );
                }
            }
            "application.closed" => {
                if let Some(name) = event.data.get("name").and_then(Value::as_str) {
                    if let Some(app) = state.applications.get_mut(name) {
                        app["running"] = Value::Bool(false);
                    }
                }
            }
            "node.connected" => {
                if let Some(id) = event.data.get("node_id").and_then(Value::as_str) {
                    let own = event.data["name"].as_str().unwrap_or(id);
                    let name = state.display_names.get(id).map_or(own, String::as_str);
                    // Still to come, when it only connected again meanwhile.
                    let old = state.nodes.get(id).map(|node| node["leaving"].clone());
                    let soon = |leaving: &Value| {
                        let at = leaving["at_ms"].as_u64();
                        at.is_some_and(|at| at > eefn::protocol::now_ms())
                    };
                    let leaving = old.filter(soon);
                    let mut node = json!({
                        "node_id": id, "name": name, "node_name": own,
                        "network":event.data.get("network"),
                        "capabilities": event.data.get("capabilities").cloned().unwrap_or_else(|| json!([])), "connected": true,
                        "last_seen_ms":eefn::protocol::now_ms(),"connected_since_ms":eefn::protocol::now_ms(),"specs":event.data.get("specs"),"models":event.data.get("models"),"metadata":event.data.get("metadata"),
                    });
                    if let Some(leaving) = leaving {
                        node["leaving"] = leaving;
                    }
                    state.nodes.insert(id.into(), node);
                }
            }
            "node.renamed" => {
                if let Some(id) = event.data.get("node_id").and_then(Value::as_str) {
                    let name = event.data.get("name").and_then(Value::as_str);
                    rename(&mut state, id, name.map(str::to_owned));
                }
            }
            "node.updated" => {
                if let Some(id) = event.data.get("node_id").and_then(Value::as_str) {
                    if let Some(node) = state.nodes.get_mut(id) {
                        let now = eefn::protocol::now_ms();
                        node["last_seen_ms"] = json!(now);
                        // It was called off: a minute after its time it is still here.
                        let at = node["leaving"]["at_ms"].as_u64();
                        if at.is_some_and(|at| now > at + 60_000) {
                            node.as_object_mut().map(|node| node.remove("leaving"));
                        }
                        if let Some(load) = event.data.get("load") {
                            node["load"] = load.clone();
                        }
                        if let Some(telemetry) = event.data.get("telemetry") {
                            node["telemetry"] = telemetry.clone();
                        }
                        if let Some(caps) = event.data.get("capabilities") {
                            node["capabilities"] = caps.clone();
                        }
                    }
                }
            }
            eefn::leaving::LEAVING => {
                let id = event.data["node_id"].as_str().unwrap_or_default();
                if let Some(node) = state.nodes.get_mut(id) {
                    let in_s = event.data["in_s"].as_u64().unwrap_or(0);
                    let now = eefn::protocol::now_ms();
                    node["leaving"] = json!({"why": event.data["why"], "at_ms": now + in_s * 1000});
                }
            }
            "node.disconnected" => {
                if let Some(id) = event.data.get("node_id").and_then(Value::as_str) {
                    if let Some(node) = state.nodes.get_mut(id) {
                        node["connected"] = Value::Bool(false);
                    }
                }
            }
            "task.started" => {
                if let Some(id) = event.data.get("task_id").and_then(Value::as_str) {
                    let mut task = event.data.clone();
                    task["id"] = Value::String(id.into());
                    task["status"] = Value::String("running".into());
                    state.tasks.insert(id.into(), task);
                }
            }
            "task.completed" => {
                if let Some(id) = event.data.get("task_id").and_then(Value::as_str) {
                    if let Some(task) = state.tasks.get_mut(id) {
                        task["status"] = Value::String(
                            if event
                                .data
                                .get("success")
                                .and_then(Value::as_bool)
                                .unwrap_or(true)
                            {
                                "completed"
                            } else {
                                "failed"
                            }
                            .into(),
                        );
                        task["progress"] = json!(1.0);
                    }
                }
            }
            "sensor.updated" => {
                if let Some(object) = event.data.as_object() {
                    for (key, value) in object {
                        if key != "node_id" {
                            state.sensors.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            "gpio.changed" => {
                if let Some(pin) = event.data.get("pin") {
                    state.gpio.insert(
                        pin.to_string().trim_matches('"').into(),
                        event.data.get("value").cloned().unwrap_or(Value::Null),
                    );
                }
            }
            "service.connected" | "service.disconnected" => {
                if let Some(name) = event.data.get("name").and_then(Value::as_str) {
                    state.services.insert(
                        name.into(),
                        json!({"name": name, "connected": event.topic.ends_with("connected")}),
                    );
                }
            }
            "clipboard.updated" => {
                state.clipboard = event
                    .data
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }
            "network.changed" => {
                if let Some(value) = event.data.get("status").and_then(Value::as_str) {
                    state.network_status = value.into();
                }
            }
            _ => {}
        }
    }

    /// Start from the saved display names (crate::node_names).
    pub async fn set_display_names(&self, names: BTreeMap<String, String>) {
        let mut state = self.state.write().await;
        for (id, name) in names {
            rename(&mut state, &id, Some(name));
        }
    }

    /// List nodes of the last run as offline (crate::last_seen).
    pub async fn restore(&self, nodes: impl IntoIterator<Item = Value>) {
        let mut state = self.state.write().await;
        for mut node in nodes {
            let Some(id) = node["node_id"].as_str().map(str::to_owned) else {
                continue;
            };
            let own = node["node_name"].as_str().unwrap_or(&id);
            let name = state.display_names.get(&id).map_or(own, String::as_str);
            node["name"] = json!(name);
            node["connected"] = json!(false);
            node["capabilities"] = json!([]);
            state.nodes.entry(id).or_insert(node);
        }
    }

    /// Every node it lists, as the pages get them.
    pub async fn nodes(&self) -> Vec<Value> {
        self.state.read().await.nodes.values().cloned().collect()
    }

    pub async fn event_loss_count(&self) -> u64 {
        self.state.read().await.event_loss_count
    }

    pub async fn summary(&self) -> Value {
        let state = self.state.read().await;
        json!({
            "event_loss_count":state.event_loss_count,
            "state_may_be_stale":state.event_loss_count > 0,
            "running_applications": state.applications.values().filter(|app| app.get("running").and_then(Value::as_bool) == Some(true)).collect::<Vec<_>>(),
            "connected_nodes": state.nodes.values().filter(|node| node.get("connected").and_then(Value::as_bool) == Some(true)).collect::<Vec<_>>(),
            "devices":state.nodes.values().collect::<Vec<_>>(),
            "active_tasks": state.tasks.values().collect::<Vec<_>>(),
            "sensors": state.sensors,
            "gpio_states": state.gpio,
            "services": state.services,
            "clipboard": state.clipboard,
            "screen_content": state.screen_content,
            "network_status": state.network_status,
            "uptime": self.started.elapsed().as_secs_f64(),
        })
    }
}

/// Show the owner's display name for an eef node, or its own name again.
fn rename(state: &mut State, id: &str, name: Option<String>) {
    match &name {
        Some(name) => state.display_names.insert(id.into(), name.clone()),
        None => state.display_names.remove(id),
    };
    if let Some(node) = state.nodes.get_mut(id) {
        let own = node["node_name"].as_str().unwrap_or(id).to_owned();
        node["name"] = json!(name.unwrap_or(own));
    }
}

/// The display telemetry in one 0.4 heartbeat, for the dashboard's node
/// cards. Only fields the eef node measures are kept: 0.4 eef nodes send a
/// GPU load of zero and an empty GPU model as placeholders, so those count as
/// not reported. Anything missing or out of range is left out.
pub fn heartbeat_telemetry(heartbeat: &Value, received_ms: u64) -> Value {
    let ratio = |value: &Value| {
        value
            .as_f64()
            .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    };
    let mut telemetry = serde_json::Map::new();
    telemetry.insert("received_ms".into(), json!(received_ms));
    if let Some(cpu) = ratio(&heartbeat["load"]["cpu"]) {
        telemetry.insert("cpu".into(), json!(cpu));
    }
    if let Some(memory) = heartbeat
        .get("memory_availability")
        .and_then(eefn::protocol::MemoryAvailability::from_value)
    {
        telemetry.insert("ram_total_bytes".into(), json!(memory.total_bytes));
        telemetry.insert(
            "ram_used_bytes".into(),
            json!(memory.total_bytes - memory.available_bytes),
        );
    } else if let Some(used) = ratio(&heartbeat["load"]["ram"]) {
        telemetry.insert("ram_used_ratio".into(), json!(used));
        if let Some(total) = heartbeat["specs"]["ram_mb"].as_u64().filter(|mb| *mb > 0) {
            telemetry.insert("ram_total_bytes".into(), json!(total * 1024 * 1024));
        }
    }
    if let Some(free) = heartbeat["specs"]["storage_gb"].as_u64() {
        telemetry.insert("disk_free_gb".into(), json!(free));
    }
    if let Some(model) = heartbeat["specs"]["gpu_model"]
        .as_str()
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        telemetry.insert(
            "gpu_model".into(),
            json!(model.chars().take(120).collect::<String>()),
        );
    }
    if let Some(vram) = heartbeat["specs"]["gpu_vram_mb"]
        .as_u64()
        .filter(|mb| *mb > 0)
    {
        telemetry.insert("gpu_vram_mb".into(), json!(vram));
    }
    if let Some(displays) = heartbeat
        .get("displays")
        .and_then(eefn::displays::from_value)
    {
        telemetry.insert("displays".into(), json!(displays));
    }
    if let Some(disks) = heartbeat.get("disks").and_then(eefn::disks::from_value) {
        telemetry.insert("disks".into(), json!(disks));
    }
    // NVIDIA cards: use, memory, temperature and CUDA, where the driver gives them.
    if let Some(gpus) = heartbeat
        .get("gpus")
        .and_then(eefn::gpu_sensors::from_value)
    {
        telemetry.insert("gpus".into(), json!(gpus));
    }
    // Model backends: llama.cpp (the default) and the optional Ollama.
    if let Some(backends) = heartbeat
        .get("backends")
        .and_then(eefn::backends::from_value)
    {
        telemetry.insert("backends".into(), json!(backends));
    }
    // Modules recorded as enabled on that PC (its modules.json).
    if let Some(modules) = heartbeat
        .get("modules")
        .and_then(eefn::modules::ids_from_value)
    {
        telemetry.insert("modules".into(), json!(modules));
    }
    // The eef node's own version, and whether its bypass switch is on.
    if let Some(version) = heartbeat["eefn_version"].as_str().filter(|v| {
        (1..=64).contains(&v.len())
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
    }) {
        telemetry.insert("version".into(), json!(version));
    }
    if let Some(bypass) = heartbeat["bypass"].as_bool() {
        telemetry.insert("bypass".into(), json!(bypass));
    }
    // The person's own use against the eef node's busy limits, and any override.
    if let Some(usage) = heartbeat
        .get("local_usage")
        .and_then(eefn::local_activity::Usage::from_value)
    {
        telemetry.insert("local_usage".into(), json!(usage));
    }
    Value::Object(telemetry)
}

#[cfg(test)]
mod tests {
    #[test]
    fn heartbeat_telemetry_keeps_measured_fields_and_drops_placeholders() {
        let full = super::heartbeat_telemetry(
            &json!({"load":{"cpu":0.25,"ram":0.5,"gpu":0.0,"queue":0},
                "specs":{"ram_mb":16384,"storage_gb":120,"gpu_model":"","gpu_vram_mb":0},
                "memory_availability":{"schema_version":1,"total_bytes":8000,"available_bytes":2000}}),
            7,
        );
        assert_eq!(
            full,
            json!({"received_ms":7,"cpu":0.25,"ram_total_bytes":8000,"ram_used_bytes":6000,"disk_free_gb":120})
        );
        // An older eef node without the memory sample falls back to its load ratio.
        let older = super::heartbeat_telemetry(
            &json!({"load":{"cpu":2.0,"ram":0.5},"specs":{"ram_mb":1024,"gpu_model":"GPU X","gpu_vram_mb":4096}}),
            1,
        );
        assert_eq!(
            older,
            json!({"received_ms":1,"ram_used_ratio":0.5,"ram_total_bytes":1073741824u64,"gpu_model":"GPU X","gpu_vram_mb":4096})
        );
        assert_eq!(
            super::heartbeat_telemetry(&json!({}), 3),
            json!({"received_ms":3})
        );
    }
    #[test]
    fn heartbeat_telemetry_keeps_a_valid_module_list_only() {
        let shown = super::heartbeat_telemetry(&json!({"modules":["eef.chat"]}), 6);
        assert_eq!(shown, json!({"received_ms":6,"modules":["eef.chat"]}));
        let none = super::heartbeat_telemetry(&json!({"modules":[]}), 6);
        assert_eq!(none, json!({"received_ms":6,"modules":[]}));
        let bad = super::heartbeat_telemetry(&json!({"modules":["Bad Id"]}), 6);
        assert_eq!(bad, json!({"received_ms":6}));
    }
    #[test]
    fn heartbeat_telemetry_keeps_the_version_and_the_bypass_switch() {
        let shown =
            super::heartbeat_telemetry(&json!({"eefn_version":"0.5.0-alpha.12","bypass":true}), 6);
        assert_eq!(
            shown,
            json!({"received_ms":6,"version":"0.5.0-alpha.12","bypass":true})
        );
        let bad = super::heartbeat_telemetry(&json!({"eefn_version":"<b>","bypass":"yes"}), 6);
        assert_eq!(bad, json!({"received_ms":6}));
    }
    #[test]
    fn heartbeat_telemetry_keeps_valid_drives_only() {
        let drives = json!([{"name":"C:","total_bytes":10,"free_bytes":4}]);
        let kept = super::heartbeat_telemetry(&json!({"disks":drives}), 1);
        assert_eq!(kept["disks"], drives);
        let bad = json!({"disks":[{"name":"C:","total_bytes":1,"free_bytes":4}]});
        assert!(super::heartbeat_telemetry(&bad, 1).get("disks").is_none());
    }
    #[test]
    fn heartbeat_telemetry_keeps_valid_displays_only() {
        let screen = json!({"bounds":{"x":0,"y":0,"width":2560,"height":1440},
            "work_area":{"x":0,"y":0,"width":2560,"height":1392},
            "scale_percent":125,"refresh_hz":165,"primary":true});
        let shown = super::heartbeat_telemetry(&json!({"displays":[screen.clone()]}), 4);
        assert_eq!(shown, json!({"received_ms":4,"displays":[screen]}));
        let mut bad = screen.clone();
        bad["bounds"]["width"] = json!(0);
        assert_eq!(
            super::heartbeat_telemetry(&json!({"displays":[bad]}), 5),
            json!({"received_ms":5})
        );
    }
    use super::*;

    #[tokio::test]
    async fn a_node_that_goes_is_known_until_it_is_back() {
        use eefn::leaving::{Leaving, Why};
        let world = WorldState::new();
        let event = |topic: &str, data: Value| Event {
            topic: topic.into(),
            data,
            timestamp_ms: 1,
        };
        let here = || event("node.connected", json!({"node_id": "pc-1", "name": "Desk"}));
        let going = |why, in_s| {
            let data = json!({"node_id": "pc-1", "why": why, "in_s": in_s});
            event("node.leaving", data)
        };
        let said = |summary: Value| summary["devices"][0]["leaving"]["why"].clone();
        world.apply(here()).await;
        assert_eq!(said(world.summary().await), Value::Null);
        world.apply(going("restart", 0)).await;
        let away = event("node.disconnected", json!({"node_id": "pc-1"}));
        world.apply(away).await;
        assert_eq!(said(world.summary().await), "restart");
        let again = |why, in_s| Leaving { why, in_s };
        assert!(world.leaves("pc-1", &again(Why::Restart, 0)).await);
        assert!(!world.leaves("pc-1", &again(Why::Computer, 0)).await);
        assert!(!world.leaves("pc-2", &again(Why::Restart, 0)).await);
        world.apply(here()).await;
        assert_eq!(said(world.summary().await), Value::Null);
        // A new connection before the time has come changes nothing.
        world.apply(going("computer", 60)).await;
        world.apply(here()).await;
        assert_eq!(said(world.summary().await), "computer");
    }

    #[tokio::test]
    async fn the_owners_display_name_shows_over_the_eef_nodes_own() {
        let world = WorldState::new();
        let event = |topic: &str, data: Value| Event {
            topic: topic.into(),
            data,
            timestamp_ms: 1,
        };
        let names = BTreeMap::from([("pc-2".into(), "Living room".into())]);
        world.set_display_names(names).await;
        for id in ["pc-1", "pc-2"] {
            let data = json!({"node_id": id, "name": format!("{id} own")});
            world.apply(event("node.connected", data)).await;
        }
        let shown = |summary: &Value, id: &str| {
            let nodes = summary["devices"].as_array().unwrap();
            let node = nodes.iter().find(|n| n["node_id"] == id).unwrap();
            let name = node["name"].as_str().unwrap();
            format!("{name} / {}", node["node_name"].as_str().unwrap())
        };
        let summary = world.summary().await;
        assert_eq!(shown(&summary, "pc-1"), "pc-1 own / pc-1 own");
        assert_eq!(shown(&summary, "pc-2"), "Living room / pc-2 own");
        let renamed = json!({"node_id": "pc-1", "name": "Gaming PC"});
        world.apply(event("node.renamed", renamed)).await;
        let cleared = json!({"node_id": "pc-2", "name": null});
        world.apply(event("node.renamed", cleared)).await;
        let summary = world.summary().await;
        assert_eq!(shown(&summary, "pc-1"), "Gaming PC / pc-1 own");
        assert_eq!(shown(&summary, "pc-2"), "pc-2 own / pc-2 own");
        // A reconnect keeps the display name.
        let again = json!({"node_id": "pc-1", "name": "pc-1 own"});
        world.apply(event("node.connected", again)).await;
        let summary = world.summary().await;
        assert_eq!(shown(&summary, "pc-1"), "Gaming PC / pc-1 own");
    }
    #[tokio::test]
    async fn observer_survives_event_loss_and_continues_with_later_updates() {
        let bus = EventBus::new(8);
        let receiver = bus.subscribe();
        for _ in 0..600 {
            bus.publish("fixture", json!({})).await;
        }
        let world = WorldState::new();
        let task = world.event_listener(receiver);
        bus.publish("network.changed", json!({"status":"online"}))
            .await;
        let updated = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while world.summary().await["network_status"] != "online" {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let finished = task.is_finished();
        let report = world.summary().await;
        task.abort();
        let _ = task.await;
        assert!(
            updated.is_ok(),
            "event loss permanently stopped world updates"
        );
        assert!(!finished, "observer exited after an event gap");
        assert!(report["event_loss_count"].as_u64().unwrap() > 0);
        assert_eq!(report["state_may_be_stale"], true);
    }
}
