//! Scenarios of Diagnostics.

use gpui_kit::TestAppContext;

use super::support::{create_shell, remove_scenario_files, run_scenario, scenario_path};

#[gpui_kit::test]
fn test_app_diagnostics_report_brightness_for_correct_output(cx: &mut TestAppContext) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::Availability;

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let shell = create_shell(cx, &scenario_path("output-brightness"))?;

        // -- Exec & Check
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                shell.availability.connected(1);
                shell.availability.snapshot_received(1);
                shell.output_router.add_monitor("eDP-1");
                shell.output_router.add_monitor("HDMI-A-1");
                shell.display_brightness.insert(
                    "eDP-1".into(),
                    Ok(crate::services::display_brightness::Reading {
                        percent: 42,
                        software: false,
                    }),
                );
                shell
                    .display_brightness
                    .insert("HDMI-A-1".into(), Err("DDC read failed".into()));
                let report = shell.diagnostics_report();
                assert!(
                    report
                        .features
                        .iter()
                        .any(|feature| feature.name == "Brightness · eDP-1"
                            && feature.availability == Availability::Ready
                            && feature.detail == "42%")
                );
                assert!(
                    report
                        .features
                        .iter()
                        .any(|feature| feature.name == "Brightness · HDMI-A-1"
                            && feature.availability == Availability::Unavailable
                            && feature.detail == "DDC read failed")
                );
            })
        });

        Ok(())
    });
}

#[gpui_kit::test]
fn test_app_diagnostics_report_failed_worker_start_is_unavailable_with_reason(
    cx: &mut TestAppContext,
) {
    run_scenario(cx, |cx| {
        use crate::services::diagnostics::{Availability, Worker};

        // -- Setup & Fixtures
        cx.update(gpui_kit::init);
        let config_path = scenario_path("worker-start-failed");
        let shell = create_shell(cx, &config_path)?;
        // Each worker with the Diagnostics row of the feature it serves.
        let workers = [
            (Worker::Notifications, "Notifications"),
            (Worker::Tray, "System tray"),
            (Worker::Launcher, "Application launcher"),
            (Worker::Media, "Media playback"),
            (Worker::Volume, "Volume"),
            (Worker::Backlight, "Screen brightness"),
            (Worker::Battery, "Battery"),
            (Worker::Sensors, "Sensors"),
            (Worker::Network, "Network"),
        ];
        let healthy = cx.read(|cx| shell.read(cx).diagnostics_report());
        assert!(
            !healthy
                .features
                .iter()
                .any(|row| row.availability == Availability::Unavailable
                    && row.detail.contains("could not start")),
            "{:?}",
            healthy.features
        );

        // -- Exec
        // Startup passes every spawn result through `record_start`. This is
        // the error a spawn returns when the OS refuses the thread.
        cx.update(|cx| {
            shell.update(cx, |shell, _| {
                for (worker, _) in workers {
                    let refused = std::io::Error::other("the OS refused a thread");
                    let started = shell
                        .failure_history
                        .record_start::<()>(worker, Err(refused.into()));
                    assert_eq!(started, None);
                }
            })
        });

        // -- Check
        let report = cx.read(|cx| shell.read(cx).diagnostics_report());
        let dishonest: Vec<_> = workers
            .iter()
            .map(|(_, feature)| {
                let row = report.features.iter().find(|row| row.name == *feature);
                (feature, row)
            })
            .filter(|(_, row)| {
                !row.is_some_and(|row| {
                    row.availability == Availability::Unavailable
                        && row
                            .detail
                            .ends_with("could not start: the OS refused a thread")
                })
            })
            .collect();
        assert!(dishonest.is_empty(), "{dishonest:#?}");
        remove_scenario_files(&config_path);

        Ok(())
    });
}
