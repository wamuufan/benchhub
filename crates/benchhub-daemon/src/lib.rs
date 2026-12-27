//! BenchHub Background Daemon Runtime and Unix Socket IPC Server.
//!
//! Owns all benchmark execution, runner lifecycle, SQLite history storage,
//! live hardware telemetry polling, sequential queue execution, and settings persistence.

use anyhow::{Context, Result};
use benchhub_core::{
    config,
    db::Db,
    engine::{BenchmarkEngine, RunOverrides},
    eula, export,
    logging::{clean_terminal_chunk, TerminalRingBuffer},
    service::BenchHubService,
    telemetry, thermal, utils,
};
use benchhub_types::{
    normalize_run_status, ActiveTaskInfo, AppSettings, BenchmarkConfig, BenchmarkProfile,
    DaemonEvent, DaemonInfo, DaemonNotification, DaemonPayload, DaemonRequest, DaemonResponse,
    DaemonStateSnapshot, GpuMode, OptionKind, QueueItem, RunBenchmarkParams, RunComparisonDiff,
    RunOutcome, RunResult, TelemetryData, MAX_IPC_FRAME_BYTES,
};
use chrono::Utc;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch, Mutex, OnceCell, RwLock};

/// Time beyond a configured run time for setup, file creation and reporting.
const RUN_TIME_GRACE_SECS: u64 = 60;

const EMBEDDED_PROFILES: &[(&str, &str)] = &[
    ("7zip.toml", include_str!("../../../benchmarks/7zip.toml")),
    (
        "blender.toml",
        include_str!("../../../benchmarks/blender.toml"),
    ),
    ("cray.toml", include_str!("../../../benchmarks/cray.toml")),
    (
        "ffmpeg.toml",
        include_str!("../../../benchmarks/ffmpeg.toml"),
    ),
    ("fio.toml", include_str!("../../../benchmarks/fio.toml")),
    (
        "furmark.toml",
        include_str!("../../../benchmarks/furmark.toml"),
    ),
    (
        "geekbench.toml",
        include_str!("../../../benchmarks/geekbench.toml"),
    ),
    (
        "gravitymark.toml",
        include_str!("../../../benchmarks/gravitymark.toml"),
    ),
    (
        "llama-bench.toml",
        include_str!("../../../benchmarks/llama-bench.toml"),
    ),
    (
        "stream.toml",
        include_str!("../../../benchmarks/stream.toml"),
    ),
    (
        "unigine.toml",
        include_str!("../../../benchmarks/unigine.toml"),
    ),
    (
        "ycruncher.toml",
        include_str!("../../../benchmarks/ycruncher.toml"),
    ),
];

/// Resolves the Unix domain socket path for `benchhubd` IPC.
pub fn default_socket_path() -> PathBuf {
    benchhub_types::resolve_daemon_socket_path(unsafe { libc::geteuid() })
}

/// Ensures the parent directory of the IPC socket exists.
///
/// Missing directories are created with owner-only `0o700` permissions. The permissions of an
/// existing directory are left alone, since it may be shared (e.g. `$HOME` or `/tmp`), but a
/// directory owned by another unprivileged user is rejected because that user could replace the
/// socket. The socket itself is always restricted to its owner.
pub fn ensure_socket_parent_secure(socket_path: &Path) -> Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let Some(parent) = socket_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(parent)
        .with_context(|| format!("Failed to create socket parent dir {:?}", parent))?;

    let owner = std::fs::metadata(parent)
        .with_context(|| format!("Failed to inspect socket parent dir {:?}", parent))?
        .uid();
    if owner != 0 && owner != unsafe { libc::geteuid() } {
        anyhow::bail!(
            "Refusing to place the IPC socket in {:?}: it is owned by another user (UID {})",
            parent,
            owner
        );
    }
    Ok(())
}

/// Loads benchmark manifests from disk if present, falling back to embedded manifests.
pub fn load_daemon_profiles() -> Vec<BenchmarkProfile> {
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();

    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            candidate_dirs.push(exe_dir.join("benchmarks"));
            candidate_dirs.push(exe_dir.join("../share/benchhub/benchmarks"));
        }
    }
    candidate_dirs.push(PathBuf::from("benchmarks"));
    candidate_dirs.push(PathBuf::from("../../benchmarks"));
    candidate_dirs.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benchmarks"));

    let mut profiles: Vec<BenchmarkProfile> = Vec::new();
    for dir in candidate_dirs {
        if dir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                        if let Ok(content) = std::fs::read_to_string(&path) {
                            match toml::from_str::<BenchmarkProfile>(&content) {
                                Ok(profile) => profiles.push(profile),
                                Err(err) => {
                                    tracing::warn!(
                                        "Failed to parse benchmark profile {:?}: {}",
                                        path,
                                        err
                                    );
                                }
                            }
                        }
                    }
                }
            }
            if !profiles.is_empty() {
                break;
            }
        }
    }

    if profiles.is_empty() {
        for (name, raw) in EMBEDDED_PROFILES {
            match toml::from_str::<BenchmarkProfile>(raw) {
                Ok(profile) => profiles.push(profile),
                Err(err) => {
                    tracing::warn!("Failed to parse embedded profile {}: {}", name, err);
                }
            }
        }
    }

    profiles.sort_by(|a, b| a.id.cmp(&b.id));
    profiles
}

enum LogCommand {
    Chunk(String),
    Clear(Option<tokio::sync::oneshot::Sender<()>>),
}

struct ActiveTaskRecord {
    info: ActiveTaskInfo,
    cancel_tx: Option<watch::Sender<bool>>,
}

/// Minimum spacing between terminal log events. Chatty benchmarks print thousands of lines per
/// second, and every event costs a JSON round trip plus a terminal repaint in the GUI.
const LOG_EVENT_INTERVAL: Duration = Duration::from_millis(50);

/// Pending log text above this size is sent without waiting for [`LOG_EVENT_INTERVAL`].
const MAX_PENDING_LOG_BYTES: usize = 64 * 1024;

/// Stores terminal output in `buffer` and broadcasts it as [`DaemonEvent::TerminalLog`].
///
/// The first chunk after a quiet period is sent immediately; bursts are merged into one event per
/// [`LOG_EVENT_INTERVAL`]. Order relative to `Clear` commands is preserved.
async fn run_log_worker(
    mut log_rx: mpsc::UnboundedReceiver<LogCommand>,
    buffer: Arc<Mutex<TerminalRingBuffer>>,
    event_tx: broadcast::Sender<DaemonEvent>,
) {
    let mut pending = String::new();
    let mut next_flush = tokio::time::Instant::now();
    let flush = |pending: &mut String| {
        if !pending.is_empty() {
            let _ = event_tx.send(DaemonEvent::TerminalLog(std::mem::take(pending)));
        }
    };

    loop {
        let command = tokio::select! {
            command = log_rx.recv() => command,
            _ = tokio::time::sleep_until(next_flush), if !pending.is_empty() => {
                flush(&mut pending);
                next_flush = tokio::time::Instant::now() + LOG_EVENT_INTERVAL;
                continue;
            }
        };
        match command {
            None => {
                flush(&mut pending);
                return;
            }
            Some(LogCommand::Clear(ack_tx)) => {
                flush(&mut pending);
                buffer.lock().await.clear();
                let _ = event_tx.send(DaemonEvent::ClearTerminal);
                next_flush = tokio::time::Instant::now();
                if let Some(tx) = ack_tx {
                    let _ = tx.send(());
                }
            }
            Some(LogCommand::Chunk(raw_chunk)) => {
                let cleaned = clean_terminal_chunk(&raw_chunk);
                if cleaned.is_empty() {
                    continue;
                }
                buffer.lock().await.push_cleaned(&cleaned);
                if event_tx.receiver_count() == 0 {
                    pending.clear();
                    continue;
                }
                pending.push_str(&cleaned);
                let now = tokio::time::Instant::now();
                if now >= next_flush || pending.len() >= MAX_PENDING_LOG_BYTES {
                    flush(&mut pending);
                    next_flush = now + LOG_EVENT_INTERVAL;
                }
            }
        }
    }
}

/// Shared daemon state holding execution engine, telemetry stream, SQLite database, and task queue.
pub struct DaemonRuntime {
    data_dir: PathBuf,
    settings_path: PathBuf,
    service: RwLock<Arc<BenchHubService>>,
    settings: RwLock<AppSettings>,
    /// Serializes changes to `settings` together with writing them to disk.
    settings_write_lock: Mutex<()>,
    profiles: Arc<Vec<BenchmarkProfile>>,
    terminal_buffer: Arc<Mutex<TerminalRingBuffer>>,
    log_tx: mpsc::UnboundedSender<LogCommand>,
    queue: Mutex<Vec<QueueItem>>,
    is_queue_running: AtomicBool,
    active_task: Mutex<Option<ActiveTaskRecord>>,
    /// Set while runner files are being removed. Only changed while holding `active_task`, so no
    /// run or install can start on a half-deleted runner.
    is_uninstalling: AtomicBool,
    hardware_capabilities: OnceCell<String>,
    installed_cache: RwLock<(HashMap<String, bool>, HashMap<String, bool>)>,
    telemetry_interval_tx: watch::Sender<u64>,
    telemetry_gpu_mode_tx: watch::Sender<GpuMode>,
    configured_telemetry_interval_ms: AtomicU64,
    disable_telemetry_during_runs: AtomicBool,
    monitor_active: AtomicBool,
    run_telemetry_active: AtomicBool,
    telemetry_samples_recorder: Arc<Mutex<Option<Vec<TelemetryData>>>>,
    latest_telemetry: Arc<RwLock<Option<TelemetryData>>>,
    event_tx: broadcast::Sender<DaemonEvent>,
    exe_path: String,
    exe_modified_nanos: u128,
    shutdown_tx: watch::Sender<bool>,
}

/// Oldest cached telemetry sample that may stand in for a run too short to be sampled itself.
const MAX_FALLBACK_SAMPLE_AGE_MS: i64 = 5_000;

/// Computes the effective daemon telemetry polling interval in milliseconds (`0` pauses polling).
///
/// Sensors are only polled while someone uses the data: during a run or on the Monitor tab.
pub fn effective_telemetry_interval_ms(
    base_interval_ms: u64,
    disable_during_runs: bool,
    monitor_active: bool,
    run_active: bool,
) -> u64 {
    if run_active && disable_during_runs {
        0
    } else if run_active || monitor_active {
        base_interval_ms
    } else {
        0
    }
}

