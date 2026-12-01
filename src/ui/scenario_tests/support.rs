//! What the scenarios share: a shell built on scratch files, the windows a
//! scenario opens and drives, and the fakes that stand in for the workers.

type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use std::path::{Path, PathBuf};
use std::sync::{PoisonError, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyWindowHandle, AppContext, Bounds, Context, Entity, IntoElement, Render, TestAppContext,
    Window, WindowOptions, px,
};

use crate::domain::{Notification, NotificationId, WindowId};
use crate::services::app_launcher::{LauncherCommand, LauncherResult};
use crate::services::default_apps::Category;
use crate::services::default_apps::fake::{FakeBackend, ManualWorker};
use crate::services::file_chooser;
use crate::services::hyprland::{Blur, OutputSurfaces, SurfaceLayout};
use crate::services::output_router::Area;
use crate::services::session::{Session, SessionUpdate};
use crate::services::shell_config::ConfigResult;
use crate::theme::Tokens;
use crate::ui::clipboard::ClipboardHistoryView;
use crate::ui::launcher::LauncherView;
use crate::ui::settings::{DefaultAppsPage, Row, SettingsPanel};
use crate::ui::shell::{BAR_NAMESPACE, ShellApp, StartupRuntimes, backdrop};
use crate::ui::{emerge, settings, toast};

/// Runs a scenario body and fails the test when the body returns an error.
///
/// `#[gpui_kit::test]` calls the test function as a statement and drops its
/// return value, so a scenario cannot return `Result` to the test harness.
pub(super) fn run_scenario(
    cx: &mut TestAppContext,
    body: impl FnOnce(&mut TestAppContext) -> Result<()>,
) {
    if let Err(err) = body(cx) {
        panic!("the scenario returned an error: {err}");
    }
}

/// Opens Settings and returns the menu window that holds it and its panel.
pub(super) fn open_settings(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<(AnyWindowHandle, Entity<settings::SettingsPanel>)> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    cx.run_until_parked();
    let (menu, panel) = cx.read(|cx| {
        let shell = shell.read(cx);
        (shell.system_menu_window, shell.settings_entity.clone())
    });
    Ok((
        menu.ok_or("Should open the system menu window")?,
        panel.ok_or("Should have the Settings panel")?,
    ))
}

/// Opens the launcher over a catalog of applications with these names. It
/// returns the launcher's window and view, the commands the shell sends to
/// its launcher worker, and that worker's end of the result channel.
#[expect(
    clippy::type_complexity,
    reason = "one helper returns the four ends a launcher scenario drives"
)]
pub(super) fn open_launcher(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    names: &[&str],
) -> Result<(
    AnyWindowHandle,
    Entity<LauncherView>,
    mpsc::Receiver<LauncherCommand>,
    mpsc::Sender<LauncherResult>,
)> {
    use crate::services::app_launcher::{AppCatalog, LauncherWorker};
    use crate::services::desktop_entry::parse_desktop_file;

    let entries = names
        .iter()
        .map(|name| {
            let body = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n");
            parse_desktop_file(&name.to_lowercase(), &body).ok_or("Should parse the entry")
        })
        .collect::<core::result::Result<Vec<_>, _>>()?;
    let (cmd_tx, launches) = mpsc::channel();
    let (results, result_rx) = mpsc::channel();
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.app_catalog = AppCatalog::from_entries(entries);
            shell.launcher_worker = Some(LauncherWorker { cmd_tx, result_rx });
            shell.toggle_launcher(None, cx);
        })
    });
    cx.run_until_parked();
    let (window, view) = cx.read(|cx| {
        let shell = shell.read(cx);
        (shell.launcher_window, shell.launcher_entity.clone())
    });
    Ok((
        window.ok_or("Should open the launcher")?,
        view.ok_or("Should hold the launcher view")?,
        launches,
        results,
    ))
}

