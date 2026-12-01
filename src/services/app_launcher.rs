//! Desktop-entry catalog and application launch service.
//!
//! The catalog owns the XDG desktop entries that the shell can launch. The
//! launch backend starts one entry. The worker serializes launches so the UI
//! thread never waits for a process start.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};
use std::{collections::BTreeMap, fs, os::unix::fs::MetadataExt, path::PathBuf};

use crate::Result;
use crate::services::desktop_entry::{self, DesktopEntry};

/// A catalog of desktop entries that the shell can launch.
#[derive(Clone, Debug, Default)]
pub struct AppCatalog {
    entries: BTreeMap<String, DesktopEntry>,
    current_desktop: Option<String>,
}

impl AppCatalog {
    /// Build a catalog from parsed entries. A later entry replaces an earlier
    /// entry with the same id.
    #[cfg(test)]
    pub fn from_entries(entries: impl IntoIterator<Item = DesktopEntry>) -> Self {
        Self::from_entries_for_desktop(entries, desktop_entry::current_desktop())
    }

    /// Build a catalog for an explicit desktop environment.
    pub fn from_entries_for_desktop(
        entries: impl IntoIterator<Item = DesktopEntry>,
        current_desktop: Option<String>,
    ) -> Self {
        let mut map = BTreeMap::new();
        for entry in entries {
            map.insert(entry.id.clone(), entry);
        }
        Self {
            entries: map,
            current_desktop,
        }
    }

    /// Discover entries in the standard XDG application directories.
    pub fn discover() -> Self {
        Self::from_entries_for_desktop(desktop_entry::discover(), desktop_entry::current_desktop())
    }

