//! The desktop's instance host (`docs/instances-v1.md` sections 2.3, 4.6, 6.3 and 7): the definitions under
//! `<library>/instances`, the eager 0.1.x migration run once per library, the registry that owns the instance
//! processes, and the operations the instances screen calls.
//!
//! ## What the app builds at start
//!
//! With the first engine host of a library (`engine::ensure_host` → `on_new_host`), the same three things
//! `plinth serve --instances` builds: the store (`<library>/instances/<alias>.json`), the eager migration
//! (`default` written only when no instance exists, after copying the 0.1.x files to
//! `instances/backup-<stamp>/`), and the registry — one runner per alias, one routing map, the launcher that
//! turns a definition into a launch. A library change or a quit drops it again; it is never a `static`.
//!
//! ## The host's switch, and why the app serves 0.1.7 over `/v1` in this release
//!
//! Handing a registry to the gateway replaces the whole `/v1` route with per-instance routing
//! (`gateway::route_instances`): `st.backend` is not consulted again. The app's own 0.1.7 flow starts a
//! single model through `EngineHost` and publishes that backend, so a registry attached to this app's gateway
//! would answer the workspace's chat with `503 instance_not_running` the moment the migration has written
//! `default` — for every install whose `desktop-ui.json` has a `current_model`, which is exactly today's users.
//!
//! The switch is therefore the host's, as `plinth serve --instances` is the CLI host's, and it is **off** here:
//! the definitions, the migration and the registry are built and the commands below drive them, while `/v1` keeps
//! serving the single-model flow byte for byte. The instances screen (the next slice) turns it on — and that slice
//! must first take the workspace start through the registry, which needs the record to carry the projector file, the
//! PLE table, the saved profile and an approved input identity. `PLINTH_INSTANCE_ROUTING=1` runs the app in the
//! CLI's mode, for a proof of the routing; the page reads the switch as `routing: {enabled, source}`, so a proof run
//! is never reported as the app's own choice.
//!
//! ## The commands
//!
//! `instances_list`, `instance_create`, `instance_remove`, `instances_start`, `instances_stop`,
//! `instances_restart` and `instances_logs` answer with the same refusals the §4.6 routes answer
//! (`instance_alias_conflict`, `instance_running`, `instance_unknown`, `instance_unreadable`,
//! `instance_model_mismatch`, `instance_invalid` — which is also what a record with no build selected gets when it
//! is started), as the same coded JSON the rest of the commands use. The lifecycle commands carry the plural prefix
//! because the 0.1.7 workspace already owns `instance_start` and `instance_stop`: a Tauri command name is one
//! global string, and the workspace's names must not move while its screen is still the one on screen.

use super::{errors::UiErr, state::App};
use plinth_core::msg::{Code, Coded};
use plinth_engines::{
    gateway::Gateway,
    host::EngineHost,
    instances::{
        attach, from_model, migrate_default, EngineRef, FromModel, FromModelError, GatewayLock, Instance, LaunchParams, InstanceLauncher, InstanceLaunch, InstanceRegistry, InstanceStore, MigrationOutcome, RegistryInstance,
    },
    library::{utc_iso, Library},
    manage::ManageError,
    port::PortRegistry,
    runner::RunnerState,
    supervisor, EngineId,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

/// The tail an instance's log answers with when the caller says nothing (section 2.5).
pub const DEFAULT_LOG_LINES: usize = 80;
/// The most lines one answer carries (the routes' own cap, section 4.6).
pub const MAX_LOG_LINES: usize = 10_000;

/// The app's instance host for one library: the store, the registry and what the eager migration did.
///
/// Not `Clone`: it is held behind an `Arc` in [`App`](super::state::App) and shared by every command.
pub struct Instances {
    /// The library whose definitions these are.
    pub library: Library,
    /// The desktop's data folder: the model page's launch file lives below its `params` directory, the
    /// same file a model-level start reads, so the instance screen's model-default values are the page's.
    pub data_dir: PathBuf,
    pub store: InstanceStore,
    pub registry: InstanceRegistry,
    /// Only the last desktop workbench publication can participate in update recovery.
    pub(super) workbench: std::sync::Mutex<Option<super::engine::workbench::Restart>>,
    /// The eager migration's outcome (section 6.3). Reported, never swallowed: nothing to migrate is normal.
    pub migration: Migration,
    /// Whether this host handed the registry to the gateway (the switch above). Off in this release.
    pub routing: bool,
    /// Which switch decided [`routing`](Self::routing): [`routing_source`]'s answer at the moment the layer was
    /// built, kept so the answer the screen reads is the decision that was taken, not the environment it reads now.
    pub routing_source: &'static str,
    /// The library's gateway lock (§8), held for as long as this host is the gateway that routes `/v1` by instance.
    /// `None` when the switch is off or when another Plinth already holds it (then [`refused`](Self::refused) says
    /// whose it is). Dropped with the layer, which is what lets the next gateway take the library.
    pub lock: Option<GatewayLock>,
    /// Why the switch could not be honoured (`gateway_locked`, §4.6): the refusal the screen shows, and the reason
    /// the app keeps serving the 0.1.7 flow instead. `None` when nothing was refused.
    pub refused: Option<Coded>,
    /// Turns a definition into a launch: the host's `HostManager` in the app, a fake engine in a test.
    launcher: Arc<dyn InstanceLauncher>,
}

/// The eager migration's outcome in the words the log and the screen need (section 6.3).
#[derive(Debug, Clone, Default)]
pub struct Migration {
    /// `default.json` was written.
    pub created: bool,
    pub alias: Option<String>,
    /// Where the 0.1.x files were copied before the first write.
    pub backup_dir: Option<PathBuf>,
    /// Plain-language facts a person may need (a corrupt `plinth.model.json`, a deferred hash).
    pub notes: Vec<String>,
    /// Why nothing was written (a normal outcome).
    pub reason: Option<String>,
    /// The migration could not write and said why. It never keeps the app from serving.
    pub error: Option<String>,
}

impl Migration {
    fn of(outcome: Result<MigrationOutcome, ManageError>) -> Migration {
        match outcome {
            Ok(MigrationOutcome::Created { instance, backup_dir, notes }) => Migration {
                created: true,
                alias: Some(instance.alias),
                backup_dir: Some(backup_dir),
                notes,
                ..Migration::default()
            },
            Ok(MigrationOutcome::AlreadyExists { alias }) => Migration {
                alias: Some(alias),
                reason: Some("default.json is already there: the migration is idempotent and wrote nothing".into()),
                ..Migration::default()
            },
            Ok(MigrationOutcome::Skipped { reason }) => Migration { reason: Some(reason), ..Migration::default() },
            Err(e) => Migration { error: Some(e.message), ..Migration::default() },
        }
    }

    /// One line for the app log, at the level it belongs: `(level, text)`.
    pub fn log_line(&self) -> (&'static str, String) {
        if let Some(e) = &self.error {
            return ("warn", format!("Instances: the 0.1.x migration wrote nothing ({e}); the library keeps its single-model flow"));
        }
        if self.created {
            let backup = self.backup_dir.as_ref().map(|d| format!(" (the 0.1.x files were copied to {})", d.display())).unwrap_or_default();
            let notes = if self.notes.is_empty() { String::new() } else { format!(" — {}", self.notes.join("; ")) };
            return ("info", format!("Instances: the migration wrote `default`{backup}{notes}"));
        }
        match &self.reason {
            Some(r) => ("info", format!("Instances: nothing to migrate ({r})")),
            None => ("info", "Instances: the migration wrote nothing".to_string()),
        }
    }
}

/// Whether this host hands its registry to the gateway — the desktop's form of `plinth serve --instances`.
///
/// Off in this release (see the module doc): the app's 0.1.7 workspace flow owns `/v1` until the instances
/// screen takes it over. `PLINTH_INSTANCE_ROUTING=1` runs the app in the CLI's mode.
pub fn host_instance_routing() -> bool {
    std::env::var("PLINTH_INSTANCE_ROUTING")
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false)
}

/// Which switch decided the host's routing, as the instances screen reports it next to the flag.
///
/// `"desktop"` when the host's own answer decided it — the release's default, which is off — and `"cli"` when the
/// CLI's spelling of the same switch, `PLINTH_INSTANCE_ROUTING` (the `plinth serve --instances` mode), was set in
/// this process's environment. Nothing reads this to decide anything: it tells the page who turned routing on, so a
/// proof run with the variable is never reported as the app's own choice.
pub fn routing_source() -> &'static str {
    if std::env::var_os("PLINTH_INSTANCE_ROUTING").is_some() {
        "cli"
    } else {
        "desktop"
    }
}

impl Instances {
    /// Builds the layer for `library`: the eager migration (§6.3), the store, then the registry — and, when
    /// `gateway` is given, hands the registry and the launcher to it exactly as `instances::attach` does for the
    /// CLI host. `gateway: None` is the switch off: the same three first steps, and the gateway is not touched.
    ///
    /// `no_hash` is `true` for the app: hashing a large model inside a start-up would take minutes with no screen to
    /// show it, and §1.3 fills a `null` hash in on the instance's first start, under the store's write lock.
    /// The refused case is the library's own lock: `Err(gateway_locked)` means another Plinth process is this
    /// library's gateway (§8), and then nothing was migrated and no route was published — the caller builds the
    /// layer without a gateway and keeps serving 0.1.7.
    pub fn build(library: &Library, gateway: Option<&Gateway>, launcher: Arc<dyn InstanceLauncher>, data_dir: &Path, no_hash: bool) -> Result<Instances, ManageError> {
        let Some(gw) = gateway else { return Ok(Instances::plain(library, launcher, data_dir, no_hash)) };
        // Exactly what `plinth serve --instances` does, the library's gateway lock (§8) included: while this host
        // holds it, it is the one writer of this library's definitions and the one gateway that serves them. The
        // lock is taken by `attach` before it migrates, so this path must not migrate before the call.
        let attached = attach(gw, library, launcher.clone(), Some(data_dir), no_hash)?;
        Ok(Instances {
            library: library.clone(),
            data_dir: data_dir.to_path_buf(),
            store: attached.store,
            registry: attached.registry,
            workbench: Default::default(),
            migration: Migration::of(attached.migration),
            routing: true,
            routing_source: routing_source(),
            // The lock lives exactly as long as this layer does (§8): a quit or a library change drops it, which is
            // what lets the next gateway take the library. Never dropped inside a command.
            lock: Some(attached.lock),
            refused: None,
            launcher,
        })
    }

    /// The three steps the host takes with the switch off: the eager migration (§6.3), the store, the registry — and
    /// the gateway is not touched, so `/v1` keeps the 0.1.7 route. Also what a refused [`build`](Self::build) falls
    /// back to, with the migration's own idempotency making the second run a no-op.
    fn plain(library: &Library, launcher: Arc<dyn InstanceLauncher>, data_dir: &Path, no_hash: bool) -> Instances {
        let migration = migrate_default(library, Some(data_dir), no_hash);
        let store = InstanceStore::new(library);
        let registry = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
        Instances {
            library: library.clone(),
            data_dir: data_dir.to_path_buf(),
            store,
            registry,
            workbench: Default::default(),
            migration: Migration::of(migration),
            routing: false,
            routing_source: routing_source(),
            lock: None,
            refused: None,
            launcher,
        }
    }
}

/// Builds this host's layer and keeps it on the app (`on_new_host`, once per engine host).
///
/// The previous library's layer is dropped first — and, when it had routed, the gateway's registry and launcher
/// with it — so a new library's definitions are never served from the old library's routing map.
pub fn bind(app: &Arc<App>, host: &Arc<EngineHost>, launcher: Arc<dyn InstanceLauncher>, data_dir: &Path) -> Arc<Instances> {
    detach(app, &host.gateway);
    let routing = host_instance_routing();
    let gateway = routing.then_some(&host.gateway);
    let built = Instances::build(&host.library, gateway, launcher.clone(), data_dir, true);
    // A library another Plinth process is already the gateway of (§8) keeps the app serving 0.1.7: the definitions
    // are still listed and the registry still runs, but `/v1` is not attached to it, and the refusal is reported.
    let inst = match built {
        Ok(i) => i,
        Err(e) => {
            let mut i = Instances::plain(&host.library, launcher, data_dir, true);
            i.refused = Some(e.coded());
            i
        }
    };
    let inst = Arc::new(inst);
    // Every host knows the registry that owns an adopted runner's process/port/locks, so a
    // gateway or management switch can stop exactly that runner generation before a successor.
    host.set_adopted_registry(Some(inst.registry.clone()));
    *lock(app) = Some(inst.clone());
    inst
}

