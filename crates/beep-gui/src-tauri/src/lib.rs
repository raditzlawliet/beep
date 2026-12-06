mod commands;
mod models;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use notify::{Event, EventKind, RecursiveMode, Watcher};
use tauri::{Emitter, Manager};

use beep_core::default_headers;
use beep_core::context::resolve_template_with;
use beep_core::vars_file::{
    create_env as create_env_file, delete_env as delete_env_files, rename_env as rename_env_files, env_file_for_edit, env_files, list_envs as list_env_names,
    load_env_var_sources, load_env_vars, load_folder_var_sources, load_folder_vars, write_env_var,
};
use beep_core::{
    DYNAMIC_VARS, EnvGuard, ExecuteInput, ExecutionContext, HistoryEntrySummary,
    ParsedFileVariable, ParsedRequest, RequestHistory, VarSource, VarStore, collect_var_sources,
};

use models::{
    AppConstants, AppState, DynamicVarInfo, EnvInfo, FsChangePayload, FsContentChangePayload, ProjectNode,
};

// directories excluded from tree and watcher
const SKIP_DIRS: &[&str] = &[
    "target",
    "node_modules",
    ".git",
    "dist",
    "build",
    "__pycache__",
    "coverage",
    ".svelte-kit",
    "gen",
];

fn is_skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

/// read_dir_path_children Read immediate children of a single directory (non-recursive) by path
fn read_dir_path_children(dir: &Path) -> Vec<ProjectNode> {
    let mut nodes = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return nodes,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();

        // skip excluded dirs
        let is_dir = path.is_dir();
        if is_dir && is_skip_dir(&name) {
            continue;
        }

        if is_dir {
            // children: None signals "not yet loaded" to the frontend
            nodes.push(ProjectNode {
                name,
                path: path.to_string_lossy().to_string(),
                is_dir: true,
                children: None,
            });
        } else if let Some(ext) = path.extension() {
            let ext = ext.to_string_lossy().to_lowercase();
            if ext == "json" || ext == "http" || ext == "js" {
                nodes.push(ProjectNode {
                    name,
                    path: path.to_string_lossy().to_string(),
                    is_dir: false,
                    children: None,
                });
            }
        }
    }

    // sort: directories first, then files, alphabetically within each group
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    nodes
}

#[tauri::command]
async fn execute_request(
    state: tauri::State<'_, AppState>,
    mut payload: ParsedRequest,
    file_vars: Vec<beep_core::ParsedFileVariable>,
    source_file_dir: Option<String>,
    project_root: Option<String>,
    prompt_values: Option<HashMap<String, String>>,
) -> Result<beep_core::HttpResult, String> {
    resolve_external_scripts(&mut payload, source_file_dir.as_deref())?;
    let folder_vars = load_folder(&source_file_dir, &project_root).await?;
    let env_name = selected_env(&state)?;

    let mut ctx = ExecutionContext::new(state.history.clone());
    ctx.file_vars = file_vars;
    ctx.folder_vars = folder_vars;
    ctx.env_vars = load_env(&source_file_dir, &project_root, &env_name).await?;
    ctx.source_file_dir = source_file_dir.clone();
    ctx.env = env_guard(&state, &source_file_dir, &project_root).await?;
    ctx.prompt_vars = prompt_store(prompt_values);
    let before = lock_client_vars(&state)?.clone();
    ctx.client_vars = before.clone();

    let result = beep_core::execute(ExecuteInput::Parsed(payload), &mut ctx).await;

    // Keep script changes to client.vars even when the request itself failed.
    // Apply only this request's own changes, so overlapping sends and a Clear
    // made meanwhile are not overwritten by a stale snapshot.
    {
        let mut shared = lock_client_vars(&state)?;
        merge_client_var_changes(&mut shared, &before, &ctx.client_vars);
    }

    // Save script `env.vars.set` calls, also when the request failed.
    let errors = save_env_writes(&source_file_dir, &project_root, &env_name, ctx.env_writes).await;
    match result {
        Ok(mut r) => {
            r.warnings.extend(errors);
            Ok(r)
        }
        Err(e) if errors.is_empty() => Err(e),
        Err(e) => Err(format!("{e}; {}", errors.join("; "))),
    }
}

