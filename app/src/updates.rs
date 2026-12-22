//! Update service: checks and downloads the signed setup of the latest release on worker threads, reporting on the UI thread; installs on an explicit click.
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use viewer_core::settings::Settings;

use crate::feed::{self, Latest};
use crate::install;

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading(u8),
    /// A downloaded package waits for the Install click, and no newer remote version is known.
    Ready,
    /// `message` is empty for a network failure (the UI shows its own text).
    Failed {
        message: String,
        during_download: bool,
    },
}

/// The toast a background check asks for: a new version to download, or a downloaded one to install.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Toast {
    Available,
    Ready,
}

/// The worker download, with its last reported percentage; `Abandoned` when About was closed meanwhile.
#[derive(Clone, Copy, PartialEq)]
enum Download {
    None,
    Active(u8),
    Abandoned(u8),
}

/// What a check found: `latest` is newer than the running version, `pending` is the downloaded package waiting.
struct Checked {
    latest: Option<String>,
    pending: Option<String>,
}

/// Blocking operations of one update source. Errors are the UI message: empty for a network failure.
trait Backend: Send + Sync {
    fn installed(&self) -> bool;
    /// A check already found the update that `download` fetches.
    fn has_latest(&self) -> bool;
    /// Version of the downloaded package not applied yet (no network).
    fn pending_version(&self) -> Option<String>;
    /// The remote latest version when it is newer than the running one, with the pending package looked up on the same worker.
    fn check(&self) -> Result<Checked, String>;
    fn download(&self, progress: &(dyn Fn(u8) + Sync)) -> Result<(), String>;
    /// Starts the pending setup, which waits for this process to exit, installs and relaunches the app.
    fn apply(&self) -> Result<(), String>;
}

/// `IMAGEVIEWER_UPDATE_FEED` points at a folder holding `latest.json` and the setup, to test an update without GitHub.
enum Source {
    Web(ureq::Agent),
    Folder(PathBuf),
}

/// Silent for an offline machine (the UI shows its own text), the status for a server answer, the error text otherwise.
fn network_message(e: &ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(code) => format!("HTTP {code}"),
        ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => String::new(),
        e => e.to_string(),
    }
}

impl Source {
    fn latest_json(&self) -> Result<String, String> {
        match self {
            Source::Web(agent) => {
                let request = agent.get(feed::FEED_URL).config().timeout_global(Some(Duration::from_secs(30))).build();
                request.call().and_then(|r| r.into_body().read_to_string()).map_err(|e| network_message(&e))
            }
            Source::Folder(dir) => std::fs::read_to_string(dir.join("latest.json")).map_err(|e| e.to_string()),
        }
    }

    /// The setup at `url` as a reader, with its length when known.
    fn open(&self, url: &str) -> Result<(Box<dyn Read>, Option<u64>), String> {
        match self {
            Source::Web(agent) => {
                let response = agent.get(url).call().map_err(|e| network_message(&e))?;
                let length = response.body().content_length();
                Ok((Box::new(response.into_body().into_reader()), length))
            }
            Source::Folder(dir) => {
                let file = File::open(dir.join(url.rsplit('/').next().unwrap_or(url))).map_err(|e| e.to_string())?;
                let length = file.metadata().ok().map(|m| m.len());
                Ok((Box::new(file), length))
            }
        }
    }
}

/// ureq has no timeout by default; a per-read limit ends a stalled download without capping a slow but progressing one.
fn web_agent() -> ureq::Agent {
    let ten = Some(Duration::from_secs(10));
    ureq::Agent::config_builder().timeout_resolve(ten).timeout_connect(ten).timeout_per_read(Some(Duration::from_secs(30))).build().into()
}

/// Version of `name` when it is exactly a setup file name.
fn setup_version(name: &str) -> Option<&str> {
    name.strip_prefix("ImageViewer-")?.strip_suffix("-setup.exe")
}

/// The newest downloaded setup newer than `current`; a `.part` (interrupted or unverified download) never counts.
fn pending_in(dir: &Path, current: &str) -> Option<String> {
    let names = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok()?.file_name().into_string().ok());
    names
        .filter_map(|name| setup_version(&name).filter(|v| feed::is_newer(v, current)).map(str::to_string))
        .reduce(|best, v| if feed::is_newer(&v, &best) { v } else { best })
}