/// Replaces the catalog with applications of these names and draws the
/// launcher again, as the shell does with a catalog its worker has loaded.
pub(super) fn list_applications(
    cx: &mut gpui_kit::VisualTestContext,
    shell: &Entity<ShellApp>,
    names: &[&str],
) -> Result<()> {
    use crate::services::app_launcher::AppCatalog;
    use crate::services::desktop_entry::parse_desktop_file;

    let entries = names
        .iter()
        .map(|name| {
            let body = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=true\n");
            parse_desktop_file(&name.to_lowercase(), &body).ok_or("Should parse the entry")
        })
        .collect::<core::result::Result<Vec<_>, _>>()?;
    cx.update(|_, cx| {
        shell.update(cx, |shell, cx| {
            shell.app_catalog = AppCatalog::from_entries(entries);
            if let Some(launcher) = &shell.launcher_entity {
                launcher.update(cx, |_launcher, cx| cx.notify());
            }
            cx.notify();
        })
    });
    cx.run_until_parked();
    Ok(())
}

/// Opens the clipboard history panel from the bar over a history of these
/// texts, oldest first, and returns its window and its page.
pub(super) fn open_clipboard_history(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    texts: &[&str],
) -> Result<(AnyWindowHandle, Entity<ClipboardHistoryView>)> {
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.shell_config.shell.clipboard_history = true;
            for text in texts {
                shell.clipboard_history.insert(*text);
            }
            shell.toggle_clipboard_history(None, cx);
        })
    });
    cx.run_until_parked();
    let (window, page) = cx.read(|cx| {
        let shell = shell.read(cx);
        (shell.clipboard_window, shell.clipboard_entity.clone())
    });
    Ok((
        window.ok_or("Should open the clipboard history window")?,
        page.ok_or("Should hold the clipboard history page")?,
    ))
}

/// Clicks the middle of the control drawn with this id, as a pointer would.
pub(super) fn click_control(cx: &mut gpui_kit::VisualTestContext, id: &'static str) -> Result<()> {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .ok_or_else(|| format!("Should draw the control {id}"))?;
    cx.simulate_click(bounds.center(), gpui_kit::Modifiers::default());
    cx.run_until_parked();
    Ok(())
}

/// Presses and releases one key. A control acts when the key comes up.
pub(super) fn press_key(cx: &mut gpui_kit::VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    let os = cx.read(|cx| cx.platform_info().os);
    if let Ok(keystroke) = gpui_kit::Keystroke::parse_with_os(key, os) {
        cx.simulate_event(gpui_kit::KeyUpEvent { keystroke });
    }
    cx.run_until_parked();
}

/// Applies the panel's pending settings and waits for the shell to take them.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn apply_settings(
    cx: &mut gpui_kit::VisualTestContext,
    shell: &Entity<ShellApp>,
    panel: &Entity<settings::SettingsPanel>,
) -> Result<crate::services::shell_config::ShellConfig> {
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.apply_pending_config(cx)));
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let result =
            cx.update(|_, cx| shell.update(cx, |shell, cx| shell.poll_shell_config_result(cx)));
        match result {
            Some(ConfigResult::Accepted(config)) => {
                cx.run_until_parked();
                return Ok(config);
            }
            Some(ConfigResult::Rejected(message)) => {
                return Err(format!("Settings were rejected: {message}").into());
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => return Err("the Settings worker did not return a result".into()),
        }
    }
}

pub(super) fn scenario_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "rshell-scenario-{}-{name}.json",
        std::process::id()
    ))
}

pub(super) fn create_shell(cx: &TestAppContext, config_path: &Path) -> Result<Entity<ShellApp>> {
    let runtimes = StartupRuntimes::start_for_test(config_path)?;
    Ok(cx.update(|cx| cx.new(|cx| ShellApp::new_for_test(cx, runtimes))))
}