impl DaemonRuntime {
    /// Initializes the daemon runtime in the default application data directory.
    pub async fn new_default() -> Result<Arc<Self>> {
        let data_dir = utils::get_data_dir()?;
        let profiles = load_daemon_profiles();
        Self::new_with_config(data_dir, profiles).await
    }

    /// Initializes the daemon runtime with explicit data directory and profiles (useful for tests).
    pub async fn new_with_config(
        data_dir: PathBuf,
        mut profiles: Vec<BenchmarkProfile>,
    ) -> Result<Arc<Self>> {
        profiles.sort_by(|a, b| a.id.cmp(&b.id));
        tokio::fs::create_dir_all(&data_dir)
            .await
            .with_context(|| format!("Failed to create daemon data directory {:?}", data_dir))?;

        let settings_path = data_dir.join("settings.json");
        let mut settings = config::load_settings(&settings_path);
        settings.sanitize();

        let db_path = data_dir.join("benchhub.db");
        let db = Db::new(db_path)?;

        let custom_runners = non_empty_path(&settings.custom_runners_dir);
        let engine = BenchmarkEngine::new(data_dir.clone()).with_runners_dir(custom_runners);
        let profiles_arc = Arc::new(profiles);
        let service = Arc::new(BenchHubService::new(
            db,
            engine,
            profiles_arc.clone(),
            data_dir.clone(),
        ));

        let (event_tx, _) = broadcast::channel::<DaemonEvent>(512);
        let (shutdown_tx, _) = watch::channel(false);
        let (exe_path, exe_modified_nanos) = capture_startup_exe_metadata();
        let terminal_buffer = Arc::new(Mutex::new(TerminalRingBuffer::new(
            settings.terminal_buffer_lines,
        )));

        let (log_tx, log_rx) = mpsc::unbounded_channel::<LogCommand>();
        tokio::spawn(run_log_worker(
            log_rx,
            terminal_buffer.clone(),
            event_tx.clone(),
        ));

        let (tele_tx, mut tele_rx) = mpsc::channel::<TelemetryData>(128);
        let configured_interval_ms = settings.telemetry_interval_ms;
        let disable_during_runs = settings.disable_telemetry_during_runs;
        let initial_interval = effective_telemetry_interval_ms(
            configured_interval_ms,
            disable_during_runs,
            false,
            false,
        );
        let (interval_tx, interval_rx) = watch::channel(initial_interval);
        let (gpu_mode_tx, gpu_mode_rx) = watch::channel(settings.selected_gpu_mode);
        tokio::spawn(telemetry::start_telemetry_loop_with_mode(
            tele_tx,
            interval_rx,
            gpu_mode_rx,
        ));

        let telemetry_samples_recorder: Arc<Mutex<Option<Vec<TelemetryData>>>> =
            Arc::new(Mutex::new(None));
        let latest_telemetry: Arc<RwLock<Option<TelemetryData>>> = Arc::new(RwLock::new(None));

        let recorder_clone = telemetry_samples_recorder.clone();
        let latest_clone = latest_telemetry.clone();
        let event_tx_tele = event_tx.clone();
        tokio::spawn(async move {
            while let Some(sample) = tele_rx.recv().await {
                {
                    let mut latest = latest_clone.write().await;
                    *latest = Some(sample.clone());
                }
                {
                    let mut rec = recorder_clone.lock().await;
                    if let Some(ref mut vec) = *rec {
                        vec.push(sample.clone());
                    }
                }
                let _ = event_tx_tele.send(DaemonEvent::TelemetrySample(sample));
            }
        });

        let runtime = Arc::new(Self {
            data_dir,
            settings_path,
            service: RwLock::new(service),
            settings: RwLock::new(settings),
            settings_write_lock: Mutex::new(()),
            profiles: profiles_arc,
            terminal_buffer,
            log_tx,
            queue: Mutex::new(Vec::new()),
            is_queue_running: AtomicBool::new(false),
            active_task: Mutex::new(None),
            is_uninstalling: AtomicBool::new(false),
            hardware_capabilities: OnceCell::new(),
            installed_cache: RwLock::new((HashMap::new(), HashMap::new())),
            telemetry_interval_tx: interval_tx,
            telemetry_gpu_mode_tx: gpu_mode_tx,
            configured_telemetry_interval_ms: AtomicU64::new(configured_interval_ms),
            disable_telemetry_during_runs: AtomicBool::new(disable_during_runs),
            monitor_active: AtomicBool::new(false),
            run_telemetry_active: AtomicBool::new(false),
            telemetry_samples_recorder,
            latest_telemetry,
            event_tx,
            exe_path,
            exe_modified_nanos,
            shutdown_tx,
        });

        runtime.refresh_installed_cache().await;
        Ok(runtime)
    }

    /// Returns the currently active telemetry polling interval in milliseconds (`0` when paused).
    pub fn current_effective_telemetry_interval_ms(&self) -> u64 {
        effective_telemetry_interval_ms(
            self.configured_telemetry_interval_ms
                .load(Ordering::Acquire),
            self.disable_telemetry_during_runs.load(Ordering::Acquire),
            self.monitor_active.load(Ordering::Acquire),
            self.run_telemetry_active.load(Ordering::Acquire),
        )
    }

    fn sync_telemetry_interval(&self, force_sample_on_resume: bool) {
        let next = self.current_effective_telemetry_interval_ms();
        let mut modified = false;
        self.telemetry_interval_tx.send_if_modified(|curr| {
            if *curr != next {
                *curr = next;
                modified = true;
                true
            } else {
                false
            }
        });
        if !modified && force_sample_on_resume && next > 0 {
            let _ = self.telemetry_interval_tx.send(next);
        }
    }

    /// Updates whether the GUI Monitor tab is active and adjusts background polling cadence.
    pub fn set_monitor_active(&self, active: bool) {
        let prev = self.monitor_active.swap(active, Ordering::AcqRel);
        self.sync_telemetry_interval(!prev && active);
    }

    /// Subscribes to server-push daemon events.
    pub fn subscribe_events(&self) -> broadcast::Receiver<DaemonEvent> {
        self.event_tx.subscribe()
    }

