//! Settings pages and form state.

use gpui_kit::{
    Context, Entity, Focusable, IntoElement, Render, Role, Window, div, prelude::*, px,
};
use log::{error, warn};

use super::default_apps_page::DefaultAppsPage;
use crate::services::file_chooser::{self, Choice};
use crate::services::night_light;
use crate::services::shell_config::{AppearanceSettings, Knob, MAX_MIN_CORNER_RADIUS};
use crate::theme::{ControlState, Tokens, controls, materials};
use crate::ui::osd::Mishap;
use crate::ui::shell::ShellApp;

/// Settings panel surface.
///
/// Settings pages displayed inside the system menu.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsPage {
    Wallpaper,
    Appearance,
    Shell,
    DefaultApps,
}

/// A tuning setting on the Appearance page.
#[derive(Clone, Copy)]
enum Tuning {
    GlassOpacity,
    FrostOpacity,
    MinCornerRadius,
}

pub(in crate::ui) struct SettingsPanel {
    shell: Entity<ShellApp>,
    page: SettingsPage,
    static_path_state: Entity<gpui_kit::component::input::InputState>,
    slideshow_folder_state: Entity<gpui_kit::component::input::InputState>,
    interval_state: Entity<gpui_kit::component::input::InputState>,
    dock_limit_state: Entity<gpui_kit::component::input::InputState>,
    bar_output_state: Entity<gpui_kit::component::input::InputState>,

    /// The pending wallpaper fit.
    wallpaper_fit: crate::services::wallpaper::WallpaperFit,

    /// The pending slideshow shuffle setting.
    wallpaper_shuffle: bool,

    /// The pending appearance settings.
    pub(in crate::ui) appearance: crate::services::shell_config::AppearanceSettings,

    /// The pending shell settings.
    shell_settings: crate::services::shell_config::ShellSettings,
    pub(in crate::ui) status: Option<String>,
    pub(in crate::ui) pending: bool,
    night_light_actions: Option<std::sync::mpsc::SyncSender<bool>>,
    night_light_status: Option<Result<night_light::State, crate::Failure>>,
    night_light_pending: Option<bool>,

    /// What went wrong with Night Light, as the row words it. The raw error
    /// is in Diagnostics and the log.
    night_light_mishap: Option<Mishap>,
    pending_browse_path: Option<String>,

    /// The folder chooser's queue. `None` until Browse first asks for a
    /// folder, and after the worker stops.
    folder_chooser: Option<std::sync::mpsc::SyncSender<file_chooser::Request>>,

    /// The panel's hold on the open chooser. Browse opens no second one
    /// over it, and dropping the hold closes it, so a chooser never outlives
    /// the panel.
    choosing_folder: Option<async_channel::Sender<()>>,
    pending_bar_output: Option<String>,

    /// The Default Apps page, which owns its own state and worker.
    pub(in crate::ui) default_apps: Entity<DefaultAppsPage>,

    /// Where the page is scrolled to. The page brings the control that
    /// takes the keyboard into view.
    pub(in crate::ui) scroll: gpui_kit::ScrollHandle,
}

