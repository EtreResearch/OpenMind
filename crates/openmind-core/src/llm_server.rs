//! The built-in AI: llama.cpp's `llama-server`, run as a private helper process.
//!
//! llama.cpp can't be linked into OpenMind, because whisper.cpp brings another version of the same
//! library (ggml). So the installers ship llama.cpp's official build in an `llm` folder (see
//! `scripts/stage-llama-server.mjs`), and OpenMind starts it when there is something to write:
//!
//! - It listens on 127.0.0.1 only, on a port the system picks, and wants a random key with every
//!   request, so other programs and web pages can't use it.
//! - A loaded model takes gigabytes of memory, so the process stops after a few minutes without
//!   work, and it never outlives OpenMind.
//! - If it fails on the graphics card (old or faulty drivers), it runs on the processor instead.

use anyhow::{anyhow, bail, Context, Result};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

const EXE: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

/// Tokens a request and its reply can take together.
const CONTEXT_TOKENS: u32 = 32_768;
/// Longest reply, so a model that starts repeating itself does not go on until the context is full.
const REPLY_TOKENS: u32 = 3_072;
/// How long the model stays in memory after its last use.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// Reading several gigabytes from a slow disk takes a while.
const START_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Why a request failed after [`LlmServer::stop`].
pub(crate) const STOPPED: &str = "the AI engine was stopped";

/// What to run, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    /// The model (GGUF file).
    pub model: PathBuf,
    /// Processor threads; `0` lets llama.cpp choose.
    pub threads: u32,
    /// Use the graphics card if there is one.
    pub use_gpu: bool,
}

pub struct LlmServer {
    /// Folder with `llama-server` and its libraries.
    dir: PathBuf,
    idle: Duration,
    /// Held while the engine starts or changes models, so requests don't start it twice.
    opening: tokio::sync::Mutex<()>,
    process: Mutex<Option<Process>>,
    starts: AtomicU64,
    /// The last start that [`LlmServer::stop`] ended, to tell that from a crash.
    stopped: AtomicU64,
    /// The engine failed on the graphics card: use the processor until OpenMind restarts.
    gpu_failed: AtomicBool,
}

/// A running engine. Dropping it ends the process.
struct Process {
    /// Tells this start from earlier and later ones.
    id: u64,
    launch: Launch,
    child: Child,
    /// The engine exits when this closes, so it goes away with OpenMind even after a crash.
    _stdin: Option<ChildStdin>,
    #[cfg(windows)]
    _job: Option<job::Job>,
    log: Arc<Mutex<Log>>,
    /// Sessions using it.
    users: usize,
    last_used: Instant,
}

impl Process {
    fn has_exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// End the process and wait until it is gone: until then Windows keeps its files locked.
    fn end(&mut self) -> Option<ExitStatus> {
        let _ = self.child.kill();
        self.child.wait().ok()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.end();
    }
}

/// The engine, loaded and ready. It stays that way at least until the session is dropped, unless it
/// crashes or OpenMind quits.
pub struct Session {
    server: Arc<LlmServer>,
    id: u64,
    port: u16,
    key: String,
}