    /// Subscribes to daemon-initiated shutdown notifications (`DaemonRequest::Shutdown`).
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Clears pending queued work and cancels any active task before daemon shutdown so child
    /// benchmark process groups do not linger as orphans.
    pub async fn cancel_active_for_shutdown(&self) {
        {
            let mut q = self.queue.lock().await;
            q.clear();
        }
        let cancel_tx = {
            let guard = self.active_task.lock().await;
            guard.as_ref().and_then(|r| r.cancel_tx.clone())
        };
        if let Some(tx) = cancel_tx {
            let _ = tx.send(true);
            for _ in 0..20 {
                if self.active_task.lock().await.is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }

    /// Returns the most recently collected hardware telemetry sample, if available.
    pub async fn latest_telemetry(&self) -> Option<TelemetryData> {
        self.latest_telemetry.read().await.clone()
    }

    async fn current_service(&self) -> Arc<BenchHubService> {
        self.service.read().await.clone()
    }

    fn emit_notification(&self, notification: DaemonNotification) {
        let _ = self.event_tx.send(DaemonEvent::Notification(notification));
    }

    /// Broadcasts the current state without the terminal history, which subscribers already have.
    async fn emit_state_changed(&self) {
        if self.event_tx.receiver_count() == 0 {
            return;
        }
        let snap = self.build_state(Vec::new()).await;
        let _ = self
            .event_tx
            .send(DaemonEvent::StateChanged(Box::new(snap)));
    }

    fn push_log_chunk(&self, chunk: String) {
        let _ = self.log_tx.send(LogCommand::Chunk(chunk));
    }

    async fn clear_terminal_logs_sync(&self) {
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel();
        if self.log_tx.send(LogCommand::Clear(Some(ack_tx))).is_ok() {
            let _ = ack_rx.await;
        }
    }

    /// Computes both profile-level and version-level installation status maps.
    pub async fn refresh_installed_cache(&self) {
        let service = self.current_service().await;
        let mut by_id = HashMap::new();
        let mut by_version = HashMap::new();

        for profile in self.profiles.iter() {
            let mut any_installed = false;
            if profile.versions.is_empty() {
                let default_ver = profile
                    .default_version
                    .as_deref()
                    .or(profile.version.as_deref())
                    .unwrap_or("");
                let installed_default = service
                    .engine
                    .is_version_installed_async(&profile.id, default_ver)
                    .await;
                let installed_plain = if !default_ver.is_empty() {
                    service
                        .engine
                        .is_version_installed_async(&profile.id, "")
                        .await
                } else {
                    installed_default
                };
                let ok = installed_default || installed_plain;
                by_version.insert(format!("{}::{}", profile.id, default_ver), ok);
                any_installed = ok;
            } else {
                for ver in &profile.versions {
                    let ok = service
                        .engine
                        .is_version_installed_async(&profile.id, &ver.version)
                        .await;
                    by_version.insert(format!("{}::{}", profile.id, ver.version), ok);
                    if ok {
                        any_installed = true;
                    }
                }
            }

            if !any_installed && service.engine.is_installed(&profile.id) {
                any_installed = true;
            }
            by_id.insert(profile.id.clone(), any_installed);
        }

        let mut cache = self.installed_cache.write().await;
        *cache = (by_id, by_version);
    }

    /// Builds a consistent snapshot of daemon state for newly connected or synchronized clients.
    pub async fn build_snapshot(&self) -> DaemonStateSnapshot {
        let recent_terminal_logs = self.terminal_buffer.lock().await.lines_vec();
        self.build_state(recent_terminal_logs).await
    }

    async fn build_state(&self, recent_terminal_logs: Vec<String>) -> DaemonStateSnapshot {
        let (installed_map, installed_versions_map) = {
            let cache = self.installed_cache.read().await;
            (cache.0.clone(), cache.1.clone())
        };
        let active_task = {
            let guard = self.active_task.lock().await;
            guard.as_ref().map(|r| r.info.clone())
        };
        let queue = self.queue.lock().await.clone();
        let is_queue_running = self.is_queue_running.load(Ordering::SeqCst);
        let settings = self.settings.read().await.clone();

        DaemonStateSnapshot {
            installed_map,
            installed_versions_map,
            active_task,
            queue,
            is_queue_running,
            recent_terminal_logs,
            settings,
        }
    }

    /// Handles a single RPC request from an attached client.
    pub async fn handle_request(self: &Arc<Self>, req: DaemonRequest) -> DaemonResponse {
        match self.dispatch_request(req).await {
            Ok(payload) => DaemonResponse::ok(payload),
            Err(err) => DaemonResponse::err(err),
        }
    }

    async fn dispatch_request(
        self: &Arc<Self>,
        req: DaemonRequest,
    ) -> std::result::Result<DaemonPayload, String> {
        match req {
            DaemonRequest::Ping => Ok(DaemonPayload::Pong),
            DaemonRequest::GetDaemonInfo => {
                let has_active_task = self.is_busy(&*self.active_task.lock().await);
                Ok(DaemonPayload::DaemonInfo(DaemonInfo {
                    pid: std::process::id(),
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    exe_path: self.exe_path.clone(),
                    exe_modified_nanos: self.exe_modified_nanos,
                    exe_deleted: is_current_exe_deleted(),
                    has_active_task,
                }))
            }
            DaemonRequest::Shutdown => {
                if self.is_busy(&*self.active_task.lock().await) {
                    return Err(
                        "Cannot shut down daemon while a benchmark or install task is active"
                            .to_string(),
                    );
                }
                let tx = self.shutdown_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    let _ = tx.send(true);
                });
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::ClearTerminalLogs => {
                self.clear_terminal_logs_sync().await;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::SubscribeEvents => {
                Err("SubscribeEvents must be handled at stream level".to_string())
            }
            DaemonRequest::GetStateSnapshot => Ok(DaemonPayload::Snapshot(Box::new(
                self.build_snapshot().await,
            ))),
            DaemonRequest::GetCatalog => Ok(DaemonPayload::Catalog((*self.profiles).clone())),
            DaemonRequest::GetInstalledMap => {
                self.refresh_installed_cache().await;
                let cache = self.installed_cache.read().await;
                Ok(DaemonPayload::InstalledMap(cache.0.clone()))
            }
            DaemonRequest::IsVersionInstalled { id, version } => {
                let service = self.current_service().await;
                let installed = service
                    .engine
                    .is_version_installed_async(&id, &version)
                    .await;
                Ok(DaemonPayload::Bool(installed))
            }
            DaemonRequest::InstallBenchmark {
                id,
                version,
                eula_accepted,
            } => {
                self.handle_install(id, version, eula_accepted).await?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::UninstallBenchmark { id, version } => {
                {
                    let active = self.active_task.lock().await;
                    if self.is_busy(&active) {
                        return Err(
                            "Cannot uninstall while a benchmark or queue is running".to_string()
                        );
                    }
                    self.is_uninstalling.store(true, Ordering::SeqCst);
                    let mut q = self.queue.lock().await;
                    q.retain(|item| {
                        !(item.id == id && (version.is_empty() || item.version == version))
                    });
                }
                let service = self.current_service().await;
                let result = service.uninstall(&id, &version).await;
                self.is_uninstalling.store(false, Ordering::SeqCst);
                self.refresh_installed_cache().await;
                if let Err(err) = result {
                    let msg = format!("{:#}", err);
                    self.emit_notification(DaemonNotification::TaskFailed {
                        benchmark_id: id,
                        reason: msg.clone(),
                    });
                    self.emit_state_changed().await;
                    return Err(msg);
                }
                self.emit_notification(DaemonNotification::UninstallCompleted {
                    benchmark_id: id,
                    version,
                });
                self.emit_state_changed().await;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::RunBenchmark(params) => {
                let outcome = self.execute_single_benchmark(params, false).await?;
                Ok(DaemonPayload::RunOutcome(outcome))
            }
            DaemonRequest::CancelActiveRun => {
                let cancel_tx = {
                    let guard = self.active_task.lock().await;
                    guard.as_ref().and_then(|r| r.cancel_tx.clone())
                };
                if let Some(tx) = cancel_tx {
                    let _ = tx.send(true);
                    self.push_log_chunk(
                        "[BenchHub] Cancellation requested by client...\n".to_string(),
                    );
                    Ok(DaemonPayload::Unit)
                } else {
                    Err("No cancellable task is currently active".to_string())
                }
            }
            DaemonRequest::EnqueueItem(item) => {
                self.validate_queue_item(&item)?;
                let snapshot = {
                    let mut q = self.queue.lock().await;
                    q.push(item.clone());
                    q.clone()
                };
                self.emit_notification(DaemonNotification::Enqueued {
                    benchmark_id: item.id,
                    version: item.version,
                });
                self.emit_state_changed().await;
                Ok(DaemonPayload::Queue(snapshot))
            }
            DaemonRequest::RemoveQueueItem { index } => {
                let snapshot = {
                    let mut q = self.queue.lock().await;
                    if index >= q.len() {
                        return Err(format!("Queue index {} out of bounds", index));
                    }
                    q.remove(index);
                    q.clone()
                };
                self.emit_state_changed().await;
                Ok(DaemonPayload::Queue(snapshot))
            }
            DaemonRequest::ClearQueue => {
                let snapshot = {
                    let mut q = self.queue.lock().await;
                    q.clear();
                    q.clone()
                };
                self.emit_state_changed().await;
                Ok(DaemonPayload::Queue(snapshot))
            }
            DaemonRequest::SetQueue(items) => {
                if self.is_queue_running.load(Ordering::SeqCst) {
                    return Err("Cannot modify execution queue while queue is running".to_string());
                }
                for item in &items {
                    self.validate_queue_item(item)?;
                }
                let snapshot = {
                    let mut q = self.queue.lock().await;
                    *q = items;
                    q.clone()
                };
                self.emit_state_changed().await;
                Ok(DaemonPayload::Queue(snapshot))
            }
            DaemonRequest::GetQueue => {
                let q = self.queue.lock().await.clone();
                Ok(DaemonPayload::Queue(q))
            }
            DaemonRequest::RunQueue => {
                self.start_queue_runner().await?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::GetEulaText { id } => Ok(DaemonPayload::Text(
                eula::get_eula_for_benchmark(&id).to_string(),
            )),
            DaemonRequest::GetSettings => Ok(DaemonPayload::Settings(Box::new(
                self.settings.read().await.clone(),
            ))),
            DaemonRequest::SaveSettings(new_settings) => {
                self.apply_and_save_settings(new_settings).await?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::SetBenchmarkConfig {
                id,
                version,
                config,
            } => {
                self.set_benchmark_config(&id, &version, config).await?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::GetFilteredHistory {
                search,
                category,
                gpu_mode,
                status,
                sort_order,
            } => {
                let service = self.current_service().await;
                let runs = service
                    .get_history(&search, &category, &gpu_mode, &status, sort_order)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::History(runs))
            }
            DaemonRequest::DeleteHistory { id } => {
                let service = self.current_service().await;
                service.delete_history(id).map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::ClearHistory => {
                let service = self.current_service().await;
                service.clear_history().map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::GetRunById { id } => {
                let service = self.current_service().await;
                let run = service.get_run_by_id(id).map_err(|e| e.to_string())?;
                Ok(DaemonPayload::RunOpt(run.map(Box::new)))
            }
            DaemonRequest::UpdateRunScore { id, score } => {
                if let Some(val) = score {
                    if !val.is_finite() {
                        return Err("Score must be a finite number".to_string());
                    }
                }
                let service = self.current_service().await;
                let mut run = service
                    .get_run_by_id(id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("History run #{} not found", id))?;
                run.score = score;
                service.update_run(&run).map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Run(Box::new(run)))
            }
            DaemonRequest::GetRunLog { id } => {
                let service = self.current_service().await;
                let run = service
                    .get_run_by_id(id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("History run #{} not found", id))?;
                let content = read_safe_run_log(&self.data_dir, &run.log_path)?;
                Ok(DaemonPayload::Text(content))
            }
            DaemonRequest::GetRunsByIds { ids } => {
                let service = self.current_service().await;
                let runs = service
                    .db
                    .get_runs_by_ids(&ids)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::History(runs))
            }
            DaemonRequest::CompareRuns { id_a, id_b } => {
                let service = self.current_service().await;
                let runs = service
                    .db
                    .get_runs_by_ids(&[id_a, id_b])
                    .map_err(|e| e.to_string())?;
                let run_a = runs.iter().find(|r| r.id == id_a).cloned();
                let run_b = runs.iter().find(|r| r.id == id_b).cloned();
                let diff = match (run_a, run_b) {
                    (Some(a), Some(b)) => Some(Box::new(RunComparisonDiff::calculate(a, b))),
                    _ => None,
                };
                Ok(DaemonPayload::Comparison(diff))
            }
            DaemonRequest::CreateMethodology { child_ids } => {
                let service = self.current_service().await;
                let run = service
                    .create_methodology(&child_ids)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Run(Box::new(run)))
            }
            DaemonRequest::GetMethodologyChildren { methodology_id } => {
                let service = self.current_service().await;
                let children = service
                    .get_methodology_children(methodology_id)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::History(children))
            }
            DaemonRequest::SetRunsGroup { ids, group_name } => {
                let service = self.current_service().await;
                service
                    .group_runs(&ids, &group_name)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::RemoveRunsFromGroup { ids } => {
                let service = self.current_service().await;
                service.ungroup_runs(&ids).map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::GetDistinctGroups => {
                let service = self.current_service().await;
                let groups = service.get_distinct_groups().map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Groups(groups))
            }
            DaemonRequest::DeleteGroup { group_name } => {
                let service = self.current_service().await;
                service
                    .delete_group(&group_name)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::RenameGroup { old_name, new_name } => {
                let service = self.current_service().await;
                service
                    .db
                    .rename_group(&old_name, &new_name)
                    .map_err(|e| e.to_string())?;
                Ok(DaemonPayload::Unit)
            }
            DaemonRequest::ExportHistoryCsv => {
                let service = self.current_service().await;
                let runs = service
                    .db
                    .get_all_history_for_export()
                    .map_err(|e| e.to_string())?;
                let exports_dir = self.data_dir.join("exports");
                std::fs::create_dir_all(&exports_dir).map_err(|e| e.to_string())?;
                let filename = format!(
                    "benchhub_history_{}.csv",
                    Utc::now().format("%Y%m%d_%H%M%S")
                );
                let output_path = exports_dir.join(filename);
                export::export_history_csv(&runs, &output_path).map_err(|e| e.to_string())?;
                let path_str = output_path.to_string_lossy().to_string();
                self.emit_notification(DaemonNotification::ExportCompleted {
                    path: path_str.clone(),
                });
                Ok(DaemonPayload::Text(path_str))
            }
            DaemonRequest::ExportComparisonPng { run_ids } => {
                if run_ids.is_empty() {
                    return Err("No runs selected for comparison export".to_string());
                }
                let service = self.current_service().await;
                let runs = service
                    .db
                    .get_runs_by_ids(&run_ids)
                    .map_err(|e| e.to_string())?;
                let path = run_blocking(move || export::export_comparison_png(&runs)).await??;
                let path_str = path.to_string_lossy().to_string();
                self.emit_notification(DaemonNotification::ExportCompleted {
                    path: path_str.clone(),
                });
                Ok(DaemonPayload::Text(path_str))
            }
            DaemonRequest::GetHardwareCapabilities => {
                // Sensor discovery is costly and its result does not change at runtime.
                let summary = self
                    .hardware_capabilities
                    .get_or_try_init(|| run_blocking(telemetry::get_sensor_diagnosis))
                    .await?;
                Ok(DaemonPayload::Text(summary.clone()))
            }
            DaemonRequest::GetPowerProfile => Ok(DaemonPayload::Text(
                run_blocking(telemetry::get_power_profile).await?,
            )),
            DaemonRequest::GetSystemInfoSummary => Ok(DaemonPayload::Text(
                run_blocking(telemetry::get_system_info_summary).await?,
            )),
            DaemonRequest::SetMonitorActive(active) => {
                self.set_monitor_active(active);
                Ok(DaemonPayload::Unit)
            }
        }
    }

    /// Whether a run, install, queue, or uninstall currently owns the runners. Callers pass the
    /// locked `active_task` slot so the answer stays valid until they release the lock.
    fn is_busy(&self, active: &Option<ActiveTaskRecord>) -> bool {
        active.is_some()
            || self.is_queue_running.load(Ordering::SeqCst)
            || self.is_uninstalling.load(Ordering::SeqCst)
    }

    fn validate_queue_item(&self, item: &QueueItem) -> std::result::Result<(), String> {
        if !self.profiles.iter().any(|p| p.id == item.id) {
            return Err(format!("Unknown benchmark profile '{}'", item.id));
        }
        Ok(())
    }

    /// Validates and stores the settings of one benchmark version. They apply to every later run,
    /// including items that are already queued.
    async fn set_benchmark_config(
        &self,
        id: &str,
        version: &str,
        config: BenchmarkConfig,
    ) -> std::result::Result<(), String> {
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("Profile not found: {}", id))?;
        let config = profile.normalize_config(version, &config)?;
        for option in &profile.options {
            if option.kind == OptionKind::Directory {
                if let Some(dir) = config.options.get(&option.id).filter(|dir| !dir.is_empty()) {
                    ensure_writable_dir(dir)?;
                }
            }
        }

        let _write_guard = self.settings_write_lock.lock().await;
        let mut settings = self.settings.read().await.clone();
        let key = profile.config_key(version);
        if config.is_empty() {
            settings.benchmark_configs.remove(&key);
        } else {
            settings.benchmark_configs.insert(key, config);
        }
        config::save_settings(&self.settings_path, &settings).map_err(|e| e.to_string())?;
        *self.settings.write().await = settings;
        self.emit_state_changed().await;
        Ok(())
    }

    async fn apply_and_save_settings(
        &self,
        mut new_settings: AppSettings,
    ) -> std::result::Result<(), String> {
        let _write_guard = self.settings_write_lock.lock().await;
        new_settings.sanitize();
        // Clients may hold an older copy; benchmark settings only change via `SetBenchmarkConfig`.
        new_settings.benchmark_configs = self.settings.read().await.benchmark_configs.clone();
        config::save_settings(&self.settings_path, &new_settings).map_err(|e| e.to_string())?;

        let prev_runners_dir = {
            let guard = self.settings.read().await;
            guard.custom_runners_dir.clone()
        };

        self.configured_telemetry_interval_ms
            .store(new_settings.telemetry_interval_ms, Ordering::Release);
        self.disable_telemetry_during_runs.store(
            new_settings.disable_telemetry_during_runs,
            Ordering::Release,
        );
        self.sync_telemetry_interval(false);
        if !self.run_telemetry_active.load(Ordering::Acquire) {
            let _ = self
                .telemetry_gpu_mode_tx
                .send(new_settings.selected_gpu_mode);
        }
        {
            let mut buf = self.terminal_buffer.lock().await;
            buf.set_max_lines(new_settings.terminal_buffer_lines);
        }

        if prev_runners_dir != new_settings.custom_runners_dir {
            let custom_runners = non_empty_path(&new_settings.custom_runners_dir);
            let old_service = self.current_service().await;
            let new_engine =
                BenchmarkEngine::new(self.data_dir.clone()).with_runners_dir(custom_runners);
            let rebuilt = Arc::new(BenchHubService::new(
                old_service.db.clone(),
                new_engine,
                self.profiles.clone(),
                self.data_dir.clone(),
            ));
            {
                let mut guard = self.service.write().await;
                *guard = rebuilt;
            }
        }

        {
            let mut guard = self.settings.write().await;
            *guard = new_settings;
        }

        self.refresh_installed_cache().await;
        self.emit_state_changed().await;
        Ok(())
    }

    async fn handle_install(
        &self,
        id: String,
        version: String,
        eula_accepted: bool,
    ) -> std::result::Result<(), String> {
        if !eula_accepted {
            return Err(
                "Explicit third-party license/EULA acceptance is required before installing."
                    .to_string(),
            );
        }

        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| format!("Profile not found: {}", id))?;

        let (cancel_tx, cancel_rx) = watch::channel(false);

        {
            let mut active = self.active_task.lock().await;
            if self.is_busy(&active) {
                self.emit_notification(DaemonNotification::AlreadyRunning);
                return Err("Another task is already running".to_string());
            }
            *active = Some(ActiveTaskRecord {
                info: ActiveTaskInfo {
                    benchmark_id: id.clone(),
                    version: version.clone(),
                    is_install: true,
                    is_stress: profile.is_stress_test(),
                    started_at_epoch_ms: Utc::now().timestamp_millis(),
                },
                cancel_tx: Some(cancel_tx),
            });
        }
        self.clear_terminal_logs_sync().await;
        self.push_log_chunk(format!(
            "=== [BenchHub] Installing: {} ({}) ===\n",
            profile.name, version
        ));
        self.push_log_chunk(format!(
            "[BenchHub] Explicit third-party license/EULA acceptance confirmed by user for '{}' ({}).\n",
            id, version
        ));
        self.emit_state_changed().await;

        let service = self.current_service().await;
        let log_tx = self.log_tx.clone();
        let res = service
            .install_cancellable(&id, &version, cancel_rx, move |chunk| {
                let _ = log_tx.send(LogCommand::Chunk(chunk));
            })
            .await;

        {
            let mut active = self.active_task.lock().await;
            *active = None;
        }

        match res {
            Ok(()) => {
                self.push_log_chunk(format!(
                    "[BenchHub] Installation completed successfully for '{}' ({}).\n",
                    id, version
                ));
                self.refresh_installed_cache().await;
                self.emit_notification(DaemonNotification::InstallCompleted {
                    benchmark_id: id,
                    version,
                });
                self.emit_state_changed().await;
                Ok(())
            }
            Err(err) => {
                self.refresh_installed_cache().await;
                if err
                    .downcast_ref::<benchhub_core::engine::InstallCancelledError>()
                    .is_some()
                {
                    self.push_log_chunk(format!(
                        "[BenchHub] Installation cancelled by user for '{}' ({}).\n",
                        id, version
                    ));
                    self.emit_notification(DaemonNotification::TaskStopped { benchmark_id: id });
                    self.emit_state_changed().await;
                    Ok(())
                } else {
                    let reason = err.to_string();
                    self.push_log_chunk(format!(
                        "[BenchHub] Installation failed for '{}' ({}): {}\n",
                        id, version, reason
                    ));
                    self.emit_notification(DaemonNotification::TaskFailed {
                        benchmark_id: id,
                        reason: reason.clone(),
                    });
                    self.emit_state_changed().await;
                    Err(reason)
                }
            }
        }
    }

    async fn start_queue_runner(self: &Arc<Self>) -> std::result::Result<(), String> {
        let initial_count = {
            let q = self.queue.lock().await;
            if q.is_empty() {
                return Err("Execution queue is empty".to_string());
            }
            q.len()
        };
        {
            let active = self.active_task.lock().await;
            if self.is_busy(&active) {
                self.emit_notification(DaemonNotification::AlreadyRunning);
                return Err("A task or queue is already running".to_string());
            }
            self.is_queue_running.store(true, Ordering::SeqCst);
        }

        self.clear_terminal_logs_sync().await;
        self.push_log_chunk(format!(
            "=== [BenchHub] Starting benchmark queue ({} items) ===\n",
            initial_count
        ));
        self.emit_state_changed().await;
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            let mut total: usize = 0;
            let mut completed: usize = 0;
            let mut failed: usize = 0;

            loop {
                let next_item = {
                    let mut q = runtime.queue.lock().await;
                    if q.is_empty() {
                        None
                    } else {
                        Some(q.remove(0))
                    }
                };
                let Some(item) = next_item else {
                    break;
                };
                total += 1;
                let display_total = total.max(initial_count);
                runtime.push_log_chunk(format!(
                    "\n=== [BenchHub] Queue item {}/{}: {} ({}) ===\n",
                    total, display_total, item.id, item.version
                ));
                runtime.emit_state_changed().await;

                let params = queue_item_to_params(item);
                match runtime.execute_single_benchmark(params, true).await {
                    Ok(outcome) if should_abort_queue_for_status(&outcome.status) => {
                        failed += 1;
                        // Stop processing remaining queued items when user cancels an active queue item.
                        break;
                    }
                    Ok(outcome) if outcome.status == "completed" => {
                        completed += 1;
                    }
                    Ok(_) | Err(_) => {
                        failed += 1;
                    }
                }
            }

            runtime.is_queue_running.store(false, Ordering::SeqCst);
            runtime.emit_notification(DaemonNotification::QueueCompleted {
                total,
                completed,
                failed,
            });
            runtime.emit_state_changed().await;
        });

        Ok(())
    }

    async fn execute_single_benchmark(
        &self,
        params: benchhub_types::RunBenchmarkParams,
        from_queue: bool,
    ) -> std::result::Result<RunOutcome, String> {
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == params.id)
            .cloned()
            .ok_or_else(|| format!("Profile not found: {}", params.id))?;

        let settings = self.settings.read().await.clone();
        let is_stress = profile.is_stress_test();

        let config = settings
            .benchmark_configs
            .get(&profile.config_key(&params.version))
            .cloned()
            .unwrap_or_default();
        let configured_run = profile.resolve_run(&params.version, &config);

        let (cancel_tx, mut cancel_rx) = watch::channel(false);

        {
            let mut active = self.active_task.lock().await;
            // Queue items run while the queue itself is marked as running.
            let blocked = if from_queue {
                active.is_some()
            } else {
                self.is_busy(&active)
            };
            if blocked {
                self.emit_notification(DaemonNotification::AlreadyRunning);
                return Err("Another benchmark or install task is already running".to_string());
            }
            *active = Some(ActiveTaskRecord {
                info: ActiveTaskInfo {
                    benchmark_id: params.id.clone(),
                    version: params.version.clone(),
                    is_install: false,
                    is_stress,
                    started_at_epoch_ms: Utc::now().timestamp_millis(),
                },
                cancel_tx: Some(cancel_tx.clone()),
            });
        }
        if !from_queue {
            self.clear_terminal_logs_sync().await;
        }
        self.push_log_chunk(format!(
            "=== [BenchHub] Starting: {} ({}) ===\n",
            profile.name, params.version
        ));
        if !configured_run.summary.is_empty() {
            self.push_log_chunk(format!(
                "[BenchHub] Custom settings: {}\n",
                configured_run.summary
            ));
        }
        self.emit_state_changed().await;

        let mut args = configured_run.args;
        benchhub_core::engine::apply_duration_override(
            &profile,
            &params.version,
            &mut args,
            params.duration_secs_override,
        );
        let timeout_secs =
            resolve_timeout_secs(is_stress, &settings, params.duration_secs_override).map(
                |limit| match configured_run.run_time_secs {
                    // A run time chosen by the user must not be cut off by the general limit.
                    Some(secs) => limit.max(secs.saturating_add(RUN_TIME_GRACE_SECS)),
                    None => limit,
                },
            );
        let overrides = RunOverrides {
            args: Some(args),
            env: configured_run.env,
            timeout_secs,
        };

        // Optional pre-run thermal conditioning
        let log_tx_therm = self.log_tx.clone();
        let log_tx_status = self.log_tx.clone();
        let thermal_ok = thermal::run_thermal_conditioning(
            &settings,
            &mut cancel_rx,
            move |msg| {
                let _ = log_tx_therm.send(LogCommand::Chunk(msg));
            },
            move |status| {
                // `\r` updates the countdown in place instead of filling the console with it.
                let _ = log_tx_status.send(LogCommand::Chunk(format!("[BenchHub] {}\r", status)));
            },
        )
        .await;

        if !thermal_ok {
            {
                let mut active = self.active_task.lock().await;
                *active = None;
            }
            self.emit_notification(DaemonNotification::TaskStopped {
                benchmark_id: params.id,
            });
            self.emit_state_changed().await;
            return Ok(RunOutcome {
                score: None,
                status: "cancelled".to_string(),
                run_id: None,
            });
        }

        struct RunTelemetryGuard<'a>(&'a DaemonRuntime);
        impl Drop for RunTelemetryGuard<'_> {
            fn drop(&mut self) {
                self.0.run_telemetry_active.store(false, Ordering::Release);
                self.0.sync_telemetry_interval(false);
            }
        }