/// Folder the env cascade starts from: the request's file dir, else the project root.
fn env_dir(source_file_dir: &Option<String>, project_root: &Option<String>) -> Option<String> {
    source_file_dir.clone().or_else(|| project_root.clone())
}

/// Selected environment values (empty without a file dir or project).
async fn load_env(
    source_file_dir: &Option<String>,
    project_root: &Option<String>,
    env: &Option<String>,
) -> Result<VarStore, String> {
    let Some(dir) = env_dir(source_file_dir, project_root) else {
        return Ok(VarStore::new());
    };
    let (root, env) = (project_root.clone(), env.clone());
    tauri::async_runtime::spawn_blocking(move || {
        load_env_vars(Path::new(&dir), root.as_deref().map(Path::new), env.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Write env `key = value` pairs to the selected env files. Returns one message per failure.
async fn save_env_writes(
    source_file_dir: &Option<String>,
    project_root: &Option<String>,
    env: &Option<String>,
    writes: Vec<(String, String)>,
) -> Vec<String> {
    if writes.is_empty() {
        return Vec::new();
    }
    let Some(dir) = env_dir(source_file_dir, project_root) else {
        return vec!["env.vars.set ignored: no project or file folder to save to".into()];
    };
    let (root, env) = (project_root.clone(), env.clone());
    tauri::async_runtime::spawn_blocking(move || {
        writes
            .iter()
            .filter_map(|(k, v)| {
                write_env_var(Path::new(&dir), root.as_deref().map(Path::new), env.as_deref(), k, v)
                    .err()
            })
            .collect()
    })
    .await
    .unwrap_or_else(|e| vec![e.to_string()])
}

fn selected_env(state: &tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    Ok(state.selected_env.lock().map_err(|e| e.to_string())?.clone())
}

/// `<app data>/settings.json`: `{ "projects": { "<project path>": { "env": "dev" } } }`.
fn settings_path(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(|e| e.to_string())?.join("settings.json"))
}

fn read_settings(app: &tauri::AppHandle) -> serde_json::Value {
    settings_path(app)
        .ok()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

/// Settings key for a project (`""` = no project open).
fn project_key(project_root: &Option<String>) -> String {
    project_root.clone().unwrap_or_default()
}

/// Load the remembered environment of `project_root` and make it the selected one.
#[tauri::command]
fn load_env_selection(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    project_root: Option<String>,
) -> Result<Option<String>, String> {
    let name = read_settings(&app)["projects"][project_key(&project_root)]["env"]
        .as_str()
        .map(str::to_string);
    *state.selected_env.lock().map_err(|e| e.to_string())? = name.clone();
    Ok(name)
}

/// Select an environment (`None` = Default) and remember it for `project_root`.
#[tauri::command]
fn select_env(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    project_root: Option<String>,
    name: Option<String>,
) -> Result<(), String> {
    let mut settings = read_settings(&app);
    let projects = settings
        .as_object_mut()
        .map(|o| o.entry("projects").or_insert_with(|| serde_json::json!({})))
        .ok_or("invalid settings")?;
    if !projects.is_object() {
        *projects = serde_json::json!({});
    }
    projects[project_key(&project_root)]["env"] = match &name {
        Some(n) => serde_json::Value::String(n.clone()),
        None => serde_json::Value::Null,
    };
    let path = settings_path(&app)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("Cannot save settings: {e}"))?;
    // Only switch after the choice is saved, so memory and disk stay in step.
    *state.selected_env.lock().map_err(|e| e.to_string())? = name;
    Ok(())
}

/// Environments for the env dropdown: Default first, then names sorted; each with its files in load order.
#[tauri::command]
async fn list_envs(
    source_file_dir: Option<String>,
    project_root: Option<String>,
) -> Result<Vec<EnvInfo>, String> {
    let Some(dir) = env_dir(&source_file_dir, &project_root) else {
        return Ok(Vec::new());
    };
    tauri::async_runtime::spawn_blocking(move || {
        let dir = Path::new(&dir);
        let root = project_root.as_deref().map(Path::new);
        let names = std::iter::once(None).chain(list_env_names(dir, root).into_iter().map(Some));
        names
            .map(|name| EnvInfo {
                files: env_files(dir, root, name.as_deref())
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect(),
                name,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// File to edit an environment (`name` None = Default): first existing in load order, else `{}` created at the project root.
#[tauri::command]
fn open_env_file(
    source_file_dir: Option<String>,
    project_root: Option<String>,
    name: Option<String>,
) -> Result<String, String> {
    let dir = env_dir(&source_file_dir, &project_root).ok_or("No project or file folder")?;
    env_file_for_edit(Path::new(&dir), project_root.as_deref().map(Path::new), name.as_deref())
        .map(|p| p.to_string_lossy().to_string())
}

/// Create `<projectRoot>/.beep/env.<name>.json` (`{}`) if missing; returns its path.
#[tauri::command]
fn create_env(project_root: String, name: String) -> Result<String, String> {
    create_env_file(Path::new(&project_root), &name).map(|p| p.to_string_lossy().to_string())
}

/// Delete env `name` files: only `path` (one of its files) or all of them.
#[tauri::command]
fn delete_env(
    source_file_dir: Option<String>,
    project_root: Option<String>,
    name: Option<String>,
    path: Option<String>,
) -> Result<(), String> {
    let dir = env_dir(&source_file_dir, &project_root).ok_or("No project or file folder")?;
    delete_env_files(
        Path::new(&dir),
        project_root.as_deref().map(Path::new),
        name.as_deref(),
        path.as_deref().map(Path::new),
    )
    .map(|_| ())
}

/// Rename env `name` (None = Default) to `newName`: all its files along the cascade.
/// Returns `[old, new]` path pairs so open tabs can follow.
#[tauri::command]
fn rename_env(
    source_file_dir: Option<String>,
    project_root: Option<String>,
    name: Option<String>,
    new_name: String,
) -> Result<Vec<(String, String)>, String> {
    let dir = env_dir(&source_file_dir, &project_root).ok_or("No project or file folder")?;
    let pairs = rename_env_files(Path::new(&dir), project_root.as_deref().map(Path::new), name.as_deref(), &new_name)?;
    Ok(pairs
        .into_iter()
        .map(|(a, b)| (a.to_string_lossy().to_string(), b.to_string_lossy().to_string()))
        .collect())
}

/// Save one value into the selected environment (var popup edit).
#[tauri::command]
async fn set_env_var(
    state: tauri::State<'_, AppState>,
    key: String,
    value: String,
    source_file_dir: Option<String>,
    project_root: Option<String>,
) -> Result<(), String> {
    let env = selected_env(&state)?;
    let errors = save_env_writes(&source_file_dir, &project_root, &env, vec![(key, value)]).await;
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}

/// Store a secret env value (`"key": { "secret": true }` in `file_path`).
#[tauri::command(async)]
fn set_secret(file_path: String, key: String, value: String) -> Result<(), String> {
    beep_core::secrets::set(Path::new(&file_path), &key, &value)
}

/// Stored values of `keys` in env file `file_path` (unset keys left out). For the env table.
#[tauri::command(async)]
fn get_secrets(file_path: String, keys: Vec<String>) -> Result<std::collections::HashMap<String, String>, String> {
    let file = Path::new(&file_path);
    let mut out = std::collections::HashMap::new();
    for k in keys {
        if let Some(v) = beep_core::secrets::get(file, &k)? {
            out.insert(k, v);
        }
    }
    Ok(out)
}

/// Apply keys set/changed/removed between `before` and `after` onto `shared`.
fn merge_client_var_changes(shared: &mut VarStore, before: &VarStore, after: &VarStore) {
    for (key, _) in before.entries() {
        if after.get(&key).is_none() {
            shared.remove(&key);
        }
    }
    for (key, value) in after.entries() {
        if before.get(&key) != Some(value.as_str()) {
            shared.set(key, value);
        }
    }
}

/// Inline the content of external pre/post script files (`< ./file.js`).
fn resolve_external_scripts(payload: &mut ParsedRequest, dir: Option<&str>) -> Result<(), String> {
    if payload.pre_script_external {
        if let Some(ref path) = payload.pre_script {
            payload.pre_script = Some(read_external_script(path, dir)?);
            payload.pre_script_external = false;
        }
    }
    if payload.post_script_external {
        if let Some(ref path) = payload.post_script {
            payload.post_script = Some(read_external_script(path, dir)?);
            payload.post_script_external = false;
        }
    }
    Ok(())
}

/// Merged `.beep` folder vars for a source file dir (empty without one).
async fn load_folder(
    source_file_dir: &Option<String>,
    project_root: &Option<String>,
) -> Result<VarStore, String> {
    let Some(dir) = source_file_dir.clone() else {
        return Ok(VarStore::new());
    };
    let root = project_root.clone();
    tauri::async_runtime::spawn_blocking(move || {
        load_folder_vars(Path::new(&dir), root.as_deref().map(Path::new))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// `// @prompt` values typed by the user for this send.
fn prompt_store(values: Option<HashMap<String, String>>) -> VarStore {
    let mut store = VarStore::new();
    for (k, v) in values.unwrap_or_default() {
        store.set(k, v);
    }
    store
}

/// `process.env` guard: project `.env` values (read per call), OS names allowed this session.
async fn env_guard(
    state: &tauri::State<'_, AppState>,
    source_file_dir: &Option<String>,
    project_root: &Option<String>,
) -> Result<EnvGuard, String> {
    let (dir, root) = (source_file_dir.clone(), project_root.clone());
    let dotenv = tauri::async_runtime::spawn_blocking(move || {
        beep_core::load_dotenv(dir.as_deref().map(Path::new), root.as_deref().map(Path::new))
    })
    .await
    .map_err(|e| e.to_string())??;
    let allowed = state.allowed_env.lock().map_err(|e| e.to_string())?.clone();
    Ok(EnvGuard::allow_only(allowed).with_dotenv(dotenv))
}

/// Every known value of every variable for the editor (hover, autocomplete, unknown check).
/// Highest precedence first: client > request @var > file @var > env > folder files.
#[tauri::command]
async fn get_var_sources(
    state: tauri::State<'_, AppState>,
    request_vars: Vec<ParsedFileVariable>,
    file_vars: Vec<ParsedFileVariable>,
    source_file_dir: Option<String>,
    project_root: Option<String>,
) -> Result<Vec<VarSource>, String> {
    let env_name = selected_env(&state)?;
    let env_from = env_dir(&source_file_dir, &project_root);
    let (folder, env) = tauri::async_runtime::spawn_blocking(move || {
        let root = project_root.as_deref().map(Path::new);
        let folder = match source_file_dir {
            Some(dir) => load_folder_var_sources(Path::new(&dir), root)?,
            None => Vec::new(),
        };
        let env = match env_from {
            Some(dir) => load_env_var_sources(Path::new(&dir), root, env_name.as_deref())?,
            None => Vec::new(),
        };
        Ok::<_, String>((folder, env))
    })
    .await
    .map_err(|e| e.to_string())??;
    let client = lock_client_vars(&state)?.clone();
    Ok(collect_var_sources(&client, &request_vars, &file_vars, &env, &folder))
}

/// Resolve `text` over the static scopes + client.vars (no scripts run). For hover previews.
#[tauri::command]
async fn resolve_preview(
    state: tauri::State<'_, AppState>,
    text: String,
    request_vars: Vec<ParsedFileVariable>,
    file_vars: Vec<ParsedFileVariable>,
    source_file_dir: Option<String>,
    project_root: Option<String>,
) -> Result<String, String> {
    let folder = load_folder(&source_file_dir, &project_root).await?;
    let env_vars = load_env(&source_file_dir, &project_root, &selected_env(&state)?).await?;
    let client = lock_client_vars(&state)?.clone();
    let request = VarStore::from_file_vars(&request_vars);
    let file = VarStore::from_file_vars(&file_vars);
    let env = env_guard(&state, &source_file_dir, &project_root).await?;
    Ok(resolve_template_with(
        &text,
        &[&client, &request, &file, &env_vars, &folder],
        Some(&env),
    ))
}

/// OS `process.env` names a send of `payload` would read that are not allowed yet (`.env` names never ask).
#[tauri::command]
async fn find_process_env(
    state: tauri::State<'_, AppState>,
    mut payload: ParsedRequest,
    file_vars: Vec<ParsedFileVariable>,
    source_file_dir: Option<String>,
    project_root: Option<String>,
    prompt_values: Option<HashMap<String, String>>,
) -> Result<Vec<String>, String> {
    resolve_external_scripts(&mut payload, source_file_dir.as_deref())?;
    let mut ctx = ExecutionContext::new(state.history.clone());
    ctx.prompt_vars = prompt_store(prompt_values);
    ctx.file_vars = file_vars;
    ctx.folder_vars = load_folder(&source_file_dir, &project_root).await?;
    ctx.env_vars = load_env(&source_file_dir, &project_root, &selected_env(&state)?).await?;
    ctx.client_vars = lock_client_vars(&state)?.clone();
    ctx.env = env_guard(&state, &source_file_dir, &project_root).await?;

    let allowed = state.allowed_env.lock().map_err(|e| e.to_string())?;
    Ok(beep_core::find_process_env(&payload, &ctx)
        .into_iter()
        .filter(|n| !allowed.contains(n))
        .collect())
}

/// Allow `$processEnv` names for the rest of the session (in-memory).
#[tauri::command]
fn allow_process_env(state: tauri::State<'_, AppState>, names: Vec<String>) -> Result<(), String> {
    state
        .allowed_env
        .lock()
        .map_err(|e| e.to_string())?
        .extend(names);
    Ok(())
}

fn lock_client_vars<'a>(
    state: &'a tauri::State<'_, AppState>,
) -> Result<std::sync::MutexGuard<'a, VarStore>, String> {
    state.client_vars.lock().map_err(|e| e.to_string())
}

/// Session variables (`client.vars`), sorted by key.
#[tauri::command]
fn get_client_vars(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<beep_core::ParsedFileVariable>, String> {
    Ok(lock_client_vars(&state)?
        .entries()
        .into_iter()
        .map(|(key, value)| beep_core::ParsedFileVariable { key, value })
        .collect())
}

#[tauri::command]
fn clear_client_vars(state: tauri::State<'_, AppState>) -> Result<(), String> {
    lock_client_vars(&state)?.clear();
    Ok(())
}

/// Set one session variable (`client.vars`), from the editor var popup.
#[tauri::command]
fn set_client_var(state: tauri::State<'_, AppState>, key: String, value: String) -> Result<(), String> {
    lock_client_vars(&state)?.set(key, value);
    Ok(())
}

fn read_external_script(path: &str, base_dir: Option<&str>) -> Result<String, String> {
    let normalized = path.replace('\\', "/");
    let resolved = if normalized.starts_with("./") {
        match base_dir {
            Some(dir) => std::path::Path::new(dir).join(normalized),
            None => {
                return Err(format!(
                    "Cannot resolve relative script path '{path}' without a project or file context"
                ));
            }
        }
    } else {
        std::path::PathBuf::from(path)
    };
    std::fs::read_to_string(&resolved)
        .map_err(|e| format!("Cannot read script file '{}': {e}", resolved.display()))
}

#[tauri::command]
fn get_history(state: tauri::State<'_, AppState>) -> Vec<HistoryEntrySummary> {
    let history = state.history.lock().unwrap();
    history.get_all_summaries()
}

#[tauri::command]
fn get_history_entry(
    state: tauri::State<'_, AppState>,
    id: u64,
) -> Result<beep_core::HistoryEntry, String> {
    let history = state
        .history
        .lock()
        .map_err(|_| "Failed to access history".to_string())?;

    history
        .get_entry_by_id(id)
        .cloned()
        .ok_or("history entry not found".to_string())
}

#[tauri::command]
fn clear_history(state: tauri::State<'_, AppState>) {
    state.history.lock().unwrap().clear();
}

#[tauri::command]
fn delete_history_entry(state: tauri::State<'_, AppState>, id: u64) -> bool {
    state.history.lock().unwrap().remove_by_id(id)
}

/// read_dir_children return list children of a single directory
/// TODO for now this always Ok, we can use the Err check in the future.
#[tauri::command]
async fn read_dir_children(path: String) -> Result<Vec<ProjectNode>, String> {
    Ok(read_dir_path_children(Path::new(&path)))
}

#[tauri::command]
fn read_file_content(path: String) -> Result<String, String> {
    fs::read_to_string(&path).map_err(|e| format!("Failed to read file: {e}"))
}

#[tauri::command]
fn save_file_content(path: String, content: String) -> Result<(), String> {
    fs::write(&path, &content).map_err(|e| format!("Failed to save file: {e}"))
}

#[tauri::command]
fn watch_project(
    path: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let mut guard = state.watcher.lock().map_err(|e| e.to_string())?;
    *guard = None;

    let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        if let Ok(event) = res {
            let is_modify = matches!(event.kind, EventKind::Modify(_));
            let is_structural = matches!(
                event.kind,
                EventKind::Create(_)
                    | EventKind::Remove(_)
                    | EventKind::Modify(notify::event::ModifyKind::Name(_))
            );

            if !is_modify && !is_structural {
                return;
            }

            if let Some(p) = event.paths.first() {
                if p.components()
                    .any(|c| is_skip_dir(&c.as_os_str().to_string_lossy()))
                {
                    return;
                }

                let file_path = p.to_string_lossy().to_string();

                // any Modify (Data or Name) can change file content; folders have none
                if is_modify && !p.is_dir() {
                    let _ = app.emit(
                        "fs-content-change",
                        FsContentChangePayload { path: file_path },
                    );
                }

                // structural changes need tree refresh
                if is_structural {
                    let parent = p.parent().map(|d| d.to_path_buf()).unwrap_or(p.clone());
                    let children = read_dir_path_children(&parent);
                    let _ = app.emit(
                        "fs-change",
                        FsChangePayload {
                            parent_path: parent.to_string_lossy().to_string(),
                            children,
                        },
                    );
                }
            }
        }
    })
    .map_err(|e| e.to_string())?;

    watcher
        .watch(Path::new(&path), RecursiveMode::Recursive)
        .map_err(|e| e.to_string())?;
    *guard = Some(watcher);

    Ok(())
}

#[tauri::command]
fn unwatch_project(state: tauri::State<'_, AppState>) {
    *state.watcher.lock().unwrap() = None;
}

#[tauri::command]
fn get_app_constants() -> AppConstants {
    let version = env!("CARGO_PKG_VERSION").to_string();
    let mut headers: Vec<(String, String)> = default_headers()
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();

    // additional header for GUI
    let additional = vec![
        (
            "Accept-Encoding".to_string(),
            "gzip, deflate, br".to_string(),
        ),
        ("Connection".to_string(), "keep-alive".to_string()),
    ];
    for (key, value) in additional {
        if let Some(existing) = headers.iter_mut().find(|(k, _)| *k == key) {
            existing.1 = value;
        } else {
            headers.push((key, value));
        }
    }

    let dynamic_vars = DYNAMIC_VARS
        .iter()
        .map(|(name, usage, description)| DynamicVarInfo {
            name: name.to_string(),
            usage: usage.to_string(),
            description: description.to_string(),
        })
        .collect();

    AppConstants {
        platform: std::env::consts::OS.to_string(),
        default_headers: headers,
        version,
        dynamic_vars,
        secret_store_weak: beep_core::secrets::is_weak(),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init());

    // MCP bridge for AI agents: debug builds with the `mcp-bridge` feature only.
    // WARNING! Don't include this on Release build.
    #[cfg(all(debug_assertions, feature = "mcp-bridge"))]
    let builder = builder.plugin(
        tauri_plugin_mcp_bridge::Builder::new()
            .bind_address("127.0.0.1")
            .build(),
    );

    builder
        .manage(AppState {
            history: Arc::new(Mutex::new(RequestHistory::new())),
            watcher: Mutex::new(None),
            client_vars: Mutex::new(VarStore::new()),
            allowed_env: Mutex::new(HashSet::new()),
            selected_env: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            get_app_constants,
            //
            read_dir_children,
            read_file_content,
            save_file_content,
            watch_project,
            unwatch_project,
            //
            execute_request,
			//
            get_client_vars,
            clear_client_vars,
            set_client_var,
            get_var_sources,
            resolve_preview,
            find_process_env,
            allow_process_env,
            list_envs,
            load_env_selection,
            select_env,
            set_env_var,
            set_secret,
            get_secrets,
            create_env,
            delete_env,
            rename_env,
            open_env_file,
            //
            get_history,
            get_history_entry,
            clear_history,
            delete_history_entry,
            //
            commands::http::http_parse,
            commands::http::http_serialize_req,
            commands::http::http_serialize_vars,
            commands::http::http_update_vars,
            commands::http::http_update_req,
            commands::http::http_append_req,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