impl Session {
    /// OpenAI-compatible endpoint.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// How the engine ended, if it is no longer running.
    pub fn ended(&self) -> Option<Ended> {
        match self.server.process.lock().as_mut() {
            Some(p) if p.id == self.id => p.has_exited().then_some(Ended::Crashed),
            _ if self.server.stopped.load(Ordering::Relaxed) >= self.id => Some(Ended::Stopped),
            // Another request noticed the crash first and started the engine again.
            _ => Some(Ended::Crashed),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(p) = self.server.process.lock().as_mut().filter(|p| p.id == self.id) {
            p.users -= 1;
            p.last_used = Instant::now();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Crashed,
    /// By [`LlmServer::stop`].
    Stopped,
}

/// Why an engine did not get ready.
enum Failure {
    Stopped,
    /// macOS did not let it run. Another try would only show the user the same warning again.
    Blocked,
    Failed(anyhow::Error),
}

impl LlmServer {
    /// `dir` holds `llama-server` and its libraries. `OPENMIND_LLM_DIR` names another folder, and
    /// development builds fall back to what `scripts/stage-llama-server.mjs` fetched.
    pub fn new(dir: impl Into<PathBuf>) -> Arc<Self> {
        let mut dir = std::env::var_os("OPENMIND_LLM_DIR").map_or_else(|| dir.into(), PathBuf::from);
        if cfg!(debug_assertions) && !dir.join(EXE).is_file() {
            dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/llm");
        }
        // Tauri's resource folder starts with `\\?\` on Windows, which not every program understands.
        Self::at(dunce::simplified(&dir).to_path_buf(), IDLE)
    }

    pub(crate) fn at(dir: PathBuf, idle: Duration) -> Arc<Self> {
        Arc::new(Self {
            dir,
            idle,
            opening: tokio::sync::Mutex::new(()),
            process: Mutex::new(None),
            starts: AtomicU64::new(0),
            stopped: AtomicU64::new(0),
            gpu_failed: AtomicBool::new(false),
        })
    }

    /// Whether this copy of OpenMind comes with the engine.
    pub fn is_available(&self) -> bool {
        self.dir.join(EXE).is_file()
    }

    /// The engine running `launch.model`, started if necessary. Loading takes seconds, or minutes
    /// from a slow disk.
    pub async fn open(self: &Arc<Self>, launch: &Launch) -> Result<Session> {
        if !self.is_available() {
            bail!("this copy of OpenMind does not include the AI engine");
        }
        let _opening = self.opening.lock().await;
        while !self.make_room(launch) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if let Some(session) = self.join() {
            return Ok(session);
        }
        let mut gpu = launch.use_gpu && !self.gpu_failed.load(Ordering::Relaxed);
        loop {
            match self.start(launch, gpu).await {
                Ok(session) => return Ok(session),
                Err(Failure::Stopped) => bail!(STOPPED),
                Err(Failure::Blocked) => bail!(
                    "macOS did not let the AI engine start. If System Settings → Privacy & Security mentions \
                     “llama-server”, click Open Anyway there, then try again."
                ),
                Err(Failure::Failed(e)) if gpu => {
                    log::warn!("AI engine: {e:#}; trying without the graphics card");
                    self.gpu_failed.store(true, Ordering::Relaxed);
                    gpu = false;
                }
                Err(Failure::Failed(e)) => return Err(e),
            }
        }
    }

    /// End an engine that crashed, or that runs something else than `launch` and is not in use.
    /// `false` while another model is in use: whoever uses it may finish first.
    fn make_room(&self, launch: &Launch) -> bool {
        let mut process = self.process.lock();
        let Some(p) = process.as_mut() else { return true };
        if p.has_exited() {
            process.take();
        } else if p.launch != *launch {
            if p.users > 0 {
                return false;
            }
            process.take();
        }
        true
    }

    /// Use the engine that is running, if there is one.
    fn join(self: &Arc<Self>) -> Option<Session> {
        let mut process = self.process.lock();
        let p = process.as_mut()?;
        let (port, key) = p.log.lock().ready.clone()?;
        p.users += 1;
        Some(Session { server: self.clone(), id: p.id, port, key })
    }

    async fn start(self: &Arc<Self>, launch: &Launch, gpu: bool) -> Result<Session, Failure> {
        let id = self.starts.fetch_add(1, Ordering::Relaxed) + 1;
        let key = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let began = Instant::now();
        let mut child = self
            .command(launch, gpu, &key)
            .and_then(|mut c| c.spawn().context("could not start the AI engine"))
            .map_err(Failure::Failed)?;
        #[cfg(windows)]
        let job = job::Job::holding(&child)
            .map_err(|e| log::warn!("AI engine: it may outlive OpenMind if OpenMind crashes ({e})"))
            .ok();

        let log = Arc::new(Mutex::new(Log::default()));
        let (listening, port) = oneshot::channel();
        if let Some(stderr) = child.stderr.take() {
            let log = log.clone();
            std::thread::spawn(move || read_log(stderr, &log, listening));
        }
        *self.process.lock() = Some(Process {
            id,
            launch: launch.clone(),
            _stdin: child.stdin.take(),
            child,
            #[cfg(windows)]
            _job: job,
            log: log.clone(),
            users: 1,
            last_used: Instant::now(),
        });
        self.stop_when_idle(id);
        let mut session = Session { server: self.clone(), id, port: 0, key: key.clone() };

        // It reports its port once the model is loaded.
        let port = tokio::time::timeout(START_TIMEOUT, port).await;
        if session.ended() == Some(Ended::Stopped) {
            return Err(Failure::Stopped);
        }
        if let Ok(Ok(port)) = port {
            log.lock().ready = Some((port, key));
            session.port = port;
            log::info!("AI engine ready in {:.1} s", began.elapsed().as_secs_f32());
            return Ok(session);
        }
        let status = self.process.lock().take().and_then(|mut p| p.end());
        if port.is_ok() && log.lock().blocked(status) {
            return Err(Failure::Blocked);
        }
        let why = match port {
            Err(_) => "it took too long to load the model".to_string(),
            Ok(_) => log.lock().why(status),
        };
        Err(Failure::Failed(anyhow!("the AI engine could not start: {why}")))
    }

    fn command(&self, launch: &Launch, gpu: bool, key: &str) -> Result<Command> {
        let (folder, file) = launch
            .model
            .parent()
            .zip(launch.model.file_name())
            .with_context(|| format!("{} is not a model file", launch.model.display()))?;
        // A recording or a call that goes on meanwhile needs the processor more.
        #[cfg(unix)]
        let mut c = {
            let mut c = Command::new("nice");
            c.args(["-n", "10"]).arg(self.dir.join(EXE));
            c
        };
        #[cfg(windows)]
        let mut c = {
            use std::os::windows::process::CommandExt;
            const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut c = Command::new(self.dir.join(EXE));
            c.creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW);
            c
        };
        c.current_dir(folder).arg("--model").arg(file);
        c.args(["--host", "127.0.0.1", "--port", "0", "--offline", "--no-ui", "--no-slots"]);
        c.args(["--parallel", "1", "--cache-ram", "0"]);
        c.args(["--ctx-size", &CONTEXT_TOKENS.to_string(), "--predict", &REPLY_TOKENS.to_string()]);
        // Reports how far it has read after every batch.
        c.args(["--batch-size", "512"]);
        // Summaries don't need reasoning, which takes minutes without a graphics card.
        c.args(["--reasoning", "off"]);
        if launch.threads > 0 {
            c.args(["--threads", &launch.threads.to_string()]);
        }
        if !gpu {
            c.args(["--device", "none"]);
        }

        // Options and the config file of a llama.cpp the user installed must not reach this one.
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_uppercase();
            if upper.starts_with("LLAMA_") || upper.starts_with("AIP_") {
                c.env_remove(name);
            }
        }
        c.env(if cfg!(windows) { "APPDATA" } else { "XDG_CONFIG_HOME" }, &self.dir);
        c.env("LLAMA_API_KEY", key);
        // How llama.cpp marks a server that belongs to another process: it exits when its standard
        // input closes, and refuses requests from web pages.
        c.env("LLAMA_SERVER_ROUTER_PORT", "0");
        c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        Ok(c)
    }

    /// Give the memory back once nobody has used the engine for a while.
    fn stop_when_idle(self: &Arc<Self>, id: u64) {
        let server = Arc::downgrade(self);
        let idle = self.idle;
        std::thread::spawn(move || loop {
            std::thread::sleep(idle / 10);
            let Some(server) = server.upgrade() else { return };
            let mut process = server.process.lock();
            match process.as_ref() {
                Some(p) if p.id == id => {
                    if p.users == 0 && p.last_used.elapsed() >= idle {
                        process.take();
                        log::info!("AI engine stopped: not used for a while");
                        return;
                    }
                }
                _ => return,
            }
        });
    }

    /// Stop the engine now, whatever it is doing.
    pub fn stop(&self) {
        if let Some(p) = self.process.lock().take() {
            self.stopped.store(p.id, Ordering::Relaxed);
        }
    }

    /// Stop the engine unless it is in use, to give its memory back.
    pub fn stop_if_unused(&self) {
        let mut process = self.process.lock();
        if process.as_ref().is_some_and(|p| p.users == 0) {
            process.take();
        }
    }

    /// Stop using a model whose files are about to be deleted. Fails while it is writing.
    pub fn release(&self, model_dir: &Path) -> Result<()> {
        let mut process = self.process.lock();
        if process.as_ref().is_some_and(|p| p.launch.model.starts_with(model_dir)) {
            if process.as_ref().is_some_and(|p| p.users > 0) {
                bail!("OpenMind is writing with this model. Remove it once it has finished.");
            }
            process.take();
        }
        Ok(())
    }

    /// The engine crashed while it was working. If that was on the graphics card, don't use it again.
    pub(crate) fn crashed(&self, launch: &Launch) {
        if launch.use_gpu && !self.gpu_failed.swap(true, Ordering::Relaxed) {
            log::warn!("AI engine: it stopped unexpectedly; continuing without the graphics card");
        }
    }
}

/// The last lines the engine logged. They never contain text from meetings.
#[derive(Default)]
struct Log {
    lines: VecDeque<String>,
    /// Port and key, once it accepts requests.
    ready: Option<(u16, String)>,
}

impl Log {
    /// Why the engine ended, as far as its log and exit status tell.
    fn why(&self, status: Option<ExitStatus>) -> String {
        // "0.01.234.567 E srv    load_model: failed to load model" -> "failed to load model"
        let errors: Vec<&str> = self
            .lines
            .iter()
            .filter_map(|l| l.split_once(" E ").map(|(_, e)| e.split_once(": ").map_or(e, |(_, text)| text).trim()))
            .collect();
        match (errors.last(), status) {
            (Some(e), _) => e.to_string(),
            (None, Some(status)) => status.to_string(),
            (None, None) => "no reason given".into(),
        }
    }

