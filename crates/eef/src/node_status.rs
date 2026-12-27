//! How the owner's own eef nodes are, for a module that may know it
//! (docs/MODULE-LINK.md). Only figures: nothing about programs, windows or
//! what runs there.
use serde_json::{Value, json};

/// The nodes in `world` that are the owner's own.
pub fn shown(world: &Value, own: impl Fn(&str) -> bool) -> Value {
    let nodes = world["devices"].as_array().into_iter().flatten();
    let nodes = nodes.filter(|node| node["node_id"].as_str().is_some_and(&own));
    json!({"nodes": nodes.map(node).collect::<Vec<_>>()})
}

fn node(node: &Value) -> Value {
    let telemetry = &node["telemetry"];
    let mut shown = json!({"node": node["node_id"], "name": node["name"],
        "connected": node["connected"] == true, "last_seen_ms": node["last_seen_ms"]});
    if let Some(why) = node["leaving"]["why"].as_str() {
        shown["leaving"] = json!(why);
    }
    for field in ["cpu", "ram_total_bytes", "ram_used_bytes", "disks"] {
        if let Some(value) = telemetry.get(field) {
            shown[field] = value.clone();
        }
    }
    let cards = telemetry["gpus"]["gpus"].as_array().into_iter().flatten();
    let cards = cards.map(|card| {
        let fields = [
            "name",
            "util_percent",
            "temp_c",
            "vram_total_mb",
            "vram_used_mb",
        ];
        let kept = fields.map(|field| (field.to_owned(), card[field].clone()));
        Value::Object(kept.into_iter().collect())
    });
    let cards = cards.collect::<Vec<_>>();
    if !cards.is_empty() {
        shown["gpus"] = json!(cards);
    }
    let specs = &node["specs"];
    let mut hardware = serde_json::Map::new();
    for field in ["cpu_name", "cpu_cores", "gpu_model", "platform"] {
        if let Some(value) = specs.get(field) {
            hardware.insert(field.into(), value.clone());
        }
    }
    let displays = telemetry["displays"].as_array().into_iter().flatten();
    let displays = displays.map(|display| {
        json!({"width": display["bounds"]["width"], "height": display["bounds"]["height"],
            "refresh_hz": display["refresh_hz"]})
    });
    let displays = displays.collect::<Vec<_>>();
    if !displays.is_empty() {
        hardware.insert("displays".into(), json!(displays));
    }
    if !hardware.is_empty() {
        shown["hardware"] = json!(hardware);
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_own_nodes_and_only_figures_are_shown() {
        let world = json!({"clipboard": "private", "devices": [
            {"node_id": "mine", "name": "Desk", "connected": true, "last_seen_ms": 5,
             "specs": {"hostname": "private", "cpu_name": "Chip", "cpu_cores": 8},
             "telemetry": {"cpu": 0.5, "bypass": true,
                "displays": [{"bounds": {"x": 1, "width": 1920, "height": 1080}, "refresh_hz": 60}],
                "disks": [{"name": "C:", "total_bytes": 10, "free_bytes": 4}],
                "gpus": {"driver_version": "1", "gpus": [{"name": "Card", "temp_c": 60.0, "power_w": 9.0}]}}},
            {"node_id": "lent", "name": "Private", "connected": true}]});
        let shown = shown(&world, |id| id == "mine");
        assert_eq!(shown["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(shown["nodes"][0]["disks"][0]["free_bytes"], 4);
        assert_eq!(shown["nodes"][0]["gpus"][0]["temp_c"], 60.0);
        assert_eq!(
            shown["nodes"][0]["hardware"],
            json!({"cpu_name": "Chip", "cpu_cores": 8,
                "displays": [{"width": 1920, "height": 1080, "refresh_hz": 60}]})
        );
        let text = shown.to_string();
        for hidden in ["rivate", "bypass", "power_w", "driver"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
    }
}