    /// One entry by id.
    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.entries.get(id)
    }

    /// Number of entries in the catalog.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Launchable entries that match the query.
    ///
    /// The query matches the name, the id, and the keywords. Exact and prefix
    /// matches rank before broader matches. Desktop visibility rules are
    /// applied before an entry enters the result list.
    pub fn search(&self, query: &str) -> Vec<&DesktopEntry> {
        let needle = query.trim().to_lowercase();
        let mut matches: Vec<(u8, String, String, &DesktopEntry)> = self
            .entries
            .values()
            .filter(|entry| entry.is_launchable_for_desktop(self.current_desktop.as_deref()))
            .filter_map(|entry| {
                search_rank(entry, &needle).map(|rank| {
                    (
                        rank,
                        entry.name.to_lowercase(),
                        entry.id.to_lowercase(),
                        entry,
                    )
                })
            })
            .collect();
        matches.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| left.1.cmp(&right.1))
                .then_with(|| left.2.cmp(&right.2))
        });
        matches.into_iter().map(|(_, _, _, entry)| entry).collect()
    }

    /// The entry that owns a window class.
    ///
    /// The class is the value that the compositor reports for a window. The
    /// entry matches by StartupWMClass, desktop ID, or an unambiguous executable.
    pub fn entry_for_class(&self, class: &str) -> Option<&DesktopEntry> {
        if class.is_empty() {
            return None;
        }
        let class = class.strip_suffix(".desktop").unwrap_or(class);
        self.entries
            .values()
            .find(|entry| {
                entry
                    .startup_wm_class
                    .as_deref()
                    .is_some_and(|value| value.eq_ignore_ascii_case(class))
            })
            .or_else(|| self.entries.get(class))
            .or_else(|| {
                self.entries
                    .values()
                    .find(|entry| entry.id.eq_ignore_ascii_case(class))
            })
            .or_else(|| {
                let mut matches = self.entries.values().filter(|entry| {
                    desktop_entry::split_exec(&entry.exec)
                        .first()
                        .and_then(|program| std::path::Path::new(program).file_name())
                        .and_then(std::ffi::OsStr::to_str)
                        .is_some_and(|program| {
                            program.eq_ignore_ascii_case(class.rsplit('/').next().unwrap_or(class))
                        })
                });
                let entry = matches.next()?;
                matches.next().is_none().then_some(entry)
            })
    }

    pub fn display_name_for_class(&self, class: &str) -> String {
        if let Some(entry) = self.entry_for_class(class) {
            return entry.name.clone();
        }
        let class = class.strip_suffix(".desktop").unwrap_or(class);
        class
            .rsplit(['/', '.'])
            .next()
            .unwrap_or(class)
            .split(['-', '_'])
            .filter_map(|part| {
                let mut letters = part.chars();
                let first = letters.next()?;
                Some(format!("{}{}", first.to_uppercase(), letters.as_str()))
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn search_rank(entry: &DesktopEntry, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let name = entry.name.to_lowercase();
    if name == needle {
        return Some(0);
    }
    if name.starts_with(needle) {
        return Some(1);
    }
    let id = entry.id.to_lowercase();
    if id == needle {
        return Some(2);
    }
    if id.starts_with(needle) {
        return Some(3);
    }
    if name.contains(needle) {
        return Some(4);
    }
    if id.contains(needle) {
        return Some(5);
    }
    entry.keywords.iter().find_map(|keyword| {
        let keyword = keyword.to_lowercase();
        if keyword == needle {
            Some(6)
        } else if keyword.starts_with(needle) {
            Some(7)
        } else if keyword.contains(needle) {
            Some(8)
        } else {
            None
        }
    })
}

/// Backend that starts one application.
pub trait LaunchBackend: Send + Sync {
    /// Start the entry and return the new process id.
    fn launch(&self, entry: &DesktopEntry, args: &[String]) -> Result<u32>;

    fn reap(&self) {}
}

/// Backend that starts the real process.
#[derive(Debug, Default)]
pub struct ProcessLaunchBackend {
    children: Mutex<Vec<std::process::Child>>,
}

impl LaunchBackend for ProcessLaunchBackend {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn launch(&self, entry: &DesktopEntry, args: &[String]) -> Result<u32> {
        let mut command = desktop_entry::launch(entry, args)?;
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = command.spawn()?;
        let pid = child.id();
        self.children
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(child);
        Ok(pid)
    }

    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn reap(&self) {
        self.children
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }
}

/// Command sent to the launcher worker.
#[derive(Clone, Debug)]
pub enum LauncherCommand {
    /// Start the entry with this id.
    Launch {
        id: String,
        args: Vec<String>,
        request: u64,
    },
}

/// Result of one launcher command.
#[derive(Clone, Debug)]
pub enum LauncherResult {
    /// The catalog finished loading.
    Catalog(AppCatalog),

    /// The entry started.
    Started { id: String, request: u64 },

    /// The entry did not start.
    Failed {
        id: String,
        message: crate::Failure,
        request: u64,
    },
}

const CATALOG_REFRESH: Duration = Duration::from_secs(10);

type DesktopEntryStamp = (u64, u64, u64, Option<SystemTime>);
type CatalogStamp = BTreeMap<PathBuf, DesktopEntryStamp>;

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn catalog_stamp(directories: &[PathBuf]) -> CatalogStamp {
    directories
        .iter()
        .flat_map(|directory| fs::read_dir(directory).ok().into_iter().flatten().flatten())
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "desktop")
        })
        .filter_map(|path| {
            let info = fs::metadata(&path).ok()?;
            info.is_file().then_some((
                path,
                (info.dev(), info.ino(), info.len(), info.modified().ok()),
            ))
        })
        .collect()
}

struct CatalogRefresh {
    directories: Vec<PathBuf>,
    previous: CatalogStamp,
    next: Instant,
}

impl CatalogRefresh {
    fn new(directories: Vec<PathBuf>) -> Self {
        let previous = catalog_stamp(&directories);
        Self {
            directories,
            previous,
            next: Instant::now() + CATALOG_REFRESH,
        }
    }

    fn poll(&mut self) -> Option<AppCatalog> {
        let now = Instant::now();
        if now < self.next {
            return None;
        }
        self.next = now + CATALOG_REFRESH;
        let current = catalog_stamp(&self.directories);
        if current == self.previous {
            return None;
        }
        self.previous = current;
        Some(AppCatalog::discover())
    }
}

/// Serialized launcher worker.
///
/// The worker owns the catalog and starts one entry at a time. The UI thread
/// only sends commands and reads results.
pub struct LauncherWorker {
    pub cmd_tx: Sender<LauncherCommand>,
    pub result_rx: Receiver<LauncherResult>,
}