/// Gives the shell a live compositor session with these `(address, class)`
/// windows in its state and dock, and returns the session's command queue.
pub(super) fn connect_with_windows(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[(&str, &str)],
) -> crate::services::session::CommandQueue {
    let queue = crate::services::session::CommandQueue::default();
    cx.update(|cx| {
        shell.update(cx, |shell, _| {
            shell.session = Session::from_queue(&queue);
            shell.availability.connected(1);
            shell.availability.snapshot_received(1);
            for &(address, class) in windows {
                shell.coordinator.state_mut().add_window(
                    crate::domain::Window::new(
                        WindowId::new(address.to_owned()),
                        class,
                        None,
                        None,
                    )
                    .with_app_id(class),
                );
            }
            shell.refresh_dock();
        })
    });
    queue
}

/// Posts a notification the way the D-Bus server does, lets the shell show
/// its toast, and returns the toast window.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn post_notification(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    notification: Notification,
) -> Result<AnyWindowHandle> {
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            let revision = {
                let mut coordinator = shell
                    .notification_coordinator
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                coordinator.receive_confirmed(notification.id().clone(), notification);
                coordinator.state().revision()
            };
            shell.sync_notification_toast(revision, cx);
        })
    });
    cx.run_until_parked();
    let toast = cx.read(|cx| shell.read(cx).toast_window);
    Ok(toast.ok_or("Should show the notification toast")?)
}

/// Clicks the summary text of the toast, away from its close button.
pub(super) fn click_toast_body(cx: &mut TestAppContext, toast: AnyWindowHandle) -> Result<()> {
    let card = cx
        .update_window(toast, |view, _, cx| {
            let view = view.downcast::<toast::ToastView>().ok()?;
            view.read(cx).card()
        })?
        .ok_or("Should have placed the toast's card")?;
    let mut toast_cx = gpui_kit::VisualTestContext::from_window(toast, cx);
    toast_cx.simulate_click(
        card.origin + gpui_kit::point(px(120.), px(40.)),
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
    Ok(())
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn assert_toast_hidden_and_history_kept(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    id: &NotificationId,
) -> Result<()> {
    cx.read(|cx| -> Result<()> {
        let shell = shell.read(cx);
        assert!(shell.notification_toast.is_none());
        assert!(shell.toast_window.is_none());
        assert_eq!(shell.notification_unread_count(), 1);
        let coordinator = shell
            .notification_coordinator
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let tracked = coordinator
            .state()
            .tracked(id)
            .ok_or("Should keep the notification in history")?;
        assert_eq!(tracked.close_reason, None);
        Ok(())
    })
}

/// Polls the wallpaper worker until it returns the result of the latest apply.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn wait_for_wallpaper_result(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<crate::services::wallpaper_runtime::ApplyResult> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = cx.update(|cx| shell.update(cx, |shell, _| shell.poll_wallpaper_results()));
        match result {
            Some(result) => return Ok(result),
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => return Err("the wallpaper worker did not return a result".into()),
        }
    }
}

/// A wallpaper of one dark colour.
pub(super) const DARK_WALLPAPER: [u8; 3] = [0x10, 0x14, 0x18];

/// A wallpaper of one light colour.
pub(super) const LIGHT_WALLPAPER: [u8; 3] = [0xF4, 0xF4, 0xF0];

/// Shows a wallpaper of one `colour`, saved at `path`.
pub(super) fn show_wallpaper(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    path: &Path,
    colour: [u8; 3],
) -> Result<()> {
    image::RgbImage::from_pixel(64, 36, image::Rgb(colour)).save(path)?;
    cx.update(|cx| {
        shell.update(cx, |shell, _| {
            shell.apply_wallpaper_static(path.to_string_lossy().into_owned())
        })
    });
    let result = wait_for_wallpaper_result(cx, shell)?;
    cx.update(|cx| shell.update(cx, |shell, cx| shell.show_wallpaper_result(result, cx)));
    Ok(())
}

/// Gives the shell the compositor's report of one 1280x720 output that
/// shows the wallpaper, the bar, and `windows`, blurred with `blur`.
pub(super) fn report_surfaces(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[Area],
    blur: Blur,
) {
    report_layers(cx, shell, windows, &[], blur);
}

