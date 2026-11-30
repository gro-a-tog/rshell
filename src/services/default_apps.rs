//! The user's desktop application associations.

use std::time::Duration;

pub(crate) const TYPES: &[(&str, &str)] = &[
    ("PDF viewer", "application/pdf"),
    ("Web browser (HTTPS)", "x-scheme-handler/https"),
    ("Web browser (HTTP)", "x-scheme-handler/http"),
    ("Email links", "x-scheme-handler/mailto"),
    ("File manager", "inode/directory"),
    ("Plain text editor", "text/plain"),
];

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Association {
    pub default: Option<String>,
    pub applications: Vec<String>,
}

fn gio(mime: &str, application: Option<&str>) -> crate::Result<String> {
    let mut args = ["LC_ALL=C", "gio", "mime", mime]
        .map(str::to_owned)
        .to_vec();
    args.extend(application.map(str::to_owned));
    super::volume::run_bounded("env", &args, Duration::from_secs(3))
}

fn parse_association(output: &str) -> Association {
    let mut result = Association::default();
    let mut registered = false;
    for line in output.lines() {
        if line.starts_with("Default application for ") {
            result.default = line.rsplit_once(": ").map(|(_, id)| id.to_owned());
        } else if line == "Registered applications:" {
            registered = true;
        } else if registered {
            if let Some(id) = line.strip_prefix('\t') {
                result.applications.push(id.to_owned());
            } else {
                break;
            }
        }
    }
    result
}

pub(crate) fn read(mime: &str) -> crate::Result<Association> {
    Ok(parse_association(&gio(mime, None)?))
}

pub(crate) fn set(mime: &str, application: &str) -> crate::Result<Association> {
    gio(mime, Some(application))?;
    let result = read(mime)?;
    if result.default.as_deref() != Some(application) {
        return Err(crate::Error::custom(
            "The desktop still reports a different default",
        ));
    }
    Ok(result)
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_services_default_apps_parse_association_reads_default_and_registered_apps()
    -> crate::Result<()> {
        // -- Setup & Fixtures
        let output = "Default application for “application/pdf”: old.desktop\nRegistered applications:\n\told.desktop\n\tpapers.desktop\nRecommended applications:\n\told.desktop\n";

        // -- Exec & Check
        let result = parse_association(output);
        assert_eq!(result.default.as_deref(), Some("old.desktop"));
        assert_eq!(result.applications, ["old.desktop", "papers.desktop"]);
        assert_eq!(
            parse_association("No default applications"),
            Association::default()
        );
        Ok(())
    }
}

// endregion: --- Tests
