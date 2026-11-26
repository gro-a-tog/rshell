//! XDG desktop entry discovery and launch.
//!
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// One parsed desktop entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesktopEntry {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub terminal: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub categories: Vec<String>,
    /// The window class that the entry owns.
    pub startup_wm_class: Option<String>,
    /// Search keywords for the launcher.
    pub keywords: Vec<String>,
}

impl DesktopEntry {
    /// Whether the entry should appear in a launcher list.
    pub fn is_launchable(&self) -> bool {
        !self.no_display && !self.hidden && !self.name.is_empty() && !self.exec.is_empty()
    }
}

/// Directories searched for desktop entries.
pub fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/"));
            home.join(".local/share")
        });
    dirs.push(data_home.join("applications"));
    for dir in std::env::var_os("XDG_DATA_DIRS")
        .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        dirs.push(dir.join("applications"));
    }
    dirs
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
    let mut categories = Vec::new();
    let mut startup_wm_class = None;
    let mut keywords = Vec::new();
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
            "Icon" => icon = Some(value.trim().to_owned()),
            "Terminal" => terminal = value.trim() == "true",
            "NoDisplay" => no_display = value.trim() == "true",
            "Hidden" => hidden = value.trim() == "true",
            "StartupWMClass" => startup_wm_class = Some(value.trim().to_owned()),
            "Keywords" => {
                keywords = value
                    .trim()
                    .split(';')
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "Categories" => {
                categories = value
                    .trim()
                    .split(';')
                    .filter(|item| !item.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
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
        terminal,
        no_display,
        hidden,
        categories,
        startup_wm_class,
        keywords,
    })
}

/// Discover desktop entries from the standard directories.
pub fn discover() -> Vec<DesktopEntry> {
    let mut found = BTreeMap::new();
    for dir in application_dirs() {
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
            let Ok(body) = fs::read_to_string(&path) else {
                continue;
            };
            if let Some(entry) = parse_desktop_file(id, &body) {
                found.insert(id.to_owned(), entry);
            }
        }
    }
    found.into_values().collect()
}

/// Replace field codes in an Exec line with the given arguments.
pub fn build_exec(exec: &str, args: &[String]) -> String {
    let mut out = String::new();
    let mut chars = exec.chars().peekable();
    let mut quoted = false;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '"' => quoted = !quoted,
            '%' => {
                let mut code = String::new();
                while let Some(next) = chars.peek() {
                    if next.is_ascii_alphabetic() {
                        code.push(*next);
                        chars.next();
                    } else {
                        break;
                    }
                }
                match code.as_str() {
                    "f" | "u" | "U" | "i" | "c" | "k" => {
                        if let Some(first) = args.first() {
                            out.push_str(first);
                        }
                    }
                    _ => {}
                }
            }
            _ => out.push(ch),
        }
    }
    let _ = quoted;
    out.trim().to_owned()
}

/// Split an Exec line into the program and its arguments.
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = exec.chars().peekable();
    for ch in chars.by_ref() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Launch a desktop entry. Returns the spawned command on success.
pub fn launch(entry: &DesktopEntry, args: &[String]) -> Result<std::process::Command, String> {
    let exec = build_exec(&entry.exec, args);
    let parts = split_exec(&exec);
    let Some((program, rest)) = parts.split_first() else {
        return Err("empty exec".to_owned());
    };
    let mut command = Command::new(program);
    command.args(rest);
    Ok(command)
}

/// Resolve a desktop entry icon path.
pub fn icon_path(icon: &str) -> Option<PathBuf> {
    if icon.is_empty() {
        return None;
    }
    if icon.contains('/') {
        let path = PathBuf::from(icon);
        if path.exists() {
            return Some(path);
        }
    }
    for dir in application_dirs() {
        let parent = dir.parent()?.to_path_buf();
        for size in ["48x48", "32x32", "scalable"] {
            let candidate = parent
                .join("icons/hicolor")
                .join(size)
                .join("apps")
                .join(icon);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
[Desktop Entry]
Type=Application
Name=Firefox
Exec=firefox %u
Icon=firefox
Categories=Network;WebBrowser;
Terminal=false
";

    #[test]
    fn parses_application_entry() {
        let entry = parse_desktop_file("firefox", SAMPLE).expect("entry");
        assert_eq!(entry.name, "Firefox");
        assert_eq!(entry.exec, "firefox %u");
        assert_eq!(entry.icon.as_deref(), Some("firefox"));
        assert!(!entry.terminal);
        assert!(entry.is_launchable());
        assert!(entry.categories.contains(&"Network".to_owned()));
    }

    #[test]
    fn rejects_non_application_entries() {
        let body = "[Desktop Entry]\nType=Link\nName=Link\nURL=http://example.com\n";
        assert!(parse_desktop_file("link", body).is_none());
    }

    #[test]
    fn hidden_and_no_display_entries_are_not_launchable() {
        let body = "[Desktop Entry]\nType=Application\nName=Hidden\nExec=hidden\nHidden=true\n";
        let entry = parse_desktop_file("hidden", body).expect("entry");
        assert!(!entry.is_launchable());

        let body = "[Desktop Entry]\nType=Application\nName=Quiet\nExec=quiet\nNoDisplay=true\n";
        let entry = parse_desktop_file("quiet", body).expect("entry");
        assert!(!entry.is_launchable());
    }

    #[test]
    fn exec_field_codes_are_replaced() {
        assert_eq!(
            build_exec("app %u", &["https://example.com".to_owned()]),
            "app https://example.com"
        );
        assert_eq!(build_exec("app %U", &[]), "app");
        assert_eq!(
            build_exec("app %f", &["file.txt".to_owned()]),
            "app file.txt"
        );
    }

    #[test]
    fn exec_splits_quoted_arguments() {
        let parts = split_exec("app \"one two\" three");
        assert_eq!(parts, vec!["app", "one two", "three"]);
    }

    #[test]
    fn launch_builds_a_command() {
        let entry = parse_desktop_file("firefox", SAMPLE).expect("entry");
        let command = launch(&entry, &[]).expect("command");
        assert_eq!(command.get_program(), "firefox");
    }

    #[test]
    fn launch_reports_empty_exec() {
        let entry = DesktopEntry {
            id: "empty".to_owned(),
            name: "Empty".to_owned(),
            exec: String::new(),
            icon: None,
            terminal: false,
            no_display: false,
            hidden: false,
            categories: Vec::new(),
            startup_wm_class: None,
            keywords: Vec::new(),
        };
        assert!(launch(&entry, &[]).is_err());
    }
}
