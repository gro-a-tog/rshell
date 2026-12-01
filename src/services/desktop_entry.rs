//! XDG desktop entry discovery and launch.
//!
//! The parser keeps the fields that affect launcher visibility and process
//! startup. Discovery and icon lookup run off the UI thread through the
//! launcher worker.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;

/// One parsed desktop entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopEntry {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,

    /// The resolved icon file, when the icon theme contains one.
    pub icon_path: Option<PathBuf>,

    /// The desktop file that owns this entry.
    pub desktop_file: Option<PathBuf>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,

    /// The window class that the entry owns.
    pub startup_wm_class: Option<String>,

    /// Search keywords for the launcher.
    pub keywords: Vec<String>,

    /// Desktop environments that may show this entry.
    pub only_show_in: Vec<String>,

    /// Desktop environments that must not show this entry.
    pub not_show_in: Vec<String>,

    /// An executable that must exist before the entry can be shown.
    pub try_exec: Option<String>,

    /// Whether the `TryExec` program was missing when the entry was
    /// discovered. Discovery asks the file system once, on the launcher
    /// worker, so that showing and searching entries never asks it.
    pub try_exec_missing: bool,
}

impl DesktopEntry {
    /// Whether the entry should appear when the current desktop is unknown.
    #[cfg(test)]
    pub fn is_launchable(&self) -> bool {
        self.is_launchable_for_desktop(None)
    }

    /// Whether the entry should appear for the current desktop environment.
    ///
    /// `XDG_CURRENT_DESKTOP` can contain several colon-separated names. The
    /// comparison is case-insensitive. An entry with `OnlyShowIn` stays hidden
    /// when the current desktop cannot be established.
    pub fn is_launchable_for_desktop(&self, current_desktop: Option<&str>) -> bool {
        if self.no_display
            || self.hidden
            || self.name.is_empty()
            || self.exec.is_empty()
            || self.try_exec_missing
        {
            return false;
        }

        let current = desktop_names(current_desktop);
        if self
            .not_show_in
            .iter()
            .any(|name| desktop_name_matches(name, &current))
        {
            return false;
        }
        if !self.only_show_in.is_empty()
            && !self
                .only_show_in
                .iter()
                .any(|name| desktop_name_matches(name, &current))
        {
            return false;
        }
        true
    }
}

/// Return the current desktop environment names from the XDG environment.
pub fn current_desktop() -> Option<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// Directories searched for desktop entries.
pub fn application_dirs() -> Vec<PathBuf> {
    data_dirs()
        .into_iter()
        .map(|dir| dir.join("applications"))
        .collect()
}

/// XDG data roots in lookup order.
pub fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            home.join(".local/share")
        });
    push_unique(&mut dirs, data_home);

    if let Some(value) = std::env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty()) {
        for dir in std::env::split_paths(&value) {
            if !dir.as_os_str().is_empty() {
                push_unique(&mut dirs, dir);
            }
        }
    } else {
        push_unique(&mut dirs, PathBuf::from("/usr/local/share"));
        push_unique(&mut dirs, PathBuf::from("/usr/share"));
    }
    dirs
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

/// Parse one desktop file body.
pub fn parse_desktop_file(id: &str, body: &str) -> Option<DesktopEntry> {
    let mut in_entry = false;
    let mut name = String::new();
    let mut exec = String::new();
    let mut icon = None;
    let mut terminal = false;
    let mut no_display = false;
    let mut hidden = false;
    let mut startup_wm_class = None;
    let mut keywords = Vec::new();
    let mut only_show_in = Vec::new();
    let mut not_show_in = Vec::new();
    let mut try_exec = None;
    let mut type_ok = false;

    for line in body.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Type" => type_ok = value.trim() == "Application",
            "Name" => name = value.trim().to_owned(),
            "Exec" => exec = value.trim().to_owned(),
            "Icon" => icon = non_empty(value.trim()),
            "Terminal" => terminal = desktop_bool(value.trim()),
            "NoDisplay" => no_display = desktop_bool(value.trim()),
            "Hidden" => hidden = desktop_bool(value.trim()),
            "TryExec" => try_exec = non_empty(value.trim()),
            "StartupWMClass" => startup_wm_class = non_empty(value.trim()),
            "Keywords" => keywords = desktop_list(value.trim()),
            "OnlyShowIn" => only_show_in = desktop_list(value.trim()),
            "NotShowIn" => not_show_in = desktop_list(value.trim()),
            _ => {}
        }
    }

    if !type_ok {
        return None;
    }
    Some(DesktopEntry {
        id: id.to_owned(),
        name,
        exec,
        icon,
        icon_path: None,
        desktop_file: None,
        terminal,
        no_display,
        hidden,
        startup_wm_class,
        keywords,
        only_show_in,
        not_show_in,
        try_exec,
        try_exec_missing: false,
    })
}

fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn desktop_bool(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("true")
}

fn desktop_list(value: &str) -> Vec<String> {
    value
        .trim()
        .split(';')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn desktop_names(current_desktop: Option<&str>) -> Vec<String> {
    current_desktop
        .unwrap_or_default()
        .split(':')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn desktop_name_matches(expected: &str, current: &[String]) -> bool {
    current
        .iter()
        .any(|name| name.eq_ignore_ascii_case(expected.trim()))
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn try_exec_exists(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return true;
    };
    let path = Path::new(value);
    if path.is_absolute() || path.components().count() > 1 {
        return path.is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(value).is_file()))
}

/// Discover desktop entries from the standard directories.
///
/// User entries keep precedence over system entries with the same desktop ID.
pub fn discover() -> Vec<DesktopEntry> {
    let preferred_theme = std::env::var("XDG_ICON_THEME").ok();
    let icon_resolver = IconResolver::new(data_dirs(), preferred_theme.as_deref());
    discover_in(application_dirs(), &icon_resolver)
}

/// Discover the desktop entries in `application_dirs`, where an earlier
/// directory keeps precedence over a later one.
///
/// This is where each entry's `TryExec` program is looked for, so that
/// `DesktopEntry::is_launchable_for_desktop` reads the answer instead of the
/// file system.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn discover_in(application_dirs: Vec<PathBuf>, icon_resolver: &IconResolver) -> Vec<DesktopEntry> {
    let mut found = BTreeMap::new();
    let mut icon_cache: BTreeMap<String, Option<PathBuf>> = BTreeMap::new();
    for dir in application_dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for file in entries.flatten() {
            let path = file.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let id = id.to_owned();
            if found.contains_key(&id) {
                continue;
            }
            let Ok(body) = fs::read_to_string(&path) else {
                continue;
            };
            let Some(mut entry) = parse_desktop_file(&id, &body) else {
                continue;
            };
            for icon in entry.icon.iter().chain(std::iter::once(&entry.id)) {
                let resolved = match icon_cache.get(icon) {
                    Some(path) => path.clone(),
                    None => {
                        let path = icon_resolver.resolve(icon);
                        icon_cache.insert(icon.clone(), path.clone());
                        path
                    }
                };
                if resolved.is_some() {
                    entry.icon_path = resolved;
                    break;
                }
            }
            entry.try_exec_missing = !try_exec_exists(entry.try_exec.as_deref());
            entry.desktop_file = Some(path);
            found.entry(id).or_insert(entry);
        }
    }
    found.into_values().collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ExecToken {
    Literal(String),
    Field(char),
}

/// Split an Exec line into arguments without expanding field codes.
///
/// Double quotes group whitespace. A backslash escapes the next character
/// outside quotes. Inside double quotes, a backslash only escapes `"`, `` ` ``,
/// `$`, and `\`, as required by the desktop entry specification.
fn parse_exec(exec: &str) -> Vec<ExecToken> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();

    while let Some(ch) = chars.next() {
        if quoted {
            match ch {
                '"' => quoted = false,
                '\\' => {
                    if let Some(next) = chars.peek()
                        && matches!(next, '"' | '`' | '$' | '\\')
                    {
                        current.push(*next);
                        chars.next();
                    } else {
                        current.push('\\');
                    }
                }
                _ => current.push(ch),
            }
            continue;
        }

        match ch {
            '"' => {
                quoted = true;
                started = true;
            }
            '\\' => {
                started = true;
                if let Some(next) = chars.next() {
                    current.push(next);
                } else {
                    current.push('\\');
                }
            }
            '%' if !started => {
                if chars.peek() == Some(&'%') {
                    chars.next();
                    current.push('%');
                    started = true;
                } else if let Some(code) = chars.next_if(char::is_ascii_alphabetic) {
                    tokens.push(ExecToken::Field(code));
                } else {
                    current.push('%');
                    started = true;
                }
            }
            ch if ch.is_whitespace() => {
                if started {
                    tokens.push(ExecToken::Literal(std::mem::take(&mut current)));
                    started = false;
                }
            }
            _ => {
                current.push(ch);
                started = true;
            }
        }
    }

    if started {
        tokens.push(ExecToken::Literal(current));
    }
    tokens
}

