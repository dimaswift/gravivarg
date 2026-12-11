//! Projects: the machines a player builds, by name (docs/systems/editor.md).
//!
//! A project is a save (`save.*`, gv_persist) named `project-<name>`: the whole world as it was
//! saved, so it opens exactly as it was. `project.new` starts again from the scene the game
//! booted; `project.open` puts a project back, in stasis; `project.save` writes the world under
//! the current project's name (or a new one). The current project is host state.
use crate::editor;
use gv_core::{ApiError, App, Deserialize, JsonSchema, Plugin, Value, json, spec};

/// Save names of projects start with this.
pub const PREFIX: &str = "project-";
/// Longest project name (a save name is at most 64 characters).
pub const MAX_NAME: usize = 64 - PREFIX.len();

/// Host state: the open project and the scene `project.new` starts from.
#[derive(Default)]
pub struct Projects {
    /// The open project, if it has a name yet.
    pub current: Option<String>,
    /// The scene the game booted (what a new project starts from); None = none.
    pub scene: Option<String>,
}

/// A project name: 1 to 56 characters of A-Z a-z 0-9 _ -.
pub fn check_name(name: &str) -> Result<(), ApiError> {
    let ok = !name.is_empty() && name.len() <= MAX_NAME && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-');
    if ok {
        Ok(())
    } else {
        Err(ApiError::invalid(format!("'{name}' is not a project name"))
            .hint(format!("use 1 to {MAX_NAME} letters, digits, - and _ (e.g. \"gearbox-2\")")))
    }
}

fn save_name(name: &str) -> String {
    format!("{PREFIX}{name}")
}

fn projects(app: &App) -> std::cell::RefMut<'_, Projects> {
    app.world.runtime_mut::<Projects>().expect("the project plugin inserts its state")
}

/// A `save.*` error about `project-<name>`, told in project names.
fn about_project(e: ApiError) -> ApiError {
    let mut e = e;
    e.message = e.message.replace(&format!("save '{PREFIX}"), "project '").replace(PREFIX, "");
    if let Some(s) = e.data.get_mut("similar").and_then(Value::as_array_mut) {
        for v in s.iter_mut() {
            if let Some(n) = v.as_str().and_then(|n| n.strip_prefix(PREFIX)) {
                *v = json!(n);
            }
        }
    }
    if let Some(o) = e.data.as_object_mut() {
        o.remove("saves");
        if o.contains_key("hint") {
            o.insert("hint".into(), json!("project.list shows the projects"));
        }
    }
    e
}

fn list(app: &mut App) -> Result<Value, ApiError> {
    let saves = app.call("save.list", json!({}))?;
    let list: Vec<Value> = saves["saves"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let name = s["name"].as_str()?.strip_prefix(PREFIX)?;
            let h = &s["header"];
            Some(json!({
                "name": name,
                "label": h["label"],
                "tick": h["tick"],
                "unix_time": h["unix_time"],
                "entities": h["entities"],
                "error": s.get("error"),
            }))
        })
        .collect();
    let p = projects(app);
    Ok(json!({"current": p.current, "projects": list, "storage": saves["storage"], "persistent": saves["persistent"]}))
}

fn save(app: &mut App, name: Option<String>, label: Option<String>) -> Result<Value, ApiError> {
    let name = match name.or_else(|| projects(app).current.clone()) {
        Some(n) => n,
        None => {
            return Err(
                ApiError::invalid("project.save: the project has no name yet").hint("pass name (project.save {\"name\": \"gearbox\"})")
            );
        }
    };
    check_name(&name)?;
    let label = match label {
        Some(l) => l,
        None => app
            .call("save.info", json!({"name": save_name(&name)}))
            .ok()
            .and_then(|i| i["header"]["label"].as_str().map(str::to_string))
            .unwrap_or_default(),
    };
    let r = app.call("save.write", json!({"name": save_name(&name), "label": label})).map_err(about_project)?;
    projects(app).current = Some(name.clone());
    Ok(json!({"name": name, "label": label, "tick": r["tick"], "queued": r.get("queued")}))
}

fn open(app: &mut App, name: &str) -> Result<Value, ApiError> {
    check_name(name)?;
    let r = app.call("save.load", json!({"name": save_name(name)})).map_err(about_project)?;
    app.control.paused = true;
    editor::forget(app);
    projects(app).current = Some(name.to_string());
    Ok(json!({"name": name, "tick": r["tick"], "warnings": r.get("warnings"), "mode": "stasis"}))
}