impl SettingsPanel {
    pub fn new(
        shell: Entity<ShellApp>,
        window: &mut gpui_kit::Window,
        cx: &mut Context<Self>,
        settings: crate::services::wallpaper::WallpaperSettings,
        config: crate::services::shell_config::ShellConfig,
    ) -> Self {
        let static_path_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.static_path.unwrap_or_default())
        });
        let slideshow_folder_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.slideshow_folder.unwrap_or_default())
        });
        let interval_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(settings.interval_seconds.to_string())
        });
        let dock_limit_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(config.shell.dock_max_items.to_string())
        });
        let bar_output_state = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .default_value(config.shell.bar_output.clone().unwrap_or_default())
        });
        let mut night_light_mishap = None;
        let (night_light_actions, night_light_status) = if shell.read(cx).offline_mode {
            (None, Some(Ok(night_light::State::Unavailable)))
        } else {
            match night_light::watch() {
                Ok((actions, updates)) => {
                    cx.spawn(async move |view, cx| {
                        while let Ok(update) = updates.recv().await {
                            if view
                                .update(cx, |panel, cx| panel.apply_night_light(update, cx))
                                .is_err()
                            {
                                return;
                            }
                        }
                        let _ = view.update(cx, |panel, cx| {
                            panel.night_light_actions = None;
                            panel.night_light_pending = None;
                            let stopped = crate::Error::custom("Night Light worker stopped");
                            panel.read_night_light(Err(stopped.into()), cx);
                            cx.notify();
                        });
                    })
                    .detach();
                    (Some(actions), None)
                }
                Err(error) => {
                    let failure = crate::Failure::from(error);
                    night_light_mishap = Some(report_night_light(
                        &shell,
                        Mishap::NightLightUnavailable,
                        &failure,
                        cx,
                    ));
                    (None, Some(Err(failure)))
                }
            }
        };
        let default_apps = cx.new(|_| DefaultAppsPage::new(shell.clone()));
        Self {
            shell,
            static_path_state,
            slideshow_folder_state,
            interval_state,
            dock_limit_state,
            bar_output_state,
            wallpaper_fit: settings.fit,
            wallpaper_shuffle: settings.shuffle,
            appearance: config.appearance,
            shell_settings: config.shell,
            status: None,
            pending: false,
            night_light_actions,
            night_light_status,
            night_light_pending: None,
            night_light_mishap,
            pending_browse_path: None,
            folder_chooser: None,
            choosing_folder: None,
            pending_bar_output: None,
            default_apps,
            scroll: gpui_kit::ScrollHandle::new(),
            page: SettingsPage::Wallpaper,
        }
    }

    /// Show the Default Apps page and read the defaults in effect.
    pub(in crate::ui) fn open_default_apps(&mut self, cx: &mut Context<Self>) {
        self.page = SettingsPage::DefaultApps;
        self.status = None;
        self.default_apps.update(cx, |page, cx| page.open(cx));
        cx.notify();
    }

    /// Take in what the Night Light worker reports.
    pub(in crate::ui) fn apply_night_light(
        &mut self,
        update: night_light::Update,
        cx: &mut Context<Self>,
    ) {
        match update {
            night_light::Update::Status(status) => self.read_night_light(status, cx),
            night_light::Update::Completed { status, error } => {
                let on = self.night_light_pending.take().unwrap_or(true);
                self.read_night_light(status, cx);
                if let Some(error) = error {
                    self.night_light_mishap = Some(report_night_light(
                        &self.shell,
                        Mishap::NightLight { on },
                        &error,
                        cx,
                    ));
                }
            }
        }
        cx.notify();
    }

    /// Keep a reading of Night Light's state. A reading that failed shows as
    /// its sentence, and one that worked clears the last failure.
    fn read_night_light(
        &mut self,
        status: Result<night_light::State, crate::Failure>,
        cx: &mut Context<Self>,
    ) {
        self.night_light_mishap = status
            .as_ref()
            .err()
            .map(|error| report_night_light(&self.shell, Mishap::NightLightUnavailable, error, cx));
        self.night_light_status = Some(status);
    }

    /// The sentence under the Night Light row: what went wrong, or what the
    /// session lacks when Night Light cannot run in it. The raw error never
    /// shows here.
    pub(in crate::ui) fn night_light_note(&self) -> Option<String> {
        let missing = self.night_light_actions.is_some()
            && self.night_light_status == Some(Ok(night_light::State::Unavailable));
        self.night_light_mishap
            .clone()
            .or_else(|| missing.then_some(Mishap::NightLightUnavailable))
            .map(|mishap| mishap.sentence())
    }

    fn night_light_row(
        &self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use night_light::State;
        let state = self
            .night_light_status
            .as_ref()
            .and_then(|status| status.as_ref().ok())
            .copied();
        let value = match (self.night_light_pending, state) {
            (Some(true), _) => "Starting…",
            (Some(false), _) => "Stopping…",
            (None, Some(State::Active)) => "On",
            (None, Some(State::Inactive)) => "Off",
            (None, Some(State::Changing)) => "Changing…",
            (None, Some(State::Failed)) => "Failed",
            (None, Some(State::Unavailable)) => "Unavailable",
            (None, None) if self.night_light_status.is_none() => "Checking…",
            (None, None) => "Unavailable",
        };
        let target = state
            .and_then(State::toggle_target)
            .filter(|_| self.night_light_pending.is_none() && self.night_light_actions.is_some());
        let note = self.night_light_note();
        let (_, _, secondary) = materials::frost_palette(tokens);
        let on = state == Some(State::Active);
        // The track shows on and off. Any other status stays in words.
        let status = (!matches!(value, "On" | "Off")).then_some(value);
        let faded = f32::from(tokens.meniscus().droplet.disabled.percent()) / 100.;
        div().flex().flex_col().gap_1().child(
            controls::ghost("settings-night-light", tokens, if target.is_none() {
                ControlState::Disabled
            } else {
                ControlState::Resting
            })
            .w_full()
            .gap_2()
            .role(Role::Switch)
            .aria_toggled(controls::toggled(on))
            .aria_label(format!("Night Light, {value}"))
            .child(div().flex_1().min_w(px(0.)).truncate().child("Night Light"))
            .children(status.map(|status| div().text_color(secondary).child(status)))
            .child(
                controls::switch(on, tokens)
                    .when(target.is_none(), |track| track.opacity(faded)),
            )
            .when_some(target, |button, enabled| {
                button.on_click(cx.listener(move |panel, _, _, cx| {
                    if panel.night_light_pending.is_some() {
                        return;
                    }
                    if let Some(actions) = &panel.night_light_actions {
                        match actions.try_send(enabled) {
                            Ok(()) => {
                                panel.night_light_pending = Some(enabled);
                                panel.night_light_mishap = None;
                            }
                            Err(error) => {
                                let error = crate::Error::custom_from_err(error).into();
                                panel.night_light_mishap = Some(report_night_light(
                                    &panel.shell,
                                    Mishap::NightLight { on: enabled },
                                    &error,
                                    cx,
                                ));
                            }
                        }
                        cx.notify();
                    }
                }))
            })
        )
        .child(div().text_size(px(12.)).text_color(secondary)
            .child("Enable scheduled color adjustment for this session. Daytime can use a neutral temperature."))
        .children(note.map(|note| {
            div()
                .debug_selector(|| "settings-night-light-note".to_owned())
                .text_size(px(12.))
                .text_color(secondary)
                .child(note)
        }))
    }

    /// The pending configuration that the panel would apply.
    fn pending_config(&self) -> crate::services::shell_config::ShellConfig {
        crate::services::shell_config::ShellConfig {
            appearance: self.appearance,
            shell: self.shell_settings.clone(),
        }
    }

    /// Apply the pending configuration to the shell.
    pub(in crate::ui) fn apply_pending_config(&mut self, cx: &mut Context<Self>) {
        let config = self.pending_config();
        let shell = self.shell.clone();
        match shell.update(cx, |app, _| app.apply_shell_config(config)) {
            Ok(_) => {
                self.pending = true;
                self.status = Some("Applying...".to_owned());
            }
            Err(error) => {
                self.status = Some(format!("Error: {error}"));
            }
        }
        cx.notify();
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(path) = self.pending_browse_path.take() {
            self.slideshow_folder_state.update(cx, |state, cx| {
                state.set_value(path, window, cx);
            });
        }
        if let Some(output) = self.pending_bar_output.take() {
            self.bar_output_state.update(cx, |state, cx| {
                state.set_value(output, window, cx);
            });
        }
        let tokens =
            self.shell
                .read(cx)
                .surface_tokens(crate::ui::system_menu::NAMESPACE, None, window);
        let (_, _, secondary) = materials::frost_palette(&tokens);
        // The body clips what it scrolls, so the panel keeps a focus ring's
        // room around its controls. A page ends in a droplet, whose two
        // rings reach further, so the body's clip keeps that much, and the
        // menu's clip around the page does too.
        let ring = px(controls::focus_room(
            controls::FocusShape::Rectangle,
            &tokens,
        ));
        let rings = px(controls::focus_room(controls::FocusShape::Droplet, &tokens));

        let on_page_wallpaper = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Wallpaper;
            panel.status = None;
            cx.notify();
        });
        let on_page_appearance = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Appearance;
            panel.status = None;
            cx.notify();
        });
        let on_page_shell = cx.listener(|panel, _, _, cx| {
            panel.page = SettingsPage::Shell;
            panel.status = None;
            cx.notify();
        });
        let on_page_default_apps = cx.listener(|panel, _, _, cx| panel.open_default_apps(cx));

        let body: gpui_kit::AnyElement = match self.page {
            SettingsPage::Wallpaper => self.wallpaper_page(&tokens, window, cx).into_any_element(),
            SettingsPage::Appearance => self.appearance_page(&tokens, cx).into_any_element(),
            SettingsPage::Shell => self.shell_page(&tokens, window, cx).into_any_element(),
            SettingsPage::DefaultApps => self.default_apps.clone().into_any_element(),
        };

        div()
            .size_full()
            .px(ring)
            .pt(ring)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .id("settings-pages")
                    .role(Role::TabList)
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(page_tab(
                        "page-wallpaper",
                        "Wallpaper",
                        self.page == SettingsPage::Wallpaper,
                        on_page_wallpaper,
                        &tokens,
                    ))
                    .child(page_tab(
                        "page-appearance",
                        "Appearance",
                        self.page == SettingsPage::Appearance,
                        on_page_appearance,
                        &tokens,
                    ))
                    .child(page_tab(
                        "page-shell",
                        "Shell",
                        self.page == SettingsPage::Shell,
                        on_page_shell,
                        &tokens,
                    ))
                    .child(page_tab(
                        "page-default-apps",
                        "Default Apps",
                        self.page == SettingsPage::DefaultApps,
                        on_page_default_apps,
                        &tokens,
                    )),
            )
            .child(
                controls::reveal_focus(
                    div()
                        .id("settings-body")
                        .flex_1()
                        .min_h(px(0.0))
                        .mx(-rings)
                        .mt(-rings)
                        .p(rings)
                        .overflow_y_scroll(),
                    &self.scroll,
                )
                .child(body),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(12.0))
                    .child(if self.pending {
                        "Applying...".to_owned()
                    } else {
                        self.status.clone().unwrap_or_else(|| "Ready".to_owned())
                    }),
            )
    }
}