        // Elevate or pause telemetry polling strictly across actual execution based on settings.
        self.run_telemetry_active.store(true, Ordering::Release);
        self.sync_telemetry_interval(false);
        let run_telemetry_guard = RunTelemetryGuard(self);

        let record_telemetry = !settings.disable_telemetry_during_runs;
        if record_telemetry {
            // Align live telemetry GPU sampling to the benchmark's active GPU mode and start recording.
            let _ = self.telemetry_gpu_mode_tx.send(params.gpu_mode);
            let mut rec = self.telemetry_samples_recorder.lock().await;
            *rec = Some(Vec::with_capacity(256));
        } else {
            let mut rec = self.telemetry_samples_recorder.lock().await;
            *rec = None;
        }

        let safe_id_for_log =
            utils::sanitize_identifier(&params.id).unwrap_or_else(|_| "benchmark".to_string());
        let safe_ver_for_log = params
            .version
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>();
        let run_started = Utc::now();
        let run_timestamp = run_started.timestamp();
        // Millisecond precision keeps quick consecutive runs from sharing one log file.
        let log_file_path = self.data_dir.join("logs").join(format!(
            "{}_{}_{}.log",
            safe_id_for_log,
            safe_ver_for_log,
            run_started.timestamp_millis()
        ));

        let started_at = Instant::now();
        let service = self.current_service().await;
        let log_tx_run = self.log_tx.clone();
        let run_res = service
            .run_benchmark(
                &params.id,
                &params.version,
                overrides,
                params.gpu_mode,
                cancel_rx,
                Some(log_file_path.clone()),
                move |chunk| {
                    let _ = log_tx_run.send(LogCommand::Chunk(chunk));
                },
            )
            .await;
        let elapsed_secs = started_at.elapsed().as_secs_f32().max(0.1);

