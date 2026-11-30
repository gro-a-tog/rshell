//! Settings pages and form state.

use gpui_kit::{Context, Entity, IntoElement, Render, Window, div, prelude::*, px, rgba};

use super::ShellApp;
use super::default_apps_page::DefaultAppsPage;
use crate::services::night_light;
use crate::services::shell_config::{AppearanceSettings, Knob, MAX_MIN_CORNER_RADIUS};
use crate::theme::{ControlState, Tokens, materials};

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

pub(super) struct SettingsPanel {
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
    pub(super) appearance: crate::services::shell_config::AppearanceSettings,

    /// The pending shell settings.
    shell_settings: crate::services::shell_config::ShellSettings,
    pub(super) status: Option<String>,
    pub(super) pending: bool,
    night_light_actions: Option<std::sync::mpsc::SyncSender<bool>>,
    night_light_status: Option<Result<night_light::State, crate::Failure>>,
    night_light_pending: Option<bool>,
    night_light_error: Option<crate::Failure>,
    pending_browse_path: Option<String>,
    pending_bar_output: Option<String>,

    /// The Default Apps page, which owns its own state and worker.
    pub(super) default_apps: Entity<DefaultAppsPage>,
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
        let (night_light_actions, night_light_status) = if shell.read(cx).offline_mode {
            (None, Some(Ok(night_light::State::Unavailable)))
        } else {
            match night_light::watch() {
                Ok((actions, updates)) => {
                    cx.spawn(async move |view, cx| {
                        while let Ok(update) = updates.recv().await {
                            if view
                                .update(cx, |panel, cx| {
                                    match update {
                                        night_light::Update::Status(status) => {
                                            panel.night_light_status = Some(status);
                                        }
                                        night_light::Update::Completed { status, error } => {
                                            panel.night_light_status = Some(status);
                                            panel.night_light_error = error;
                                            panel.night_light_pending = None;
                                        }
                                    }
                                    cx.notify();
                                })
                                .is_err()
                            {
                                return;
                            }
                        }
                        let _ = view.update(cx, |panel, cx| {
                            panel.night_light_actions = None;
                            panel.night_light_pending = None;
                            panel.night_light_status = Some(Err(crate::Error::custom(
                                "Night Light worker stopped",
                            )
                            .into()));
                            cx.notify();
                        });
                    })
                    .detach();
                    (Some(actions), None)
                }
                Err(error) => (None, Some(Err(crate::Error::from(error).into()))),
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
            night_light_error: None,
            pending_browse_path: None,
            pending_bar_output: None,
            default_apps,
            page: SettingsPage::Wallpaper,
        }
    }

    /// Show the Default Apps page and read the defaults in effect.
    pub(super) fn open_default_apps(&mut self, cx: &mut Context<Self>) {
        self.page = SettingsPage::DefaultApps;
        self.status = None;
        self.default_apps.update(cx, |page, cx| page.open(cx));
        cx.notify();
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
        let error = self
            .night_light_error
            .as_ref()
            .or_else(|| {
                self.night_light_status
                    .as_ref()
                    .and_then(|status| status.as_ref().err())
            })
            .map(ToString::to_string);
        let (_, _, secondary) = materials::frost_palette(tokens);
        div().flex().flex_col().gap_1().child(
            materials::control("settings-night-light", tokens, if target.is_none() {
                ControlState::Disabled
            } else if state == Some(State::Active) {
                ControlState::Focused
            } else {
                ControlState::Resting
            })
            .w_full()
            .justify_between()
            .aria_label(format!("Night Light, {value}"))
            .child("Night Light")
            .child(value)
            .when_some(target, |button, enabled| {
                button.on_click(cx.listener(move |panel, _, _, cx| {
                    if panel.night_light_pending.is_some() {
                        return;
                    }
                    if let Some(actions) = &panel.night_light_actions {
                        match actions.try_send(enabled) {
                            Ok(()) => {
                                panel.night_light_pending = Some(enabled);
                                panel.night_light_error = None;
                            }
                            Err(error) => {
                                panel.night_light_error =
                                    Some(crate::Error::custom_from_err(error).into());
                            }
                        }
                        cx.notify();
                    }
                }))
            })
        )
        .child(div().text_size(px(12.)).text_color(secondary)
            .child("Enable scheduled color adjustment for this session. Daytime can use a neutral temperature."))
        .children(error.map(|error| div().text_size(px(12.)).text_color(secondary).child(error)))
    }