/// A text input in its paper field, which draws the input's keyboard focus:
/// an accent border and the input's ring.
fn text_field(
    state: &Entity<gpui_kit::component::input::InputState>,
    tokens: &Tokens,
    window: &Window,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    let focused = state.read(cx).focus_handle(cx).is_focused(window);
    controls::field(focused, tokens).w_full().child(
        gpui_kit::component::input::Input::new(state)
            .appearance(false)
            .w_full(),
    )
}

/// Send the raw error of a Night Light failure to the log and to
/// Diagnostics, and hand back the mishap whose sentence the row shows.
fn report_night_light(
    shell: &Entity<ShellApp>,
    mishap: Mishap,
    detail: &crate::Failure,
    cx: &mut gpui_kit::App,
) -> Mishap {
    let action = mishap.action();
    warn!("{action} failed: {detail}");
    shell.update(cx, |shell, _| {
        shell.failure_history.record(action, detail.clone());
    });
    mishap
}

// region:    --- Browse

impl SettingsPanel {
    /// Ask the desktop portal for the slideshow folder, on the chooser's
    /// worker. GPUI's own prompt would make the panel the chooser's parent,
    /// which no layer surface can be.
    fn browse_slideshow_folder(&mut self, cx: &mut Context<Self>) {
        if self.choosing_folder.is_some() {
            return;
        }
        if self.folder_chooser.is_none() {
            if self.shell.read(cx).offline_mode {
                let offline = crate::Error::custom("The folder chooser is unavailable offline");
                return self.fail_browse(offline, cx);
            }
            match file_chooser::watch() {
                Ok(worker) => self.connect_folder_chooser(worker, cx),
                Err(error) => {
                    error!("could not start the folder chooser worker: {error}");
                    return self.fail_browse(crate::Error::from(error), cx);
                }
            }
        }
        let (keep, wanted) = async_channel::bounded(1);
        let request = file_chooser::Request {
            title: "Select slideshow folder".to_owned(),
            wanted,
        };
        let sent = self
            .folder_chooser
            .as_ref()
            .is_some_and(|chooser| chooser.try_send(request).is_ok());
        if sent {
            self.set_choosing_folder(Some(keep), cx);
        } else {
            self.folder_chooser = None;
            self.fail_browse(crate::Error::custom("The folder chooser stopped"), cx);
        }
    }