/// Deletes every setup and `.part` but the setup of `keep`.
fn prune(dir: &Path, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let keep = keep.map(feed::setup_name);
    for name in entries.filter_map(|e| e.ok()?.file_name().into_string().ok()) {
        if (setup_version(&name).is_some() || name.ends_with(".part"))
            && keep.as_ref() != Some(&name)
            && let Err(e) = std::fs::remove_file(dir.join(&name))
        {
            eprintln!("cannot delete the old update {name}: {e}");
        }
    }
}

/// Updates from the signed `latest.json` of the latest GitHub release: the NSIS setup is downloaded to `cache`, verified, then run.
struct Feed {
    cache: PathBuf,
    source: Source,
    public_key: &'static str,
    settings: Settings,
    /// The update the last check found, newer than the running version and downloadable.
    latest: Mutex<Option<Latest>>,
    /// Held by a download for its whole run: a background check must not prune the `.part` or the setup it just renamed.
    downloading: Mutex<()>,
}

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

impl Feed {
    fn new() -> Self {
        let local = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
        let source = std::env::var_os("IMAGEVIEWER_UPDATE_FEED").filter(|v| !v.is_empty()).map_or_else(|| Source::Web(web_agent()), |dir| Source::Folder(dir.into()));
        Self {
            cache: local.join("Image Viewer").join("updates"),
            source,
            public_key: feed::PUBLIC_KEY,
            settings: Settings::app(),
            latest: Mutex::new(None),
            downloading: Mutex::new(()),
        }
    }

    fn latest(&self) -> Option<Latest> {
        self.latest.lock().ok()?.clone()
    }

    /// Streams the setup into `part`, then checks the whole file against `signature`.
    fn fetch(&self, url: &str, signature: &str, name: &str, part: &Path, progress: &(dyn Fn(u8) + Sync)) -> Result<(), String> {
        let (mut reader, length) = self.source.open(url)?;
        let mut file = File::create(part).map_err(|e| e.to_string())?;
        let (mut buf, mut done, mut reported) = (vec![0; 64 * 1024], 0u64, None);
        loop {
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                // On the web a read failure is the connection dropping: silent, like the other network failures.
                Err(e) => return Err(if matches!(self.source, Source::Web(_)) { String::new() } else { e.to_string() }),
            };
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            if let Some(total) = length.filter(|t| *t > 0) {
                let percent = (done * 100 / total).min(100) as u8;
                if reported != Some(percent) {
                    reported = Some(percent);
                    progress(percent);
                }
            }
        }
        drop(file);
        let data = std::fs::read(part).map_err(|e| e.to_string())?;
        feed::verify(&data, signature, self.public_key, name).map_err(|_| "invalid update signature".to_string())
    }
}

impl Backend for Feed {
    fn installed(&self) -> bool {
        install::is_installed()
    }

    fn has_latest(&self) -> bool {
        self.latest().is_some()
    }

    fn pending_version(&self) -> Option<String> {
        pending_in(&self.cache, CURRENT_VERSION)
    }

    fn check(&self) -> Result<Checked, String> {
        let found = feed::parse_latest(&self.source.latest_json()?)?;
        let found = (feed::is_newer(&found.version, CURRENT_VERSION) && found.download.is_some()).then_some(found);
        if let Err(e) = self.settings.touch_last_update_check() {
            eprintln!("cannot save the update check date: {e}");
        }
        let version = found.as_ref().map(|l| l.version.clone());
        if let Ok(mut latest) = self.latest.lock() {
            *latest = found;
        }
        // Setups of the running or an older version (an update already applied) go.
        // A running download owns the cache: skip pruning, its own end prunes.
        let guard = self.downloading.try_lock();
        let pending = self.pending_version();
        if guard.is_ok() {
            prune(&self.cache, pending.as_deref());
        }
        Ok(Checked { latest: version, pending })
    }