/// The same report as [`report_surfaces`], with `above` mapped over the bar.
pub(super) fn report_layers(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    windows: &[Area],
    above: &[(&str, Area)],
    blur: Blur,
) {
    let mut layers = vec![
        (
            backdrop::WALLPAPER_NAMESPACE.to_owned(),
            Area::new(0, 0, 1280, 720),
        ),
        (BAR_NAMESPACE.to_owned(), Area::new(0, 0, 1280, 36)),
    ];
    layers.extend(
        above
            .iter()
            .map(|(namespace, area)| ((*namespace).to_owned(), *area)),
    );
    let layout = SurfaceLayout {
        outputs: vec![OutputSurfaces {
            name: "TEST-1".to_owned(),
            size: [1280, 720],
            windows: windows.to_vec(),
            layers,
        }],
        blur,
    };
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.handle_update(
                SessionUpdate::SurfaceLayout {
                    layout: Some(layout),
                },
                cx,
            );
        });
    });
}

/// The tokens the bar draws with once the wallpaper is measured and the
/// fade to them has ended.
pub(super) fn settled_bar_tokens(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<Tokens> {
    settled_tokens(cx, shell, BAR_NAMESPACE)
}

/// The tokens the surface `namespace` draws with once the wallpaper is
/// measured and the fade to them has ended.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn settled_tokens(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    namespace: &str,
) -> Result<Tokens> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        let (tokens, moving) = cx.read(|cx| shell.read(cx).backdrop_tokens(namespace, None));
        if !moving {
            return Ok(tokens);
        }
        if Instant::now() > deadline {
            return Err(format!("the backdrop of {namespace} did not settle").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn remove_scenario_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("json.tmp"));
}

/// What `wpctl` prints on stderr when no PipeWire server is running.
const WPCTL_WITHOUT_PIPEWIRE: &str = "W 17:51:40.851884       mod.rt ../pipewire-1.6.9/src/modules/module-rt.c:975:rtkit_get_bus: Realtime scheduling disabled: insufficient realtime privileges\nCould not connect to PipeWire";

/// Retracts the system menu, waits out its close animation, and draws the
/// frame that ends it. Tasks that frame starts have not run on return.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn draw_retracted_menu(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    menu: AnyWindowHandle,
) -> Result<()> {
    let close = cx.read(|cx| shell.read(cx).tokens.motion.popover.close);
    cx.update(|cx| shell.update(cx, |shell, cx| shell.retract_system_menu(false, cx)));
    std::thread::sleep(close + Duration::from_millis(40));
    cx.update(|cx| menu.update(cx, |_, window, _| window.refresh()))?;
    Ok(())
}

/// Opens the bar the way startup does, with the shell as its root view.
pub(super) fn open_bar(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<AnyWindowHandle> {
    let bar = cx.update(|cx| -> Result<_> {
        let root = shell.clone();
        let bar = cx.open_window(WindowOptions::default(), move |_, _| root)?;
        Ok(AnyWindowHandle::from(bar))
    })?;
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.bar_window = Some(bar);
            cx.notify();
        })
    });
    cx.run_until_parked();
    Ok(bar)
}

/// Where the bar draws its workspaces, its title, and its status cluster.
pub(super) fn bar_layout(
    cx: &mut TestAppContext,
    bar: AnyWindowHandle,
) -> Result<[Bounds<gpui_kit::Pixels>; 3]> {
    cx.update(|cx| bar.update(cx, |_, window, _| window.refresh()))?;
    cx.run_until_parked();
    let mut bar_cx = gpui_kit::VisualTestContext::from_window(bar, cx);
    let mut bounds = |selector: &'static str| {
        bar_cx
            .debug_bounds(selector)
            .ok_or(format!("Should draw {selector}"))
    };
    Ok([
        bounds("bar-workspaces")?,
        bounds("bar-title")?,
        bounds("bar-status")?,
    ])
}