    /// Use `worker` for every folder request, and apply its answers as they
    /// arrive.
    pub(in crate::ui) fn connect_folder_chooser(
        &mut self,
        (requests, answers): (
            std::sync::mpsc::SyncSender<file_chooser::Request>,
            async_channel::Receiver<file_chooser::Answer>,
        ),
        cx: &mut Context<Self>,
    ) {
        self.folder_chooser = Some(requests);
        cx.spawn(async move |panel, cx| {
            while let Ok(answer) = answers.recv().await {
                let applied = panel.update(cx, |panel, cx| panel.apply_folder_choice(answer, cx));
                if applied.is_err() {
                    return;
                }
            }
            let _ = panel.update(cx, |panel, cx| {
                panel.folder_chooser = None;
                panel.set_choosing_folder(None, cx);
            });
        })
        .detach();
        // A panel that goes away while its chooser is open, as it does when
        // the person leaves the Settings page, lets the menu's click target
        // take presses again.
        cx.on_release(|panel, cx| {
            if panel.choosing_folder.is_some() {
                panel
                    .shell
                    .update(cx, |shell, _| shell.set_chooser_open(false));
            }
        })
        .detach();
    }

    /// Keep `hold` on the chooser that opened, or none once it is gone, and
    /// tell the shell, which takes clicks outside the menu only while no
    /// chooser is open.
    fn set_choosing_folder(
        &mut self,
        hold: Option<async_channel::Sender<()>>,
        cx: &mut Context<Self>,
    ) {
        let open = hold.is_some();
        self.choosing_folder = hold;
        self.shell
            .update(cx, |shell, _| shell.set_chooser_open(open));
    }

    /// Fill the slideshow folder field with the chosen folder. A cancelled
    /// chooser changes nothing.
    fn apply_folder_choice(&mut self, answer: file_chooser::Answer, cx: &mut Context<Self>) {
        self.set_choosing_folder(None, cx);
        match answer {
            Ok(Choice::Folder(path)) => {
                self.pending_browse_path = Some(path.to_string_lossy().into_owned());
                cx.notify();
            }
            Ok(Choice::Cancelled) => {}
            Err(failure) => self.fail_browse(failure, cx),
        }
    }

    /// The text in the slideshow folder field.
    #[cfg(test)]
    pub(in crate::ui) fn slideshow_folder(&self, cx: &gpui_kit::App) -> String {
        self.slideshow_folder_state.read(cx).value().to_string()
    }

    /// Tell the person to type the path, and pass the raw error on to
    /// Diagnostics and the log.
    fn fail_browse(&mut self, detail: impl Into<crate::Failure>, cx: &mut Context<Self>) {
        let detail = detail.into();
        self.shell.update(cx, |shell, cx| {
            shell
                .osd
                .fail(Mishap::ChooseFolder, detail, &mut shell.failure_history);
            cx.notify();
        });
    }
}

// endregion: --- Browse