    fn download(&self, progress: &(dyn Fn(u8) + Sync)) -> Result<(), String> {
        let (version, download) = self.latest().and_then(|l| Some((l.version, l.download?))).ok_or_else(|| "nothing to download".to_string())?;
        let _guard = self.downloading.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&self.cache).map_err(|e| e.to_string())?;
        let name = feed::setup_name(&version);
        let setup = self.cache.join(&name);
        let part = setup.with_extension("exe.part");
        if let Err(message) = self.fetch(&download.url, &download.signature, &name, &part, progress) {
            let _ = std::fs::remove_file(&part);
            return Err(message);
        }
        std::fs::rename(&part, &setup).map_err(|e| e.to_string())?;
        prune(&self.cache, Some(&version));
        Ok(())
    }

    fn apply(&self) -> Result<(), String> {
        let version = self.pending_version().ok_or_else(|| "nothing to apply".to_string())?;
        // The setup waits for this process to exit, installs silently and relaunches the app.
        Command::new(self.cache.join(feed::setup_name(&version)))
            .args(["/S".to_string(), "/RELAUNCH".to_string(), format!("/WAITPID={}", std::process::id())])
            .spawn()
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

/// Worker results, delivered on the UI thread.
enum Msg {
    /// `quiet`: background check, nothing shown but a toast.
    Checked {
        result: Result<Checked, String>,
        quiet: bool,
    },
    Progress(u8),
    Done(State),
}

type Post = Arc<dyn Fn(Msg) + Send + Sync>;

thread_local! {
    // The event loop only carries `Send` closures: worker results reach the service through this.
    static CURRENT: RefCell<Weak<Updates>> = const { RefCell::new(Weak::new()) };
}

fn post_to_ui(msg: Msg) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(updates) = CURRENT.with(|c| c.borrow().upgrade()) {
            updates.on_msg(msg);
        }
    });
}

type OnState = Box<dyn Fn(State, bool)>;
type Found = Box<dyn FnOnce(Toast)>;

pub struct Updates {
    backend: Arc<dyn Backend>,
    post: Post,
    on_state: OnState,
    quit: Box<dyn Fn()>,
    state: RefCell<State>,
    found: RefCell<Option<Found>>,
    download: Cell<Download>,
    /// The setup already waits for the exit: a second Install click while a save delays the close must not start another.
    applied: Cell<bool>,
}

impl Updates {
    /// `on_state` runs on the UI thread with the state and `installable` (only looked up for a failure, the one state where About needs it).
    /// `quit` closes the app once the setup waits for it.
    pub fn new(on_state: impl Fn(State, bool) + 'static, quit: impl Fn() + 'static) -> Rc<Self> {
        let updates = Self::with_backend(Arc::new(Feed::new()), Arc::new(post_to_ui), Box::new(on_state), Box::new(quit));
        CURRENT.with(|c| *c.borrow_mut() = Rc::downgrade(&updates));
        updates
    }

    fn with_backend(backend: Arc<dyn Backend>, post: Post, on_state: OnState, quit: Box<dyn Fn()>) -> Rc<Self> {
        let state = if backend.pending_version().is_some() { State::Ready } else { State::Idle };
        Rc::new(Self {
            backend,
            post,
            on_state,
            quit,
            state: RefCell::new(state),
            found: RefCell::new(None),
            download: Cell::new(Download::None),
            applied: Cell::new(false),
        })
    }

    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// A failure still offers Install when a downloaded package is on disk. Looked up only for a failure: it reads the packages folder, too slow for every progress tick.
    pub fn installable_for(&self, state: &State) -> bool {
        matches!(state, State::Failed { .. }) && self.backend.pending_version().is_some()
    }

    fn set_state(&self, state: State) {
        *self.state.borrow_mut() = state.clone();
        let installable = self.installable_for(&state);
        (self.on_state)(state, installable);
    }

    fn busy(&self) -> bool {
        self.download.get() != Download::None || *self.state.borrow() == State::Checking
    }

    /// Manual check (About button).
    pub fn check(self: &Rc<Self>) {
        if self.busy() {
            return;
        }
        if !self.backend.installed() {
            return self.set_state(State::UpToDate);
        }
        self.set_state(State::Checking);
        self.spawn_check(false);
    }

    /// Background check at startup: `found` runs on the UI thread with the toast to show, if any.
    pub fn check_if_due(self: &Rc<Self>, found: impl FnOnce(Toast) + 'static) {
        if self.busy() || !self.backend.installed() || !Settings::app().update_check_due() {
            return;
        }
        *self.found.borrow_mut() = Some(Box::new(found));
        self.spawn_check(true);
    }

    fn spawn_check(&self, quiet: bool) {
        let (backend, post) = (self.backend.clone(), self.post.clone());
        std::thread::spawn(move || post(Msg::Checked { result: backend.check(), quiet }));
    }

