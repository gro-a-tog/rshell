type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use super::*;

#[test]
fn test_cli_args_parse_empty_runs_the_shell_with_defaults() -> Result<()> {
    // -- Exec
    let args = Args::parse(arguments(&[]))?;

    // -- Check
    assert_eq!(args.mode, RunMode::Normal);
    assert_eq!(args.smoke_test_seconds, 3);
    assert_eq!(args.layer_shell_test_seconds, 60);
    assert_eq!(args.capture_test_seconds, 30);
    assert_eq!(args.capture_target_app_id, None);
    assert!(args.greeter.is_none());
    assert_eq!(args.command, None);

    Ok(())
}

#[test]
fn test_cli_args_parse_flags_take_their_last_value() -> Result<()> {
    // -- Exec
    let args = Args::parse(arguments(&[
        "--smoke-test",
        "--smoke-test-seconds",
        "5",
        "--layer-shell-test-seconds",
        "7",
        "--capture-test-seconds",
        "9",
        "--capture-app-id",
        "first",
        "--capture-app-id",
        "second",
        "--smoke-test-seconds",
        "+11",
        "--capture-test",
    ]))?;

    // -- Check
    assert_eq!(args.mode, RunMode::CaptureTest);
    assert_eq!(args.smoke_test_seconds, 11);
    assert_eq!(args.layer_shell_test_seconds, 7);
    assert_eq!(args.capture_test_seconds, 9);
    assert_eq!(args.capture_target_app_id.as_deref(), Some("second"));

    Ok(())
}

#[test]
fn test_cli_args_parse_missing_value_is_a_usage_error() -> Result<()> {
    // -- Exec & Check
    for flag in [
        "--smoke-test-seconds",
        "--layer-shell-test-seconds",
        "--capture-test-seconds",
        "--capture-app-id",
    ] {
        let error = Args::parse(arguments(&["--smoke-test", flag]))
            .err()
            .ok_or("Should reject a flag without its value")?;
        assert_eq!(error.to_string(), format!("{flag} requires a value"));
    }

    Ok(())
}

#[test]
fn test_cli_args_parse_invalid_seconds_is_a_usage_error() -> Result<()> {
    // -- Exec & Check
    for flag in [
        "--smoke-test-seconds",
        "--layer-shell-test-seconds",
        "--capture-test-seconds",
    ] {
        // The first unreadable argument is the one reported.
        for value in ["soon", "-1", "1.5", "", "--smoke-test"] {
            let error = Args::parse(arguments(&[flag, value, "--capture-app-id"]))
                .err()
                .ok_or("Should reject seconds that are not a whole number")?;
            assert_eq!(error.to_string(), format!("invalid {flag} value: {value}"));
        }
    }

    Ok(())
}

#[test]
fn test_cli_args_parse_command_is_the_whole_command_line() -> Result<()> {
    // -- Exec & Check
    for command in ["ping", "settings", "launcher"] {
        let alone = Args::parse(arguments(&[command]))?;
        assert_eq!(alone.command.as_deref(), Some(command));
        assert_eq!(alone.mode, RunMode::Normal);

        let followed = Args::parse(arguments(&[command, "extra"]))?;
        assert_eq!(followed.command, None);

        let repeated = Args::parse(arguments(&[command, command]))?;
        assert_eq!(repeated.command, None);

        let preceded = Args::parse(arguments(&["--smoke-test", command]))?;
        assert_eq!(preceded.command, None);
        assert_eq!(preceded.mode, RunMode::SmokeTest);
    }

    Ok(())
}

#[test]
fn test_cli_args_parse_unknown_argument_is_ignored() -> Result<()> {
    // -- Exec
    let args = Args::parse(arguments(&[
        "--no-such-flag",
        "status",
        "--layer-shell-test",
    ]))?;

    // -- Check
    assert_eq!(args.mode, RunMode::LayerShellTest);
    assert_eq!(args.command, None);

    Ok(())
}

#[test]
fn test_cli_args_parse_greeter_incomplete_is_a_usage_error() -> Result<()> {
    // -- Exec & Check
    for arguments_after in [
        &[][..],
        &[""],
        &["user"],
        &["user", "--"],
        &["user", "sway"],
    ] {
        let mut command_line = vec!["--smoke-test-seconds", "5", "--greeter"];
        command_line.extend_from_slice(arguments_after);
        let error = Args::parse(arguments(&command_line))
            .err()
            .ok_or("Should reject an incomplete --greeter command line")?;
        assert_eq!(
            error.to_string(),
            "rshell: usage: rshell --greeter USER -- COMMAND [ARG ...]"
        );
    }

    Ok(())
}

// region:    --- Test Support

fn arguments(list: &[&str]) -> impl Iterator<Item = String> {
    list.iter()
        .map(|argument| (*argument).to_owned())
        .collect::<Vec<_>>()
        .into_iter()
}

// endregion: --- Test Support