impl SettingsPanel {
    /// The Wallpaper page. It owns the wallpaper path, folder, and interval.
    fn wallpaper_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, ink, secondary) = materials::frost_palette(tokens);

        let on_browse = cx.listener(|panel, _, _, cx| panel.browse_slideshow_folder(cx));

        let on_apply_static = {
            let shell = self.shell.clone();
            let state = self.static_path_state.clone();
            cx.listener(move |panel, _, _, cx| {
                let path = state.read(cx).value().to_string();
                let fit = panel.wallpaper_fit;
                let _generation =
                    shell.update(cx, |app, _| app.apply_wallpaper_static_user_with(path, fit));
                panel.pending = true;
                panel.status = Some("Applying...".to_owned());
                cx.notify();
            })
        };

        let on_apply_slideshow = {
            let shell = self.shell.clone();
            let folder_state = self.slideshow_folder_state.clone();
            let interval_state = self.interval_state.clone();
            cx.listener(move |panel, _, _, cx| {
                let folder = folder_state.read(cx).value().to_string();
                let interval_str = interval_state.read(cx).value().to_string();
                let interval: u64 = interval_str.parse().unwrap_or(0);
                let fit = panel.wallpaper_fit;
                let shuffle = panel.wallpaper_shuffle;
                match shell.update(cx, |app, _| {
                    app.apply_wallpaper_slideshow_user_with(folder.clone(), interval, fit, shuffle)
                }) {
                    Ok(_) => {
                        panel.pending = true;
                        panel.status = Some("Applying...".to_owned());
                        cx.notify();
                    }
                    Err(error) => {
                        panel.status = Some(format!("Error: {error}"));
                        cx.notify();
                    }
                }
            })
        };

        let on_fit_fill = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Fill;
            cx.notify();
        });
        let on_fit_fit = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Fit;
            cx.notify();
        });
        let on_fit_cover = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Cover;
            cx.notify();
        });
        let on_fit_center = cx.listener(|panel, _, _, cx| {
            panel.wallpaper_fit = crate::services::wallpaper::WallpaperFit::Center;
            cx.notify();
        });

        let shuffle = self.wallpaper_shuffle;
        let on_toggle_shuffle = cx.listener(move |panel, _, _, cx| {
            panel.wallpaper_shuffle = !shuffle;
            cx.notify();
        });

        let (slideshow_active, slideshow_paused) = {
            let shell = self.shell.read(cx);
            (
                shell.wallpaper_slideshow_active(),
                shell.wallpaper_slideshow_paused(),
            )
        };
        let on_toggle_pause = {
            let shell = self.shell.clone();
            cx.listener(move |panel, _, _, cx| {
                let paused = shell.update(cx, |app, _| app.toggle_wallpaper_slideshow_pause());
                panel.status = Some(if paused {
                    "Slideshow paused".to_owned()
                } else {
                    "Slideshow resumed".to_owned()
                });
                cx.notify();
            })
        };

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_color(ink).text_size(px(12.0)).child("Fit:"))
            .child(
                controls::segmented("wallpaper-fit", tokens)
                    .self_start()
                    .child(choice_button(
                        "fit-fill",
                        "Fill",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fill,
                        on_fit_fill,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-fit",
                        "Fit",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fit,
                        on_fit_fit,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-cover",
                        "Cover",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Cover,
                        on_fit_cover,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-center",
                        "Center",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Center,
                        on_fit_center,
                        tokens,
                    )),
            )
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(11.0))
                    .child("Fit and shuffle apply with the wallpaper action."),
            )
            .child(toggle_row(
                "Shuffle slideshow",
                self.wallpaper_shuffle,
                on_toggle_shuffle,
                tokens,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Static path:"),
                    )
                    .child(text_field(&self.static_path_state, tokens, window, cx))
                    .child(
                        materials::primary_control("apply-static", tokens)
                            .self_start()
                            .on_click(on_apply_static)
                            .child("Apply Static"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Slideshow folder:"),
                    )
                    .child(text_field(&self.slideshow_folder_state, tokens, window, cx))
                    .child(
                        controls::ghost("browse-slideshow", tokens, ControlState::Resting)
                            .self_start()
                            .on_click(on_browse)
                            .child("Browse"),
                    )
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Interval (seconds):"),
                    )
                    .child(text_field(&self.interval_state, tokens, window, cx))
                    .child(
                        materials::primary_control("apply-slideshow", tokens)
                            .debug_selector(|| "apply-slideshow".to_owned())
                            .self_start()
                            .on_click(on_apply_slideshow)
                            .child("Apply Slideshow"),
                    )
                    .child(if slideshow_active {
                        controls::ghost("toggle-slideshow-pause", tokens, ControlState::Resting)
                            .self_start()
                            .on_click(on_toggle_pause)
                            .child(if slideshow_paused {
                                "Resume Slideshow"
                            } else {
                                "Pause Slideshow"
                            })
                    } else {
                        div()
                            .id("slideshow-pause-unavailable")
                            .text_color(secondary)
                            .text_size(px(12.0))
                            .child("Start a slideshow to enable pause and resume.")
                    }),
            )
    }

    /// The Appearance page. It owns the material preferences.
    fn appearance_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let on_apply = cx.listener(|panel, _, _, cx| {
            panel.apply_pending_config(cx);
        });

        let reduced_transparency = self.appearance.reduced_transparency;
        let high_contrast = self.appearance.high_contrast;
        let power_saver = self.appearance.power_saver;
        let reduced_motion = self.appearance.reduced_motion;

        let on_toggle_reduced_transparency = cx.listener(move |panel, _, _, cx| {
            panel.appearance.reduced_transparency = !reduced_transparency;
            cx.notify();
        });
        let on_toggle_high_contrast = cx.listener(move |panel, _, _, cx| {
            panel.appearance.high_contrast = !high_contrast;
            cx.notify();
        });
        let on_toggle_power_saver = cx.listener(move |panel, _, _, cx| {
            panel.appearance.power_saver = !power_saver;
            cx.notify();
        });
        let on_toggle_reduced_motion = cx.listener(move |panel, _, _, cx| {
            panel.appearance.reduced_motion = !reduced_motion;
            cx.notify();
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Appearance"),
            )
            .child(toggle_row(
                "Reduced transparency",
                self.appearance.reduced_transparency,
                on_toggle_reduced_transparency,
                tokens,
            ))
            .child(toggle_row(
                "High contrast",
                self.appearance.high_contrast,
                on_toggle_high_contrast,
                tokens,
            ))
            .child(toggle_row(
                "Power saver",
                self.appearance.power_saver,
                on_toggle_power_saver,
                tokens,
            ))
            .child(toggle_row(
                "Reduced motion",
                self.appearance.reduced_motion,
                on_toggle_reduced_motion,
                tokens,
            ))
            .child(toggle_row(
                "Use wallpaper accent",
                self.appearance.wallpaper_accent,
                cx.listener(|panel, _, _, cx| {
                    panel.appearance.wallpaper_accent = !panel.appearance.wallpaper_accent;
                    cx.notify();
                }),
                tokens,
            ))
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Materials"),
            )
            .child(self.tuning_row(Tuning::GlassOpacity, tokens, ink, secondary, cx))
            .child(self.tuning_row(Tuning::FrostOpacity, tokens, ink, secondary, cx))
            .child(self.tuning_row(Tuning::MinCornerRadius, tokens, ink, secondary, cx))
            .child(
                materials::primary_control("apply-appearance", tokens)
                    .self_start()
                    .on_click(on_apply)
                    .child("Apply Appearance"),
            )
    }

    /// One tuning setting: its value, steps down and up, a way back to auto,
    /// and what the shell draws with it now.
    fn tuning_row(
        &self,
        tuning: Tuning,
        tokens: &Tokens,
        ink: gpui_kit::Rgba,
        secondary: gpui_kit::Rgba,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let knob = tuning.knob(&self.appearance);
        let auto = tuning.auto(tokens);
        let unit = tuning.unit();
        // Glass is the bar's material, so its caption reports the bar's
        // tokens. The others report this panel's.
        let caption = match tuning {
            Tuning::GlassOpacity => tuning.caption(&self.shell.read(cx).bar_backdrop_tokens()),
            Tuning::FrostOpacity | Tuning::MinCornerRadius => tuning.caption(tokens),
        };
        let value = match knob {
            Knob::Auto => format!("Auto ({auto}{unit})"),
            Knob::Set(value) => format!("{value}{unit}"),
        };
        let label = tuning.label();
        let step = |id: &'static str, text: &'static str, name: &'static str, up: bool| {
            controls::ghost(id, tokens, ControlState::Resting)
                .aria_label(format!("{name} {label}"))
                .child(text)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    let current = tuning.knob(&panel.appearance).value().unwrap_or(auto);
                    let next = if up {
                        current.saturating_add(tuning.step()).min(tuning.max())
                    } else {
                        current.saturating_sub(tuning.step())
                    };
                    *tuning.knob_mut(&mut panel.appearance) = Knob::Set(next);
                    cx.notify();
                }))
        };
        let (down_id, up_id, auto_id) = tuning.ids();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(ink)
                    .text_size(px(12.0))
                    .child(div().flex_1().child(label))
                    .child(
                        div()
                            .min_w(px(72.))
                            .text_right()
                            .text_color(secondary)
                            .child(value),
                    )
                    .child(step(down_id, "−", "Decrease", false))
                    .child(step(up_id, "+", "Increase", true))
                    .child(
                        controls::ghost(
                            auto_id,
                            tokens,
                            if knob == Knob::Auto {
                                ControlState::Selected
                            } else {
                                ControlState::Resting
                            },
                        )
                        .aria_selected(knob == Knob::Auto)
                        .aria_label(format!("{label} follows the theme"))
                        .child("Auto")
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            *tuning.knob_mut(&mut panel.appearance) = Knob::Auto;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(secondary)
                    .child(caption),
            )
    }

    /// The Shell page. It owns the bar layout choices.
    fn shell_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, ink, secondary) = materials::frost_palette(tokens);
        let on_apply = cx.listener(|panel, _, _, cx| {
            let limit = panel.dock_limit_state.read(cx).value().trim().to_string();
            match limit.parse::<u32>() {
                Ok(value) => {
                    panel.shell_settings.dock_max_items = value;
                    let output = panel.bar_output_state.read(cx).value().trim().to_owned();
                    panel.shell_settings.bar_output = (!output.is_empty()).then_some(output);
                    panel.apply_pending_config(cx);
                }
                Err(_) => {
                    panel.status = Some("Error: the dock item limit must be a number".to_owned());
                    cx.notify();
                }
            }
        });

        let clock_24 = self.shell_settings.clock_format;
        let date_display = self.shell_settings.date_display;
        let on_clock_24 = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clock_format =
                crate::services::shell_config::ClockFormat::TwentyFourHour;
            cx.notify();
        });
        let on_clock_12 = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clock_format =
                crate::services::shell_config::ClockFormat::TwelveHour;
            cx.notify();
        });
        let on_date_short = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Short;
            cx.notify();
        });
        let on_date_long = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Long;
            cx.notify();
        });
        let on_date_hidden = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.date_display = crate::services::shell_config::DateDisplay::Hidden;
            cx.notify();
        });
        let _ = (clock_24, date_display);

        let (output_names, current_bar_output) = {
            let shell = self.shell.read(cx);
            (shell.output_names(), shell.current_bar_output())
        };
        let on_auto_output = cx.listener(|panel, _, _, cx| {
            panel.pending_bar_output = Some(String::new());
            panel.shell_settings.bar_output = None;
            cx.notify();
        });
        let mut output_buttons = controls::segmented("bar-output", tokens)
            .self_start()
            .child(choice_button(
                "bar-output-auto",
                "Automatic",
                self.shell_settings.bar_output.is_none(),
                on_auto_output,
                tokens,
            ));
        for output in output_names {
            let selected = self.shell_settings.bar_output.as_deref() == Some(output.as_str());
            let output_for_click = output.clone();
            let on_output = cx.listener(move |panel, _, _, cx| {
                panel.pending_bar_output = Some(output_for_click.clone());
                panel.shell_settings.bar_output = Some(output_for_click.clone());
                cx.notify();
            });
            output_buttons = output_buttons.child(choice_button(
                &format!("bar-output-{output}"),
                &output,
                selected,
                on_output,
                tokens,
            ));
        }

        let show_keyboard_layout = self.shell_settings.show_keyboard_layout;
        let show_volume = self.shell_settings.show_volume;
        let show_brightness = self.shell_settings.show_brightness;
        let show_battery = self.shell_settings.show_battery;
        let always_show_battery = self.shell_settings.always_show_battery_on_bar;
        let show_media = self.shell_settings.show_media;
        let show_tray = self.shell_settings.show_tray;
        let show_dock = self.shell_settings.show_dock;
        let show_launcher = self.shell_settings.show_launcher;
        let clipboard_history = self.shell_settings.clipboard_history;

        let shell = self.shell.read(cx);
        let favorites = shell
            .shell_config
            .shell
            .dock_pins
            .iter()
            .map(|id| {
                let name = shell
                    .app_catalog()
                    .get(id)
                    .map_or_else(|| id.clone(), |entry| entry.name.clone());
                (id.clone(), name)
            })
            .collect::<Vec<_>>();
        let mut dock_pins = div().flex().flex_col().gap_1();
        if !favorites.is_empty() {
            dock_pins = dock_pins.child(
                div()
                    .text_sm()
                    .text_color(secondary)
                    .child("Dock favorites"),
            );
        }
        for (id, name) in favorites {
            dock_pins = dock_pins.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(ink)
                            .child(name.clone()),
                    )
                    .child(
                        controls::ghost(
                            format!("remove-dock-pin-{id}"),
                            tokens,
                            ControlState::Resting,
                        )
                        .aria_label(format!("Remove {name} from dock"))
                        .child("Remove")
                        .on_click(cx.listener(move |panel, _, _, cx| {
                            panel
                                .shell
                                .update(cx, |shell, cx| shell.set_dock_pin(&id, false, cx));
                        })),
                    ),
            );
        }

        let on_toggle_keyboard_layout = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_keyboard_layout = !show_keyboard_layout;
            cx.notify();
        });
        let on_toggle_volume = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_volume = !show_volume;
            cx.notify();
        });
        let on_toggle_brightness = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_brightness = !show_brightness;
            cx.notify();
        });
        let on_toggle_battery = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_battery = !show_battery;
            cx.notify();
        });
        let on_toggle_always_show_battery = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.always_show_battery_on_bar = !always_show_battery;
            cx.notify();
        });
        let on_toggle_media = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_media = !show_media;
            cx.notify();
        });
        let on_toggle_tray = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_tray = !show_tray;
            cx.notify();
        });
        let on_toggle_dock = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_dock = !show_dock;
            cx.notify();
        });
        let on_toggle_launcher = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.show_launcher = !show_launcher;
            cx.notify();
        });
        let on_toggle_clipboard_history = cx.listener(move |panel, _, _, cx| {
            panel.shell_settings.clipboard_history = !clipboard_history;
            cx.notify();
        });

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.0))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Shell"),
            )
            .child(
                controls::segmented("clock-format", tokens)
                    .self_start()
                    .child(choice_button(
                        "clock-24",
                        "24-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwentyFourHour,
                        on_clock_24,
                        tokens,
                    ))
                    .child(choice_button(
                        "clock-12",
                        "12-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwelveHour,
                        on_clock_12,
                        tokens,
                    )),
            )
            .child(
                controls::segmented("date-display", tokens)
                    .self_start()
                    .child(choice_button(
                        "date-short",
                        "Short date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Short,
                        on_date_short,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-long",
                        "Long date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Long,
                        on_date_long,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-hidden",
                        "No date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Hidden,
                        on_date_hidden,
                        tokens,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Bar output (empty means automatic):"),
                    )
                    .child(text_field(&self.bar_output_state, tokens, window, cx))
                    .child(output_buttons)
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .child(match current_bar_output {
                                Some(output) => format!("Current bar output: {output}."),
                                None => "Current bar output: pending.".to_owned(),
                            }),
                    )
                    .child(
                        div()
                            .text_color(secondary)
                            .text_size(px(11.0))
                            .child("Automatic keeps the bar on its current display until it disconnects. A preferred display takes priority when available."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(ink)
                            .text_size(px(12.0))
                            .child("Dock items (1-20):"),
                    )
                    .child(text_field(&self.dock_limit_state, tokens, window, cx)),
            )
            .child(toggle_row(
                "Keyboard layout",
                self.shell_settings.show_keyboard_layout,
                on_toggle_keyboard_layout,
                tokens,
            ))
            .child(toggle_row(
                "Volume",
                self.shell_settings.show_volume,
                on_toggle_volume,
                tokens,
            ))
            .child(toggle_row(
                "Brightness",
                self.shell_settings.show_brightness,
                on_toggle_brightness,
                tokens,
            ))
            .child(toggle_row(
                "Battery in system menu",
                self.shell_settings.show_battery,
                on_toggle_battery,
                tokens,
            ))
            .child(toggle_row(
                "Always show battery on bar",
                self.shell_settings.always_show_battery_on_bar,
                on_toggle_always_show_battery,
                tokens,
            ))
            .child(toggle_row(
                "Media",
                self.shell_settings.show_media,
                on_toggle_media,
                tokens,
            ))
            .child(toggle_row(
                "System tray",
                self.shell_settings.show_tray,
                on_toggle_tray,
                tokens,
            ))
            .child(toggle_row(
                "Dock",
                self.shell_settings.show_dock,
                on_toggle_dock,
                tokens,
            ))
            .when(!self.shell.read(cx).shell_config.shell.dock_pins.is_empty(), |page| page.child(dock_pins))
            .child(toggle_row(
                "Show Apps button",
                self.shell_settings.show_launcher,
                on_toggle_launcher,
                tokens,
            ))
            .child(toggle_row(
                "Clipboard history (in memory only)",
                self.shell_settings.clipboard_history,
                on_toggle_clipboard_history,
                tokens,
            ))
            .child(toggle_row(
                "Weather for Lima (wttr.in)",
                self.shell_settings.show_weather,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.show_weather = !panel.shell_settings.show_weather;
                    cx.notify();
                }),
                tokens,
            ))
            .child(toggle_row(
                "Show Caps Lock and Num Lock",
                self.shell_settings.show_lock_keys,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.show_lock_keys = !panel.shell_settings.show_lock_keys;
                    cx.notify();
                }),
                tokens,
            ))
            .child(toggle_row(
                "Reveal dock at the bottom edge",
                self.shell_settings.dock_edge_reveal,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.dock_edge_reveal = !panel.shell_settings.dock_edge_reveal;
                    cx.notify();
                }),
                tokens,
            ))
            .child(self.night_light_row(tokens, cx))
            .child(
                materials::primary_control("apply-shell", tokens).self_start()
                    .on_click(on_apply)
                    .child("Apply Shell"),
            )
    }
}