/// Forgets the layer (a library change, a quit). A layer that had handed its registry to the gateway takes it back,
/// so nothing is routed from a library the app no longer serves.
pub fn detach(app: &App, gateway: &Gateway) {
    let previous = lock(app).take();
    if previous.is_some_and(|p| p.routing) {
        gateway.set_registry(None);
        gateway.set_launcher(None);
    }
}

/// The layer this app already built, if any: what every command reads.
pub fn layer(app: &App) -> Result<Arc<Instances>, UiErr> {
    lock(app).clone().ok_or_else(|| UiErr::of(Coded::new(Code::InternalState)))
}

/// The layer of the library the app serves now, ensuring the engine host that owns it exists: a command that arrives
/// before any host was built brings one up for the current library root, exactly as the workspace does.
pub async fn ensure(app: &Arc<App>, handle: &tauri::AppHandle) -> Result<Arc<Instances>, UiErr> {
    ensure_inner(app, Some(handle)).await
}

fn same_library_root(a: &Path, b: &Path) -> bool {
    a == b || plinth_runtime::library::resolved_display(a) == plinth_runtime::library::resolved_display(b)
}

/// The same lookup with an optional handle: an already-bound layer of the active library is
/// returned without touching Tauri; only creating a new host needs the window handle.
pub(super) async fn ensure_inner(app: &Arc<App>, handle: Option<&tauri::AppHandle>) -> Result<Arc<Instances>, UiErr> {
    let root = app.library_root().await;
    let built = lock(app).clone();
    if let Some(inst) = built {
        if same_library_root(inst.library.root(), &root) {
            return Ok(inst);
        }
    }
    let Some(handle) = handle else { return Err(UiErr::of(Coded::new(Code::InternalState))) };
    super::engine::ensure_host(app, handle, &root).await?;
    layer(app)
}

/// Acquire the layer for an explicitly named library root (the approved library of an adopt
/// plan), never looking up whichever library settings happen to name now. If the active layer
/// or host is bound to another root, a host is created/swapped for `root` only as the normal
/// host path allows; the caller re-checks the active library before starting anything.
pub(super) async fn ensure_for_root(app: &Arc<App>, handle: Option<&tauri::AppHandle>, root: &Path) -> Result<Arc<Instances>, UiErr> {
    let built = lock(app).clone();
    if let Some(inst) = built {
        if same_library_root(inst.library.root(), root) {
            return Ok(inst);
        }
    }
    let Some(handle) = handle else { return Err(UiErr::of(Coded::new(Code::InternalState))) };
    super::engine::ensure_host(app, handle, root).await?;
    let inst = layer(app)?;
    if !same_library_root(inst.library.root(), root) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", format!("the acquired instance layer belongs to library {} instead of the approved library {}", inst.library.root().display(), root.display()))));
    }
    Ok(inst)
}

/// Whether any instance of this host is running, starting or stopping: its runner owns a child process, a port and the
/// model's file locks, so a library change must not take the host — and the definitions — away under it (§2.3).
pub async fn busy(app: &App) -> bool {
    // The layer is taken out of the lock before the await: a guard held across it would make this future `!Send`
    // (and every command that awaits a library change with it).
    let Some(inst) = lock(app).clone() else { return false };
    inst.registry
        .list()
        .await
        .iter()
        .any(|r| matches!(r.view.state, RunnerState::Running | RunnerState::Starting | RunnerState::Stopping))
}

fn lock(app: &App) -> std::sync::MutexGuard<'_, Option<Arc<Instances>>> {
    app.instances.lock().unwrap_or_else(|p| p.into_inner())
}

// ---------------------------------------------------------------------------------------------
// the operations the instances screen calls (docs/instances-v1.md section 4.6)

/// `GET /plinth/v1/instances`: every definition with its live state, the last exit, its run folder and the store's
/// own notes (section 4.6). A `<alias>.json` that cannot be used is listed in place with its `error` and is never
/// hidden (§1.5); a record that selects no engine build yet carries the store's `note`.
pub async fn list(inst: &Instances) -> Result<Value, UiErr> {
    // Section 4.1's visibility guard: a definition changed on disk is read before it is reported, so the screen that
    // lists `coder` and the command that starts it never disagree about what exists.
    inst.registry.refresh().await;
    let listed = inst.store.list();
    let mut rows: Vec<Value> = Vec::new();
    for def in &listed.instances {
        let live = inst.registry.get(&def.alias).await;
        rows.push(row_with_state(inst, def, live.as_ref()));
    }
    if inst.routing {
        for live in inst.registry.list().await {
            if inst.registry.is_workbench(&live.definition.alias).await {
                rows.push(row_with_state(inst, &live.definition, Some(&live)));
            }
        }
    }
    for file in &listed.unusable {
        rows.push(json!({
            "alias": file.alias(),
            "model_alias": Value::Null,
            "state": "unknown",
            "published": false,
            "port": Value::Null,
            "pid": Value::Null,
            "run_dir": Value::Null,
            "last_exit": Value::Null,
            "note": Value::Null,
            "error": file.error(),
            "definition": Value::Null,
        }));
    }
    Ok(json!({
        "schema": plinth_engines::instances::SCHEMA,
        "library": inst.library.root().display().to_string(),
        "instances": rows,
        // Whether `/v1` routes these (the host's switch, module doc), and which switch decided it: `enabled: false`
        // means the app still serves the 0.1.7 single-model flow, and the screen says so instead of pretending the
        // instances are reachable. `source` is `routing_source`'s answer, taken when the layer was built.
        "routing": {
            "enabled": inst.routing,
            "source": inst.routing_source,
        },
        // A gateway the library's lock refused (§8): the screen words it and says the app serves 0.1.7 instead.
        "refused": inst.refused.as_ref().map(|c| c.to_json()),
        // The library's gateway this host holds while it routes (§8), as the CLI prints it: the lock's own record,
        // and the note a reclaimed lock carries. `null` with the switch off, when no lock was taken.
        "gateway": inst.lock.as_ref().map(|l| json!({
            "path": l.path().to_string_lossy().replace('\\', "/"),
            "pid": l.holder().pid,
            "port": l.holder().gateway_port,
            "started_at": l.holder().started_at,
            "reclaimed": l.reclaimed_note(),
        })),
        "migration": migration_json(&inst.migration),
    }))
}

/// `POST /plinth/v1/instances`: a definition is created and the routing map rebuilt before the answer (section 4.1's
/// read-your-writes point). The body is one instance record; `created_at`/`updated_at` are the app's when the body
/// omits them, and the diagnostics (`port`, `last_run`, `last_exit`) a copied record carries are dropped: those
/// describe a launch, not a definition.
pub async fn create(inst: &Instances, body: Value) -> Result<Value, UiErr> {
    let definition = from_body(body).map_err(|detail| invalid("this is not an instance definition this version accepts", detail))?;
    let created = inst.registry.create(definition).await.map_err(managed)?;
    Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "created": true, "instance": created }))
}

/// The app's new model setup: a name, a library model and an engine, with the context length when the person set one.
/// The record is built by the rules `plinth instance create --model` uses; nothing here refuses a size or a setting.
pub async fn create_from_model(inst: &Instances, name: &str, model: &str, engine: &str, context: Option<u32>) -> Result<Value, UiErr> {
    let engine: EngineId = engine.parse().map_err(|e| invalid("engine", format!("{e}")))?;
    let mut launch = LaunchParams::default();
    launch.context = context;
    let spec = FromModel { alias: name, model_alias: None, model_id: model, engine, build: None, follow_active: false, launch };
    let definition = from_model(&inst.library, spec).map_err(|e| match e {
        FromModelError::UnknownModel(id) => UiErr::of(Coded::new(Code::ModelNotFound).with("id", id).with("known", json!([]))),
        FromModelError::Model(e) => managed(e),
        FromModelError::NoBuild(engine) => UiErr::of(Coded::new(Code::NoBuild).with("engine", engine.label())),
        FromModelError::Build(detail) => invalid("build", detail),
    })?;
    definition.validate().map_err(|reason| invalid("this definition cannot be accepted", reason))?;
    let created = inst.registry.create(definition).await.map_err(managed)?;
    Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "created": true, "instance": created }))
}

/// Changes launch parameters on a stopped instance: only the fields the caller names are written.
/// Every other explicit setting (including ones that equal the model default), the engine pin and the
/// diagnostics stay as they are. Returns the updated definition; the screen reads the list again.
pub async fn update_launch(inst: &Instances, alias: &str, changes: Vec<(String, Value)>) -> Result<Value, UiErr> {
    let updated = inst.registry.set_launch(alias, &changes).await.map_err(managed)?;
    Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "updated": true, "definition": updated }))
}

/// Pins a stopped instance to one installed build (`build_dir`, library-relative) or makes it follow
/// the engine's active build (`follow_active`). The choice is always explicit and never automatic; a
/// pinned instance stays fixed after an engine update until a person chooses another build here or
/// with `plinth instance engine` (#313). The engine id cannot be changed by this call.
pub async fn set_engine(inst: &Instances, alias: &str, build_dir: Option<String>, follow_active: bool) -> Result<Value, UiErr> {
    let def = definition(inst, alias)?;
    let chosen = if follow_active {
        EngineRef::follow_active(def.engine.id)
    } else {
        let want = build_dir.unwrap_or_default();
        let want = want.trim();
        if want.is_empty() {
            return Err(invalid("build", "choose an installed build or follow the active build".into()));
        }
        let installed = plinth_engines::engine_build::installed_builds(&inst.library, def.engine.id);
        let found = installed.iter().find(|b| {
            let r = EngineRef::from_build(b, &inst.library);
            r.build_dir.as_deref() == Some(want) || b.build.dir_name() == want
        });
        let Some(build) = found else {
            return Err(invalid("build", format!("the {} build {want:?} is not installed in this library any more; choose an installed build", def.engine.id.label())));
        };
        EngineRef::from_build(build, &inst.library)
    };
    let updated = inst.registry.set_engine(alias, chosen).await.map_err(managed)?;
    Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "updated": true, "definition": updated }))
}

/// `DELETE /plinth/v1/instances/<alias>`: a stopped definition is removed. A `running`/`starting`/`stopping` one is
/// `409 instance_running` — Plinth never stops an instance in order to delete it (section 4.6).
pub async fn remove(inst: &Instances, alias: &str) -> Result<Value, UiErr> {
    inst.registry.remove(alias).await.map_err(managed)?;
    Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "removed": true, "alias": alias }))
}

/// A launch prepared from one exact definition snapshot before any previously running model is stopped. Its
/// shared start locks are held from preparation until the runner starts or the value is dropped.
pub(super) struct PreparedStart {
    pub definition: Instance,
    pub launch: InstanceLaunch,
}

/// What [`prepare_start`] found: the alias already has a published runner (idempotent start, no new launch), or a
/// successor launch was prepared and is ready to be started once the previous publication is stopped.
pub(super) enum PreparedStartOutcome {
    AlreadyRunning { row: Value, token: plinth_engines::runner::RunnerToken, definition: Instance },
    Prepared(PreparedStart),
}

/// Read one exact definition snapshot from the layer's store.
pub(super) fn definition_snapshot(inst: &Instances, alias: &str) -> Result<Instance, UiErr> {
    definition(inst, alias)
}

/// Prepare a launch for one exact definition snapshot (the launcher validates the model, build and plan before
/// any previously running model is touched).
pub(super) async fn prepare_definition_launch(inst: &Instances, definition: &Instance) -> Result<InstanceLaunch, UiErr> {
    inst.launcher.prepare(definition).await.map_err(managed)
}