/// Split an Exec line into its unexpanded arguments.
pub fn split_exec(exec: &str) -> Vec<String> {
    parse_exec(exec)
        .into_iter()
        .map(|token| match token {
            ExecToken::Literal(value) => value,
            ExecToken::Field(code) => format!("%{code}"),
        })
        .collect()
}

/// Replace field codes in an Exec line with the given arguments.
#[cfg(test)]
pub fn build_exec(exec: &str, args: &[String]) -> String {
    expand_exec(parse_exec(exec), args, None).join(" ")
}

fn expand_exec(
    tokens: Vec<ExecToken>,
    args: &[String],
    entry: Option<&DesktopEntry>,
) -> Vec<String> {
    let mut expanded = Vec::new();
    let mut next_arg = 0;

    for token in tokens {
        match token {
            ExecToken::Literal(value) => expanded.push(value),
            ExecToken::Field(code) => match code {
                'f' | 'u' => {
                    if let Some(arg) = args.get(next_arg) {
                        expanded.push(arg.clone());
                        next_arg += 1;
                    }
                }
                'F' | 'U' => {
                    for arg in &args[next_arg..] {
                        expanded.push(arg.clone());
                    }
                    next_arg = args.len();
                }
                'i' => {
                    if let Some(icon) = entry.and_then(|entry| entry.icon.as_ref()) {
                        expanded.push("--icon".to_owned());
                        expanded.push(icon.clone());
                    }
                }
                'c' => {
                    if let Some(name) = entry.map(|entry| entry.name.as_str()) {
                        expanded.push(name.to_owned());
                    }
                }
                'k' => {
                    if let Some(path) = entry.and_then(|entry| entry.desktop_file.as_ref()) {
                        expanded.push(path.to_string_lossy().into_owned());
                    }
                }
                _ => {}
            },
        }
    }
    expanded
}

/// Launch a desktop entry. Returns the spawned command on success.
pub fn launch(entry: &DesktopEntry, args: &[String]) -> Result<std::process::Command> {
    let parts = expand_exec(parse_exec(&entry.exec), args, Some(entry));
    let Some((program, rest)) = parts.split_first() else {
        return Err("empty exec".into());
    };

    if entry.terminal {
        let (terminal, terminal_args) = terminal_invocation()?;
        let separator = terminal_separator_for(&terminal)
            .ok_or_else(|| format!("terminal does not support command execution: {terminal:?}"))?;
        let mut command = Command::new(terminal);
        command.args(terminal_args);
        command.arg(separator);
        command.arg(program);
        command.args(rest);
        Ok(command)
    } else {
        let mut command = Command::new(program);
        command.args(rest);
        Ok(command)
    }
}

/// Supported terminals in fallback order, each with the flag before the command.
const TERMINALS: [(&str, &str); 9] = [
    ("foot", "-e"),
    ("footclient", "-e"),
    ("kitty", "--"),
    ("alacritty", "-e"),
    ("wezterm", "--"),
    ("ghostty", "--"),
    ("gnome-terminal", "--"),
    ("konsole", "-e"),
    ("x-terminal-emulator", "-e"),
];

fn terminal_invocation() -> Result<(PathBuf, Vec<String>)> {
    if let Some(configured) = std::env::var_os("RSHELL_TERMINAL")
        .or_else(|| std::env::var_os("TERMINAL"))
        .and_then(|value| value.into_string().ok())
    {
        let mut parts = split_exec(&configured);
        if parts.is_empty() {
            return Err("terminal command is empty".into());
        }
        let program = parts.remove(0);
        let path = find_executable(&program)
            .ok_or_else(|| format!("terminal executable was not found: {program}"))?;
        terminal_separator_for(&path)
            .ok_or_else(|| format!("terminal does not support command execution: {program}"))?;
        return Ok((path, parts));
    }

    for (candidate, _) in TERMINALS {
        if let Some(path) = find_executable(candidate) {
            return Ok((path, Vec::new()));
        }
    }
    Err("desktop entry requires a terminal, but no supported terminal was found".into())
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn find_executable(program: &str) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
    })
}

fn terminal_separator_for(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy();
    TERMINALS
        .into_iter()
        .find_map(|(terminal, separator)| (terminal == name).then_some(separator))
}

