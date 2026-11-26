//! Desktop-entry catalog and application launch service.
//!
//! The catalog owns the XDG desktop entries that the shell can launch. The
//! launch backend starts one entry. The worker serializes launches so the UI
//! thread never waits for a process start.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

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

    /// Every catalog entry, ordered by id.
    pub fn entries(&self) -> impl Iterator<Item = &DesktopEntry> {
        self.entries.values()
    }

    /// One entry by id.
    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.entries.get(id)
    }

    /// Number of entries in the catalog.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the catalog holds no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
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
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut letters = part.chars();
                let first = letters.next().expect("nonempty part");
                format!("{}{}", first.to_uppercase(), letters.as_str())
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
    fn launch(&self, entry: &DesktopEntry, args: &[String]) -> Result<u32, String>;
}

/// Backend that starts the real process.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcessLaunchBackend;

impl LaunchBackend for ProcessLaunchBackend {
    fn launch(&self, entry: &DesktopEntry, args: &[String]) -> Result<u32, String> {
        let mut command = desktop_entry::launch(entry, args)?;
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = command.spawn().map_err(|error| error.to_string())?;
        Ok(child.id())
    }
}

/// Command sent to the launcher worker.
#[derive(Clone, Debug)]
pub enum LauncherCommand {
    /// Start the entry with this id.
    Launch { id: String, args: Vec<String> },
}

/// Result of one launcher command.
#[derive(Clone, Debug)]
pub enum LauncherResult {
    /// The catalog finished loading.
    Catalog(AppCatalog),
    /// The entry started.
    Started { id: String, pid: u32 },
    /// The entry did not start.
    Failed { id: String, message: String },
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
    /// Spawn a worker that discovers the catalog on its own thread.
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LauncherCommand>();
        let (result_tx, result_rx) = mpsc::channel::<LauncherResult>();
        std::thread::spawn(move || {
            let catalog = AppCatalog::discover();
            if result_tx
                .send(LauncherResult::Catalog(catalog.clone()))
                .is_err()
            {
                return;
            }
            run_worker(catalog, Arc::new(ProcessLaunchBackend), cmd_rx, result_tx);
        });
        Self { cmd_tx, result_rx }
    }

    /// Spawn a worker with an explicit catalog and backend. Fixture tests use
    /// this.
    pub fn spawn_with(catalog: AppCatalog, backend: Arc<dyn LaunchBackend>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<LauncherCommand>();
        let (result_tx, result_rx) = mpsc::channel::<LauncherResult>();
        std::thread::spawn(move || {
            let _ = result_tx.send(LauncherResult::Catalog(catalog.clone()));
            run_worker(catalog, backend, cmd_rx, result_tx);
        });
        Self { cmd_tx, result_rx }
    }
}

