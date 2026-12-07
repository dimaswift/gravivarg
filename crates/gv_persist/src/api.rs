//! `save.*` and `settings.*` API methods.
use crate::{Persist, SaveRequest, format, mid_tick, persist, queue_save};
use gv_core::{ApiError, App, JsonSchema, api::spec, json};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteParams {
    /// Save slot name: 1-64 chars of A-Z a-z 0-9 _ - (replaces an existing save of that exact
    /// name; a name differing from an existing save only in letter case is refused).
    pub name: String,
    /// Free text shown in save.list (e.g. "before the bridge"), at most 1024 characters.
    #[serde(default)]
    pub label: String,
    /// Optional PNG thumbnail, base64 (max 4 MiB). Default: the renderer's latest capture, if any.
    pub thumbnail: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NameParams {
    /// Save slot name (see save.list).
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameParams {
    /// The save to rename (see save.list).
    pub name: String,
    /// Its new name: 1-64 chars of A-Z a-z 0-9 _ -, not taken (also not in another letter case).
    pub to: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InfoParams {
    /// Save slot name (see save.list).
    pub name: String,
    /// Include the PNG thumbnail as base64 (`thumbnail_png_base64`).
    #[serde(default)]
    pub thumbnail: bool,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutosaveParams {
    /// Autosave every N ticks; 0 turns autosave off. Omit to keep the current interval.
    pub every_ticks: Option<u64>,
    /// Number of autosave slots kept (autosave, autosave-1, ...), at least 1. Omit to keep.
    pub keep: Option<usize>,
    /// Write an autosave right now (rotating the older ones).
    #[serde(default)]
    pub now: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsGetParams {
    /// Dotted key, e.g. "audio.master_volume". Omit for all settings.
    pub key: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsSetParams {
    /// Dotted key, e.g. "audio.master_volume" (intermediate objects are created).
    pub key: String,
    /// Any JSON value; null removes the key.
    pub value: Value,
}

fn autosave_json(p: &Persist) -> Value {
    json!({"every_ticks": p.autosave_every_ticks, "keep": p.autosave_keep, "last_tick": p.last_autosave_tick})
}

pub(crate) fn register(app: &mut App) {
    let api = &mut app.api;
    api.add(
        "save.write",
        spec("save", "Save the game to a named slot (header + snapshot); inside a tick it is written at the end of that tick")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"name": "slot1", "label": "before the bridge"})),
        |app, p: WriteParams| {
            crate::validate_name(&p.name)?;
            if p.name.to_ascii_lowercase().starts_with("autosave") {
                return Err(ApiError::invalid(format!("'{}' is reserved for autosaves", p.name))
                    .hint("pick another name, or use save.autosave {\"now\": true}"));
            }
            let thumbnail = match &p.thumbnail {
                None => None,
                Some(b64) => {
                    let png = format::base64_decode(b64)
                        .map_err(|e| ApiError::invalid(format!("thumbnail: {e}")).hint("pass a base64-encoded PNG"))?;
                    if !format::is_png(&png) || png.len() > format::MAX_THUMBNAIL_LEN {
                        return Err(ApiError::invalid("thumbnail is not a PNG (or larger than 4 MiB)")
                            .hint("pass a base64-encoded PNG, e.g. from render.screenshot"));
                    }
                    Some(png)
                }
            };
            let req = SaveRequest { name: p.name.clone(), label: p.label, thumbnail, autosave: false };
            if mid_tick(app) {
                queue_save(app, req)?;
                return Ok(json!({
                    "name": p.name,
                    "queued": true,
                    "note": "written at the end of this tick (after PostTick, before the next tick): snapshots are taken between ticks"
                }));
            }
            let s = crate::write_save(app, req)?;
            Ok(serde_json::to_value(s).unwrap_or(Value::Null))
        },
    );
    api.add(
        "save.load",
        spec("save", "Restore a save (control plane only); reports package differences and orphaned mod data")
            .mutates()
            .control_only()
            .example(json!({"name": "slot1"})),
        |app, p: NameParams| Ok(serde_json::to_value(crate::load_save(app, &p.name)?).unwrap_or(Value::Null)),
    );
    api.add(
        "save.list",
        spec("save", "Saves (newest first) with header info, plus storage backend (persistent? flushed?) and autosave policy").host(),
        |app, _: NoParams| {
            let saves = crate::list_saves(app)?;
            let p = persist(app)?;
            Ok(json!({
                "storage": p.storage_name(),
                "location": p.storage_location(),
                "persistent": p.storage.persistent(),
                "flushed": p.storage.flushed(),
                "saves": saves,
                "queued": p.queued(),
                "autosave": autosave_json(&p),
                "stats": p.stats,
            }))
        },
    );
    api.add(
        "save.info",
        spec("save", "One save's header (engine/package versions, tick, hash, label), optionally with its thumbnail")
            .host()
            .example(json!({"name": "slot1", "thumbnail": false})),
        |app, p: InfoParams| {
            let (info, thumb) = crate::save_info(app, &p.name, p.thumbnail)?;
            let mut v = serde_json::to_value(info).unwrap_or(Value::Null);
            if p.thumbnail {
                v["thumbnail_png_base64"] = json!(thumb.as_deref().map(format::base64_encode));
            }
            Ok(v)
        },
    );
    api.add(
        "save.delete",
        spec("save", "Delete a save slot").mutates().no_rollback().host().example(json!({"name": "slot1"})),
        |app, p: NameParams| {
            let existed = crate::delete_save(app, &p.name)?;
            if !existed {
                let ps = persist(app)?;
                return Err(crate::not_found(&ps, &p.name));
            }
            Ok(json!({"name": p.name, "deleted": true}))
        },
    );
    api.add(
        "save.rename",
        spec("save", "Give a save another name (refused when the name is taken)")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"name": "slot1", "to": "bridge-done"})),
        |app, p: RenameParams| {
            crate::rename_save(app, &p.name, &p.to)?;
            Ok(json!({"name": p.to, "from": p.name, "renamed": true}))
        },
    );
    api.add(
        "save.autosave",
        spec("save", "Get/set the autosave policy (every N ticks, slots kept); now=true writes one immediately")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"every_ticks": 3600, "keep": 3})),
        |app, p: AutosaveParams| {
            {
                let mut ps = persist(app)?;
                if let Some(k) = p.keep {
                    if k == 0 || k > 100 {
                        return Err(ApiError::invalid(format!("keep must be 1..=100, got {k}")).hint("e.g. {\"keep\": 3}"));
                    }
                    ps.autosave_keep = k;
                }
                if let Some(n) = p.every_ticks {
                    ps.autosave_every_ticks = n;
                    ps.last_autosave_tick = Some(app.world.tick);
                }
            }
            let mut out = json!({});
            if p.now {
                let req = SaveRequest { name: "autosave".into(), label: String::new(), thumbnail: None, autosave: true };
                if mid_tick(app) {
                    queue_save(app, req)?;
                    out["queued"] = json!(true);
                } else {
                    out["written"] = serde_json::to_value(crate::write_save(app, req)?).unwrap_or(Value::Null);
                }
            }
            out["autosave"] = autosave_json(&*persist(app)?);
            Ok(out)
        },
    );
    api.add(
        "settings.get",
        spec("settings", "Read user settings (non-simulation JSON: audio, graphics, controls); key is dotted")
            .host()
            .example(json!({"key": "audio.master_volume"})),
        |app, p: SettingsGetParams| {
            let v = crate::get_setting(app, p.key.as_deref())?;
            Ok(json!({"key": p.key, "value": v, "exists": v.is_some()}))
        },
    );
    api.add(
        "settings.set",
        spec("settings", "Set a user setting (dotted key, any JSON; null removes) and persist settings.json")
            .host()
            .mutates()
            .no_rollback()
            .example(json!({"key": "audio.master_volume", "value": 0.8})),
        |app, p: SettingsSetParams| {
            let old = crate::set_setting(app, &p.key, p.value.clone())?;
            Ok(json!({"key": p.key, "value": p.value, "previous": old}))
        },
    );
}