/// Prepare a start without stopping anything yet: an idempotent already-published alias answers with its row,
/// otherwise the successor is fully validated/prepared (and its shared model locks taken) here.
pub(super) async fn prepare_start(inst: &Instances, alias: &str) -> Result<PreparedStartOutcome, UiErr> {
    // The record is resolved first, the way the CLI resolves it (§1.5): a file that cannot be used is
    // `instance_unreadable` with the parse's own sentence, and only a missing one is `instance_unknown`.
    let definition = definition(inst, alias)?;
    let live = inst.registry.get(&definition.alias).await;
    if let Some(live) = live.as_ref().filter(|l| l.view.is_published()) {
        let token = inst.registry.runner_handle(&definition.alias).await.map(|r| r.token());
        if let Some(token) = token.filter(|t| t.generation == live.view.generation) {
            let row = row(&definition, Some(live));
            return Ok(PreparedStartOutcome::AlreadyRunning { row, token, definition });
        }
    }
    let launch = inst.launcher.prepare(&definition).await.map_err(managed)?;
    Ok(PreparedStartOutcome::Prepared(PreparedStart { definition, launch }))
}

/// The exact runner identity/generation when `alias` is published now.
pub(super) async fn published_runner_token(inst: &Instances, alias: &str) -> Option<plinth_engines::runner::RunnerToken> {
    let runner = inst.registry.runner_handle(alias).await?;
    let (view, token) = runner.view_with_token();
    view.is_published().then_some(token)
}

/// Revalidate an `AlreadyRunning` snapshot after acquiring the host operation lock: the cached
/// row is only reused while that exact runner identity and generation is still published and the
/// definition snapshot it was read from is still current. Once stale it is discarded and the start
/// is prepared again from the live state under the lock, before any healthy current model is stopped.
pub(super) async fn revalidate_prepared_start(inst: &Instances, alias: &str, prepared: PreparedStartOutcome) -> Result<PreparedStartOutcome, UiErr> {
    match prepared {
        PreparedStartOutcome::AlreadyRunning { row, token, definition: snapshot } => {
            let current = definition(inst, alias)?;
            if plinth_engines::instances::registry::same_launch_definition(&snapshot, &current)
                && published_runner_token(inst, alias).await == Some(token)
            {
                Ok(PreparedStartOutcome::AlreadyRunning { row, token, definition: current })
            } else {
                prepare_start(inst, alias).await
            }
        }
        PreparedStartOutcome::Prepared(prepared) => {
            let current = definition(inst, &prepared.definition.alias)?;
            if !plinth_engines::instances::registry::same_launch_definition(&prepared.definition, &current) {
                return Err(invalid("instance changed during preparation", format!("instance {:?} changed while it was being prepared; nothing was stopped or started", prepared.definition.alias)));
            }
            Ok(PreparedStartOutcome::Prepared(prepared))
        }
    }
}

/// Re-verify the exact definition and actual model target a prepared successor will run before a
/// healthy current model may be stopped. This closes the gap between preparation (which can await)
/// and the stop: a changed definition, vanished/replaced target or hash mismatch is refused here.
pub(super) async fn verify_prepared_start_before_stop(inst: &Instances, prepared: &PreparedStart) -> Result<(), UiErr> {
    let current = definition(inst, &prepared.definition.alias)?;
    if !plinth_engines::instances::registry::same_launch_definition(&prepared.definition, &current) {
        return Err(invalid("instance changed during preparation", format!("instance {:?} changed before its start was approved; the healthy current model was not stopped", prepared.definition.alias)));
    }
    verify_prepared_launch_target(inst, &prepared.definition, &prepared.launch).await
}

/// Refresh a prepared successor's hardware facts after the model it replaces has stopped, so
/// automatic placement does not use VRAM read while the old resident still held it. The host
/// keeps the card roster consistent with the pre-stop facts and returns unchanged facts on a
/// GPU-less machine.
#[allow(dead_code)]
pub(super) async fn refresh_launch_hardware(host: &Arc<EngineHost>, launch: &mut InstanceLaunch) {
    let before = launch.hw.clone();
    let host = host.clone();
    if let Ok(hw) = tokio::task::spawn_blocking(move || host.hardware_after_stop(&before)).await {
        launch.hw = hw;
    }
}

/// The target check for a launch prepared without constructing a [`PreparedStart`] yet (the adopted
/// direct start keeps its launch alongside the definition snapshot).
pub(super) async fn verify_prepared_launch_before_stop(inst: &Instances, expected: &Instance, launch: &InstanceLaunch) -> Result<(), UiErr> {
    let current = definition(inst, &expected.alias)?;
    if !plinth_engines::instances::registry::same_launch_definition(expected, &current) {
        return Err(invalid("instance changed during preparation", format!("instance {:?} changed before its start was approved; the healthy current model was not stopped", expected.alias)));
    }
    verify_prepared_launch_target(inst, expected, launch).await
}

async fn verify_prepared_launch_target(inst: &Instances, definition: &Instance, launch: &InstanceLaunch) -> Result<(), UiErr> {
    let library = plinth_engines::Library::new(inst.library.root());
    let model = definition.model.clone();
    let identity = tokio::task::spawn_blocking(move || {
        plinth_engines::instances::resolve_model_identity(&library, &model, &plinth_engines::adapter::NoProgress)
    })
    .await
    .map_err(|e| UiErr::of(Coded::new(Code::InternalState).with("detail", e.to_string())))?
    .map_err(managed)?;
    let files = &launch.prepared.model.files;
    if files.is_empty() || files.iter().any(|p| !p.is_file()) {
        return Err(managed(ManageError::new(404, Code::ModelNotFound, format!("the prepared target for instance {:?} changed or is missing; nothing was stopped", definition.alias)).with("id", definition.model.library_id.clone())));
    }
    let same_first = files.first().is_some_and(|first| {
        *first == identity.path
            || (first.is_file() && identity.path.is_file() && first.canonicalize().ok() == identity.path.canonicalize().ok())
    });
    let is_shard = identity.path.file_name().and_then(|n| n.to_str()).and_then(plinth_core::shard::parse_shard_name).is_some();
    let accepted = if is_shard {
        // Reopen the verified split identity with the same plain-name-first / unique-rename resolver
        // preparation uses and require its ordered shard list to equal the prepared list. When the
        // resolver substitutes a differently named copy (the canonical first shard beside a selected
        // renamed duplicate), require that copy's current bytes to match the verified recorded hash.
        let model_path = identity.path.clone();
        let expected_sha = identity.sha256.clone();
        let prepared = files.clone();
        tokio::task::spawn_blocking(move || {
            let Ok(reopened) = plinth_engines::types::ModelFiles::from_gguf(&model_path) else { return false };
            if reopened.shards != prepared || reopened.shards.is_empty() || reopened.shards.iter().any(|p| !p.is_file()) {
                return false;
            }
            let first = &reopened.shards[0];
            let same = *first == model_path
                || first.canonicalize().ok().zip(model_path.canonicalize().ok()).is_some_and(|(a, b)| a == b);
            if same {
                return true;
            }
            match (plinth_core::hash::sha256_file(first), std::fs::metadata(&model_path)) {
                (Ok((sha, n)), Ok(meta)) => meta.is_file() && n == meta.len() && sha.eq_ignore_ascii_case(&expected_sha),
                _ => false,
            }
        })
        .await
        .map_err(|e| UiErr::of(Coded::new(Code::InternalState).with("detail", e.to_string())))?
    } else {
        same_first
    };
    if !accepted {
        return Err(managed(ManageError::new(404, Code::ModelNotFound, format!("the prepared target for instance {:?} changed or is missing; nothing was stopped", definition.alias)).with("id", definition.model.library_id.clone())));
    }
    Ok(())
}

/// Re-verify an `AlreadyRunning` row immediately before any healthy backend is stopped: the exact
/// definition and runner identity/generation must still be current under the library switch guard.
pub(super) async fn verify_already_running_before_stop(inst: &Instances, expected: &Instance, token: plinth_engines::runner::RunnerToken) -> Result<(), UiErr> {
    let current = definition(inst, &expected.alias)?;
    if !plinth_engines::instances::registry::same_launch_definition(expected, &current) {
        return Err(invalid("instance changed during preparation", format!("instance {:?} changed before its start was approved; the healthy current model was not stopped", expected.alias)));
    }
    if published_runner_token(inst, &expected.alias).await != Some(token) {
        return Err(invalid("runner changed during preparation", format!("the published runner for {:?} changed before its start was approved; the healthy current model was not stopped", expected.alias)));
    }
    Ok(())
}

/// Prepare a restart's successor launch before the old runner is stopped, so a model/config refusal
/// leaves the currently working instance and gateway intact.
pub(super) async fn prepare_restart(inst: &Instances, alias: &str) -> Result<PreparedStart, UiErr> {
    let definition = definition(inst, alias)?;
    let launch = inst.launcher.prepare(&definition).await.map_err(managed)?;
    Ok(PreparedStart { definition, launch })
}

/// Start a launch previously returned by [`prepare_start`]/[`prepare_restart`], holding the registry to the same
/// exact definition snapshot. Returns the alias's row after the publish gate.
pub(super) async fn start_prepared(inst: &Instances, prepared: PreparedStart) -> Result<Value, UiErr> {
    let alias = prepared.definition.alias.clone();
    let outcome = prepared.launch.start_for(&inst.registry, &prepared.definition).await.map_err(managed)?;
    if !outcome.published {
        // A start that ended without publishing: its own state, and the engine's own words when it left any.
        let detail = outcome.error.as_ref().map(|f| f.detail().to_string()).unwrap_or_default();
        return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", alias).with("detail", detail)));
    }
    row_after(inst, &alias).await
}

/// `POST /plinth/v1/instances/<alias>/start`: idempotent — one that already runs answers with its state and nothing
/// is started twice. The host's launcher prepares the launch from the record (§1.3's identity check included), and
/// the registry's runner owns the publish gate; the answer is the state after it, never a promise.
pub async fn start(inst: &Instances, alias: &str) -> Result<Value, UiErr> {
    match prepare_start(inst, alias).await? {
        PreparedStartOutcome::AlreadyRunning { row, .. } => Ok(row),
        PreparedStartOutcome::Prepared(prepared) => start_prepared(inst, prepared).await,
    }
}

/// Receivers subscribed before a registry start/restart so an immediate exit or replacement cannot
/// race past the host lifecycle watcher and the desktop page observer.
pub struct AdoptionWatch {
    pub runner: Arc<plinth_engines::runner::InstanceRunner>,
    pub host_events: tokio::sync::broadcast::Receiver<plinth_engines::runner::RunnerEvent>,
    pub page_events: tokio::sync::broadcast::Receiver<plinth_engines::runner::RunnerEvent>,
}

/// Subscribe to one alias's runner before starting/restarting it. `None` when the alias has no
/// loaded runner yet (the start itself will answer `instance_unknown`).
pub async fn subscribe_adoption(inst: &Instances, alias: &str) -> Option<AdoptionWatch> {
    let runner = inst.registry.runner_handle(alias).await?;
    let host_events = runner.subscribe();
    let page_events = runner.subscribe();
    Some(AdoptionWatch { runner, host_events, page_events })
}

/// `POST /plinth/v1/instances/<alias>/stop`: waits for the runner's cleanup, like `Supervisor::stop`. Stopping one
/// that is already stopped is not an error; an alias nothing declares is `instance_unknown`.
pub async fn stop(inst: &Instances, alias: &str) -> Result<Value, UiErr> {
    if inst.registry.is_workbench(alias).await {
        let token = runner_token(inst, alias).await.ok_or_else(|| invalid("workbench", "runner disappeared".into()))?;
        return stop_generation(inst, alias, token).await;
    }
    let definition = definition(inst, alias)?;
    let outcome = inst.registry.stop(&definition.alias).await.map_err(managed)?;
    if let Some(failure) = &outcome.error {
        return Err(cleanup_failure(managed(failure.manage_error())));
    }
    row_after(inst, &definition.alias).await
}

/// The alias's current runner identity and generation, if the registry has that runner loaded.
pub async fn runner_token(inst: &Instances, alias: &str) -> Option<plinth_engines::runner::RunnerToken> {
    inst.registry.runner_handle(alias).await.map(|r| r.token())
}