        let mut samples = if record_telemetry {
            let mut rec = self.telemetry_samples_recorder.lock().await;
            rec.take().unwrap_or_default()
        } else {
            let mut rec = self.telemetry_samples_recorder.lock().await;
            *rec = None;
            Vec::new()
        };
        if record_telemetry {
            let _ = self
                .telemetry_gpu_mode_tx
                .send(self.settings.read().await.selected_gpu_mode);
        }
        drop(run_telemetry_guard);

        // Short runs (< telemetry interval) can complete before the background tick fires;
        // seed a snapshot unless telemetry during runs is disabled.
        if record_telemetry
            && !self.disable_telemetry_during_runs.load(Ordering::Acquire)
            && samples.is_empty()
        {
            let oldest_allowed_ms = Utc::now().timestamp_millis() - MAX_FALLBACK_SAMPLE_AGE_MS;
            let recent = self
                .latest_telemetry
                .read()
                .await
                .clone()
                .filter(|sample| sample.timestamp >= oldest_allowed_ms);
            let mode = params.gpu_mode;
            match recent {
                Some(sample) => samples.push(sample),
                None => samples.extend(run_blocking(move || telemetry::sample_once(mode)).await),
            }
        }

        {
            let mut active = self.active_task.lock().await;
            *active = None;
        }

        match run_res {
            Ok(output) => {
                let norm_status = normalize_run_status(&output.status).to_string();
                let is_stopped = matches!(norm_status.as_str(), "cancelled" | "stopped");
                let should_save = !is_stopped || settings.save_stopped_runs;
                let mut saved_run_id: Option<i64> = None;

                if should_save {
                    let summary = telemetry::calculate_telemetry_summary(&samples);
                    let (system_info_summary, power_profile) = run_blocking(|| {
                        (
                            telemetry::get_system_info_summary(),
                            telemetry::get_power_profile(),
                        )
                    })
                    .await
                    .unwrap_or_default();
                    let version_label = match profile.effective_version(&params.version) {
                        "" => "default",
                        version => version,
                    };
                    let run_record = RunResult {
                        id: 0,
                        benchmark_id: params.id.clone(),
                        category: profile.category.clone(),
                        // Scores of differently configured runs are not comparable, so say so.
                        preset_or_version: if configured_run.summary.is_empty() {
                            version_label.to_string()
                        } else {
                            format!("{} · {}", version_label, configured_run.summary)
                        },
                        gpu_mode: params.gpu_mode.as_str().to_string(),
                        score: output.score,
                        status: norm_status.clone(),
                        timestamp: run_timestamp,
                        duration_secs: elapsed_secs,
                        avg_cpu_usage: summary.avg_cpu_usage,
                        peak_cpu_usage: summary.peak_cpu_usage,
                        avg_cpu_temp: summary.avg_cpu_temp,
                        peak_cpu_temp: summary.peak_cpu_temp,
                        avg_cpu_freq_mhz: summary.avg_cpu_freq_mhz,
                        peak_cpu_freq_mhz: summary.peak_cpu_freq_mhz,
                        cpu_throttling: summary.cpu_throttling,
                        avg_gpu_usage: summary.avg_gpu_usage,
                        peak_gpu_usage: summary.peak_gpu_usage,
                        avg_gpu_temp: summary.avg_gpu_temp,
                        peak_gpu_temp: summary.peak_gpu_temp,
                        avg_gpu_freq_mhz: summary.avg_gpu_freq_mhz,
                        peak_gpu_freq_mhz: summary.peak_gpu_freq_mhz,
                        avg_vram_freq_mhz: summary.avg_vram_freq_mhz,
                        peak_vram_freq_mhz: summary.peak_vram_freq_mhz,
                        avg_gpu_power_w: summary.avg_gpu_power_w,
                        peak_gpu_power_w: summary.peak_gpu_power_w,
                        gpu_throttling: summary.gpu_throttling,
                        avg_ram_gb: summary.avg_ram_gb,
                        peak_ram_gb: summary.peak_ram_gb,
                        avg_vram_gb: summary.avg_vram_gb,
                        peak_vram_gb: summary.peak_vram_gb,
                        avg_power_w: summary.avg_power_w,
                        peak_power_w: summary.peak_power_w,
                        avg_ac_power_w: summary.avg_ac_power_w,
                        peak_ac_power_w: summary.peak_ac_power_w,
                        system_info_summary,
                        log_path: log_file_path.to_string_lossy().to_string(),
                        power_profile,
                        is_methodology: false,
                        methodology_parent_id: None,
                        group_name: None,
                    };

                    match service.insert_run(&run_record) {
                        Ok(run_id) => {
                            saved_run_id = Some(run_id);
                            if !samples.is_empty() {
                                if let Err(err) =
                                    service.db.insert_telemetry_batch(run_id, &samples)
                                {
                                    tracing::warn!(
                                        "Failed to insert telemetry batch for run {}: {}",
                                        run_id,
                                        err
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            tracing::error!("Failed to save run record to SQLite: {}", err);
                        }
                    }
                }

                if is_stopped {
                    self.emit_notification(DaemonNotification::TaskStopped {
                        benchmark_id: params.id,
                    });
                } else if norm_status == "failed" {
                    self.emit_notification(DaemonNotification::TaskFailed {
                        benchmark_id: params.id,
                        reason: format!("Process exited with status {}", output.status),
                    });
                } else {
                    self.emit_notification(DaemonNotification::BenchmarkCompleted {
                        benchmark_id: params.id,
                        version: params.version,
                        score: output.score,
                        status: norm_status.clone(),
                    });
                }

                self.emit_state_changed().await;
                Ok(RunOutcome {
                    score: output.score,
                    status: norm_status,
                    run_id: saved_run_id,
                })
            }
            Err(err) => {
                let reason = err.to_string();
                self.emit_notification(DaemonNotification::TaskFailed {
                    benchmark_id: params.id,
                    reason: reason.clone(),
                });
                self.emit_state_changed().await;
                Err(reason)
            }
        }
    }
}

/// Runs blocking work (sysfs scans, helper processes, rendering) off the async workers.
async fn run_blocking<T, F>(work: F) -> std::result::Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| format!("Background task failed: {}", e))
}