impl LauncherWorker {
    /// Spawn a worker that discovers the catalog on its own thread. Fails
    /// when the OS refuses the worker thread.
    pub fn spawn() -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LauncherCommand>();
        let (result_tx, result_rx) = mpsc::channel::<LauncherResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::LAUNCHER.into())
            .spawn(move || {
                let refresh = CatalogRefresh::new(desktop_entry::application_dirs());
                let catalog = AppCatalog::discover();
                if result_tx
                    .send(LauncherResult::Catalog(catalog.clone()))
                    .is_err()
                {
                    return;
                }
                run_worker(
                    catalog,
                    Arc::new(ProcessLaunchBackend::default()),
                    cmd_rx,
                    result_tx,
                    Some(refresh),
                );
            })?;
        Ok(Self { cmd_tx, result_rx })
    }

    /// Spawn a worker with an explicit catalog and backend. Fixture tests use
    /// this.
    #[cfg(test)]
    pub fn spawn_with(catalog: AppCatalog, backend: Arc<dyn LaunchBackend>) -> crate::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LauncherCommand>();
        let (result_tx, result_rx) = mpsc::channel::<LauncherResult>();
        std::thread::Builder::new()
            .name(crate::services::thread_name::LAUNCHER.into())
            .spawn(move || {
                let _ = result_tx.send(LauncherResult::Catalog(catalog.clone()));
                run_worker(catalog, backend, cmd_rx, result_tx, None);
            })?;
        Ok(Self { cmd_tx, result_rx })
    }
}