/// Stop only the exact runner identity and generation that was published. A same-alias
/// replacement, or a runner removed and recreated with the same numeric generation, is left
/// running and reported as a refusal instead of being stopped by an old workspace selection.
pub async fn stop_generation(inst: &Instances, alias: &str, token: plinth_engines::runner::RunnerToken) -> Result<Value, UiErr> {
    let session = inst.registry.is_workbench(alias).await;
    if !session {
        definition(inst, alias)?;
    }
    let outcome = inst.registry.stop_generation(alias, token).await.map_err(managed)?;
    if let Some(failure) = &outcome.error {
        return Err(cleanup_failure(managed(failure.manage_error())));
    }
    row_after(inst, alias).await
}

/// A failed cleanup is reported as `stop_failed` with the runner's own detail (for example a
/// `CleanupStuck` sentence), never as a generic invalid-instance refusal that hides a live process.
pub(super) fn cleanup_failure(u: UiErr) -> UiErr {
    if u.coded.code == Code::StopFailed {
        return u;
    }
    let detail = u.coded.params.get("detail").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| u.english());
    UiErr::of(Coded::new(Code::StopFailed).with("detail", detail))
}

/// Stop one exact runner generation and report a failed cleanup truthfully. Ownership, the queue
/// wall and the exact runner stay in the registry so the stop can be retried until the tree empties.
pub(super) async fn stop_generation_reported(inst: &Instances, alias: &str, token: plinth_engines::runner::RunnerToken) -> Result<(), UiErr> {
    match stop_generation(inst, alias, token).await {
        Ok(_) => Ok(()),
        Err(u) => Err(cleanup_failure(u)),
    }
}

/// `POST /plinth/v1/instances/<alias>/restart`: stop then start, reported as two operations (section 4.6).
pub async fn restart(inst: &Instances, alias: &str) -> Result<Value, UiErr> {
    let definition = definition(inst, alias)?;
    let stopped = stop(inst, &definition.alias).await?;
    let started = start(inst, &definition.alias).await?;
    Ok(json!({
        "schema": plinth_engines::instances::SCHEMA,
        "alias": definition.alias,
        "state": started["state"],
        "stop": stopped,
        "start": started,
    }))
}

/// `GET /plinth/v1/instances/<alias>/logs?lines=80`: the tail of the record's run folder (`stderr.log` then
/// `stdout.log`, the supervisor's own reader) plus the folder itself, so a person can open the whole file
/// (section 2.5).
pub async fn logs(inst: &Instances, alias: &str, lines: usize) -> Result<Value, UiErr> {
    let live = inst.registry.get(alias).await;
    let definition = if inst.registry.is_workbench(alias).await {
        live.as_ref().ok_or_else(|| invalid("workbench", "runner disappeared".into()))?.definition.clone()
    } else {
        definition(inst, alias)?
    };
    let lines = if lines == 0 { DEFAULT_LOG_LINES } else { lines.min(MAX_LOG_LINES) };
    // The run this launch wrote, else the last one the record remembers; `last_run.run_dir` is library-relative.
    let dir = live.as_ref().and_then(|l| l.view.run_dir.clone()).or_else(|| definition.last_run.as_ref().map(|r| inst.library.root().join(&r.run_dir)));
    let tail = dir.as_ref().map(|d| supervisor::log_tail(d, lines)).unwrap_or_default();
    Ok(json!({
        "schema": plinth_engines::instances::SCHEMA,
        "alias": definition.alias,
        "run_dir": dir.map(|d| d.to_string_lossy().replace('\\', "/")),
        "lines": lines,
        "tail": tail,
    }))
}

// ---------------------------------------------------------------------------------------------
// rows and refusals

/// One listing row (section 4.6): the definition, the runner's live view, the last exit as the engine worded it,
/// and the store's notes. `live` is `None` when the record has no runner (it could not be loaded, or it was just
/// written by another program): the row is then `stopped`, never a claim.
/// One listing row with the screen's provenance: the defined launch, the model page's current
/// default values, which settings differ, and whether the pinned build is behind the active one.
/// A model whose launch file cannot be read leaves the defaults empty and says why; the row itself
/// stays readable and editable.
fn row_with_state(inst: &Instances, def: &Instance, live: Option<&RegistryInstance>) -> Value {
    let mut r = row(def, live);
    r["build_state"] = build_state(&inst.library, def);
    let instance_snapshot = launch_snapshot(&def.launch);
    let extra = plinth_engines::instances::extra_argument_overrides(def.engine.id, &def.launch.extra_args);
    match model_launch_snapshot(inst, def) {
        Ok(model) => {
            let (fields, overrides) = launch_fields(&instance_snapshot, Some(&model), Some(&extra));
            r["launch_defaults"] = model;
            r["launch_fields"] = Value::Array(fields);
            r["launch_overrides"] = json!(overrides);
            r["launch_defaults_error"] = Value::Null;
        }
        Err(error) => {
            let (fields, overrides) = launch_fields(&instance_snapshot, None, Some(&extra));
            r["launch_defaults"] = Value::Null;
            r["launch_fields"] = Value::Array(fields);
            r["launch_overrides"] = json!(overrides);
            r["launch_defaults_error"] = json!(error);
        }
    }
    r
}

/// The engine build choice and what it resolves to against the builds installed now.
fn build_state(lib: &plinth_engines::library::Library, def: &Instance) -> Value {
    let sel = def.engine_selection(lib);
    let installed = plinth_engines::engine_build::installed_builds(lib, def.engine.id);
    let active_name = sel.active.clone();
    let active_pointer = active_name.as_ref().and_then(|name| {
        installed
            .iter()
            .find(|b| plinth_engines::active::dir_name(b) == *name || b.build.dir_name() == *name)
    });
    let configured_dir = sel.configured.as_ref().map(|b| b.dir_name());
    let configured_version = sel.configured.as_ref().map(|b| b.version.clone());
    let behind = sel.configured.is_some()
        && active_pointer.is_some_and(|a| sel.configured.as_ref() != Some(&a.build));
    json!({
        "configured": configured_dir,
        "configured_version": configured_version,
        "follow_active": sel.follow_active,
        "active": active_pointer.map(|b| b.build.dir_name()),
        "active_version": active_pointer.map(|b| b.build.version.clone()),
        "active_backend": active_pointer.map(|b| b.build.backend.as_str()),
        "active_build_dir": active_pointer.map(|b| EngineRef::from_build(b, lib).build_dir.unwrap_or_default()),
        "active_from_pointer": active_name.is_some(),
        "resolved": sel.installed.as_ref().map(|b| b.build.dir_name()),
        "resolved_version": sel.installed.as_ref().map(|b| b.build.version.clone()),
        "behind": behind,
        "problem": sel.problem,
    })
}

/// The launch values of an instance in the shape the screen compares with the model page.
/// A fixed field wins in `manage::instance_options`; when it is unset, a duplicate raw tuning
/// fallback (`tuning.threads`, `tuning.batch`, `tuning.cache_type`, `tuning.flash_attn`) is what
/// really runs, so the effective value reported here is that fallback.
fn launch_snapshot(l: &LaunchParams) -> Value {
    let raw = l.tuning.as_ref().and_then(Value::as_object);
    let fallback = |key: &str| raw.and_then(|m| m.get(key)).cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null);
    let cache_type = l.cache_type.as_ref().map(|v| serde_json::to_value(v).unwrap_or(Value::Null)).unwrap_or_else(|| fallback("cache_type"));
    let flash_attn = l.flash_attn.map(|v| json!(v)).unwrap_or_else(|| fallback("flash_attn"));
    let batch_size = l.batch_size.map(|v| json!(v)).unwrap_or_else(|| fallback("batch"));
    let threads = l.threads.map(|v| json!(v)).unwrap_or_else(|| fallback("threads"));
    json!({
        "preset": l.preset,
        "context": l.context,
        "devices": l.devices,
        "gpu_layers": l.gpu_layers,
        "n_cpu_moe": l.n_cpu_moe,
        "cache_type": cache_type,
        "flash_attn": flash_attn,
        "batch_size": batch_size,
        "threads": threads,
        "embedding": l.embedding,
        "mtp": l.mtp,
        "extra_args": l.extra_args,
        "tuning": tuning_extras(l.tuning.as_ref()),
    })
}