    /// The pending configuration that the panel would apply.
    fn pending_config(&self) -> crate::services::shell_config::ShellConfig {
        crate::services::shell_config::ShellConfig {
            appearance: self.appearance,
            shell: self.shell_settings.clone(),
        }
    }

    /// Apply the pending configuration to the shell.
    pub(super) fn apply_pending_config(&mut self, cx: &mut Context<Self>) {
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
                .surface_tokens(super::system_menu::NAMESPACE, None, window);
        let (_, ink, secondary) = materials::frost_palette(&tokens);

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
            SettingsPage::Wallpaper => self.wallpaper_page(&tokens, cx).into_any_element(),
            SettingsPage::Appearance => self.appearance_page(&tokens, cx).into_any_element(),
            SettingsPage::Shell => self.shell_page(&tokens, cx).into_any_element(),
            SettingsPage::DefaultApps => self.default_apps.clone().into_any_element(),
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(choice_button(
                        "page-wallpaper",
                        "Wallpaper",
                        self.page == SettingsPage::Wallpaper,
                        on_page_wallpaper,
                        ink,
                        &tokens,
                    ))
                    .child(choice_button(
                        "page-appearance",
                        "Appearance",
                        self.page == SettingsPage::Appearance,
                        on_page_appearance,
                        ink,
                        &tokens,
                    ))
                    .child(choice_button(
                        "page-shell",
                        "Shell",
                        self.page == SettingsPage::Shell,
                        on_page_shell,
                        ink,
                        &tokens,
                    ))
                    .child(choice_button(
                        "page-default-apps",
                        "Default Apps",
                        self.page == SettingsPage::DefaultApps,
                        on_page_default_apps,
                        ink,
                        &tokens,
                    )),
            )
            .child(
                div()
                    .id("settings-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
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

impl SettingsPanel {
    /// The Wallpaper page. It owns the wallpaper path, folder, and interval.
    fn wallpaper_page(
        &mut self,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (_, ink, secondary) = materials::frost_palette(tokens);

        let on_browse = {
            cx.listener(move |_, _, _, cx| {
                let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Select slideshow folder".into()),
                });
                cx.spawn(async move |weak, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await
                        && let Some(path) = paths.first()
                    {
                        let _ = weak.update(cx, |panel, cx| {
                            panel.pending_browse_path = Some(path.to_string_lossy().to_string());
                            cx.notify();
                        });
                    }
                })
                .detach();
            })
        };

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
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "fit-fill",
                        "Fill",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fill,
                        on_fit_fill,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-fit",
                        "Fit",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Fit,
                        on_fit_fit,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-cover",
                        "Cover",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Cover,
                        on_fit_cover,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "fit-center",
                        "Center",
                        self.wallpaper_fit == crate::services::wallpaper::WallpaperFit::Center,
                        on_fit_center,
                        ink,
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
                ink,
                secondary,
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
                    .child(gpui_kit::component::input::Input::new(&self.static_path_state).w_full())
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
                    .child(
                        gpui_kit::component::input::Input::new(&self.slideshow_folder_state)
                            .w_full(),
                    )
                    .child(
                        materials::control(
                            "browse-slideshow",
                            tokens,
                            crate::theme::ControlState::Resting,
                        )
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
                    .child(gpui_kit::component::input::Input::new(&self.interval_state).w_full())
                    .child(
                        materials::primary_control("apply-slideshow", tokens)
                            .self_start()
                            .on_click(on_apply_slideshow)
                            .child("Apply Slideshow"),
                    )
                    .child(if slideshow_active {
                        materials::control(
                            "toggle-slideshow-pause",
                            tokens,
                            crate::theme::ControlState::Resting,
                        )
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
                ink,
                secondary,
            ))
            .child(toggle_row(
                "High contrast",
                self.appearance.high_contrast,
                on_toggle_high_contrast,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Power saver",
                self.appearance.power_saver,
                on_toggle_power_saver,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Reduced motion",
                self.appearance.reduced_motion,
                on_toggle_reduced_motion,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Use wallpaper accent",
                self.appearance.wallpaper_accent,
                cx.listener(|panel, _, _, cx| {
                    panel.appearance.wallpaper_accent = !panel.appearance.wallpaper_accent;
                    cx.notify();
                }),
                ink,
                secondary,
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
            materials::control(id, tokens, ControlState::Resting)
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
                        materials::control(
                            auto_id,
                            tokens,
                            if knob == Knob::Auto {
                                ControlState::Focused
                            } else {
                                ControlState::Resting
                            },
                        )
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
        let mut output_buttons = div().flex().gap_2().child(choice_button(
            "bar-output-auto",
            "Automatic",
            self.shell_settings.bar_output.is_none(),
            on_auto_output,
            ink,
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
                ink,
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
                        materials::control(
                            format!("remove-dock-pin-{id}"),
                            tokens,
                            crate::theme::ControlState::Resting,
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
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "clock-24",
                        "24-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwentyFourHour,
                        on_clock_24,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "clock-12",
                        "12-hour",
                        self.shell_settings.clock_format
                            == crate::services::shell_config::ClockFormat::TwelveHour,
                        on_clock_12,
                        ink,
                        tokens,
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(choice_button(
                        "date-short",
                        "Short date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Short,
                        on_date_short,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-long",
                        "Long date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Long,
                        on_date_long,
                        ink,
                        tokens,
                    ))
                    .child(choice_button(
                        "date-hidden",
                        "No date",
                        self.shell_settings.date_display
                            == crate::services::shell_config::DateDisplay::Hidden,
                        on_date_hidden,
                        ink,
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
                    .child(gpui_kit::component::input::Input::new(&self.bar_output_state).w_full())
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
                    .child(gpui_kit::component::input::Input::new(&self.dock_limit_state).w_full()),
            )
            .child(toggle_row(
                "Keyboard layout",
                self.shell_settings.show_keyboard_layout,
                on_toggle_keyboard_layout,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Volume",
                self.shell_settings.show_volume,
                on_toggle_volume,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Brightness",
                self.shell_settings.show_brightness,
                on_toggle_brightness,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Battery in system menu",
                self.shell_settings.show_battery,
                on_toggle_battery,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Always show battery on bar",
                self.shell_settings.always_show_battery_on_bar,
                on_toggle_always_show_battery,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Media",
                self.shell_settings.show_media,
                on_toggle_media,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "System tray",
                self.shell_settings.show_tray,
                on_toggle_tray,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Dock",
                self.shell_settings.show_dock,
                on_toggle_dock,
                ink,
                secondary,
            ))
            .when(!self.shell.read(cx).shell_config.shell.dock_pins.is_empty(), |page| page.child(dock_pins))
            .child(toggle_row(
                "Show Apps button",
                self.shell_settings.show_launcher,
                on_toggle_launcher,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Clipboard history (in memory only)",
                self.shell_settings.clipboard_history,
                on_toggle_clipboard_history,
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Weather for Lima (wttr.in)",
                self.shell_settings.show_weather,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.show_weather = !panel.shell_settings.show_weather;
                    cx.notify();
                }),
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Show Caps Lock and Num Lock",
                self.shell_settings.show_lock_keys,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.show_lock_keys = !panel.shell_settings.show_lock_keys;
                    cx.notify();
                }),
                ink,
                secondary,
            ))
            .child(toggle_row(
                "Reveal dock at the bottom edge",
                self.shell_settings.dock_edge_reveal,
                cx.listener(|panel, _, _, cx| {
                    panel.shell_settings.dock_edge_reveal = !panel.shell_settings.dock_edge_reveal;
                    cx.notify();
                }),
                ink,
                secondary,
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

/// Render one on/off setting row.
fn toggle_row(
    label: &str,
    value: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    ink: gpui_kit::Rgba,
    secondary: gpui_kit::Rgba,
) -> impl IntoElement {
    div()
        .id(format!("toggle-{label}"))
        .flex()
        .items_center()
        .justify_between()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .bg(rgba(0x00000000))
        .text_color(ink)
        .text_size(px(12.0))
        .cursor_pointer()
        .on_click(on_click)
        .child(label.to_owned())
        .child(
            div()
                .text_color(secondary)
                .text_size(px(12.0))
                .child(if value { "On" } else { "Off" }),
        )
}

/// Render one choice button.
fn choice_button(
    id: &str,
    label: &str,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    ink: gpui_kit::Rgba,
    tokens: &crate::theme::Tokens,
) -> impl IntoElement {
    materials::control(
        id.to_owned(),
        tokens,
        if selected {
            crate::theme::ControlState::Focused
        } else {
            crate::theme::ControlState::Resting
        },
    )
    .text_color(ink)
    .on_click(on_click)
    .child(label.to_owned())
}