    /// Downloads the update, checking first when none is known; ends in `Ready`, never applies.
    pub fn download(self: &Rc<Self>) {
        // About was reopened while the abandoned download still runs: adopt it.
        if let Download::Abandoned(p) = self.download.get() {
            self.download.set(Download::Active(p));
            return self.set_state(State::Downloading(p));
        }
        // Ready is final only when this process checked: one started by the toast must look for a version newer than the pending package.
        if self.busy() || (*self.state.borrow() == State::Ready && self.backend.has_latest()) {
            return;
        }
        if !self.backend.installed() {
            return self.set_state(State::UpToDate);
        }
        self.download.set(Download::Active(0));
        self.set_state(State::Downloading(0));
        let (backend, post) = (self.backend.clone(), self.post.clone());
        std::thread::spawn(move || post(Msg::Done(run_download(&*backend, &post))));
    }

    /// Install click: the setup waits for the app to exit, so it quits through the normal close path (a running save finishes first).
    pub fn install(&self) {
        if self.applied.get() {
            return;
        }
        match self.backend.apply() {
            Ok(()) => {
                self.applied.set(true);
                (self.quit)();
            }
            Err(message) => self.set_state(State::Failed { message, during_download: true }),
        }
    }

    /// About closed during a download: it goes on unwatched.
    pub fn abandon(&self) {
        if let Download::Active(p) | Download::Abandoned(p) = self.download.get() {
            self.download.set(Download::Abandoned(p));
            *self.state.borrow_mut() = State::Available;
        }
    }

    fn on_msg(&self, msg: Msg) {
        match msg {
            Msg::Checked { result, quiet } => {
                // Only a background check shows a toast.
                let found = if quiet { self.found.borrow_mut().take() } else { None };
                // A background check ended while the user started a download: it must not overwrite the download state.
                if self.download.get() != Download::None {
                    return;
                }
                let state = match result {
                    Err(message) if quiet => return eprintln!("background update check failed: {message}"),
                    Err(message) => return self.set_state(State::Failed { message, during_download: false }),
                    Ok(Checked { latest, pending }) => match pending {
                        // Plain equality: only the newest setup is kept and the feed's latest is never older than a downloaded one.
                        Some(pending) if latest.as_ref().is_none_or(|v| *v == pending) => State::Ready,
                        _ if latest.is_some() => State::Available,
                        _ if quiet => return,
                        _ => State::UpToDate,
                    },
                };
                let toast = match (&state, &*self.state.borrow()) {
                    (State::Ready, State::Ready) => Some(Toast::Ready),
                    (State::Available, before) if *before != State::Available => Some(Toast::Available),
                    _ => None,
                };
                self.set_state(state);
                if let Some((f, toast)) = found.zip(toast) {
                    f(toast);
                }
            }
            Msg::Progress(p) => match self.download.get() {
                Download::Active(_) => {
                    self.download.set(Download::Active(p));
                    self.set_state(State::Downloading(p));
                }
                Download::Abandoned(_) => self.download.set(Download::Abandoned(p)),
                Download::None => {}
            },
            Msg::Done(state) => {
                if matches!(self.download.replace(Download::None), Download::Abandoned(_)) {
                    // Nobody is watching: record the outcome without notifying.
                    *self.state.borrow_mut() = state;
                    return;
                }
                self.set_state(state);
            }
        }
    }
}