/// Rests the pointer on the element `selector` of `window` for the tooltip
/// delay.
pub(super) fn rest_pointer_on(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    window: AnyWindowHandle,
    selector: &'static str,
) -> Result<()> {
    cx.update(|cx| window.update(cx, |_, window, _| window.refresh()))?;
    cx.run_until_parked();
    let mut window_cx = gpui_kit::VisualTestContext::from_window(window, cx);
    let trigger = window_cx
        .debug_bounds(selector)
        .ok_or(format!("Should draw {selector}"))?;
    window_cx.simulate_mouse_move(trigger.center(), None, gpui_kit::Modifiers::default());
    cx.run_until_parked();
    let delay = cx.read(|cx| shell.read(cx).tokens().motion.tooltip_delay);
    cx.executor().advance_clock(delay);
    cx.run_until_parked();
    Ok(())
}

/// Moves the pointer off every control of `window`.
pub(super) fn move_pointer_away(cx: &mut TestAppContext, window: AnyWindowHandle) {
    let mut window_cx = gpui_kit::VisualTestContext::from_window(window, cx);
    window_cx.simulate_mouse_move(
        gpui_kit::point(px(-10.), px(-10.)),
        None,
        gpui_kit::Modifiers::default(),
    );
    cx.run_until_parked();
}

/// The tooltip's surface, when one is shown.
pub(super) fn shown_tooltip(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Option<AnyWindowHandle> {
    cx.read(|cx| shell.read(cx).tooltips.window())
}

/// Runs the dock step of the shell's poll loop on a workspace that shows the
/// dock, and returns the dock's surface.
pub(super) fn open_dock(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<AnyWindowHandle> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_dock(true, cx)));
    cx.run_until_parked();
    let dock = cx.read(|cx| shell.read(cx).dock_window);
    Ok(dock.ok_or("Should open the dock")?)
}

/// Runs the OSD step of the shell's poll loop, and returns the pill's surface.
pub(super) fn sync_osd(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<Option<AnyWindowHandle>> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.sync_osd(Instant::now(), cx)));
    cx.run_until_parked();
    Ok(cx.read(|cx| shell.read(cx).osd.window()))
}

/// A `wpctl` stand-in run through the same bounded runner as the real one.
///
/// Reads report 50%. Each command in `failing` exits 1 and prints
/// `WPCTL_WITHOUT_PIPEWIRE` on stderr instead.
pub(super) struct FakeWpctl {
    pub(in crate::ui) failing: &'static [&'static str],
}

impl crate::services::volume::VolumeBackend for FakeWpctl {
    fn run(&self, args: &[String]) -> crate::Result<String> {
        let command = args.first().map(String::as_str).unwrap_or_default();
        let script = if self.failing.contains(&command) {
            r#"printf '%s\n' "$1" >&2; exit 1"#
        } else {
            "echo 'Volume: 0.50'"
        };
        let args = ["-c", script, "wpctl", WPCTL_WITHOUT_PIPEWIRE].map(str::to_owned);
        crate::services::volume::run_bounded("sh", &args, crate::services::volume::COMMAND_TIMEOUT)
    }
}

/// Starts the volume worker the way startup does, against a fake `wpctl`.
pub(super) fn start_volume_worker(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    wpctl: FakeWpctl,
) -> Result<()> {
    use crate::services::volume_worker::{VolumeCommand, VolumeWorker};

    let worker = VolumeWorker::spawn_with(std::sync::Arc::new(wpctl))?;
    worker.cmd_tx.send(VolumeCommand::Read)?;
    cx.update(|cx| shell.update(cx, |shell, _| shell.volume_worker = Some(worker)));
    Ok(())
}