/// Run the launcher loop until the command channel closes.
fn run_worker(
    catalog: AppCatalog,
    backend: Arc<dyn LaunchBackend>,
    cmd_rx: Receiver<LauncherCommand>,
    result_tx: Sender<LauncherResult>,
) {
    while let Ok(command) = cmd_rx.recv() {
        let LauncherCommand::Launch { id, args } = command;
        let result = match catalog.get(&id) {
            None => LauncherResult::Failed {
                id: id.clone(),
                message: format!("unknown desktop entry: {id}"),
            },
            Some(entry) => match backend.launch(entry, &args) {
                Ok(pid) => LauncherResult::Started {
                    id: id.clone(),
                    pid,
                },
                Err(message) => LauncherResult::Failed {
                    id: id.clone(),
                    message,
                },
            },
        };
        if result_tx.send(result).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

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
            categories: Vec::new(),
            startup_wm_class: class.map(str::to_owned),
            keywords: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            try_exec: None,
        }
    }

    struct FakeBackend {
        launched: Mutex<Vec<(String, Vec<String>)>>,
        fail: bool,
    }

    impl FakeBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                launched: Mutex::new(Vec::new()),
                fail: false,
            })
        }

        fn failing() -> Arc<Self> {
            Arc::new(Self {
                launched: Mutex::new(Vec::new()),
                fail: true,
            })
        }
    }

    impl LaunchBackend for FakeBackend {
        fn launch(&self, entry: &DesktopEntry, args: &[String]) -> Result<u32, String> {
            self.launched
                .lock()
                .unwrap()
                .push((entry.id.clone(), args.to_vec()));
            if self.fail {
                Err("spawn failed".to_owned())
            } else {
                Ok(4242)
            }
        }
    }

    #[test]
    fn search_matches_name_id_and_keywords() {
        let mut first = entry("firefox", "Firefox", None);
        first.keywords = vec!["web".to_owned()];
        let catalog = AppCatalog::from_entries([
            first,
            entry("code", "Visual Studio Code", None),
            entry("hidden", "Hidden", None),
        ]);
        assert_eq!(catalog.search("fire").len(), 1);
        assert_eq!(catalog.search("code").len(), 1);
        assert_eq!(catalog.search("web").len(), 1);
        assert_eq!(catalog.search("").len(), 3);
    }

    #[test]
    fn search_ranks_exact_and_prefix_matches_first() {
        let catalog = AppCatalog::from_entries_for_desktop(
            [
                entry("tools", "Firefox Tools", None),
                entry("firefox", "Firefox", None),
                entry("firefox-nightly", "Firefox Nightly", None),
            ],
            Some("Hyprland".to_owned()),
        );
        let ids: Vec<_> = catalog
            .search("fire")
            .into_iter()
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(ids, vec!["firefox", "firefox-nightly", "tools"]);
    }

    #[test]
    fn desktop_visibility_is_applied_to_catalog_search() {
        let mut gnome_only = entry("gnome-only", "GNOME Only", None);
        gnome_only.only_show_in = vec!["GNOME".to_owned()];
        let mut not_hyprland = entry("not-hyprland", "Not Hyprland", None);
        not_hyprland.not_show_in = vec!["Hyprland".to_owned()];
        let catalog = AppCatalog::from_entries_for_desktop(
            [gnome_only, not_hyprland, entry("shown", "Shown", None)],
            Some("Hyprland".to_owned()),
        );
        let ids: Vec<_> = catalog
            .search("")
            .into_iter()
            .map(|entry| entry.id.as_str())
            .collect();
        assert_eq!(ids, vec!["shown"]);
    }

    #[test]
    fn hidden_entries_never_appear_in_search() {
        let mut hidden = entry("hidden", "Hidden", None);
        hidden.hidden = true;
        let mut quiet = entry("quiet", "Quiet", None);
        quiet.no_display = true;
        let catalog = AppCatalog::from_entries([hidden, quiet, entry("shown", "Shown", None)]);
        let names: Vec<_> = catalog
            .search("")
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect();
        assert_eq!(names, vec!["shown".to_owned()]);
    }

    #[test]
    fn entry_for_class_uses_startup_wm_class() {
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", Some("firefox"))]);
        assert_eq!(
            catalog.entry_for_class("Firefox").map(|e| e.id.clone()),
            Some("firefox".to_owned())
        );
        assert!(catalog.entry_for_class("").is_none());
        assert!(catalog.entry_for_class("other").is_none());
    }

    #[test]
    fn display_name_resolves_desktop_ids_and_unambiguous_executables() {
        let mut terminal = entry("com.mitchellh.ghostty", "Ghostty", None);
        terminal.exec = "/usr/bin/ghostty --gtk-single-instance=true".to_owned();
        let mut browser = entry("browser", "Browser", None);
        browser.exec = "/usr/bin/helper --browser".to_owned();
        let mut mail = entry("mail", "Mail", None);
        mail.exec = "/usr/bin/helper --mail".to_owned();
        let catalog = AppCatalog::from_entries([terminal, browser, mail]);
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
    }

    #[test]
    fn worker_launches_a_known_entry() {
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let backend = FakeBackend::new();
        let worker = LauncherWorker::spawn_with(catalog, backend.clone());
        worker
            .cmd_tx
            .send(LauncherCommand::Launch {
                id: "firefox".to_owned(),
                args: vec!["https://example.com".to_owned()],
            })
            .expect("send command");
        let result = worker.result_rx.recv().expect("catalog result");
        assert!(matches!(result, LauncherResult::Catalog(_)));
        let result = worker.result_rx.recv().expect("launch result");
        match result {
            LauncherResult::Started { id, pid } => {
                assert_eq!(id, "firefox");
                assert_eq!(pid, 4242);
            }
            other => panic!("unexpected result: {other:?}"),
        }
        let launched = backend.launched.lock().unwrap();
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].0, "firefox");
        assert_eq!(launched[0].1, vec!["https://example.com".to_owned()]);
    }

    #[test]
    fn worker_reports_an_unknown_entry() {
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let worker = LauncherWorker::spawn_with(catalog, FakeBackend::new());
        worker
            .cmd_tx
            .send(LauncherCommand::Launch {
                id: "missing".to_owned(),
                args: Vec::new(),
            })
            .expect("send command");
        let _ = worker.result_rx.recv().expect("catalog result");
        match worker.result_rx.recv().expect("launch result") {
            LauncherResult::Failed { id, message } => {
                assert_eq!(id, "missing");
                assert!(message.contains("unknown desktop entry"));
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn worker_reports_a_failed_start() {
        let catalog = AppCatalog::from_entries([entry("firefox", "Firefox", None)]);
        let worker = LauncherWorker::spawn_with(catalog, FakeBackend::failing());
        worker
            .cmd_tx
            .send(LauncherCommand::Launch {
                id: "firefox".to_owned(),
                args: Vec::new(),
            })
            .expect("send command");
        let _ = worker.result_rx.recv().expect("catalog result");
        match worker.result_rx.recv().expect("launch result") {
            LauncherResult::Failed { id, message } => {
                assert_eq!(id, "firefox");
                assert_eq!(message, "spawn failed");
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