fn queue_item_to_params(item: QueueItem) -> RunBenchmarkParams {
    RunBenchmarkParams {
        id: item.id,
        version: item.version,
        gpu_mode: item.gpu_mode,
        duration_secs_override: item.duration_secs_override,
    }
}

fn non_empty_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Reads at most the last `max_bytes` of a file and reports whether earlier content was skipped.
fn read_file_tail(path: &Path, max_bytes: u64) -> std::io::Result<(Vec<u8>, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let truncated = len > max_bytes;
    if truncated {
        file.seek(SeekFrom::Start(len - max_bytes))?;
    }
    let mut bytes = Vec::with_capacity(len.min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut bytes)?;
    Ok((bytes, truncated))
}

/// Safely reads a run's saved log file strictly within `<data_dir>/logs`,
/// capping returned output to the tail 64 KiB and stripping ANSI sequences.
fn read_safe_run_log(data_dir: &Path, raw_log_path: &str) -> std::result::Result<String, String> {
    let trimmed = raw_log_path.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let logs_base = data_dir.join("logs");
    if !logs_base.exists() {
        return Ok(String::new());
    }

    let raw_path = Path::new(trimmed);
    let mut resolved = None;
    if let Ok(safe) = utils::ensure_path_within(&logs_base, raw_path) {
        if safe.is_file() {
            resolved = Some(safe);
        }
    } else if raw_path.is_absolute() && raw_path.exists() {
        return Err("Log file path is outside the permitted logs directory".to_string());
    }

    if resolved.is_none() {
        if let Some(filename) = raw_path.file_name() {
            let fallback = logs_base.join(filename);
            if let Ok(safe) = utils::ensure_path_within(&logs_base, &fallback) {
                if safe.is_file() {
                    resolved = Some(safe);
                }
            }
        }
    }

    let Some(path) = resolved else {
        return Ok(String::new());
    };

    const MAX_LOG_BYTES: u64 = 65_536;
    let (bytes, truncated) = read_file_tail(&path, MAX_LOG_BYTES)
        .map_err(|e| format!("Failed to read log file: {}", e))?;
    let clean = utils::strip_ansi_codes(&String::from_utf8_lossy(&bytes));
    if truncated {
        Ok(format!("[... earlier log lines truncated ...]\n{}", clean))
    } else {
        Ok(clean)
    }
}

fn ensure_writable_dir(dir: &str) -> std::result::Result<(), String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("Directory does not exist: {}", dir));
    }
    let c_path = std::ffi::CString::new(dir).map_err(|e| e.to_string())?;
    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call.
    if unsafe { libc::access(c_path.as_ptr(), libc::W_OK) } != 0 {
        return Err(format!("Directory is not writable: {}", dir));
    }
    Ok(())
}

fn resolve_timeout_secs(
    is_stress: bool,
    settings: &AppSettings,
    duration_secs_override: Option<u64>,
) -> Option<u64> {
    if is_stress {
        match duration_secs_override {
            // Stress duration `0` explicitly requests continuous execution until user cancellation.
            Some(0) => None,
            // Add a small exit grace window so tools like FurMark finish and emit their score cleanly.
            Some(secs) => Some(secs.saturating_add(15)),
            None => {
                if settings.max_test_duration_secs > 0 {
                    Some(settings.max_test_duration_secs)
                } else {
                    None
                }
            }
        }
    } else if settings.max_test_duration_secs > 0 {
        Some(settings.max_test_duration_secs)
    } else {
        None
    }
}

/// Runs the Unix socket accept loop until `shutdown_rx` receives `true`.
pub async fn serve_unix_socket(
    runtime: Arc<DaemonRuntime>,
    socket_path: PathBuf,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<()> {
    ensure_socket_parent_secure(&socket_path)?;

    if socket_path.exists() {
        // Check whether another live daemon owns this socket before removing a stale socket file.
        if UnixStream::connect(&socket_path).await.is_ok() {
            anyhow::bail!(
                "Another benchhubd instance is already listening at {:?}",
                socket_path
            );
        }
        std::fs::remove_file(&socket_path)
            .with_context(|| format!("Failed to remove stale socket {:?}", socket_path))?;
    }

    let listener = UnixListener::bind(&socket_path)
        .with_context(|| format!("Failed to bind Unix socket {:?}", socket_path))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        let _ = std::fs::set_permissions(&socket_path, perms);
    }

    tracing::info!("benchhubd listening on {:?}", socket_path);
    let mut runtime_shutdown_rx = runtime.subscribe_shutdown();
    if !*shutdown_rx.borrow() && !*runtime_shutdown_rx.borrow() {
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = runtime_shutdown_rx.changed() => {
                    if *runtime_shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _addr)) => {
                            #[cfg(unix)]
                            if let Ok(cred) = stream.peer_cred() {
                                if cred.uid() != unsafe { libc::geteuid() } {
                                    tracing::warn!(
                                        "Rejected IPC connection from unauthorized UID {}",
                                        cred.uid()
                                    );
                                    continue;
                                }
                            }
                            let rt = Arc::clone(&runtime);
                            tokio::spawn(async move {
                                if let Err(err) = handle_client_connection(rt, stream).await {
                                    tracing::debug!("Client IPC connection ended with error: {}", err);
                                }
                            });
                        }
                        Err(err) => {
                            tracing::warn!("Unix socket accept error: {}", err);
                            // Errors such as EMFILE persist; do not spin until they clear up.
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                }
            }
        }
    }

    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    Ok(())
}

fn capture_startup_exe_metadata() -> (String, u128) {
    let Ok(exe) = std::env::current_exe() else {
        return (String::new(), 0);
    };
    let cleaned = exe
        .to_string_lossy()
        .trim_end_matches(" (deleted)")
        .to_string();
    let canonical = std::fs::canonicalize(&cleaned).unwrap_or_else(|_| PathBuf::from(&cleaned));
    let modified_nanos = std::fs::metadata(&canonical)
        .and_then(|m| m.modified())
        .and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| std::io::Error::other("before epoch"))
        })
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (canonical.to_string_lossy().to_string(), modified_nanos)
}

fn is_current_exe_deleted() -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(link) = std::fs::read_link("/proc/self/exe") {
            return link.to_string_lossy().ends_with(" (deleted)");
        }
    }
    false
}

/// Parses an optional parent PID value (`BENCHHUB_PARENT_PID`), ignoring invalid or self PIDs.
pub fn parse_parent_pid(raw: Option<&str>) -> Option<i32> {
    let pid = raw?.trim().parse::<i32>().ok()?;
    if pid > 1 && pid as u32 != std::process::id() {
        Some(pid)
    } else {
        None
    }
}

/// Reads `BENCHHUB_PARENT_PID` when `benchhubd` is launched by a supervising GUI shell.
pub fn parse_parent_pid_env() -> Option<i32> {
    let raw = std::env::var("BENCHHUB_PARENT_PID").ok();
    parse_parent_pid(raw.as_deref())
}

/// Checks whether a host process with `pid` is currently running and not a zombie.
pub fn is_process_alive(pid: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    #[cfg(unix)]
    {
        let alive = unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            return false;
        }
        #[cfg(target_os = "linux")]
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{}/stat", pid)) {
            if let Some((_, rest)) = stat.rsplit_once(')') {
                if rest.trim_start().starts_with('Z') {
                    return false;
                }
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

/// Resolves once the process with `pid` has terminated.
///
/// Uses a pidfd so the daemon sleeps until the kernel reports the exit; falls back to a slow poll
/// where pidfds are unavailable (old kernels or restrictive sandboxes).
pub async fn wait_for_process_exit(pid: i32) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::{FromRawFd, OwnedFd};
        let raw_fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if raw_fd >= 0 {
            let fd = unsafe { OwnedFd::from_raw_fd(raw_fd as i32) };
            let interest = tokio::io::Interest::READABLE;
            if let Ok(async_fd) = tokio::io::unix::AsyncFd::with_interest(fd, interest) {
                if async_fd.readable().await.is_ok() {
                    return;
                }
            }
        }
    }
    while is_process_alive(pid) {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Reads a single newline-terminated UTF-8 frame bounded by `max_bytes`.
/// Cancel-safe when used inside `tokio::select!` because `buf` retains partial bytes across polls.
async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    out: &mut String,
    max_bytes: usize,
) -> std::io::Result<usize> {
    out.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let to_copy = nl_pos + 1;
            if buf.len().saturating_add(to_copy) > max_bytes {
                reader.consume(to_copy);
                buf.clear();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "IPC frame exceeds maximum allowed size",
                ));
            }
            buf.extend_from_slice(&available[..to_copy]);
            reader.consume(to_copy);
            break;
        } else {
            let len = available.len();
            if buf.len().saturating_add(len) > max_bytes {
                reader.consume(len);
                buf.clear();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "IPC frame exceeds maximum allowed size",
                ));
            }
            buf.extend_from_slice(available);
            reader.consume(len);
        }
    }
    let n = buf.len();
    let text = std::str::from_utf8(buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    out.push_str(text);
    buf.clear();
    Ok(n)
}