    /// Whether macOS ended the engine before it could log anything. That happens to programs and
    /// libraries from the internet that Apple doesn't know, until the user allows them.
    #[cfg(target_os = "macos")]
    fn blocked(&self, status: Option<ExitStatus>) -> bool {
        use std::os::unix::process::ExitStatusExt;
        status.is_some_and(|s| s.signal().is_some()) && self.lines.iter().all(|l| l.starts_with("dyld"))
    }

    #[cfg(not(target_os = "macos"))]
    fn blocked(&self, _: Option<ExitStatus>) -> bool {
        false
    }
}

/// Follow the engine's log until it ends, and report the port it listens on.
fn read_log(stderr: impl Read, log: &Mutex<Log>, listening: oneshot::Sender<u16>) {
    let mut listening = Some(listening);
    let mut reader = BufReader::new(stderr);
    let mut raw = vec![];
    while reader.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
        let line = String::from_utf8_lossy(&raw).trim_end().to_string();
        raw.clear();
        log::debug!("llama-server: {line}");
        if let Some(port) = listening_port(&line) {
            if let Some(tx) = listening.take() {
                let _ = tx.send(port);
            }
        }
        let mut log = log.lock();
        if log.lines.len() == 100 {
            log.lines.pop_front();
        }
        log.lines.push_back(line);
    }
}