fn new(app: &mut App, name: Option<String>) -> Result<Value, ApiError> {
    if let Some(n) = &name {
        check_name(n)?;
    }
    let Some(scene) = projects(app).scene.clone() else {
        return Err(
            ApiError::bad_state("project.new: this game booted no scene to start from").hint("start the game with a scene (--scene=...)")
        );
    };
    // A new project is made of the packages' materials and tools, not of what the last one
    // defined; the scene may add its own.
    let materials = crate::body::reset(app);
    let kit = crate::tool::reset(app);
    let r = match app.call("scene.load", json!({"path": scene, "clear": true})) {
        Ok(r) => r,
        Err(e) => {
            crate::body::put_back(app, materials);
            crate::tool::put_back(app, kit);
            return Err(e);
        }
    };
    app.control.paused = true;
    editor::forget(app);
    // Nothing of the project before is heard in the new one: the effect pool empties itself
    // when it sees that a scene replaced the world (effect.rs, `pool_now`).
    editor::expand_kits_in_stasis(app);
    projects(app).current = name.clone();
    Ok(json!({"name": name, "scene": scene, "pending": r.get("pending"), "mode": "stasis"}))
}

fn delete(app: &mut App, name: &str) -> Result<Value, ApiError> {
    check_name(name)?;
    app.call("save.delete", json!({"name": save_name(name)})).map_err(about_project)?;
    let mut p = projects(app);
    if p.current.as_deref() == Some(name) {
        p.current = None;
    }
    Ok(json!({"name": name, "deleted": true}))
}

fn rename(app: &mut App, name: &str, to: &str) -> Result<Value, ApiError> {
    check_name(name)?;
    check_name(to)?;
    app.call("save.rename", json!({"name": save_name(name), "to": save_name(to)})).map_err(about_project)?;
    let mut p = projects(app);
    if p.current.as_deref() == Some(name) {
        p.current = Some(to.to_string());
    }
    Ok(json!({"name": to, "from": name}))
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct NoParams {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NameParams {
    /// Project name (project.list).
    name: String,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct SaveParams {
    /// Save under this name (1 to 56 of A-Z a-z 0-9 _ -); default: the open project's.
    #[serde(default)]
    name: Option<String>,
    /// A description shown in project.list (default: the one it had).
    #[serde(default)]
    label: Option<String>,
}

#[derive(Deserialize, JsonSchema, Default)]
#[serde(deny_unknown_fields)]
struct NewParams {
    /// Its name (saved with project.save); default: none yet.
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct RenameParams {
    /// The project to rename.
    name: String,
    /// Its new name.
    to: String,
}

fn register_api(app: &mut App) {
    let api = &mut app.api;
    api.add("project.list", spec("project", "The saved projects (newest first) and the open one").host(), |app, _: NoParams| list(app));
    api.add(
        "project.save",
        spec("project", "Save the world as a project (the open one, or a new name)")
            .mutates()
            .no_rollback()
            .host()
            .example(json!({"name": "gearbox", "label": "two-stage reduction"})),
        |app, p: SaveParams| save(app, p.name, p.label),
    );
    api.add(
        "project.open",
        spec("project", "Open a saved project, in stasis").mutates().no_rollback().control_only().example(json!({"name": "gearbox"})),
        |app, p: NameParams| open(app, &p.name),
    );
    api.add(
        "project.new",
        spec("project", "Start a new project from the scene the game booted, in stasis (unsaved until project.save)")
            .mutates()
            .no_rollback()
            .control_only()
            .example(json!({"name": "rover"})),
        |app, p: NewParams| new(app, p.name),
    );
    api.add(
        "project.delete",
        spec("project", "Delete a saved project").mutates().no_rollback().host().example(json!({"name": "gearbox"})),
        |app, p: NameParams| delete(app, &p.name),
    );
    api.add(
        "project.rename",
        spec("project", "Rename a saved project").mutates().no_rollback().host().example(json!({"name": "gearbox", "to": "gearbox-v2"})),
        |app, p: RenameParams| rename(app, &p.name, &p.to),
    );
}

/// Projects over saves. `scene`: what `project.new` starts from.
pub struct ProjectPlugin {
    pub scene: Option<String>,
}

impl Plugin for ProjectPlugin {
    fn name(&self) -> &'static str {
        "project"
    }
    fn build(&self, app: &mut App) {
        app.world.insert_runtime(Projects { current: None, scene: self.scene.clone() });
        register_api(app);
    }
}