async fn handle_client_connection(runtime: Arc<DaemonRuntime>, stream: UnixStream) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut raw_buf = Vec::new();
    let mut line = String::new();

    loop {
        line.clear();
        let n = match read_bounded_line(&mut reader, &mut raw_buf, &mut line, MAX_IPC_FRAME_BYTES)
            .await
        {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
                let resp = DaemonResponse::err(format!("Invalid or oversized IPC frame: {}", err));
                let encoded = serde_json::to_string(&resp)? + "\n";
                let _ = write_half.write_all(encoded.as_bytes()).await;
                let _ = write_half.flush().await;
                return Ok(());
            }
            Err(err) => return Err(err.into()),
        };
        if n == 0 {
            return Ok(());
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: DaemonRequest = match serde_json::from_str(trimmed) {
            Ok(req) => req,
            Err(err) => {
                let resp = DaemonResponse::err(format!("Malformed request JSON: {}", err));
                let encoded = serde_json::to_string(&resp)? + "\n";
                write_half.write_all(encoded.as_bytes()).await?;
                write_half.flush().await?;
                continue;
            }
        };

        if matches!(req, DaemonRequest::SubscribeEvents) {
            struct MonitorResetGuard(Arc<DaemonRuntime>);
            impl Drop for MonitorResetGuard {
                fn drop(&mut self) {
                    if self.0.event_tx.receiver_count() == 0 {
                        self.0.set_monitor_active(false);
                    }
                }
            }
            // Declare guard before `rx` so `rx` drops first and decrements `receiver_count()`.
            let _monitor_reset_guard = MonitorResetGuard(Arc::clone(&runtime));
            let mut rx = runtime.subscribe_events();
            let snapshot = runtime.build_snapshot().await;
            let init_event = DaemonEvent::StateChanged(Box::new(snapshot));
            let encoded = serde_json::to_string(&init_event)? + "\n";
            write_half.write_all(encoded.as_bytes()).await?;
            if let Some(sample) = runtime.latest_telemetry().await {
                let tele_event = DaemonEvent::TelemetrySample(sample);
                let tele_encoded = serde_json::to_string(&tele_event)? + "\n";
                write_half.write_all(tele_encoded.as_bytes()).await?;
            }
            write_half.flush().await?;

            loop {
                tokio::select! {
                    recv_res = rx.recv() => {
                        match recv_res {
                            Ok(event) => {
                                let encoded = serde_json::to_string(&event)? + "\n";
                                if write_half.write_all(encoded.as_bytes()).await.is_err() {
                                    return Ok(());
                                }
                                if write_half.flush().await.is_err() {
                                    return Ok(());
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                tracing::warn!("Event subscriber lagged by {} messages; resyncing snapshot", skipped);
                                let snap = runtime.build_snapshot().await;
                                let sync_event = DaemonEvent::StateChanged(Box::new(snap));
                                let encoded = serde_json::to_string(&sync_event)? + "\n";
                                if write_half.write_all(encoded.as_bytes()).await.is_err() {
                                    return Ok(());
                                }
                                let _ = write_half.flush().await;
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                return Ok(());
                            }
                        }
                    }
                    read_res = read_bounded_line(&mut reader, &mut raw_buf, &mut line, MAX_IPC_FRAME_BYTES) => {
                        match read_res {
                            Ok(0) | Err(_) => return Ok(()),
                            Ok(_) => {
                                line.clear();
                            }
                        }
                    }
                }
            }
        }

        let resp = runtime.handle_request(req).await;
        let encoded = serde_json::to_string(&resp)? + "\n";
        write_half.write_all(encoded.as_bytes()).await?;
        write_half.flush().await?;
    }
}