/// Run the launcher loop until the command channel closes.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn run_worker(
    mut catalog: AppCatalog,
    backend: Arc<dyn LaunchBackend>,
    cmd_rx: Receiver<LauncherCommand>,
    result_tx: Sender<LauncherResult>,
    mut refresh: Option<CatalogRefresh>,
) {
    loop {
        backend.reap();
        if let Some(updated) = refresh.as_mut().and_then(CatalogRefresh::poll) {
            catalog = updated;
            if result_tx
                .send(LauncherResult::Catalog(catalog.clone()))
                .is_err()
            {
                break;
            }
        }
        let LauncherCommand::Launch { id, args, request } =
            match cmd_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(command) => command,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            };
        let result = match catalog.get(&id) {
            None => LauncherResult::Failed {
                id: id.clone(),
                request,
                message: crate::Error::custom(format!("unknown desktop entry: {id}")).into(),
            },
            Some(entry) => match backend.launch(entry, &args) {
                Ok(_) => LauncherResult::Started {
                    id: id.clone(),
                    request,
                },
                Err(error) => LauncherResult::Failed {
                    id: id.clone(),
                    request,
                    message: error.into(),
                },
            },
        };
        if result_tx.send(result).is_err() {
            break;
        }
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::sync::PoisonError;

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_app_launcher_catalog_stamp_changes_when_desktop_files_change() -> Result<()> {
        // -- Setup & Fixtures
        let root =
            std::env::temp_dir().join(format!("rshell-catalog-stamp-{}", std::process::id()));
        let path = root.join("new.desktop");
        fs::create_dir_all(&root)?;
        let directories = [root.clone()];
        let initial = catalog_stamp(&directories);

        // -- Exec & Check
        fs::write(&path, "one")?;
        let installed = catalog_stamp(&directories);
        assert_ne!(installed, initial);
        fs::write(&path, "updated")?;
        assert_ne!(catalog_stamp(&directories), installed);
        fs::remove_file(path)?;
        assert_eq!(catalog_stamp(&directories), initial);
        fs::remove_dir(root)?;

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_app_launcher_reap_exited_desktop_process() -> Result<()> {
        // -- Setup & Fixtures
        let backend = ProcessLaunchBackend::default();
        let mut app = entry("test-exit", "Exit", None);
        app.exec = "sh -c \"exit 0\"".into();
        backend.launch(&app, &[])?;

        // -- Exec & Check
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            backend.reap();
            if backend
                .children
                .lock()
                .map_err(|err| err.to_string())?
                .is_empty()
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "child did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_search_matches_name_id_and_keywords() -> Result<()> {
        // -- Setup & Fixtures
        let mut first = entry("firefox", "Firefox", None);
        first.keywords = vec!["web".to_owned()];
        let catalog = AppCatalog::from_entries([
            first,
            entry("code", "Visual Studio Code", None),
            entry("hidden", "Hidden", None),
        ]);

        // -- Exec & Check
        assert_eq!(catalog.search("fire").len(), 1);
        assert_eq!(catalog.search("code").len(), 1);
        assert_eq!(catalog.search("web").len(), 1);
        assert_eq!(catalog.search("").len(), 3);

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_search_ranks_exact_and_prefix_matches_first() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries_for_desktop(
            [
                entry("tools", "Firefox Tools", None),
                entry("firefox", "Firefox", None),
                entry("firefox-nightly", "Firefox Nightly", None),
            ],
            Some("Hyprland".to_owned()),
        );

        // -- Exec
        let ids: Vec<_> = catalog
            .search("fire")
            .into_iter()
            .map(|entry| entry.id.as_str())
            .collect();

        // -- Check
        assert_eq!(ids, vec!["firefox", "firefox-nightly", "tools"]);

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_search_applies_desktop_visibility() -> Result<()> {
        // -- Setup & Fixtures
        let mut gnome_only = entry("gnome-only", "GNOME Only", None);
        gnome_only.only_show_in = vec!["GNOME".to_owned()];
        let mut not_hyprland = entry("not-hyprland", "Not Hyprland", None);
        not_hyprland.not_show_in = vec!["Hyprland".to_owned()];
        let catalog = AppCatalog::from_entries_for_desktop(
            [gnome_only, not_hyprland, entry("shown", "Shown", None)],
            Some("Hyprland".to_owned()),
        );

        // -- Exec
        let ids: Vec<_> = catalog
            .search("")
            .into_iter()
            .map(|entry| entry.id.as_str())
            .collect();

        // -- Check
        assert_eq!(ids, vec!["shown"]);

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_search_never_shows_hidden_entries() -> Result<()> {
        // -- Setup & Fixtures
        let mut hidden = entry("hidden", "Hidden", None);
        hidden.hidden = true;
        let mut quiet = entry("quiet", "Quiet", None);
        quiet.no_display = true;
        let catalog = AppCatalog::from_entries([hidden, quiet, entry("shown", "Shown", None)]);

        // -- Exec
        let names: Vec<_> = catalog
            .search("")
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect();

        // -- Check
        assert_eq!(names, vec!["shown".to_owned()]);

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_search_reads_what_discovery_found_of_try_exec() -> Result<()> {
        // -- Setup & Fixtures
        // What discovery recorded disagrees with the file system, which
        // shows that a search does not ask the file system.
        let mut removed = entry("removed", "Removed", None);
        removed.try_exec = Some("/bin/sh".to_owned());
        removed.try_exec_missing = true;
        let mut installed = entry("installed", "Installed", None);
        installed.try_exec = Some("/definitely/missing/rshell-try-exec".to_owned());
        let catalog = AppCatalog::from_entries([removed, installed]);

        // -- Exec
        let names: Vec<_> = catalog
            .search("")
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect();

        // -- Check
        assert_eq!(names, vec!["installed".to_owned()]);

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_entry_for_class_uses_startup_wm_class() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", Some("firefox"))]);

        // -- Exec & Check
        assert_eq!(
            catalog.entry_for_class("Firefox").map(|e| e.id.clone()),
            Some("firefox".to_owned())
        );
        assert!(catalog.entry_for_class("").is_none());
        assert!(catalog.entry_for_class("other").is_none());

        Ok(())
    }

    #[test]
    fn test_services_app_launcher_display_name_for_class_resolves_ids_and_unambiguous_executables()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut terminal = entry("com.mitchellh.ghostty", "Ghostty", None);
        terminal.exec = "/usr/bin/ghostty --gtk-single-instance=true".to_owned();
        let mut browser = entry("browser", "Browser", None);
        browser.exec = "/usr/bin/helper --browser".to_owned();
        let mut mail = entry("mail", "Mail", None);
        mail.exec = "/usr/bin/helper --mail".to_owned();
        let catalog = AppCatalog::from_entries([terminal, browser, mail]);

        // -- Exec & Check
        assert_eq!(
            catalog.display_name_for_class("com.Mitchellh.ghostty.desktop"),
            "Ghostty"
        );
        assert_eq!(catalog.display_name_for_class("ghostty"), "Ghostty");
        assert_eq!(
            catalog.display_name_for_class("org.example.some-app"),
            "Some App"
        );
        assert!(catalog.entry_for_class("helper").is_none());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_app_launcher_spawn_with_launches_known_entry() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let backend = Arc::new(FakeBackend::default());
        let worker = LauncherWorker::spawn_with(catalog, backend.clone())?;

        // -- Exec
        worker.cmd_tx.send(LauncherCommand::Launch {
            request: 42,
            id: "firefox".to_owned(),
            args: vec!["https://example.com".to_owned()],
        })?;

        // -- Check
        let result = worker.result_rx.recv()?;
        assert!(matches!(result, LauncherResult::Catalog(_)));
        let result = worker.result_rx.recv()?;
        match result {
            LauncherResult::Started { id, request } => {
                assert_eq!(request, 42);
                assert_eq!(id, "firefox");
            }
            other => panic!("unexpected result: {other:?}"),
        }
        let launched = backend.launched.lock().map_err(|err| err.to_string())?;
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].0, "firefox");
        assert_eq!(launched[0].1, vec!["https://example.com".to_owned()]);

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_app_launcher_spawn_with_reports_unknown_entry() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let worker = LauncherWorker::spawn_with(catalog, Arc::new(FakeBackend::default()))?;

        // -- Exec
        worker.cmd_tx.send(LauncherCommand::Launch {
            request: 42,
            id: "missing".to_owned(),
            args: Vec::new(),
        })?;

        // -- Check
        let _ = worker.result_rx.recv()?;
        match worker.result_rx.recv()? {
            LauncherResult::Failed {
                id,
                message,
                request,
            } => {
                assert_eq!(request, 42);
                assert_eq!(id, "missing");
                assert!(message.to_string().contains("unknown desktop entry"));
            }
            other => panic!("unexpected result: {other:?}"),
        }

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_app_launcher_spawn_with_reports_failed_start() -> Result<()> {
        // -- Setup & Fixtures
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let worker = LauncherWorker::spawn_with(catalog, FakeBackend::failing())?;

        // -- Exec
        worker.cmd_tx.send(LauncherCommand::Launch {
            request: 42,
            id: "firefox".to_owned(),
            args: Vec::new(),
        })?;

        // -- Check
        let _ = worker.result_rx.recv()?;
        match worker.result_rx.recv()? {
            LauncherResult::Failed {
                id,
                message,
                request,
            } => {
                assert_eq!(request, 42);
                assert_eq!(id, "firefox");
                assert_eq!(message.to_string(), "spawn failed");
            }
            other => panic!("unexpected result: {other:?}"),
        }

        Ok(())
    }

    // -- Test Support

    fn entry(id: &str, name: &str, class: Option<&str>) -> DesktopEntry {
        DesktopEntry {
            id: id.to_owned(),
            name: name.to_owned(),
            exec: format!("/usr/bin/{id}"),
            icon: None,
            icon_path: None,
            desktop_file: None,
            terminal: false,
            no_display: false,
            hidden: false,
            startup_wm_class: class.map(str::to_owned),
            keywords: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            try_exec: None,
            try_exec_missing: false,
        }
    }

    #[derive(Default)]
    struct FakeBackend {
        launched: Mutex<Vec<(String, Vec<String>)>>,
        fail: bool,
    }

    impl FakeBackend {
        fn failing() -> Arc<Self> {
            Arc::new(Self {
                launched: Mutex::new(Vec::new()),
                fail: true,
            })
        }
    }

    impl LaunchBackend for FakeBackend {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
        fn launch(&self, entry: &DesktopEntry, args: &[String]) -> crate::Result<u32> {
            self.launched
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((entry.id.clone(), args.to_vec()));
            if self.fail {
                Err("spawn failed".into())
            } else {
                Ok(4242)
            }
        }
    }
}

// endregion: --- Tests
