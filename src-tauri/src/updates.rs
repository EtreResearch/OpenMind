//! In-app updates from the project's GitHub releases.
//!
//! Every release publishes `latest.json` (see `.github/workflows/release.yml`), listing the new
//! version and a signed installer per platform. OpenMind checks it at start and every few hours,
//! tells the UI when there is something newer, and installs it when the user agrees. Installers
//! are verified against the public key in `tauri.conf.json` before they run.

use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde::Serialize;
use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::state::AppState;

/// How often to look for a new version while OpenMind runs.
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Wait this long after start-up before the first check, so it does not slow the launch.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(20);

/// The update found by the last check, ready to install.
#[derive(Default)]
pub struct Pending(Mutex<Option<Update>>);

#[derive(Clone, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    /// Release notes (Markdown).
    pub notes: Option<String>,
    /// When it was published (RFC 3339).
    pub date: Option<String>,
}

#[derive(Clone, Serialize)]
struct Progress {
    downloaded: u64,
    total: Option<u64>,
}

fn updater(app: &AppHandle) -> Result<tauri_plugin_updater::Updater> {
    let mut builder = app.updater_builder().timeout(Duration::from_secs(30));
    // Development builds can test against a local server and key.
    if cfg!(debug_assertions) {
        if let Ok(url) = std::env::var("OPENMIND_UPDATE_ENDPOINT") {
            builder = builder.endpoints(vec![url.parse()?])?;
        }
        if let Ok(key) = std::env::var("OPENMIND_UPDATE_PUBKEY") {
            builder = builder.pubkey(key);
        }
    }
    Ok(builder.build()?)
}

/// Look for a newer version. `None` when this one is the latest.
pub async fn check(app: &AppHandle) -> Result<Option<UpdateInfo>> {
    let update = updater(app)?.check().await?;
    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone().filter(|b| !b.trim().is_empty()),
        date: u.raw_json.get("pub_date").and_then(|d| d.as_str()).map(String::from),
    });
    *app.state::<Pending>().0.lock() = update;
    Ok(info)
}

/// Why installing now would lose work, if it would.
pub fn busy_reason(state: &AppState) -> Option<&'static str> {
    busy(state, &state.queued.lock())
}

fn busy(state: &AppState, queued: &HashSet<String>) -> Option<&'static str> {
    if state.is_recording() || state.stopping.lock().is_some() {
        return Some("Finish the recording first: installing the update restarts OpenMind.");
    }
    if let Some(work) = state.working() {
        return Some(work.busy_reason());
    }
    if !queued.is_empty() {
        return Some("OpenMind is still transcribing a meeting. Install the update once it has finished.");
    }
    None
}

/// OpenMind belongs to the update from the moment the user agrees until it restarts: recordings
/// (from the window, the tray or the calendar), imports, transcriptions, summaries and answers
/// refuse to begin.
/// Dropping the claim (the download or the install failed) gives the app back.
struct Claim(AppHandle);

impl Claim {
    fn take(app: &AppHandle) -> Result<Self> {
        let state = app.state::<AppState>();
        // Recordings start and stop holding `starting`; transcriptions, imports, summaries and
        // answers register under `queued` (`recording::transcribe_again`, `state::begin`). Holding
        // both, none of them can begin between this check and the claim, nor once it is held.
        let Some(_starting) = state.starting.try_lock() else {
            bail!("A recording is starting or stopping. Try again in a moment.");
        };
        let queued = state.queued.lock();
        if let Some(why) = busy(&state, &queued) {
            bail!(why);
        }
        if state.updating.swap(true, Ordering::SeqCst) {
            bail!("The update is already being installed.");
        }
        Ok(Self(app.clone()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.state::<AppState>().updating.store(false, Ordering::SeqCst);
    }
}

/// Download, verify and install the update found by the last check, then restart.
/// On Windows the installer closes OpenMind itself and opens the new version.
pub async fn install(app: &AppHandle) -> Result<()> {
    let update = app.state::<Pending>().0.lock().clone().ok_or_else(|| anyhow!("no update to install"))?;
    let _claim = Claim::take(app)?;
    let mut downloaded: u64 = 0;
    let mut last_emit = std::time::Instant::now() - Duration::from_secs(1);
    let app_p = app.clone();
    let bytes = update
        .download(
            move |chunk, total| {
                downloaded += chunk as u64;
                if last_emit.elapsed() > Duration::from_millis(150) || total == Some(downloaded) {
                    last_emit = std::time::Instant::now();
                    let _ = app_p.emit("update-progress", Progress { downloaded, total });
                }
            },
            || {},
        )
        .await?;
    // The claim keeps new work out, but never restart over work in progress: look once more.
    if let Some(why) = busy_reason(&app.state::<AppState>()) {
        bail!(why);
    }
    // Windows can't replace the AI engine's files while it runs.
    app.state::<AppState>().ai.stop();
    update.install(&bytes)?;
    log::info!("update {} installed; restarting", update.version);
    app.restart();
}

/// Check at start-up and every few hours while OpenMind runs, if the user allows it.
pub fn spawn_checks(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK_AFTER).await;
        let mut announced: Option<String> = None;
        loop {
            // Development builds are always "older" than the latest release: only check on demand.
            let wanted = app.state::<AppState>().settings().check_updates
                && (!cfg!(debug_assertions) || std::env::var("OPENMIND_UPDATE_ENDPOINT").is_ok());
            if wanted {
                match check(&app).await {
                    Ok(Some(info)) => {
                        if announced.as_deref() != Some(info.version.as_str()) {
                            log::info!("update available: {}", info.version);
                            announced = Some(info.version.clone());
                        }
                        // Re-announced every check, so a window opened later still offers it.
                        let _ = app.emit("update-available", info);
                    }
                    Ok(None) => {}
                    Err(e) => log::info!("update check failed: {e:#}"),
                }
            }
            tokio::time::sleep(CHECK_EVERY).await;
        }
    });
}

/// Register the plugin's state.
pub fn manage(app: &AppHandle) {
    app.manage(Pending::default());
}