/// The tuning fields outside the fixed launch list: exactly what the instance's own `tuning`
/// object carries (the fixed keys win in the launcher, so they are not shown twice).
fn tuning_extras(value: Option<&Value>) -> serde_json::Map<String, Value> {
    let named = ["cache_type", "flash_attn", "batch", "threads", "devices", "alias"];
    let mut out = serde_json::Map::new();
    let Some(obj) = value.and_then(Value::as_object) else { return out };
    let mut keys: Vec<&String> = obj.keys().collect();
    keys.sort();
    for k in keys {
        if named.contains(&k.as_str()) {
            continue;
        }
        let v = &obj[k];
        if !v.is_null() {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

/// The model page's current default launch for the instance's model: the same resolution a
/// model-level start and the Parameters editor use (per-model launch file in the data folder,
/// else the model's default profile, else the plain defaults). `profile` names where it came from.
fn model_launch_snapshot(inst: &Instances, def: &Instance) -> Result<Value, String> {
    let params_root = inst.data_dir.join(plinth_engines::launchfile::DIR);
    let launch = plinth_engines::modelmeta::resolve_launch_with_params(
        &inst.library,
        &def.model.library_id,
        None,
        false,
        Some(&params_root),
    )
    .map_err(|e| e.message)?;
    let o = &launch.options;
    let tuning_full = serde_json::to_value(&o.tuning).map_err(|e| e.to_string())?;
    let devices = o.tuning.devices.as_ref().map(|d| d.to_string()).unwrap_or_else(|| "auto".to_string());
    let cache_type = o.tuning.cache_type;
    Ok(json!({
        "preset": launch.preset,
        "context": o.context,
        "devices": devices,
        "gpu_layers": o.gpu_layers,
        "n_cpu_moe": o.n_cpu_moe,
        "cache_type": cache_type,
        "flash_attn": o.tuning.flash_attn,
        "batch_size": o.tuning.batch,
        "threads": o.tuning.threads,
        "embedding": o.embedding,
        "mtp": o.mtp,
        "extra_args": o.extra_args,
        "tuning": tuning_extras(Some(&tuning_full)),
        "profile": launch.profile,
    }))
}

/// Compares the instance's launch values with the model defaults, field by field. `effective` is
/// what a start really uses (the instance's file says what it says); `overridden` is true when
/// the value in effect differs from the model page's value - including when the instance has
/// nothing set and the model page has one. `explicit` tells whether the instance names a value.
fn launch_fields(
    instance: &Value,
    model: Option<&Value>,
    extra: Option<&std::collections::BTreeMap<String, Value>>,
) -> (Vec<Value>, Vec<String>) {
    let empty = Value::Null;
    let has_model = model.is_some();
    let model = model.unwrap_or(&empty);
    let mut fields = Vec::new();
    let mut overrides = Vec::new();
    let fixed: [(&str, &str, bool); 12] = [
        ("preset", "preset", true),
        ("context", "number", false),
        ("devices", "devices", true),
        ("gpu_layers", "number", false),
        ("n_cpu_moe", "number", false),
        ("cache_type", "cache", false),
        ("flash_attn", "tri_bool", false),
        ("batch_size", "number", false),
        ("threads", "number", false),
        ("embedding", "bool", true),
        ("mtp", "bool", true),
        ("extra_args", "args", true),
    ];
    for (key, kind, always) in fixed {
        let raw_i = instance.get(key).cloned().unwrap_or(Value::Null);
        let raw_m = model.get(key).cloned().unwrap_or(Value::Null);
        let saved = if key == "extra_args" && raw_i.is_null() { json!([]) } else { raw_i };
        let m = if key == "extra_args" && raw_m.is_null() { json!([]) } else { raw_m };
        let extra_value = extra.and_then(|e| e.get(key)).cloned();
        let effective = extra_value.clone().unwrap_or_else(|| saved.clone());
        let saved_overridden = has_model && saved != m;
        let overridden = saved_overridden || extra_value.is_some() || (has_model && effective != m);
        let explicit = if always { true } else { !saved.is_null() } || extra_value.is_some();
        if overridden {
            overrides.push(key.to_string());
        }
        fields.push(json!({
            "key": key,
            "kind": kind,
            "instance": saved,
            "model": m,
            "effective": effective,
            "explicit": explicit,
            "saved_overridden": saved_overridden,
            "extra_override": extra_value.unwrap_or(Value::Null),
            "overridden": overridden,
            "editable": true,
        }));
    }
    let mut tuning_keys: Vec<String> = Vec::new();
    for snap in [instance, model] {
        if let Some(obj) = snap.get("tuning").and_then(Value::as_object) {
            for k in obj.keys() {
                tuning_keys.push(k.clone());
            }
        }
    }
    if let Some(extra) = extra {
        for key in extra.keys() {
            if let Some(k) = key.strip_prefix("tuning.") {
                tuning_keys.push(k.to_string());
            }
        }
    }
    tuning_keys.sort();
    tuning_keys.dedup();
    for k in tuning_keys {
        let saved = instance.get("tuning").and_then(|t| t.get(&k)).cloned().unwrap_or(Value::Null);
        let m = model.get("tuning").and_then(|t| t.get(&k)).cloned().unwrap_or(Value::Null);
        let extra_value = extra.and_then(|e| e.get(&format!("tuning.{k}"))).cloned();
        let effective = extra_value.clone().unwrap_or_else(|| saved.clone());
        let saved_overridden = has_model && saved != m;
        let overridden = saved_overridden || extra_value.is_some() || (has_model && effective != m);
        if overridden {
            overrides.push(format!("tuning.{k}"));
        }
        fields.push(json!({
            "key": format!("tuning.{k}"),
            "kind": "json",
            "instance": saved,
            "model": m,
            "effective": effective,
            "explicit": !saved.is_null() || extra_value.is_some(),
            "saved_overridden": saved_overridden,
            "extra_override": extra_value.unwrap_or(Value::Null),
            "overridden": overridden,
            "editable": false,
        }));
    }
    (fields, overrides)
}

fn row(def: &Instance, live: Option<&RegistryInstance>) -> Value {
    let view = live.map(|l| &l.view);
    let state = view.map(|v| v.state).unwrap_or(RunnerState::Stopped);
    let queue = match live {
        Some(l) => json!({
            "in_flight": l.queue.in_flight,
            "queued": l.queue.queued,
            "waiters": def.queue.waiters,
            "refused_total": l.queue.refused_total,
            "cancelled_total": l.queue.cancelled_total,
        }),
        None => json!({
            "in_flight": 0,
            "queued": 0,
            "waiters": def.queue.waiters,
            "refused_total": 0,
            "cancelled_total": 0,
        }),
    };
    // `last_exit` is the engine's own line, verbatim, whichever side knows it (§1.2, §2.5).
    let last_exit = match view {
        Some(v) if v.last_exit_line.is_some() || v.last_exit_code.is_some() => json!({ "line": v.last_exit_line, "code": v.last_exit_code }),
        _ => match &def.last_exit {
            Some(x) => json!({ "line": x.line, "code": x.exit_code }),
            None => Value::Null,
        },
    };
    let run_dir = view
        .and_then(|v| v.run_dir.as_ref())
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .or_else(|| def.last_run.as_ref().map(|r| r.run_dir.clone()));
    json!({
        "alias": def.alias,
        "model_alias": def.model_alias,
        "state": state.as_str(),
        "published": view.is_some_and(|v| v.is_published()),
        "port": view.and_then(|v| v.port),
        "pid": view.and_then(|v| v.pid),
        "cleanup_stuck": view.is_some_and(|v| v.cleanup_stuck),
        "started_at": view.and_then(|v| v.started_at.clone()).or_else(|| def.last_run.as_ref().and_then(|r| r.started_at.clone())),
        "engine": def.engine.id.as_str(),
        "model": def.model.library_id,
        "model_sha256": def.model.sha256,
        "run_dir": run_dir,
        "queue": queue,
        "last_exit": last_exit,
        // The store's own notes (§1.5, `ListedInstance::note`): a record that selects no engine build yet is a valid
        // definition with a note, not an error.
        "note": def.engine.no_build_note(),
        "error": Value::Null,
        "definition": def,
    })
}

/// The row of `alias` as it stands now, after an operation that changed it.
async fn row_after(inst: &Instances, alias: &str) -> Result<Value, UiErr> {
    match inst.registry.get(alias).await {
        Some(now) => Ok(row(&now.definition, Some(&now))),
        None => Ok(json!({ "schema": plinth_engines::instances::SCHEMA, "alias": alias, "state": "stopped" })),
    }
}

fn migration_json(m: &Migration) -> Value {
    json!({
        "created": m.created,
        "alias": m.alias,
        "backup_dir": m.backup_dir.as_ref().map(|d| d.to_string_lossy().replace('\\', "/")),
        "notes": m.notes,
        "reason": m.reason,
        "error": m.error,
    })
}

/// The record an operation names, resolved the way the CLI resolves it (§1.5): a file that exists but cannot be used
/// is `instance_unreadable` with its own sentence (the file is kept untouched, never moved aside), and a name no file
/// declares is `instance_unknown`.
/// Whether `alias` names a readable/valid definition before a start/stop touches any running
/// adopted publication (unknown/unreadable is refused without side effects).
pub(super) fn definition_exists(inst: &Instances, alias: &str) -> Result<(), UiErr> {
    definition(inst, alias).map(|_| ())
}

fn definition(inst: &Instances, alias: &str) -> Result<Instance, UiErr> {
    inst.store.get(alias).map_err(managed)
}

/// A definition this version cannot accept: `instance_invalid` with the reason in `detail` (§4.6).
fn invalid(what: &str, detail: String) -> UiErr {
    UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", format!("{what}: {detail}")))
}

/// The registry's refusal as the app's error: the same code, its parameters and the buttons the screen offers, so a
/// `instance_alias_conflict` here and over the route are one message.
fn managed(e: ManageError) -> UiErr {
    UiErr::of(e.coded())
}

/// One instance record from the command's body, read exactly as the §4.6 route reads it: the timestamps are the
/// app's when the body omits them, and a record copied from a listing loses the diagnostics that describe a launch.
fn from_body(body: Value) -> Result<Instance, String> {
    let mut v = body;
    let Some(obj) = v.as_object_mut() else { return Err("the request body must be one instance record".to_string()) };
    let now = utc_iso(SystemTime::now());
    obj.entry("created_at").or_insert_with(|| json!(now));
    obj.entry("updated_at").or_insert_with(|| json!(now));
    obj.remove("port");
    obj.remove("last_run");
    obj.remove("last_exit");
    serde_json::from_value::<Instance>(v).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------
// tests: the command layer over a temp library and a fake engine (no GPU, no real library, no `%APPDATA%\Plinth`)

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::{
        contract::fake::{FakeConfig, FakeEngine},
        contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared},
        hardware::{Devices, HardwareFacts},
        instances::{EngineRef, InstanceLaunch, LaunchFut, LaunchParams, ModelRef, QueueParams},
        types::{EngineId, LaunchOptions, Preset, PresetId, Tuning},
    };
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn hardware() -> HardwareFacts {
        HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) }
    }

    fn preset() -> Preset {
        Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "the test preset".into() }
    }

    /// The fake engine's own child (`plinth_fake_engine`), found next to the test binaries or through
    /// `PLINTH_FAKE_ENGINE`. It is a binary of the `plinth-engines` crate, so a desktop build does not carry it:
    /// `cargo build -p plinth-engines --bin plinth_fake_engine` puts it in `target/<profile>/`.
    fn helper() -> PathBuf {
        if let Some(p) = std::env::var_os("PLINTH_FAKE_ENGINE") {
            return PathBuf::from(p);
        }
        let found = plinth_engines::contract::fake::helper_executable();
        assert!(
            found.is_file(),
            "the fake engine helper is not built: run `cargo build -p plinth-engines --bin plinth_fake_engine` (looked for {})",
            found.display()
        );
        found
    }

    fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> ContractPrepared {
        let model_file = dir.join(format!("model-{alias}.gguf"));
        std::fs::write(&model_file, b"GGUF").expect("a tiny model file");
        let build: EngineBuild = engine.manifest().resolve(dir).expect("the fake helper resolves");
        ContractPrepared {
            build,
            model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_file], companions: Vec::new(), total_bytes: 4 },
            options: LaunchOptions {
                alias: Some(alias.to_string()),
                context: Some(512),
                tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() },
                ..Default::default()
            },
            artifacts: BTreeMap::new(),
            fingerprint: "0".repeat(64),
        }
    }

    /// The host's launcher, faked: a fake engine per definition and the values a real host would compute from the
    /// record (a prepared plan, the model's lock, this PC's "hardware"). `strict` mirrors the one refusal the real
    /// launcher makes before anything starts — a record with no installed build selected (§1.2, §4.6).
    struct FakeLauncher {
        dir: PathBuf,
        strict: bool,
    }

    impl InstanceLauncher for FakeLauncher {
        fn prepare<'a>(&'a self, definition: &'a Instance) -> LaunchFut<'a, Result<InstanceLaunch, plinth_engines::manage::ManageError>> {
            let alias = definition.alias.clone();
            let dir = self.dir.clone();
            if self.strict && !definition.engine.has_build_selected() {
                let engine = definition.engine.id.label();
                return Box::pin(async move {
                    Err(plinth_engines::manage::ManageError::new(
                        400,
                        Code::InstanceInvalid,
                        format!("instance {alias:?} names no installed {engine} build yet; select one before starting it"),
                    )
                    .with("alias", alias))
                });
            }
            Box::pin(async move {
                let engine = FakeEngine::with_config(helper(), FakeConfig { chat_text: format!("answer from {alias}"), ..FakeConfig::default() });
                let prepared = prepared_for(&engine, &dir, &alias);
                let locks = plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
                    .map_err(|e| plinth_engines::manage::ManageError::new(500, plinth_core::msg::Code::Internal, e.to_string()))?;
                Ok(InstanceLaunch {
                    engine: Arc::new(engine) as Arc<dyn Engine>,
                    prepared,
                    preset: preset(),
                    hw: hardware(),
                    locks,
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                    content: None,
                })
            })
        }
    }

    /// A library in a throw-away folder: the model every definition names (`owner/repo/rev/model.gguf`), a data
    /// folder of its own, and the layer with the fake launcher. Nothing of the owner's profile is read or written.
    struct Rig {
        dir: tempfile::TempDir,
        data: PathBuf,
        lib: Library,
        inst: Instances,
    }

    impl Rig {
        fn new(current_model: bool) -> Rig {
            // The model's lock files stay in a throw-away folder: never the owner's real one (CONTRIBUTING).
            plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
            let dir = tempfile::tempdir().unwrap();
            let lib = Library::new(dir.path().join("lib"));
            let model = lib.root().join("models/owner/repo/rev/model.gguf");
            std::fs::create_dir_all(model.parent().unwrap()).unwrap();
            std::fs::write(&model, b"GGUF").unwrap();
            let data = dir.path().join("data");
            std::fs::create_dir_all(&data).unwrap();
            if current_model {
                // What a 0.1.7 install looks like: the desktop's own record of the model it had selected.
                std::fs::write(data.join("settings.json"), json!({ "active_library": lib.root() }).to_string()).unwrap();
                std::fs::write(data.join("desktop-ui.json"), json!({ "current_model": { "repo": "owner/repo", "revision": "rev", "file": "model.gguf" } }).to_string()).unwrap();
            }
            let inst = Instances::build(&lib, None, Arc::new(FakeLauncher { dir: dir.path().to_path_buf(), strict: false }), &data, true)
                .expect("a build without a gateway takes no lock and cannot be refused");
            Rig { dir, data, lib, inst }
        }

        /// The same library and data folder, with the launcher that refuses a record with no build selected (the
        /// real host's own first refusal).
        fn strict(&self) -> Instances {
            Instances::build(&self.lib, None, Arc::new(FakeLauncher { dir: self.dir.path().to_path_buf(), strict: true }), &self.data, true)
                .expect("a build without a gateway takes no lock and cannot be refused")
        }

        fn definition(&self, alias: &str) -> Instance {
            let mut d = Instance::new(
                alias,
                None,
                EngineRef::no_build_selected(EngineId::LlamaCpp),
                ModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
                LaunchParams::default(),
            );
            d.queue = QueueParams::default();
            d
        }

        fn aliases(&self, rows: &Value) -> Vec<String> {
            rows["instances"].as_array().unwrap().iter().map(|r| r["alias"].as_str().unwrap_or("").to_string()).collect()
        }
    }

    /// The command layer over a temp library: nothing defined, the migration writes `default` for a 0.1.7 install,
    /// a second instance is created, both start (on different ports), one stops, it is removed, and the log tail of
    /// the run that is left answers with the folder and its last lines.
    #[tokio::test(flavor = "multi_thread")]
    async fn list_migrate_create_start_stop_remove_and_logs() {
        let rig = Rig::new(true);

        // 1. The eager migration (§6.3, §6.2): a 0.1.7 install with a current model gets `default`, backed up.
        assert!(rig.inst.migration.created, "the migration wrote default: {:?}", rig.inst.migration);
        assert_eq!(rig.inst.migration.alias.as_deref(), Some("default"));
        let backup = rig.inst.migration.backup_dir.clone().expect("the 0.1.x files were copied first");
        assert!(backup.is_dir(), "{}", backup.display());
        assert!(backup.join("desktop-ui.json").is_file(), "the 0.1.7 selection was copied before the write");
        let listed = list(&rig.inst).await.unwrap();
        assert_eq!(rig.aliases(&listed), vec!["default".to_string()]);
        assert_eq!(listed["instances"][0]["state"], "stopped");
        assert_eq!(listed["instances"][0]["model"], "owner/repo/rev/model.gguf");
        // The switch the screen reads: the flag and who decided it (`desktop` unless this test process set the
        // CLI's `PLINTH_INSTANCE_ROUTING`).
        assert_eq!(listed["routing"]["enabled"], false, "the host's switch is off in this release");
        assert!(
            matches!(listed["routing"]["source"].as_str(), Some("desktop") | Some("cli")),
            "the source names the switch that decided it: {}",
            listed["routing"]["source"]
        );
        assert!(listed["instances"][0]["definition"]["schema"].as_u64().is_some(), "the row carries the record itself");

        // 2. A second definition, created through the command layer with the §4.6 body.
        let body = serde_json::to_value(rig.definition("coder")).unwrap();
        let created = create(&rig.inst, body).await.unwrap();
        assert_eq!(created["instance"]["alias"], "coder");
        let listed = list(&rig.inst).await.unwrap();
        assert_eq!(rig.aliases(&listed), vec!["coder".to_string(), "default".to_string()], "alias order");
        // The same record twice is the store's own refusal, not a second file (§1.1).
        let body = serde_json::to_value(rig.definition("coder")).unwrap();
        let dup = create(&rig.inst, body).await.unwrap_err();
        assert_eq!(dup.coded.code, Code::InstanceAliasConflict);

        // 3. Both start, on different ports (§3).
        let a = start(&rig.inst, "default").await.unwrap();
        let b = start(&rig.inst, "coder").await.unwrap();
        assert_eq!(a["state"], "running");
        assert_eq!(b["state"], "running");
        let pa = a["port"].as_u64().expect("a published instance carries its port");
        let pb = b["port"].as_u64().expect("a published instance carries its port");
        assert_ne!(pa, pb, "one free loopback port each");
        let listed = list(&rig.inst).await.unwrap();
        for row in listed["instances"].as_array().unwrap() {
            assert_eq!(row["state"], "running", "both run at once: {row}");
            assert_eq!(row["published"], true);
            assert!(row["pid"].as_u64().is_some());
            assert!(row["started_at"].as_str().is_some());
        }
        // Starting one that runs answers with its state and starts nothing twice (§4.6).
        let again = start(&rig.inst, "coder").await.unwrap();
        assert_eq!(again["port"].as_u64(), Some(pb));

        // 4. One stops; the other is untouched (§8).
        let stopped = stop(&rig.inst, "coder").await.unwrap();
        assert_eq!(stopped["state"], "stopped");
        assert_eq!(stopped["port"], Value::Null);
        assert_eq!(stop(&rig.inst, "coder").await.unwrap()["state"], "stopped", "stopping a stopped instance is not an error");
        let listed = list(&rig.inst).await.unwrap();
        let coder = &listed["instances"][0];
        assert_eq!(coder["state"], "stopped");
        assert_eq!(listed["instances"][1]["state"], "running");

        // 5. The log tail of the run that is still going: the folder and its last lines (§2.5).
        let answer = logs(&rig.inst, "default", 40).await.unwrap();
        let run_dir = answer["run_dir"].as_str().expect("the run folder is always reported");
        assert!(run_dir.contains("/runs/"), "the run folder is the library's own: {run_dir}");
        let dir = PathBuf::from(run_dir);
        assert!(dir.is_dir(), "{}", dir.display());
        // The reader is the supervisor's own (`stderr.log` then `stdout.log`, last n lines); a line written into the
        // folder is what a person would read there.
        std::fs::write(dir.join("stderr.log"), "load_tensors: offloaded 21/21 layers to GPU\nerror: --n-cpu-moe 3 is not supported\n").unwrap();
        let answer = logs(&rig.inst, "default", 40).await.unwrap();
        let tail = answer["tail"].as_str().unwrap();
        assert!(tail.contains("[stderr.log]"), "the file is named: {tail}");
        assert!(tail.contains("error: --n-cpu-moe 3 is not supported"), "the engine's own last line: {tail}");
        let one = logs(&rig.inst, "default", 1).await.unwrap();
        assert!(one["tail"].as_str().unwrap().lines().filter(|l| !l.starts_with('[')).count() <= 1, "the tail is the last n lines");

        // 6. Removal: the stopped one goes, the running one refuses (§4.6), and finally the running one stops and goes.
        let removed = remove(&rig.inst, "coder").await.unwrap();
        assert_eq!(removed["removed"], true);
        let still = remove(&rig.inst, "default").await.unwrap_err();
        assert_eq!(still.coded.code, Code::InstanceRunning);
        assert_eq!(still.coded.params["alias"], json!("default"));
        assert_eq!(still.coded.params["state"], json!("running"));
        let listed = list(&rig.inst).await.unwrap();
        assert_eq!(rig.aliases(&listed), vec!["default".to_string()]);
        let _ = stop(&rig.inst, "default").await.unwrap();
        remove(&rig.inst, "default").await.unwrap();
        let listed = list(&rig.inst).await.unwrap();
        assert!(listed["instances"].as_array().unwrap().is_empty(), "nothing is defined any more");
        // An alias nothing declares is `instance_unknown` on every operation.
        assert_eq!(start(&rig.inst, "limpet").await.unwrap_err().coded.code, Code::InstanceUnknown);
        assert_eq!(logs(&rig.inst, "limpet", 10).await.unwrap_err().coded.code, Code::InstanceUnknown);
    }

    /// An empty library: nothing to migrate (no `current_model`), an empty listing, and a start that names nothing
    /// is `instance_unknown` — a fresh install's app is exactly 0.1.7's.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_empty_library_migrates_nothing_and_lists_nothing() {
        let rig = Rig::new(false);
        assert!(!rig.inst.migration.created, "nothing to migrate is a normal outcome");
        assert!(rig.inst.migration.reason.is_some(), "{:?}", rig.inst.migration);
        assert!(!rig.inst.store.dir().is_dir(), "nothing was written under instances/");
        let listed = list(&rig.inst).await.unwrap();
        assert!(listed["instances"].as_array().unwrap().is_empty());
        assert_eq!(listed["migration"]["created"], false);
        assert_eq!(start(&rig.inst, "default").await.unwrap_err().coded.code, Code::InstanceUnknown);
    }

    /// A definition with no engine build selected is a valid record with the store's own note (not a parse error), and
    /// starting it is `instance_invalid` — the same refusal the §4.6 route gives, before any child process exists.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_record_with_no_build_selected_is_listed_with_its_note_and_refused_on_start() {
        let rig = Rig::new(false);
        create(&rig.inst, serde_json::to_value(rig.definition("coder")).unwrap()).await.unwrap();
        let listed = list(&rig.inst).await.unwrap();
        assert!(listed["instances"][0]["note"].as_str().is_some_and(|n| n.contains("build")), "{}", listed["instances"][0]);
        let refused = start(&rig.strict(), "coder").await.unwrap_err();
        assert_eq!(refused.coded.code, Code::InstanceInvalid);
        assert!(refused.coded.params["detail"].as_str().is_some_and(|d| d.contains("build")), "{:?}", refused.coded.params);
    }

    /// A `<alias>.json` that cannot be used is listed in place with its own sentence (§1.5) and answered
    /// `instance_unreadable` — never hidden, never treated as an alias nobody declares, and never rewritten.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_definition_is_listed_with_its_error_and_refused_as_unreadable() {
        let rig = Rig::new(false);
        let file = rig.inst.store.dir().join("broken.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{ not json").unwrap();
        let listed = list(&rig.inst).await.unwrap();
        let broken = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "broken").expect("the file is listed");
        assert_eq!(broken["state"], "unknown");
        assert!(broken["error"].as_str().is_some_and(|e| !e.is_empty()));
        assert_eq!(start(&rig.inst, "broken").await.unwrap_err().coded.code, Code::InstanceUnreadable);
        assert_eq!(start(&rig.inst, "nobody").await.unwrap_err().coded.code, Code::InstanceUnknown);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ not json", "the file is kept exactly as it was");
    }

    /// The switch (§4.6, §8 and the module doc): with it on, the host hands the registry to the gateway — the CLI's
    /// own wiring (`instances::attach`, the library's gateway lock included) — and with it off the gateway is left
    /// exactly as it was and no lock is taken. A library another process is the gateway of is refused, and the app
    /// keeps serving 0.1.7 with the definitions listed.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_host_switch_decides_whether_the_gateway_serves_the_registry() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        std::fs::create_dir_all(lib.root()).unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let launcher: Arc<dyn InstanceLauncher> = Arc::new(FakeLauncher { dir: dir.path().to_path_buf(), strict: false });
        let gateway = |port: &'static str| plinth_engines::gateway::GatewayConfig { listen: port.parse().unwrap(), ..Default::default() };
        let gw = plinth_engines::gateway::Gateway::start(gateway("127.0.0.1:0")).await.unwrap();
        // off: no registry on the gateway, no lock file anywhere, nothing to clear.
        let off = Instances::build(&lib, None, launcher.clone(), &data, true).unwrap();
        assert!(!off.routing);
        assert!(off.lock.is_none());
        assert!(gw.registry().is_none());
        assert!(!plinth_engines::instances::gateway_lock::path(&lib).exists(), "the switch off takes no library lock");
        // on: the same wiring the CLI's `plinth serve --instances` takes, lock and all.
        let on = Instances::build(&lib, Some(&gw), launcher.clone(), &data, true).unwrap();
        assert!(on.routing);
        assert!(on.lock.is_some(), "the host is this library's gateway while it routes by instance");
        assert!(plinth_engines::instances::gateway_lock::path(&lib).is_file());
        assert!(gw.registry().is_some(), "the registry is the gateway's to serve");
        assert_eq!(gw.registry().unwrap().library().root(), lib.root());
        // and the listing reports the lock this host holds, the same facts the CLI's `serve --instances` prints.
        let plain = list(&off).await.unwrap();
        assert!(plain["gateway"].is_null(), "no lock, no gateway in the listing");
        assert_eq!(plain["routing"]["enabled"], false, "the switch off is reported as off");
        let listed = list(&on).await.unwrap();
        assert_eq!(listed["routing"]["enabled"], true, "the switch on is reported as on");
        assert_eq!(listed["gateway"]["pid"], std::process::id());
        assert_eq!(listed["gateway"]["port"], gw.addr().port());
        assert_eq!(listed["gateway"]["reclaimed"], Value::Null, "a first gateway reclaims nothing");
        // A second gateway over the same library, on another port, is refused with `gateway_locked` (§8) — and a host
        // that is refused falls back to the 0.1.7 flow with the refusal reported, never to a startup failure.
        let gw2 = plinth_engines::gateway::Gateway::start(gateway("127.0.0.1:0")).await.unwrap();
        let refused = Instances::build(&lib, Some(&gw2), launcher.clone(), &data, true).err().expect("one gateway per library");
        assert_eq!(refused.coded().code, Code::GatewayLocked, "{}", refused.message);
        assert!(gw2.registry().is_none(), "the refused gateway serves nothing of this library");
        let fallback = Instances::plain(&lib, launcher.clone(), &data, true);
        assert!(!fallback.routing);
        // Dropping the layer releases the lock, and the next gateway takes the library (§8: a clean stop).
        drop(on);
        let again = Instances::build(&lib, Some(&gw2), launcher, &data, true).expect("the library is free again");
        assert!(again.lock.is_some());
        assert!(gw2.registry().is_some());
        drop(again);
        gw.set_registry(None);
        gw.shutdown().await;
        gw2.shutdown().await;
    }

    /// The pre-stop target check must reopen the verified model identity with the same split-file
    /// resolver preparation uses (plain name first, unique downloader rename, same directory) and
    /// compare the ordered paths with the prepared launch. A selected renamed first shard beside an
    /// identical canonical copy stays accepted; changed canonical bytes, missing/ambiguous later
    /// shards and a different file set are still refused with no target substitution.
    #[tokio::test(flavor = "multi_thread")]
    async fn prepared_split_target_accepts_renamed_first_alias_only_with_equivalent_ordered_set() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        let model_dir = lib.root().join("models/local/RenamedSplit/imported");
        std::fs::create_dir_all(&model_dir).unwrap();
        let split_part = |no: u32, fill: u8| {
            use plinth_hub::gguf::builder::{GgufBuilder, V};
            let mut b = GgufBuilder::new()
                .kv("general.architecture", V::Str("llama".into()))
                .kv("llama.block_count", V::U32(2))
                .tensor(&format!("blk.{no}.attn_q.weight"), &[4, 4], 0)
                .build(64);
            if let Some(last) = b.last_mut() { *last ^= fill; }
            b
        };
        let first_bytes = split_part(0, 1);
        let second_bytes = split_part(1, 2);
        let canonical = model_dir.join("m-00001-of-00002.gguf");
        let renamed_name = "m-00001-of-00002-2.gguf";
        let renamed = model_dir.join(renamed_name);
        let second = model_dir.join("m-00002-of-00002.gguf");
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::write(&renamed, &first_bytes).unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let id = format!("local/RenamedSplit/imported/{renamed_name}");
        let sha = plinth_core::hash::sha256_file(&renamed).unwrap().0;
        let def = Instance::new(
            "alpha",
            None,
            EngineRef::new(EngineId::LlamaCpp, "b100", plinth_engines::types::Backend::Cpu, None),
            ModelRef { sha256: Some(sha), library_id: id.clone(), name: renamed_name.into(), size_bytes: first_bytes.len() as u64, shards: 2 },
            LaunchParams::default(),
        );
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let launcher: Arc<dyn InstanceLauncher> = Arc::new(FakeLauncher { dir: dir.path().to_path_buf(), strict: false });
        let inst = Instances::build(&lib, None, launcher, &data, true).unwrap();
        inst.store.put(&def).unwrap();
        let fake = FakeEngine::with_config(dir.path().join("unused-fake-engine.exe"), FakeConfig::default());
        let build = EngineBuild {
            engine_id: plinth_engines::contract::EngineKey::new(plinth_engines::contract::EngineKey::FAKE).unwrap(),
            version: "0.0.0-fake".into(),
            backend: plinth_engines::types::Backend::Cpu,
            commit: None,
            build_dir: dir.path().to_path_buf(),
            executable: dir.path().join("unused-fake-engine.exe"),
            toolchain: String::new(),
            arch: std::env::consts::ARCH.into(),
        };
        let launch_for = |files: Vec<PathBuf>| InstanceLaunch {
            engine: Arc::new(fake.clone()) as Arc<dyn Engine>,
            prepared: ContractPrepared {
                build: build.clone(),
                model: ContractModelRef { name: "renamed-split".into(), format: ModelFormat::Gguf, files, companions: Vec::new(), total_bytes: (first_bytes.len() + second_bytes.len()) as u64 },
                options: LaunchOptions::default(),
                artifacts: BTreeMap::new(),
                fingerprint: "0".repeat(64),
            },
            preset: preset(),
            hw: hardware(),
            locks: Vec::new(),
            ready_timeout: None,
            poll_interval: None,
            content: None,
        };
        let launch = launch_for(vec![canonical.clone(), second.clone()]);
        verify_prepared_launch_before_stop(&inst, &def, &launch).await
            .expect("an identical canonical copy is the verified split identity, not a missing target");

        // The canonical copy must hold the recorded first-shard content; a same-size change refuses.
        let mut changed = first_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        std::fs::write(&canonical, &changed).unwrap();
        let err = verify_prepared_launch_before_stop(&inst, &def, &launch).await.expect_err("changed canonical bytes must refuse before stop");
        assert_eq!(err.coded.code, Code::ModelNotFound, "{err:?}");
        std::fs::write(&canonical, &first_bytes).unwrap();

        // Missing later shard refuses, and a different ordered file set never reuses the approval.
        std::fs::remove_file(&second).unwrap();
        let err = verify_prepared_launch_before_stop(&inst, &def, &launch).await.expect_err("missing later shard must refuse");
        assert_eq!(err.coded.code, Code::ModelNotFound, "{err:?}");
        std::fs::write(&second, &second_bytes).unwrap();
        let wrong_order = launch_for(vec![second.clone(), canonical.clone()]);
        let err = verify_prepared_launch_before_stop(&inst, &def, &wrong_order).await.expect_err("a different ordered set must refuse");
        assert_eq!(err.coded.code, Code::ModelNotFound, "{err:?}");

        // Two renamed first shards with no plain copy are ambiguous and must not be guessed.
        std::fs::remove_file(&canonical).unwrap();
        std::fs::write(model_dir.join("m-00001-of-00002-3.gguf"), &first_bytes).unwrap();
        let err = verify_prepared_launch_before_stop(&inst, &def, &launch).await.expect_err("ambiguous renamed first shards must refuse");
        assert_eq!(err.coded.code, Code::ModelNotFound, "{err:?}");
        std::fs::write(&canonical, &first_bytes).unwrap();
        std::fs::remove_file(model_dir.join("m-00001-of-00002-3.gguf")).unwrap();
        verify_prepared_launch_before_stop(&inst, &def, &launch).await.expect("restored ordered split verifies again");
    }

    #[test]
    fn launch_snapshot_shows_raw_tuning_fallbacks_as_effective_values() {
        let l = LaunchParams {
            tuning: Some(json!({ "threads": 8, "batch": 64, "cache_type": "q8_0", "flash_attn": true, "parallel": 2 })),
            ..Default::default()
        };
        let snap = launch_snapshot(&l);
        assert_eq!(snap["threads"], 8, "raw tuning.threads is the effective value when fixed threads is unset");
        assert_eq!(snap["batch_size"], 64, "raw tuning.batch is the effective batch size");
        assert_eq!(snap["cache_type"], "q8_0");
        assert_eq!(snap["flash_attn"], true);
        assert_eq!(snap["tuning"]["parallel"], 2);
        assert!(snap["tuning"].get("threads").is_none(), "the named fallback is not shown twice");
        assert!(snap["tuning"].get("batch").is_none());
        assert!(snap["tuning"].get("cache_type").is_none());
        assert!(snap["tuning"].get("flash_attn").is_none());
        // A model default of 4 threads leaves this instance visibly overriding it with 8.
        let model = json!({ "preset": "balanced", "context": null, "devices": "auto", "gpu_layers": null, "n_cpu_moe": null, "cache_type": null, "flash_attn": null, "batch_size": null, "threads": 4, "embedding": false, "mtp": false, "extra_args": [], "tuning": {} });
        let (fields, overrides) = launch_fields(&snap, Some(&model), None);
        let threads = fields.iter().find(|f| f["key"] == "threads").unwrap();
        assert_eq!(threads["instance"], 8);
        assert_eq!(threads["effective"], 8);
        assert_eq!(threads["model"], 4);
        assert_eq!(threads["overridden"], true);
        assert_eq!(threads["explicit"], true);
        assert!(overrides.iter().any(|k| k == "threads"));
        // Extra arguments win over the saved structured value and are kept separate from it.
        let saved = launch_snapshot(&LaunchParams { threads: Some(6), extra_args: vec!["--threads".into(), "4".into()], ..Default::default() });
        let extra = plinth_engines::instances::extra_argument_overrides(EngineId::Polystrata, &["--threads".to_string(), "4".to_string()]);
        let model6 = json!({ "preset": "balanced", "context": null, "devices": "auto", "gpu_layers": null, "n_cpu_moe": null, "cache_type": null, "flash_attn": null, "batch_size": null, "threads": 6, "embedding": false, "mtp": false, "extra_args": [], "tuning": {} });
        let (fields, overrides) = launch_fields(&saved, Some(&model6), Some(&extra));
        let threads = fields.iter().find(|f| f["key"] == "threads").unwrap();
        assert_eq!(threads["instance"], 6, "the saved structured value is kept separate");
        assert_eq!(threads["effective"], 4, "the extra argument is what will really run");
        assert_eq!(threads["extra_override"], 4);
        assert_eq!(threads["saved_overridden"], false, "the saved value equals the model default");
        assert_eq!(threads["overridden"], true, "the extra argument still overrides it");
        assert!(overrides.iter().any(|k| k == "threads"));
    }

    /// An old record carrying a raw `tuning` fallback shows its effective value in the list, and
    /// resetting that fixed field clears the duplicate fallback too so nothing hidden appears later.
    #[tokio::test(flavor = "multi_thread")]
    async fn list_shows_raw_tuning_fallback_and_reset_clears_the_duplicate() {
        let rig = Rig::new(false);
        let mut d = rig.definition("threads-raw");
        d.launch.tuning = Some(json!({ "threads": 8, "parallel": 2 }));
        rig.inst.store.put(&d).unwrap();
        let listed = list(&rig.inst).await.unwrap();
        let row = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "threads-raw").unwrap();
        let threads = row["launch_fields"].as_array().unwrap().iter().find(|f| f["key"] == "threads").unwrap();
        assert_eq!(threads["instance"], 8, "{threads}");
        assert_eq!(threads["effective"], 8, "{threads}");
        assert_eq!(threads["explicit"], true, "{threads}");
        assert!(row["launch_overrides"].as_array().unwrap().iter().any(|k| k == "threads"), "{row}");
        update_launch(&rig.inst, "threads-raw", vec![("threads".to_string(), Value::Null)]).await.unwrap();
        let after = rig.inst.store.get("threads-raw").unwrap();
        assert_eq!(after.launch.threads, None);
        assert!(after.launch.tuning.as_ref().unwrap().get("threads").is_none(), "the duplicate fallback was cleared: {:?}", after.launch.tuning);
        assert_eq!(after.launch.tuning.as_ref().unwrap()["parallel"], 2, "the other tuning setting is untouched");
        // An out-of-range fixed tuning value is refused before writing, leaving the old configuration intact.
        let refused = update_launch(&rig.inst, "threads-raw", vec![("threads".to_string(), json!(0))]).await.unwrap_err();
        assert_eq!(refused.coded.code, Code::InstanceInvalid, "{refused:?}");
        let still = rig.inst.store.get("threads-raw").unwrap();
        assert_eq!(still.launch.threads, None, "the refused edit left the previous record unchanged");
        assert_eq!(still.launch.tuning.as_ref().unwrap()["parallel"], 2);
    }

    /// A launcher that resolves the definition's build exactly as the real host does (pinned or
    /// follow_active) and starts the fake helper from inside that build folder, recording that
    /// build's version on the launch. It lets the listing, the page and the launched process be
    /// compared on the same v0.7.1/v0.12.0 fixtures without a GPU or a real model.
    struct VersionedLauncher {
        lib: Library,
    }

    impl InstanceLauncher for VersionedLauncher {
        fn prepare<'a>(&'a self, definition: &'a Instance) -> LaunchFut<'a, Result<InstanceLaunch, plinth_engines::manage::ManageError>> {
            let lib = self.lib.clone();
            let def = definition.clone();
            Box::pin(async move {
                let alias = def.alias.clone();
                let selected = def.resolve_engine(&lib)?;
                let model_path = lib.root().join("models").join(def.model.library_id.replace('/', std::path::MAIN_SEPARATOR_STR));
                let exe = selected.server_exe.clone();
                let engine = FakeEngine::with_config(exe, FakeConfig { graceful_stop: false, chat_text: format!("answer from {alias}"), ..FakeConfig::default() });
                let prepared = ContractPrepared {
                    build: EngineBuild::of(&selected),
                    model: ContractModelRef {
                        name: def.model.name.clone(),
                        format: ModelFormat::Gguf,
                        files: vec![model_path.clone()],
                        companions: Vec::new(),
                        total_bytes: def.model.size_bytes,
                    },
                    options: LaunchOptions {
                        alias: Some(alias.clone()),
                        build: Some(selected.build.clone()),
                        context: def.launch.context.or(Some(512)),
                        tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() },
                        ..Default::default()
                    },
                    artifacts: BTreeMap::new(),
                    fingerprint: "0".repeat(64),
                };
                let locks = plinth_engines::mtp::lock_paths(&[model_path])
                    .map_err(|e| plinth_engines::manage::ManageError::new(500, Code::Internal, e.to_string()))?;
                Ok(InstanceLaunch {
                    engine: Arc::new(engine) as Arc<dyn Engine>,
                    prepared,
                    preset: preset(),
                    hw: hardware(),
                    locks,
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                    content: None,
                })
            })
        }
    }

    fn versioned_build(lib: &Library, version: &str, helper: &Path) {
        let dir = lib.root().join("engines").join("polystrata").join(format!("{version}-cpu"));
        std::fs::create_dir_all(&dir).unwrap();
        let exe_name = format!("strata-poly{}", std::env::consts::EXE_SUFFIX);
        std::fs::copy(helper, dir.join(&exe_name)).unwrap();
        let meta = plinth_engines::engine_build::BuildMeta {
            build: plinth_engines::types::BuildRef { engine: EngineId::Polystrata, version: version.into(), backend: plinth_engines::types::Backend::Cpu },
            commit: None,
            server_exe_rel: std::path::PathBuf::from(&exe_name),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: lib.root().join("fixtures").join(version),
        };
        plinth_engines::engine_build::write_engine_json(&dir, &meta, plinth_engines::types::InstallMode::Referenced, false).unwrap();
    }

    /// #849 acceptance: an old `default` instance pinned to v0.7.1 stays on that build after the
    /// active build moves to v0.12.0; only the explicit switch moves it to v0.12.0; a follow_active
    /// instance starts v0.12.0 straight away; and the running process's build (launch.json and the
    /// runner snapshot) matches what the instance page shows. Also checks that resetting one launch
    /// field writes only that field and leaves every other explicit setting untouched.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pinned_build_stays_until_switch_and_follow_active_starts_new_build() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        let model_id = "owner/repo/rev/model.gguf";
        let model_path = lib.root().join("models/owner/repo/rev/model.gguf");
        std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
        std::fs::write(&model_path, b"GGUF").unwrap();
        let helper = helper();
        versioned_build(&lib, "v0.7.1", &helper);
        versioned_build(&lib, "v0.12.0", &helper);
        plinth_engines::active::write(&lib, EngineId::Polystrata, "v0.12.0-cpu", Some("v0.7.1-cpu"), "test").unwrap();

        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("params")).unwrap();
        let mut params = plinth_engines::launchfile::LaunchFile::new(model_id, EngineId::Polystrata);
        params.context = Some(32768);
        plinth_engines::launchfile::LaunchFiles::new(data.join("params")).write(model_id, &params, None, false).unwrap();

        let model_ref = || ModelRef { sha256: None, library_id: model_id.into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 };
        let old_default = Instance::new(
            "default",
            Some("default-chat".into()),
            EngineRef::new(EngineId::Polystrata, "v0.7.1", plinth_engines::types::Backend::Cpu, None),
            model_ref(),
            LaunchParams {
                context: Some(205824),
                threads: Some(6),
                extra_args: vec!["--temp".into(), "0.7".into()],
                ..Default::default()
            },
        );
        let follower = Instance::new(
            "follower",
            Some("follower-chat".into()),
            EngineRef::follow_active(EngineId::Polystrata),
            model_ref(),
            LaunchParams::default(),
        );
        let store = InstanceStore::new(&lib);
        store.put(&old_default).unwrap();
        store.put(&follower).unwrap();

        let gw = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            local_token: crate::real::hub::local_token(),
            ..Default::default()
        }).await.unwrap();
        let inst = Arc::new(Instances::build(&lib, Some(&gw), Arc::new(VersionedLauncher { lib: lib.clone() }), &data, true).unwrap());
        let host = Arc::new(plinth_engines::host::EngineHost::new(lib.clone(), gw));
        host.set_adopted_registry(Some(inst.registry.clone()));
        let app = Arc::new(crate::real::state::App::for_test(dir.path()));
        app.settings.lock().unwrap().active_library = Some(lib.root().to_path_buf());
        *app.slot.lock().await = crate::real::state::Slot::Host(host.clone());
        *app.instances.lock().unwrap() = Some(inst.clone());

        let find_row = |listed: &Value, alias: &str| listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == alias).cloned().unwrap();
        let listed = list(&inst).await.unwrap();
        let default_row = find_row(&listed, "default");
        assert_eq!(default_row["build_state"]["behind"], true, "{default_row}");
        assert_eq!(default_row["build_state"]["configured_version"], "v0.7.1", "{default_row}");
        assert_eq!(default_row["build_state"]["active_version"], "v0.12.0", "{default_row}");
        let active_dir = default_row["build_state"]["active_build_dir"].as_str().expect("active build to switch to").to_string();
        assert!(active_dir.ends_with("v0.12.0-cpu"), "{active_dir}");
        let context_field = default_row["launch_fields"].as_array().unwrap().iter().find(|f| f["key"] == "context").unwrap();
        assert_eq!(context_field["instance"], 205824, "{context_field}");
        assert_eq!(context_field["model"], 32768, "{context_field}");
        assert_eq!(context_field["effective"], 205824, "{context_field}");
        assert_eq!(context_field["overridden"], true, "{context_field}");
        assert!(default_row["launch_overrides"].as_array().unwrap().iter().any(|k| k == "context"));
        let follower_row = find_row(&listed, "follower");
        assert_eq!(follower_row["build_state"]["follow_active"], true, "{follower_row}");
        assert_eq!(follower_row["build_state"]["resolved_version"], "v0.12.0", "{follower_row}");

        // The old pinned default starts v0.7.1, not the active v0.12.0.
        crate::real::cmds::instances_start_inner(&app, None, "default").await.unwrap();
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.state, "running");
        assert_eq!(page.build.as_ref().map(|b| b.version.as_str()), Some("v0.7.1"), "page shows v0.7.1");
        let runner = inst.registry.runner_handle("default").await.unwrap();
        assert_eq!(runner.view().build.as_ref().map(|b| b.version.as_str()), Some("v0.7.1"), "running process snapshot is v0.7.1");
        assert_eq!(host.running().unwrap().build.version, "v0.7.1", "host publication is v0.7.1");
        let run_dir = app.run_dir.lock().unwrap().clone().expect("run dir published for the current run");
        let launch_cmd = std::fs::read_to_string(run_dir.join("launch.bat")).unwrap_or_default() + &std::fs::read_to_string(run_dir.join("launch.json")).unwrap_or_default();
        assert!(launch_cmd.contains("v0.7.1-cpu"), "the launched command comes from the v0.7.1 build: {launch_cmd}");
        // Editing launch settings while it runs is refused; the file is not changed.
        let refused = update_launch(&inst, "default", vec![("context".to_string(), json!(32768))]).await.unwrap_err();
        assert_eq!(refused.coded.code, Code::InstanceRunning);
        assert_eq!(inst.store.get("default").unwrap().launch.context, Some(205824));

        crate::real::cmds::instances_stop_inner(&app, None, "default").await.unwrap();

        // A single explicit switch pins the current active build; pinned semantics stay fixed.
        let switched = set_engine(&inst, "default", Some(active_dir), false).await.unwrap();
        assert_eq!(switched["definition"]["engine"]["version"], "v0.12.0", "{switched}");
        assert!(switched["definition"]["engine"].get("follow_active").is_none(), "a pin does not carry follow_active: {switched}");
        let listed = list(&inst).await.unwrap();
        let default_row = find_row(&listed, "default");
        assert_eq!(default_row["build_state"]["behind"], false, "{default_row}");
        assert_eq!(default_row["build_state"]["configured_version"], "v0.12.0", "{default_row}");

        crate::real::cmds::instances_start_inner(&app, None, "default").await.unwrap();
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.build.as_ref().map(|b| b.version.as_str()), Some("v0.12.0"), "page shows v0.12.0 after the switch");
        let run_dir = app.run_dir.lock().unwrap().clone().unwrap();
        let launch_cmd = std::fs::read_to_string(run_dir.join("launch.bat")).unwrap_or_default() + &std::fs::read_to_string(run_dir.join("launch.json")).unwrap_or_default();
        assert!(launch_cmd.contains("v0.12.0-cpu"), "the launched command comes from the v0.12.0 build: {launch_cmd}");
        crate::real::cmds::instances_stop_inner(&app, None, "default").await.unwrap();

        // A follow_active instance starts the new active build without any switch step. A stale failure
        // message from an older run is cleared by the successful publish (no old run_dir on the running page).
        {
            let mut stale = app.instance.lock().unwrap();
            stale.state = "error";
            stale.message = Some(Coded::new(Code::EngineCrashed).with("exit_code", "1").with("engine_error", "old run").with("run_dir", "runs/stale-previous"));
        }
        crate::real::cmds::instances_start_inner(&app, None, "follower").await.unwrap();
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.state, "running");
        assert_eq!(page.message.as_ref().map(|m| m.code), Some(Code::InstRunning));
        assert!(page.message.as_ref().and_then(|m| m.params.get("run_dir")).is_none(), "no stale failure run_dir remains on the running page");
        assert_eq!(page.build.as_ref().map(|b| b.version.as_str()), Some("v0.12.0"), "follow_active page shows v0.12.0");
        let follower_runner = inst.registry.runner_handle("follower").await.unwrap();
        assert_eq!(follower_runner.view().build.as_ref().map(|b| b.version.as_str()), Some("v0.12.0"), "follow_active process runs v0.12.0");
        assert_eq!(host.running().unwrap().build.version, "v0.12.0");
        let run_dir = app.run_dir.lock().unwrap().clone().unwrap();
        let launch_cmd = std::fs::read_to_string(run_dir.join("launch.bat")).unwrap_or_default() + &std::fs::read_to_string(run_dir.join("launch.json")).unwrap_or_default();
        assert!(launch_cmd.contains("v0.12.0-cpu"), "follow_active launched the v0.12.0 build: {launch_cmd}");
        crate::real::cmds::instances_stop_inner(&app, None, "follower").await.unwrap();

        // Resetting context to the model default touches only that field.
        update_launch(&inst, "default", vec![("context".to_string(), json!(32768))]).await.unwrap();
        let after = store.get("default").unwrap();
        assert_eq!(after.launch.context, Some(32768));
        assert_eq!(after.launch.threads, Some(6), "another explicit setting is untouched");
        assert_eq!(after.launch.extra_args, vec!["--temp".to_string(), "0.7".to_string()], "extra args are untouched");
        let listed = list(&inst).await.unwrap();
        let default_row = find_row(&listed, "default");
        assert!(default_row["launch_overrides"].as_array().unwrap().iter().all(|k| k != "context"), "context no longer overrides: {default_row}");
        assert!(default_row["launch_overrides"].as_array().unwrap().iter().any(|k| k == "threads"), "threads stays an explicit override: {default_row}");
    }
}