// region:    --- Tuning

impl Tuning {
    fn label(self) -> &'static str {
        match self {
            Self::GlassOpacity => "Glass opacity",
            Self::FrostOpacity => "Frost opacity",
            Self::MinCornerRadius => "Smallest corner radius",
        }
    }

    /// The element ids of the decrease, increase, and auto buttons.
    fn ids(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::GlassOpacity => (
                "glass-opacity-down",
                "glass-opacity-up",
                "glass-opacity-auto",
            ),
            Self::FrostOpacity => (
                "frost-opacity-down",
                "frost-opacity-up",
                "frost-opacity-auto",
            ),
            Self::MinCornerRadius => (
                "min-corner-radius-down",
                "min-corner-radius-up",
                "min-corner-radius-auto",
            ),
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::GlassOpacity | Self::FrostOpacity => "%",
            Self::MinCornerRadius => " px",
        }
    }

    fn step(self) -> u8 {
        match self {
            Self::GlassOpacity | Self::FrostOpacity => 5,
            Self::MinCornerRadius => 1,
        }
    }

    fn max(self) -> u8 {
        match self {
            Self::GlassOpacity | Self::FrostOpacity => 100,
            Self::MinCornerRadius => MAX_MIN_CORNER_RADIUS,
        }
    }

    fn knob(self, appearance: &AppearanceSettings) -> Knob {
        match self {
            Self::GlassOpacity => appearance.glass_opacity,
            Self::FrostOpacity => appearance.frost_opacity,
            Self::MinCornerRadius => appearance.min_corner_radius,
        }
    }

    fn knob_mut(self, appearance: &mut AppearanceSettings) -> &mut Knob {
        match self {
            Self::GlassOpacity => &mut appearance.glass_opacity,
            Self::FrostOpacity => &mut appearance.frost_opacity,
            Self::MinCornerRadius => &mut appearance.min_corner_radius,
        }
    }

    /// The value `"auto"` stands for: the token's own.
    fn auto(self, tokens: &Tokens) -> u8 {
        let meniscus = tokens.meniscus();
        match self {
            Self::GlassOpacity => meniscus.glass.opacity.percent(),
            Self::FrostOpacity => meniscus.frost.popover_opacity.percent(),
            Self::MinCornerRadius => meniscus.radii.minimum.round().clamp(0., 255.) as u8,
        }
    }

    /// What the shell draws with the applied setting.
    fn caption(self, tokens: &Tokens) -> String {
        let preferences = tokens.preferences();
        let solid = preferences.reduced_transparency || preferences.high_contrast;
        let (surface, drawn) = match self {
            Self::GlassOpacity => ("The bar", tokens.opacity.glass),
            Self::FrostOpacity => ("This panel", tokens.opacity.frost),
            Self::MinCornerRadius => {
                return format!("Corners inside panels are {} px.", tokens.inset_radius());
            }
        };
        if solid {
            "Solid while reduced transparency or high contrast is on.".to_owned()
        } else {
            format!(
                "{surface} is drawn at {drawn}, raised as far as its text needs to read at 4.5:1 over what is behind it."
            )
        }
    }
}

// endregion: --- Tuning

/// One on/off setting: a toggle that flips it.
fn toggle_row(
    label: &str,
    value: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    tokens: &Tokens,
) -> impl IntoElement {
    controls::toggle(format!("toggle-{label}"), label.to_owned(), value, tokens).on_click(on_click)
}

/// One choice of a segmented control.
fn choice_button(
    id: &str,
    label: &str,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    tokens: &Tokens,
) -> impl IntoElement {
    controls::segment(id.to_owned(), label.to_owned(), selected, tokens).on_click(on_click)
}

/// One Settings page's tab. The page shown draws the selection hug.
fn page_tab(
    id: &str,
    label: &str,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    tokens: &Tokens,
) -> impl IntoElement {
    controls::ghost(
        id.to_owned(),
        tokens,
        if selected {
            ControlState::Selected
        } else {
            ControlState::Resting
        },
    )
    .role(Role::Tab)
    .aria_selected(selected)
    .on_click(on_click)
    .child(label.to_owned())
}