/// Returns `true` when an active queue item outcome represents user cancellation
/// (`stopped` or `cancelled`) so remaining queued items are aborted cleanly.
fn should_abort_queue_for_status(status: &str) -> bool {
    matches!(
        benchhub_types::normalize_run_status(status),
        "stopped" | "cancelled"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_clear_terminal_logs_preserves_fifo_ordering() {
        let temp = TempDir::new().unwrap();
        let runtime = DaemonRuntime::new_with_config(temp.path().join("data"), vec![])
            .await
            .unwrap();
        let mut rx = runtime.subscribe_events();

        runtime.push_log_chunk("stale-line-1\n".to_string());
        runtime.clear_terminal_logs_sync().await;
        runtime.push_log_chunk("fresh-line-2\n".to_string());

        // Drain log worker until fresh chunk lands in terminal buffer
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let snap = runtime.build_snapshot().await;
        assert_eq!(
            snap.recent_terminal_logs,
            vec!["fresh-line-2\n".to_string()]
        );

        let mut saw_stale = false;
        let mut saw_clear = false;
        let mut saw_fresh = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                DaemonEvent::TerminalLog(line) if line.contains("stale-line-1") => {
                    saw_stale = true;
                }
                DaemonEvent::ClearTerminal => {
                    saw_clear = true;
                }
                DaemonEvent::TerminalLog(line) if line.contains("fresh-line-2") => {
                    saw_fresh = true;
                }
                _ => {}
            }
        }
        assert!(saw_stale);
        assert!(saw_clear);
        assert!(saw_fresh);
    }

    #[tokio::test]
    async fn test_log_bursts_are_merged_without_losing_text() {
        let (event_tx, mut rx) = broadcast::channel(4096);
        let (log_tx, log_rx) = mpsc::unbounded_channel();
        let buffer = Arc::new(Mutex::new(TerminalRingBuffer::new(1000)));
        let worker = tokio::spawn(run_log_worker(log_rx, buffer.clone(), event_tx));

        let expected: String = (0..500).map(|i| format!("line {i}\n")).collect();
        for line in expected.split_inclusive('\n') {
            log_tx.send(LogCommand::Chunk(line.to_string())).unwrap();
        }
        drop(log_tx);
        worker.await.unwrap();

        let mut events = 0;
        let mut received = String::new();
        while let Ok(event) = rx.try_recv() {
            if let DaemonEvent::TerminalLog(text) = event {
                events += 1;
                received.push_str(&text);
            }
        }
        assert_eq!(received, expected);
        assert_eq!(buffer.lock().await.to_string(), expected);
        assert!(events < 100, "500 lines were sent as {events} events");
    }

    #[tokio::test]
    async fn test_state_broadcasts_omit_terminal_history() {
        let temp = TempDir::new().unwrap();
        let runtime = DaemonRuntime::new_with_config(temp.path().join("data"), vec![])
            .await
            .unwrap();
        runtime.push_log_chunk("some output\n".to_string());
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut rx = runtime.subscribe_events();

        runtime.emit_state_changed().await;
        let Ok(DaemonEvent::StateChanged(snapshot)) = rx.recv().await else {
            panic!("Expected StateChanged event");
        };
        assert!(snapshot.recent_terminal_logs.is_empty());
        assert_eq!(
            runtime.build_snapshot().await.recent_terminal_logs,
            vec!["some output\n".to_string()]
        );
    }

    #[tokio::test]
    async fn test_runs_and_installs_are_rejected_while_uninstalling() {
        let temp = TempDir::new().unwrap();
        let profile = BenchmarkProfile {
            id: "dummy".to_string(),
            name: "Dummy".to_string(),
            ..Default::default()
        };
        let runtime = DaemonRuntime::new_with_config(temp.path().join("data"), vec![profile])
            .await
            .unwrap();
        runtime.is_uninstalling.store(true, Ordering::SeqCst);

        let run = DaemonRequest::RunBenchmark(RunBenchmarkParams {
            id: "dummy".to_string(),
            version: "1.0".to_string(),
            gpu_mode: GpuMode::Auto,
            duration_secs_override: None,
        });
        assert!(!runtime.handle_request(run).await.ok);
        let install = DaemonRequest::InstallBenchmark {
            id: "dummy".to_string(),
            version: "1.0".to_string(),
            eula_accepted: true,
        };
        assert!(!runtime.handle_request(install).await.ok);
        assert!(!runtime.handle_request(DaemonRequest::Shutdown).await.ok);
    }

    #[test]
    fn test_socket_parent_permissions_only_apply_to_created_directories() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let temp = TempDir::new().unwrap();
        let shared = temp.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o755)).unwrap();

        ensure_socket_parent_secure(&shared.join("benchhubd.sock")).unwrap();
        assert_eq!(mode(&shared), 0o755);

        let private = shared.join("private");
        ensure_socket_parent_secure(&private.join("benchhubd.sock")).unwrap();
        assert_eq!(mode(&private), 0o700);
    }

    #[test]
    fn test_run_log_reader_returns_only_the_tail_of_large_files() {
        let temp = TempDir::new().unwrap();
        let logs = temp.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        let log = logs.join("big.log");
        let mut content = "x".repeat(100_000);
        content.push_str("\nlast line\n");
        std::fs::write(&log, &content).unwrap();

        let text = read_safe_run_log(temp.path(), &log.to_string_lossy()).unwrap();
        assert!(text.starts_with("[... earlier log lines truncated ...]\n"));
        assert!(text.ends_with("\nlast line\n"));
        assert!(text.len() < 66_000);
    }

    #[tokio::test]
    async fn test_wait_for_process_exit_returns_when_process_ends() {
        let mut child = std::process::Command::new("sleep")
            .arg("0.2")
            .spawn()
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_process_exit(child.id() as i32),
        )
        .await
        .expect("Exit must be noticed even before the parent reaps the process");
        child.wait().unwrap();
    }

    #[test]
    fn test_parse_parent_pid_filters_invalid_and_self_pids() {
        assert_eq!(parse_parent_pid(None), None);
        assert_eq!(parse_parent_pid(Some("")), None);
        assert_eq!(parse_parent_pid(Some("not-a-pid")), None);
        assert_eq!(parse_parent_pid(Some("0")), None);
        assert_eq!(parse_parent_pid(Some("1")), None);
        assert_eq!(parse_parent_pid(Some("-42")), None);
        let self_pid = std::process::id().to_string();
        assert_eq!(parse_parent_pid(Some(&self_pid)), None);
        assert_eq!(parse_parent_pid(Some(" 999999 ")), Some(999999));
    }

    #[test]
    fn test_is_process_alive_tracks_current_and_missing_pids() {
        assert!(is_process_alive(std::process::id() as i32));
        assert!(!is_process_alive(0));
        assert!(!is_process_alive(-1));
        assert!(!is_process_alive(i32::MAX));
    }

    #[tokio::test]
    async fn test_cancel_active_for_shutdown_clears_queue_and_signals_cancel() {
        let temp = TempDir::new().unwrap();
        let runtime = DaemonRuntime::new_with_config(temp.path().join("data"), vec![])
            .await
            .unwrap();

        {
            let mut q = runtime.queue.lock().await;
            q.push(QueueItem {
                id: "7zip".to_string(),
                version: "24.08".to_string(),
                gpu_mode: benchhub_types::GpuMode::Auto,
                duration_secs_override: None,
            });
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        {
            let mut active = runtime.active_task.lock().await;
            *active = Some(ActiveTaskRecord {
                info: ActiveTaskInfo {
                    benchmark_id: "7zip".to_string(),
                    version: "24.08".to_string(),
                    is_install: false,
                    is_stress: false,
                    started_at_epoch_ms: 0,
                },
                cancel_tx: Some(cancel_tx),
            });
        }

        let rt_clear = Arc::clone(&runtime);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            let mut active = rt_clear.active_task.lock().await;
            *active = None;
        });

        runtime.cancel_active_for_shutdown().await;
        assert!(runtime.queue.lock().await.is_empty());
        assert!(*cancel_rx.borrow());
        assert!(runtime.active_task.lock().await.is_none());
    }

    #[test]
    fn test_should_abort_queue_for_status_handles_stopped_and_cancelled() {
        assert!(should_abort_queue_for_status("stopped"));
        assert!(should_abort_queue_for_status("Stopped"));
        assert!(should_abort_queue_for_status("cancelled"));
        assert!(should_abort_queue_for_status("Canceled"));
        assert!(!should_abort_queue_for_status("completed"));
        assert!(!should_abort_queue_for_status("failed"));
        assert!(!should_abort_queue_for_status("timeout"));
        assert!(!should_abort_queue_for_status("timeout_scored"));
    }

    #[test]
    fn test_effective_telemetry_interval_rules() {
        assert_eq!(effective_telemetry_interval_ms(500, false, false, false), 0);
        assert_eq!(
            effective_telemetry_interval_ms(500, false, true, false),
            500
        );
        assert_eq!(
            effective_telemetry_interval_ms(500, false, false, true),
            500
        );
        assert_eq!(effective_telemetry_interval_ms(250, true, false, false), 0);
        assert_eq!(effective_telemetry_interval_ms(250, true, true, false), 250);
        assert_eq!(effective_telemetry_interval_ms(250, true, false, true), 0);
        assert_eq!(effective_telemetry_interval_ms(250, true, true, true), 0);
    }

    #[test]
    fn test_settings_and_ipc_serde_compat() {
        let legacy: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!legacy.disable_telemetry_during_runs);

        let encoded = serde_json::to_string(&DaemonRequest::SetMonitorActive(true)).unwrap();
        let decoded: DaemonRequest = serde_json::from_str(&encoded).unwrap();
        assert!(matches!(decoded, DaemonRequest::SetMonitorActive(true)));
    }

    #[tokio::test]
    async fn test_daemon_telemetry_pauses_off_monitor_and_honors_run_override() {
        let temp = TempDir::new().unwrap();
        let runtime = DaemonRuntime::new_with_config(temp.path().join("data"), vec![])
            .await
            .unwrap();

        assert_eq!(runtime.current_effective_telemetry_interval_ms(), 0);

        runtime
            .dispatch_request(DaemonRequest::SetMonitorActive(true))
            .await
            .unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 500);

        runtime
            .dispatch_request(DaemonRequest::SetMonitorActive(false))
            .await
            .unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);

        let mut updated = runtime.settings.read().await.clone();
        updated.telemetry_interval_ms = 250;
        updated.disable_telemetry_during_runs = true;
        runtime
            .apply_and_save_settings(updated.clone())
            .await
            .unwrap();
        // Still off Monitor tab and idle -> stays paused.
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);

        // Simulated active run while disable_telemetry_during_runs = true pauses even on Monitor.
        runtime
            .dispatch_request(DaemonRequest::SetMonitorActive(true))
            .await
            .unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 250);
        runtime.run_telemetry_active.store(true, Ordering::Release);
        runtime.sync_telemetry_interval(false);
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);

        // Turning off disable_telemetry_during_runs mid-run restores full user cadence even off-tab.
        runtime
            .dispatch_request(DaemonRequest::SetMonitorActive(false))
            .await
            .unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);
        updated.disable_telemetry_during_runs = false;
        runtime.apply_and_save_settings(updated).await.unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 250);

        runtime.run_telemetry_active.store(false, Ordering::Release);
        runtime.sync_telemetry_interval(false);
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);
    }

    #[tokio::test]
    async fn test_saved_benchmark_settings_reach_the_process_and_the_history() {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        let runner_dir = data_dir.join("runners/configurable/1.0");
        std::fs::create_dir_all(&runner_dir).unwrap();
        std::fs::write(
            runner_dir.join("run.sh"),
            "#!/bin/sh\necho \"ARGS: $* SCORE: $DEMO_SCORE\"\n",
        )
        .unwrap();
        let profile: BenchmarkProfile = serde_json::from_value(serde_json::json!({
            "id": "configurable",
            "name": "Configurable",
            "category": "CPU",
            "run_cmd": "./run.sh",
            "run_args": ["-t", "1"],
            "score_regex": r"ARGS: -t 4 -q SCORE:\s*([0-9.]+)",
            "default_version": "1.0",
            "args_template": ["-t", "{threads}", "{extra}"],
            "options": [
                {"id": "threads", "label": "Threads", "kind": "number", "default": "1", "min": 1},
                {"id": "score", "label": "Score", "kind": "number", "env": {"DEMO_SCORE": "{value}"}},
                {"id": "dir", "label": "Directory", "kind": "directory"},
            ],
        }))
        .unwrap();
        let runtime = DaemonRuntime::new_with_config(data_dir.clone(), vec![profile.clone()])
            .await
            .unwrap();
        let set_config = |options: &[(&str, &str)], extra: &str| {
            let request = DaemonRequest::SetBenchmarkConfig {
                id: "configurable".into(),
                version: String::new(),
                config: BenchmarkConfig {
                    options: options
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                    extra_args: extra.into(),
                },
            };
            let runtime = Arc::clone(&runtime);
            async move { runtime.handle_request(request).await }
        };

        for (options, extra) in [
            (vec![("threads", "0")], ""),
            (vec![("unknown", "1")], ""),
            (vec![("dir", "/nonexistent-benchhub-dir")], ""),
            (vec![], "-y ; rm -rf /"),
        ] {
            assert!(!set_config(&options, extra).await.ok, "{options:?} {extra}");
        }
        assert!(
            set_config(&[("threads", "4"), ("score", "77")], "-q")
                .await
                .ok
        );

        // Saving general settings from a stale client must not discard benchmark settings.
        runtime
            .apply_and_save_settings(AppSettings::default())
            .await
            .unwrap();

        let outcome = runtime
            .execute_single_benchmark(
                RunBenchmarkParams {
                    id: "configurable".into(),
                    version: "1.0".into(),
                    gpu_mode: GpuMode::Auto,
                    duration_secs_override: None,
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(outcome.score, Some(77.0));
        let service = runtime.current_service().await;
        let run = service
            .get_run_by_id(outcome.run_id.unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(run.preset_or_version, "1.0 · threads=4, score=77, -q");

        // The settings survive a restart, and an empty config restores the defaults.
        let restarted = DaemonRuntime::new_with_config(data_dir, vec![profile])
            .await
            .unwrap();
        let configs = restarted.settings.read().await.benchmark_configs.clone();
        assert_eq!(configs["configurable::1.0"].options["threads"], "4");
        assert!(set_config(&[("threads", "1")], " ").await.ok);
        assert!(runtime.settings.read().await.benchmark_configs.is_empty());
    }

    #[tokio::test]
    async fn test_execute_single_benchmark_records_off_monitor_and_skips_when_disabled() {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        let runner_dir = data_dir.join("runners").join("dummy_bench").join("1.0");
        std::fs::create_dir_all(&runner_dir).unwrap();
        let script_path = runner_dir.join("run.sh");
        std::fs::write(
            &script_path,
            "#!/bin/sh\nsleep 0.65\necho \"SCORE: 1234.5\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let profile = BenchmarkProfile {
            id: "dummy_bench".to_string(),
            name: "Dummy Bench".to_string(),
            category: "CPU".to_string(),
            run_cmd: "./run.sh".to_string(),
            score_regex: Some(r"SCORE:\s*([0-9.]+)".to_string()),
            default_version: Some("1.0".to_string()),
            binary_relative_path: Some("run.sh".to_string()),
            ..Default::default()
        };

        let runtime = DaemonRuntime::new_with_config(data_dir, vec![profile])
            .await
            .unwrap();

        let mut settings = runtime.settings.read().await.clone();
        settings.telemetry_interval_ms = 250;
        settings.disable_telemetry_during_runs = false;
        runtime
            .apply_and_save_settings(settings.clone())
            .await
            .unwrap();

        // Off-Monitor idle starts paused, yet benchmark execution still captures full telemetry.
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);
        let outcome1 = runtime
            .execute_single_benchmark(
                RunBenchmarkParams {
                    id: "dummy_bench".to_string(),
                    version: "1.0".to_string(),
                    gpu_mode: GpuMode::Auto,
                    duration_secs_override: None,
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(outcome1.status, "completed");
        assert_eq!(outcome1.score, Some(1234.5));
        let run1_id = outcome1.run_id.unwrap();
        let service = runtime.current_service().await;
        let points1 = service.db.get_telemetry_points(run1_id).unwrap();
        assert!(
            !points1.is_empty(),
            "Off-Monitor run must still record telemetry points at configured cadence"
        );
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 0);

        // With disable_telemetry_during_runs = true, even active Monitor view records zero samples.
        settings.disable_telemetry_during_runs = true;
        runtime.apply_and_save_settings(settings).await.unwrap();
        runtime
            .dispatch_request(DaemonRequest::SetMonitorActive(true))
            .await
            .unwrap();
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 250);

        let outcome2 = runtime
            .execute_single_benchmark(
                RunBenchmarkParams {
                    id: "dummy_bench".to_string(),
                    version: "1.0".to_string(),
                    gpu_mode: GpuMode::Auto,
                    duration_secs_override: None,
                },
                false,
            )
            .await
            .unwrap();
        assert_eq!(outcome2.status, "completed");
        assert_eq!(outcome2.score, Some(1234.5));
        let run2_id = outcome2.run_id.unwrap();
        let points2 = service.db.get_telemetry_points(run2_id).unwrap();
        assert!(
            points2.is_empty(),
            "Runs with disabled telemetry must record zero telemetry points"
        );
        let run2 = service.db.get_run_by_id(run2_id).unwrap().unwrap();
        assert_eq!(run2.avg_cpu_temp, 0.0);
        assert_eq!(run2.peak_cpu_temp, 0.0);
        assert_eq!(run2.avg_power_w, 0.0);
        assert_eq!(run2.cpu_throttling, "");
        assert_eq!(*runtime.telemetry_interval_tx.borrow(), 250);
    }
}