/// Resolve a desktop entry icon path.
pub fn icon_path(icon: &str) -> Option<PathBuf> {
    let preferred_theme = std::env::var("XDG_ICON_THEME").ok();
    IconResolver::new(data_dirs(), preferred_theme.as_deref()).resolve(icon)
}

struct IconResolver {
    data_dirs: Vec<PathBuf>,
    themes: Vec<String>,
}

impl IconResolver {
    fn new(data_dirs: Vec<PathBuf>, preferred_theme: Option<&str>) -> Self {
        let themes = icon_theme_names(&data_dirs, preferred_theme);
        Self { data_dirs, themes }
    }

    /// The file of the icon named `icon`, or the file at that path.
    ///
    /// Icon themes also hold XPM files. The shell cannot draw those, so an
    /// XPM file is never the answer, and a PNG or SVG file further down the
    /// search is found instead.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn resolve(&self, icon: &str) -> Option<PathBuf> {
        let icon = icon.trim();
        if icon.is_empty() {
            return None;
        }

        let direct = Path::new(icon);
        let extension = direct.extension().and_then(|ext| ext.to_str());
        if extension == Some("xpm") {
            return None;
        }
        if direct.is_absolute() {
            return direct.is_file().then(|| direct.to_path_buf());
        }
        if direct.components().count() > 1 {
            return None;
        }

        let extensions = if matches!(extension, Some("png" | "svg")) {
            vec![String::new()]
        } else {
            vec!["png".to_owned(), "svg".to_owned()]
        };

        for theme in &self.themes {
            for root in &self.data_dirs {
                for size in [
                    "48x48",
                    "32x32",
                    "24x24",
                    "22x22",
                    "16x16",
                    "scalable",
                    "64x64",
                    "128x128",
                    "256x256",
                    "512x512",
                    "192x192",
                    "96x96",
                    "1024x1024",
                    "48x48@2",
                    "32x32@2",
                    "scalable@2",
                ] {
                    for extension in &extensions {
                        let file_name = if extension.is_empty() {
                            icon.to_owned()
                        } else {
                            format!("{icon}.{extension}")
                        };
                        let folder = root.join("icons").join(theme).join(size);
                        for context in ["apps", "status", "panel", "actions"] {
                            let candidate = folder.join(context).join(&file_name);
                            if candidate.is_file() {
                                return Some(candidate);
                            }
                        }
                    }
                }
            }
        }