/// Applies volume worker results until `done` holds.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
pub(super) fn poll_volume_until(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    done: impl Fn(&ShellApp) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let finished = cx.update(|cx| {
            shell.update(cx, |shell, cx| {
                shell.poll_volume_results(cx);
                done(shell)
            })
        });
        if finished {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("the volume worker did not publish the expected result".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub(super) fn shows_wpctl_stderr(text: &str) -> bool {
    text.contains("rtkit_get_bus") || text.contains("Could not connect to PipeWire")
}

/// The associations of a desktop with two PDF viewers and no text editor.
pub(super) fn desktop_defaults() -> FakeBackend {
    FakeBackend::default()
        .with_applications("application/pdf", &["old.desktop", "papers.desktop"])
        .with_applications("x-scheme-handler/https", &["browser.desktop"])
        .with_applications("x-scheme-handler/mailto", &["mail.desktop"])
        .with_applications("inode/directory", &["files.desktop"])
}

pub(super) fn open_settings_panel(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
) -> Result<Entity<SettingsPanel>> {
    cx.update(|cx| shell.update(cx, |shell, cx| shell.toggle_settings(cx)));
    let panel = cx.read(|cx| shell.read(cx).settings_entity.clone());
    Ok(panel.ok_or("Should have the Settings panel")?)
}

/// Opens Settings on the Default Apps page, with a hand-run worker on
/// `backend` in place of the GIO worker.
pub(super) fn open_default_apps(
    cx: &mut TestAppContext,
    shell: &Entity<ShellApp>,
    backend: FakeBackend,
) -> Result<(Entity<DefaultAppsPage>, ManualWorker)> {
    let panel = open_settings_panel(cx, shell)?;
    let page = cx.read(|cx| panel.read(cx).default_apps.clone());
    let (worker, channels) = ManualWorker::new(backend);
    cx.update(|cx| page.update(cx, |page, cx| page.connect(channels, cx)));
    cx.update(|cx| panel.update(cx, |panel, cx| panel.open_default_apps(cx)));
    Ok((page, worker))
}

/// Lets the worker answer what the page asked, and returns the rows the page
/// shows afterwards.
pub(super) fn answered_default_app_rows(
    cx: &mut TestAppContext,
    page: &Entity<DefaultAppsPage>,
    worker: &ManualWorker,
) -> Result<Vec<Row>> {
    worker.answer_requests()?;
    cx.run_until_parked();
    Ok(cx.read(|cx| page.read(cx).rows(cx)))
}

pub(super) fn default_app_row(rows: &[Row], category: Category) -> Result<&Row> {
    Ok(rows
        .iter()
        .find(|row| row.category == category)
        .ok_or("Should list the category")?)
}

/// Turns the wheel over the middle of the window until the control drawn
/// with this id is there, or the page ends.
pub(super) fn scroll_to_control(
    cx: &mut gpui_kit::VisualTestContext,
    id: &'static str,
) -> Result<()> {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(id)
        .ok_or_else(|| format!("Should draw the control {id}"))?;
    let viewport = cx.update(|window, _| window.viewport_size());
    let middle = gpui_kit::point(viewport.width / 2., viewport.height / 2.);
    cx.simulate_event(gpui_kit::ScrollEvent {
        position: middle,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), middle.y - bounds.center().y)),
        ..Default::default()
    });
    cx.run_until_parked();
    Ok(())
}

/// Gives Settings a hand-run folder chooser on `portal` in place of the
/// desktop portal's worker.
pub(super) fn connect_folder_chooser(
    cx: &mut TestAppContext,
    panel: &Entity<settings::SettingsPanel>,
    portal: file_chooser::fake::FakeBackend,
) -> file_chooser::fake::ManualWorker {
    let (worker, channels) = file_chooser::fake::ManualWorker::new(portal);
    cx.update(|cx| panel.update(cx, |panel, cx| panel.connect_folder_chooser(channels, cx)));
    worker
}

/// A frost panel window with nothing inside.
pub(super) struct EmptyPanel {
    pub(in crate::ui) motion: emerge::Emerge,
    pub(in crate::ui) tokens: Tokens,
}

impl Render for EmptyPanel {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.motion.panel(window, &self.tokens, gpui_kit::div())
    }
}

/// A plain window standing in for a shell surface that needs a compositor.
pub(super) struct BlankPane;

impl Render for BlankPane {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::div()
    }
}