/// Worker body of `download`.
fn run_download(backend: &dyn Backend, post: &Post) -> State {
    if !backend.has_latest() {
        match backend.check() {
            Ok(Checked { latest: Some(l), pending: Some(p) }) if l == p => return State::Ready,
            Ok(Checked { latest: Some(_), .. }) => {}
            Ok(Checked { pending: Some(_), .. }) => return State::Ready,
            Ok(Checked { .. }) => return State::UpToDate,
            Err(message) => return State::Failed { message, during_download: false },
        }
    }
    match backend.download(&|p| post(Msg::Progress(p))) {
        Ok(()) => State::Ready,
        Err(message) => State::Failed { message, during_download: true },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    struct Fake {
        installed: bool,
        has_latest: bool,
        check: Result<Option<String>, String>,
        pending: Option<String>,
        apply: Result<(), String>,
        applied: AtomicUsize,
        downloads: AtomicUsize,
    }

    /// An installed app whose check answers `check`, with a downloaded package of version `pending`.
    fn fake(check: Result<Option<&str>, &str>, pending: Option<&str>) -> Fake {
        Fake {
            installed: true,
            has_latest: true,
            check: check.map(|v| v.map(Into::into)).map_err(Into::into),
            pending: pending.map(Into::into),
            apply: Ok(()),
            applied: AtomicUsize::new(0),
            downloads: AtomicUsize::new(0),
        }
    }

    impl Backend for Fake {
        fn installed(&self) -> bool {
            self.installed
        }
        fn has_latest(&self) -> bool {
            self.has_latest
        }
        fn pending_version(&self) -> Option<String> {
            self.pending.clone()
        }
        fn check(&self) -> Result<Checked, String> {
            self.check.clone().map(|latest| Checked { latest, pending: self.pending.clone() })
        }
        fn download(&self, progress: &(dyn Fn(u8) + Sync)) -> Result<(), String> {
            self.downloads.fetch_add(1, Ordering::SeqCst);
            progress(50);
            Ok(())
        }
        fn apply(&self) -> Result<(), String> {
            self.applied.fetch_add(1, Ordering::SeqCst);
            self.apply.clone()
        }
    }

    struct Rig {
        updates: Rc<Updates>,
        rx: mpsc::Receiver<Msg>,
        /// Every `on_state` call: the state and its `installable` flag.
        seen: Rc<RefCell<Vec<(State, bool)>>>,
        quits: Rc<Cell<usize>>,
        backend: Arc<Fake>,
    }

    fn rig(backend: Fake) -> Rig {
        let backend = Arc::new(backend);
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let quits = Rc::new(Cell::new(0));
        let (log, q) = (seen.clone(), quits.clone());
        let updates = Updates::with_backend(
            backend.clone(),
            Arc::new(move |m| drop(tx.lock().unwrap().send(m))),
            Box::new(move |s, i| log.borrow_mut().push((s, i))),
            Box::new(move || q.set(q.get() + 1)),
        );
        Rig { updates, rx, seen, quits, backend }
    }

    impl Rig {
        /// Delivers worker messages until the operation ends (`Done`, or the single `Checked`).
        fn pump(&self) {
            loop {
                // A missing worker message fails the test instead of hanging it.
                let msg = self.rx.recv_timeout(std::time::Duration::from_secs(10)).expect("no worker message");
                let last = matches!(msg, Msg::Done(_) | Msg::Checked { .. });
                self.updates.on_msg(msg);
                if last {
                    return;
                }
            }
        }

        fn applied(&self) -> usize {
            self.backend.applied.load(Ordering::SeqCst)
        }

        /// Registers a quiet check's `found` callback, recording the toasts it is asked for.
        fn expect_toast(&self) -> Rc<RefCell<Vec<Toast>>> {
            let toasts = Rc::new(RefCell::new(Vec::new()));
            let t = toasts.clone();
            *self.updates.found.borrow_mut() = Some(Box::new(move |toast| t.borrow_mut().push(toast)));
            toasts
        }
    }

    fn checked(latest: Option<&str>, pending: Option<&str>, quiet: bool) -> Msg {
        Msg::Checked {
            result: Ok(Checked {
                latest: latest.map(Into::into),
                pending: pending.map(Into::into),
            }),
            quiet,
        }
    }

    #[test]
    fn web_agent_times_out_stalls_but_not_slow_downloads() {
        let config = web_agent().config().clone();
        let t = config.timeouts();
        assert_eq!((t.resolve, t.connect), (Some(Duration::from_secs(10)), Some(Duration::from_secs(10))));
        assert_eq!(config.timeout_per_read(), Some(Duration::from_secs(30)));
        // A total budget would cut a large setup on a slow line.
        assert_eq!((t.global, t.per_call, t.recv_body), (None, None, None));
    }

    #[test]
    fn network_errors_are_silent_and_server_answers_are_not() {
        assert_eq!(network_message(&ureq::Error::StatusCode(404)), "HTTP 404");
        assert_eq!(network_message(&ureq::Error::StatusCode(500)), "HTTP 500");
        for e in [ureq::Error::HostNotFound, ureq::Error::ConnectionFailed, ureq::Error::Io(std::io::ErrorKind::ConnectionReset.into())] {
            assert_eq!(network_message(&e), "");
        }
    }

    const FILES: [&str; 4] = ["ImageViewer-2.7.0-setup.exe", "ImageViewer-2.8.0-setup.exe.part", "ImageViewer-2.5.0-setup.exe", "notes.txt"];

    fn dir_with(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        files.iter().for_each(|f| std::fs::write(dir.path().join(f), b"x").unwrap());
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn pending_takes_newest_verified_name() {
        let dir = dir_with(&FILES);
        assert_eq!(pending_in(dir.path(), "2.6.0").as_deref(), Some("2.7.0"));
        assert_eq!(pending_in(dir.path(), "2.7.0"), None);
        assert_eq!(pending_in(&dir.path().join("missing"), "2.6.0"), None);
    }

    #[test]
    fn prune_keeps_only_named() {
        let dir = dir_with(&FILES);
        prune(dir.path(), Some("2.7.0"));
        assert_eq!(names(dir.path()), ["ImageViewer-2.7.0-setup.exe", "notes.txt"]);
        prune(dir.path(), None);
        assert_eq!(names(dir.path()), ["notes.txt"]);
    }

    /// A folder feed for 99.0.0 whose setup is `setup`, signed (for the untouched payload) with the test key.
    struct FeedRig {
        feed: Feed,
        _source: tempfile::TempDir,
        cache: tempfile::TempDir,
        key: String,
    }

    impl Drop for FeedRig {
        fn drop(&mut self) {
            let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey_all(&self.key);
        }
    }

    fn feed_rig(name: &str, json: &str, setup: &[u8]) -> FeedRig {
        let source = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("latest.json"), json).unwrap();
        std::fs::write(source.path().join("ImageViewer-99.0.0-setup.exe"), setup).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let key = format!(r"SOFTWARE\Dragon Industries\Image Viewer Tests\app-updates-{name}-{}", std::process::id());
        let feed = Feed {
            cache: cache.path().join("updates"),
            source: Source::Folder(source.path().into()),
            public_key: feed::tests::TEST_PUBLIC_KEY,
            settings: Settings::at(&key),
            latest: Mutex::new(None),
            downloading: Mutex::new(()),
        };
        FeedRig { feed, _source: source, cache, key }
    }

    fn full_json() -> String {
        format!(
            r#"{{"version":"99.0.0","platforms":{{"windows-x86_64":{{"url":"https://example.com/download/ImageViewer-99.0.0-setup.exe","signature":"{}"}}}}}}"#,
            feed::tests::TEST_SIGNATURE
        )
    }

    #[test]
    fn folder_feed_round_trip() {
        let r = feed_rig("round-trip", &full_json(), feed::tests::TEST_PAYLOAD);
        assert_eq!(r.feed.check().unwrap().latest.as_deref(), Some("99.0.0"));
        assert!(r.feed.has_latest());
        let max = AtomicUsize::new(0);
        assert_eq!(
            r.feed.download(&|p| {
                max.fetch_max(p as usize, Ordering::SeqCst);
            }),
            Ok(())
        );
        assert_eq!(max.load(Ordering::SeqCst), 100);
        assert_eq!(r.feed.pending_version().as_deref(), Some("99.0.0"));
        assert_eq!(names(&r.cache.path().join("updates")), ["ImageViewer-99.0.0-setup.exe"]);
    }

    #[test]
    fn old_signed_setup_announced_as_newer_is_rejected() {
        let json = full_json().replacen("99.0.0", "99.0.1", 1);
        let r = feed_rig("renamed", &json, feed::tests::TEST_PAYLOAD);
        assert_eq!(r.feed.check().unwrap().latest.as_deref(), Some("99.0.1"));
        assert_eq!(r.feed.download(&|_| {}), Err("invalid update signature".to_string()));
        assert!(names(&r.cache.path().join("updates")).is_empty());
    }

    #[test]
    fn tampered_setup_is_rejected() {
        let mut tampered = feed::tests::TEST_PAYLOAD.to_vec();
        tampered[0] ^= 1;
        let r = feed_rig("tampered", &full_json(), &tampered);
        r.feed.check().unwrap();
        assert_eq!(r.feed.download(&|_| {}), Err("invalid update signature".to_string()));
        assert!(names(&r.cache.path().join("updates")).is_empty());
        assert_eq!(r.feed.pending_version(), None);
    }

    #[test]
    fn check_during_a_download_keeps_its_files() {
        let r = feed_rig("check-during-download", &full_json(), feed::tests::TEST_PAYLOAD);
        let cache = r.cache.path().join("updates");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("ImageViewer-99.0.0-setup.exe.part"), b"x").unwrap();
        let held = r.feed.downloading.lock().unwrap();
        r.feed.check().unwrap();
        assert_eq!(names(&cache), ["ImageViewer-99.0.0-setup.exe.part"]);
        drop(held);
        r.feed.check().unwrap();
        assert!(names(&cache).is_empty());
    }

    #[test]
    fn version_only_feed_is_up_to_date() {
        let r = feed_rig("version-only", r#"{"version":"99.0.0"}"#, feed::tests::TEST_PAYLOAD);
        assert_eq!(r.feed.check().unwrap().latest, None);
        assert!(!r.feed.has_latest());
    }

    #[test]
    fn not_installed_is_up_to_date() {
        let r = rig(Fake {
            installed: false,
            ..fake(Ok(Some("2.1.0")), None)
        });
        r.updates.check();
        assert_eq!(r.updates.state(), State::UpToDate);
        assert_eq!(*r.seen.borrow(), vec![(State::UpToDate, false)]);
    }

    #[test]
    fn check_error_fails_outside_download() {
        let r = rig(fake(Err("boom"), None));
        r.updates.check();
        assert_eq!(r.updates.state(), State::Checking);
        r.pump();
        assert_eq!(r.updates.state(), State::Failed { message: "boom".into(), during_download: false });
        assert_eq!(r.seen.borrow().len(), 2);
    }

    #[test]
    fn check_finds_an_update() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        r.updates.check();
        r.pump();
        assert_eq!(r.updates.state(), State::Available);
    }

    #[test]
    fn download_ends_ready_and_applies_nothing() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        r.updates.download();
        r.pump();
        assert_eq!(r.updates.state(), State::Ready);
        assert_eq!(r.applied(), 0);
        assert_eq!(r.quits.get(), 0);
    }

    #[test]
    fn install_applies_then_quits_once() {
        let r = rig(fake(Ok(Some("2.1.0")), Some("2.1.0")));
        assert_eq!(r.updates.state(), State::Ready);
        r.updates.install();
        assert_eq!(r.applied(), 1);
        assert_eq!(r.quits.get(), 1);
    }

    #[test]
    fn second_install_does_nothing() {
        let r = rig(fake(Ok(Some("2.1.0")), Some("2.1.0")));
        r.updates.install();
        r.updates.install();
        assert_eq!(r.applied(), 1);
        assert_eq!(r.quits.get(), 1);
    }

    #[test]
    fn failed_apply_reports_and_stays_open() {
        let r = rig(Fake {
            apply: Err("x".into()),
            ..fake(Ok(Some("2.1.0")), Some("2.1.0"))
        });
        r.updates.install();
        assert_eq!(r.updates.state(), State::Failed { message: "x".into(), during_download: true });
        assert_eq!(r.quits.get(), 0);
    }

    #[test]
    fn starts_ready_with_a_pending_package() {
        assert_eq!(rig(fake(Ok(None), Some("2.1.0"))).updates.state(), State::Ready);
        assert_eq!(rig(fake(Ok(None), None)).updates.state(), State::Idle);
    }

    #[test]
    fn check_finding_the_pending_version_stays_ready() {
        let r = rig(fake(Ok(Some("2.1.0")), Some("2.1.0")));
        r.updates.check();
        r.pump();
        assert_eq!(r.updates.state(), State::Ready);
    }

    #[test]
    fn check_finding_a_newer_version_is_available() {
        let r = rig(fake(Ok(Some("2.2.0")), Some("2.1.0")));
        r.updates.check();
        r.pump();
        assert_eq!(r.updates.state(), State::Available);
    }

    #[test]
    fn failed_check_keeps_the_package_installable() {
        let r = rig(fake(Err(""), Some("2.1.0")));
        r.updates.check();
        r.pump();
        assert_eq!(r.updates.state(), State::Failed { message: String::new(), during_download: false });
        assert!(r.updates.installable_for(&r.updates.state()));
        assert_eq!(r.seen.borrow().last(), Some(&(State::Failed { message: String::new(), during_download: false }, true)));
    }

    #[test]
    fn manual_reply_never_shows_a_toast() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        let toasts = r.expect_toast();
        r.updates.on_msg(checked(Some("2.1.0"), None, false));
        assert_eq!(r.updates.state(), State::Available);
        r.updates.on_msg(checked(Some("2.1.0"), None, true));
        assert!(toasts.borrow().is_empty());
    }

    #[test]
    fn quiet_reply_over_ready_picks_the_toast() {
        let r = rig(fake(Ok(None), Some("2.1.0")));
        let toasts = r.expect_toast();
        r.updates.on_msg(checked(Some("2.1.0"), Some("2.1.0"), true));
        assert_eq!(*toasts.borrow(), vec![Toast::Ready]);
        assert_eq!(r.updates.state(), State::Ready);

        let r = rig(fake(Ok(None), Some("2.1.0")));
        let toasts = r.expect_toast();
        r.updates.on_msg(checked(Some("2.2.0"), Some("2.1.0"), true));
        assert_eq!(*toasts.borrow(), vec![Toast::Available]);
        assert_eq!(r.updates.state(), State::Available);
    }

    #[test]
    fn download_when_ready_does_nothing() {
        let r = rig(fake(Ok(Some("2.1.0")), Some("2.1.0")));
        r.updates.download();
        assert_eq!(r.updates.state(), State::Ready);
        assert!(r.seen.borrow().is_empty());
        assert!(r.rx.recv_timeout(std::time::Duration::from_millis(100)).is_err());
    }

    #[test]
    fn toast_download_fetches_a_newer_version_over_a_pending_one() {
        // A new process started by the toast: a package waits and no check ran yet.
        let r = rig(Fake {
            has_latest: false,
            ..fake(Ok(Some("2.2.0")), Some("2.1.0"))
        });
        assert_eq!(r.updates.state(), State::Ready);
        r.updates.download();
        assert_eq!(r.updates.state(), State::Downloading(0));
        r.pump();
        assert_eq!(r.backend.downloads.load(Ordering::SeqCst), 1);
        assert_eq!(r.updates.state(), State::Ready);
    }

    #[test]
    fn toast_download_finding_nothing_newer_keeps_the_pending_package() {
        let r = rig(Fake {
            has_latest: false,
            ..fake(Ok(None), Some("2.1.0"))
        });
        r.updates.download();
        assert_eq!(r.updates.state(), State::Downloading(0));
        r.pump();
        assert_eq!(r.backend.downloads.load(Ordering::SeqCst), 0);
        assert_eq!(r.updates.state(), State::Ready);
    }

    #[test]
    fn toast_download_finding_the_pending_version_does_not_download_it_again() {
        let r = rig(Fake {
            has_latest: false,
            ..fake(Ok(Some("2.1.0")), Some("2.1.0"))
        });
        r.updates.download();
        r.pump();
        assert_eq!(r.backend.downloads.load(Ordering::SeqCst), 0);
        assert_eq!(r.updates.state(), State::Ready);
    }

    #[test]
    fn abandon_during_download_does_not_apply() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        r.updates.download();
        assert_eq!(r.updates.state(), State::Downloading(0));
        r.updates.abandon();
        r.pump();
        assert_eq!(r.updates.state(), State::Ready);
        assert_eq!(r.applied(), 0);
        assert_eq!(r.seen.borrow().last(), Some(&(State::Downloading(0), false)));
    }

    #[test]
    fn quiet_check_during_download_does_not_unabandon_it() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        r.updates.download();
        r.updates.on_msg(checked(Some("2.1.0"), None, true));
        assert_eq!(r.updates.state(), State::Downloading(0));
        r.updates.abandon();
        r.pump();
        assert_eq!(r.applied(), 0);
    }

    #[test]
    fn reopening_adopts_an_abandoned_download() {
        let r = rig(fake(Ok(Some("2.1.0")), None));
        r.updates.download();
        r.updates.abandon();
        r.updates.download();
        assert!(matches!(r.updates.state(), State::Downloading(_)));
        r.pump();
        assert_eq!(r.updates.state(), State::Ready);
        assert_eq!(r.backend.downloads.load(Ordering::SeqCst), 1);
    }
}