        for root in &self.data_dirs {
            for extension in &extensions {
                let file_name = if extension.is_empty() {
                    icon.to_owned()
                } else {
                    format!("{icon}.{extension}")
                };
                let candidate = root.join("pixmaps").join(file_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

#[cfg(test)]
fn resolve_icon_path_in(
    icon: &str,
    data_dirs: &[PathBuf],
    preferred_theme: Option<&str>,
) -> Option<PathBuf> {
    IconResolver::new(data_dirs.to_vec(), preferred_theme).resolve(icon)
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
fn icon_theme_names(data_dirs: &[PathBuf], preferred_theme: Option<&str>) -> Vec<String> {
    let mut names = Vec::new();
    if let Some(theme) = preferred_theme
        .map(str::trim)
        .filter(|theme| !theme.is_empty())
    {
        names.push(theme.to_owned());
    }
    if !names.iter().any(|name| name == "hicolor") {
        names.push("hicolor".to_owned());
    }

    let mut discovered = BTreeSet::new();
    for root in data_dirs {
        let Ok(entries) = fs::read_dir(root.join("icons")) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir())
                && let Some(name) = entry.file_name().to_str()
            {
                discovered.insert(name.to_owned());
            }
        }
    }
    for name in discovered {
        if !names.iter().any(|existing| existing == &name) {
            names.push(name);
        }
    }
    names
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_services_desktop_entry_parse_desktop_file_application_entry() -> Result<()> {
        // -- Exec
        let entry = sample_entry()?;

        // -- Check
        assert_eq!(entry.name, "Firefox");
        assert_eq!(entry.exec, "firefox %u");
        assert_eq!(entry.icon.as_deref(), Some("firefox"));
        assert!(!entry.terminal);
        assert!(entry.is_launchable());

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_parse_desktop_file_rejects_non_application_entries() -> Result<()>
    {
        // -- Setup & Fixtures
        let body = "[Desktop Entry]\nType=Link\nName=Link\nURL=http://example.com\n";

        // -- Exec & Check
        assert!(parse_desktop_file("link", body).is_none());

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_is_launchable_hidden_and_no_display_are_not_launchable()
    -> Result<()> {
        // -- Exec & Check
        let body = "[Desktop Entry]\nType=Application\nName=Hidden\nExec=hidden\nHidden=true\n";
        let entry = parse_desktop_file("hidden", body).ok_or("Should parse the hidden entry")?;
        assert!(!entry.is_launchable());

        let body = "[Desktop Entry]\nType=Application\nName=Quiet\nExec=quiet\nNoDisplay=true\n";
        let entry = parse_desktop_file("quiet", body).ok_or("Should parse the quiet entry")?;
        assert!(!entry.is_launchable());

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_is_launchable_for_desktop_enforces_visibility_rules()
    -> Result<()> {
        // -- Exec & Check
        let body = "[Desktop Entry]\nType=Application\nName=Only GNOME\nExec=only\nOnlyShowIn=GNOME;KDE;\n";
        let entry = parse_desktop_file("only", body).ok_or("Should parse the only entry")?;
        assert!(entry.is_launchable_for_desktop(Some("GNOME")));
        assert!(entry.is_launchable_for_desktop(Some("gnome")));
        assert!(!entry.is_launchable_for_desktop(Some("Hyprland")));
        assert!(!entry.is_launchable_for_desktop(None));

        let body =
            "[Desktop Entry]\nType=Application\nName=Not GNOME\nExec=not\nNotShowIn=GNOME;\n";
        let entry = parse_desktop_file("not", body).ok_or("Should parse the not entry")?;
        assert!(!entry.is_launchable_for_desktop(Some("ubuntu:GNOME")));
        assert!(entry.is_launchable_for_desktop(Some("Hyprland")));

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_is_launchable_for_desktop_missing_try_exec_hides_entry()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut entry = sample_entry()?;

        // -- Exec & Check
        entry.try_exec = Some("/definitely/missing/rshell-try-exec".to_owned());
        entry.try_exec_missing = true;
        assert!(!entry.is_launchable_for_desktop(Some("GNOME")));

        entry.try_exec = Some("/bin/sh".to_owned());
        entry.try_exec_missing = false;
        assert!(entry.is_launchable_for_desktop(Some("GNOME")));

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_is_launchable_for_desktop_reads_what_discovery_found()
    -> Result<()> {
        // -- Setup & Fixtures
        // What discovery recorded disagrees with the file system, which
        // shows that the file system is not asked again.
        let mut entry = sample_entry()?;

        // -- Exec & Check
        entry.try_exec = Some("/definitely/missing/rshell-try-exec".to_owned());
        entry.try_exec_missing = false;
        assert!(entry.is_launchable_for_desktop(Some("GNOME")));

        entry.try_exec = Some("/bin/sh".to_owned());
        entry.try_exec_missing = true;
        assert!(!entry.is_launchable_for_desktop(Some("GNOME")));

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_desktop_entry_discover_in_looks_for_each_try_exec_program() -> Result<()> {
        // -- Setup & Fixtures
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rshell-try-exec-test-{}-{unique}",
            std::process::id()
        ));
        let applications = root.join("applications");
        fs::create_dir_all(&applications)?;
        let desktop_file = |id: &str, try_exec: &str| {
            fs::write(
                applications.join(format!("{id}.desktop")),
                format!("[Desktop Entry]\nType=Application\nName={id}\nExec={id}\n{try_exec}"),
            )
        };
        desktop_file("plain", "")?;
        desktop_file("installed", "TryExec=/bin/sh\n")?;
        desktop_file("removed", "TryExec=/definitely/missing/rshell-try-exec\n")?;
        let icon_resolver = IconResolver::new(vec![root.clone()], None);

        // -- Exec
        let entries = discover_in(vec![applications], &icon_resolver);
        fs::remove_dir_all(&root)?;

        // -- Check
        let found: Vec<_> = entries
            .iter()
            .map(|entry| {
                (
                    entry.id.as_str(),
                    entry.try_exec_missing,
                    entry.is_launchable(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("installed", false, true),
                ("plain", false, true),
                ("removed", true, false),
            ]
        );

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_build_exec_replaces_field_codes() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            build_exec("app %u", &["https://example.com".to_owned()]),
            "app https://example.com"
        );
        assert_eq!(build_exec("app %U", &[]), "app");
        assert_eq!(
            build_exec("app %f", &["file.txt".to_owned()]),
            "app file.txt"
        );
        assert_eq!(build_exec("app %%", &[]), "app %");

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_split_exec_splits_quoted_arguments() -> Result<()> {
        // -- Exec
        let parts = split_exec("app \"one two\" three");

        // -- Check
        assert_eq!(parts, vec!["app", "one two", "three"]);

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_launch_keeps_quoted_argument_together() -> Result<()> {
        // -- Setup & Fixtures
        let mut entry = sample_entry()?;
        entry.exec = "app \"one two\"".to_owned();

        // -- Exec
        let command = launch(&entry, &[])?;

        // -- Check
        let args = command.get_args().collect::<Vec<_>>();
        assert_eq!(args, vec![std::ffi::OsStr::new("one two")]);

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_launch_expands_entry_field_codes() -> Result<()> {
        // -- Setup & Fixtures
        let mut entry = sample_entry()?;
        entry.exec = "app %i %c %k".to_owned();
        entry.desktop_file = Some(PathBuf::from("/tmp/example.desktop"));

        // -- Exec
        let command = launch(&entry, &[])?;

        // -- Check
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "--icon".to_owned(),
                "firefox".to_owned(),
                "Firefox".to_owned(),
                "/tmp/example.desktop".to_owned(),
            ]
        );

        Ok(())
    }

    #[test]
    fn test_services_desktop_entry_launch_reports_empty_exec() -> Result<()> {
        // -- Setup & Fixtures
        let entry = DesktopEntry {
            id: "empty".to_owned(),
            name: "Empty".to_owned(),
            exec: String::new(),
            icon: None,
            icon_path: None,
            desktop_file: None,
            terminal: false,
            no_display: false,
            hidden: false,
            startup_wm_class: None,
            keywords: Vec::new(),
            only_show_in: Vec::new(),
            not_show_in: Vec::new(),
            try_exec: None,
            try_exec_missing: false,
        };

        // -- Exec & Check
        assert!(launch(&entry, &[]).is_err());

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_desktop_entry_resolve_icon_path_in_uses_xdg_theme_directories() -> Result<()> {
        // -- Setup & Fixtures
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root =
            std::env::temp_dir().join(format!("rshell-icon-test-{}-{unique}", std::process::id()));
        let icon_dir = root.join("icons/hicolor/48x48/apps");
        fs::create_dir_all(&icon_dir)?;
        let icon = icon_dir.join("org.example.App.png");
        fs::write(&icon, b"fixture")?;

        // -- Exec
        let resolved = resolve_icon_path_in("org.example.App", std::slice::from_ref(&root), None);
        fs::remove_dir_all(&root)?;

        // -- Check
        assert_eq!(resolved, Some(icon));

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 11")]
    fn test_services_desktop_entry_resolve_icon_path_in_leaves_out_xpm_files() -> Result<()> {
        // -- Setup & Fixtures
        let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let root =
            std::env::temp_dir().join(format!("rshell-xpm-test-{}-{unique}", std::process::id()));
        let roots = std::slice::from_ref(&root);
        let write = |path: &str| -> Result<PathBuf> {
            let path = root.join(path);
            fs::create_dir_all(path.parent().ok_or("Should have a parent")?)?;
            fs::write(&path, b"fixture")?;
            Ok(path)
        };
        // An XPM file in the first size folder searched, and an SVG after it.
        write("icons/hicolor/48x48/apps/both.xpm")?;
        let svg = write("icons/hicolor/scalable/apps/both.svg")?;
        let only_xpm = write("pixmaps/old.xpm")?;

        // -- Exec
        let both = resolve_icon_path_in("both", roots, None);
        let old = resolve_icon_path_in("old", roots, None);
        let named = resolve_icon_path_in("old.xpm", roots, None);
        let absolute = resolve_icon_path_in(&only_xpm.to_string_lossy(), roots, None);
        fs::remove_dir_all(&root)?;

        // -- Check
        // The shell cannot draw XPM, so such a file is no icon.
        assert_eq!(both, Some(svg));
        assert_eq!([old, named, absolute], [None, None, None]);

        Ok(())
    }

    // -- Test Support

    const SAMPLE: &str = "\
[Desktop Entry]
Type=Application
Name=Firefox
Exec=firefox %u
Icon=firefox
Categories=Network;WebBrowser;
Terminal=false
";

    fn sample_entry() -> Result<DesktopEntry> {
        Ok(parse_desktop_file("firefox", SAMPLE).ok_or("Should parse the sample entry")?)
    }
}

// endregion: --- Tests