fn listening_port(line: &str) -> Option<u16> {
    line.split_once("listening on http://127.0.0.1:")?.1.trim().parse().ok()
}

#[cfg(windows)]
mod job {
    //! A Windows job that ends the engine as soon as OpenMind is gone, however that happened.
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };

    pub struct Job(HANDLE);

    // SAFETY: the handle is not tied to a thread, and it is only used to close it, once.
    unsafe impl Send for Job {}

    impl Job {
        /// Windows closes the handle with OpenMind's process, and that ends the job's processes.
        pub fn holding(child: &Child) -> std::io::Result<Self> {
            // SAFETY: plain Win32 calls. `limits` is the structure this information class takes and
            // outlives the call, and `child` keeps its process handle open.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let job = Self(handle);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    std::mem::size_of_val(&limits) as u32,
                );
                if set == 0 || AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: opened by `holding` and closed only here.
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_port_and_errors_from_the_log() {
        assert_eq!(
            listening_port("0.01.439.110 I srv  server_on_li: listening on http://127.0.0.1:46565"),
            Some(46565)
        );
        assert_eq!(listening_port("0.00.054.071 I srv    load_model: loading model 'a.gguf'"), None);

        let mut log = Log::default();
        assert_eq!(log.why(None), "no reason given");
        for line in [
            "0.00.059.929 W load: bad special token: 'tokenizer.ggml.padding_token_id'",
            "0.00.061.200 E srv    load_model: failed to load model, 'a.gguf'",
            "0.00.061.300 I srv    operator(): cleaning up before exit...",
        ] {
            log.lines.push_back(line.into());
        }
        assert_eq!(log.why(None), "failed to load model, 'a.gguf'");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn says_what_to_do_when_macos_blocks_the_engine() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(EXE);
        std::fs::write(&exe, "#!/bin/sh\necho start >> \"$0.log\"\nkill -9 $$\n").unwrap();
        std::fs::set_permissions(&exe, PermissionsExt::from_mode(0o755)).unwrap();
        let server = LlmServer::at(dir.path().into(), IDLE);
        let error = server.open(&Launch { model: exe, threads: 0, use_gpu: true }).await.err().unwrap().to_string();
        assert!(error.contains("Privacy & Security"), "{error}");
        assert_eq!(std::fs::read_to_string(dir.path().join("llama-server.log")).unwrap(), "start\n", "only once");
        assert!(!server.gpu_failed.load(Ordering::Relaxed), "not the graphics card's fault");
    }

    // The tests below run the real engine with a small model:
    //   node scripts/stage-llama-server.mjs
    //   OPENMIND_TEST_MODEL=/path/to/some.gguf cargo test -p openmind-core real_engine -- --ignored

    fn real_engine(idle: Duration) -> (Arc<LlmServer>, Launch) {
        let model = std::env::var_os("OPENMIND_TEST_MODEL").expect("OPENMIND_TEST_MODEL names a GGUF file");
        (LlmServer::at(LlmServer::new("").dir.clone(), idle), Launch { model: model.into(), threads: 2, use_gpu: true })
    }

    async fn wait(seconds: f32) {
        tokio::time::sleep(Duration::from_secs_f32(seconds)).await;
    }

    #[tokio::test]
    #[ignore = "needs the engine and a model"]
    async fn real_engine_is_shared_and_stops_when_idle() {
        let (server, launch) = real_engine(Duration::from_secs(1));
        let (a, b) = tokio::join!(server.open(&launch), server.open(&launch));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!((a.id, a.port), (b.id, b.port), "one engine serves both");
        drop(a);
        wait(2.0).await;
        assert_eq!(b.ended(), None, "in use");
        server.stop_if_unused();
        assert_eq!(b.ended(), None, "in use");
        assert!(server.release(launch.model.parent().unwrap()).is_err(), "in use");
        drop(b);
        wait(2.0).await;
        assert!(server.process.lock().is_none(), "nobody used it for a second");
    }

    #[tokio::test]
    #[ignore = "needs the engine and a model"]
    async fn real_engine_changes_models_once_it_is_free() {
        let (server, launch) = real_engine(IDLE);
        let first = server.open(&launch).await.unwrap();
        let other = Launch { threads: 1, ..launch };
        let (second, _) = tokio::join!(server.open(&other), async {
            wait(1.0).await;
            assert_eq!(first.ended(), None, "whoever uses it may finish");
            drop(first);
        });
        assert_eq!(second.unwrap().id, 2);
    }

    #[tokio::test]
    #[ignore = "needs the engine and a model"]
    async fn real_engine_tells_a_stop_from_a_crash() {
        let (server, launch) = real_engine(IDLE);
        let session = server.open(&launch).await.unwrap();
        server.process.lock().as_mut().unwrap().child.kill().unwrap();
        wait(0.5).await;
        assert_eq!(session.ended(), Some(Ended::Crashed));
        let next = server.open(&launch).await.unwrap();
        assert_eq!(session.ended(), Some(Ended::Crashed), "also once it runs again");
        assert_eq!(next.ended(), None);
        server.stop();
        assert_eq!(next.ended(), Some(Ended::Stopped));
    }

    #[tokio::test]
    #[ignore = "needs the engine and a model"]
    async fn real_engine_answers_only_openmind() {
        let (server, launch) = real_engine(IDLE);
        let session = server.open(&launch).await.unwrap();
        let get =
            || reqwest::Client::builder().no_proxy().build().unwrap().get(format!("{}/models", session.base_url()));
        let status = |r: reqwest::RequestBuilder| async { r.send().await.unwrap().status().as_u16() };
        assert_eq!(status(get().bearer_auth(session.key())).await, 200);
        assert_eq!(status(get()).await, 401, "another program");
        let page = get().bearer_auth(session.key()).header("Origin", "https://example.com");
        assert_eq!(status(page).await, 403, "a web page");
    }

    #[tokio::test]
    #[ignore = "needs the engine"]
    async fn real_engine_explains_why_it_cannot_start() {
        let (server, mut launch) = real_engine(IDLE);
        let dir = tempfile::tempdir().unwrap();
        launch.model = dir.path().join("broken.gguf");
        std::fs::write(&launch.model, b"not a model").unwrap();
        let error = server.open(&launch).await.err().unwrap().to_string();
        assert!(error.contains("load"), "{error}");
        assert!(server.process.lock().is_none());
    }
}
