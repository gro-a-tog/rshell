//! The optional greetd login view.

use std::path::PathBuf;

use gpui_kit::{
    App, Bounds, Context, Entity, IntoElement, Render, Window, WindowBounds, WindowOptions,
    component::input::{Input, InputState},
    div,
    prelude::*,
    px, size,
};

use log::warn;

use crate::{
    Result,
    services::greetd::{self, Update},
    theme::{Meniscus, Tokens, manifest, materials},
};

#[derive(Clone)]
pub(crate) struct Config {
    user: String,
    cmd: Vec<String>,
    socket: PathBuf,
}

impl Config {
    pub(crate) fn from_args(mut args: impl Iterator<Item = String>) -> Result<Self> {
        const USAGE: &str = "usage: rshell --greeter USER -- COMMAND [ARG ...]";
        let user = args
            .next()
            .filter(|user| !user.trim().is_empty())
            .ok_or(USAGE)?;
        if args.next().as_deref() != Some("--") {
            return Err(USAGE.into());
        }
        let cmd: Vec<_> = args.collect();
        if cmd.first().is_none_or(|command| command.is_empty()) {
            return Err(USAGE.into());
        }
        let socket = std::env::var_os("GREETD_SOCK")
            .filter(|socket| !socket.is_empty())
            .map(PathBuf::from)
            .ok_or("GREETD_SOCK is required for greeter mode")?;
        Ok(Self { user, cmd, socket })
    }
}

/// Resolve the tokens the shell draws with: `tokens.toml` under the saved
/// appearance preferences. This reads files, so call it off the UI thread.
pub(crate) fn load_tokens() -> Tokens {
    let preferences = crate::services::shell_config::load()
        .appearance
        .to_preferences();
    let meniscus = manifest::load().unwrap_or_else(|error| {
        warn!("{error}; using the built-in tokens");
        Meniscus::default()
    });
    Tokens::new(meniscus, preferences)
}

pub(crate) fn open(
    config: Config,
    clock: chrono::DateTime<chrono::Local>,
    tokens: Tokens,
    cx: &mut App,
) -> Result<()> {
    let bounds = Bounds::centered(None, size(px(560.), px(440.)), cx);
    cx.open_window(
        WindowOptions {
            app_id: Some("rshell-greeter".into()),
            window_bounds: Some(WindowBounds::Fullscreen(bounds)),
            titlebar: None,
            ..Default::default()
        },
        |_, cx| {
            cx.new(|cx: &mut Context<Greeter>| {
                cx.spawn(async move |weak, cx| {
                    let mut clock = clock;
                    loop {
                        clock = crate::top_bar::sample_next_minute(clock, cx.background_executor())
                            .await;
                        if weak
                            .update(cx, |greeter, cx| {
                                greeter.clock = clock;
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
                let mut view = Greeter {
                    config,
                    clock,
                    tokens,
                    answer: None,
                    prompt: None,
                    input: None,
                    status: String::new(),
                };
                view.begin(cx);
                view
            })
        },
    )
    .map_err(|error| error.to_string())?;
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    Ok(())
}

struct Greeter {
    config: Config,
    clock: chrono::DateTime<chrono::Local>,
    tokens: Tokens,
    answer: Option<async_channel::Sender<String>>,
    prompt: Option<(String, bool)>,
    input: Option<Entity<InputState>>,
    status: String,
}

impl Greeter {
    fn begin(&mut self, cx: &mut Context<Self>) {
        if self.answer.is_some() {
            return;
        }
        let (answers, answer_rx) = async_channel::bounded(1);
        let (updates, update_rx) = async_channel::bounded(4);
        let config = self.config.clone();
        self.answer = Some(answers);
        self.status = "Waiting for authentication…".into();
        let worker = cx.background_executor().spawn(async move {
            greetd::authenticate(
                &config.socket,
                &config.user,
                &config.cmd,
                &updates,
                &answer_rx,
            );
        });
        cx.spawn(async move |view, cx| {
            while let Ok(update) = update_rx.recv().await {
                if view
                    .update(cx, |view, cx| {
                        match update {
                            Update::Prompt { text, secret } => view.prompt = Some((text, secret)),
                            Update::Notice(message) => view.status = message,
                            Update::Failed(error) => {
                                view.answer = None;
                                view.prompt = None;
                                view.input = None;
                                view.status = error.to_string();
                            }
                            Update::Started => cx.quit(),
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
            worker.await;
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(answer) = &self.answer else { return };
        let Some(input) = self.input.take() else {
            return;
        };
        let value = input.read(cx).value().to_string();
        self.prompt = None;
        self.status = "Waiting for authentication…".into();
        if answer.try_send(value).is_err() {
            self.answer = None;
            self.status = "Authentication connection closed".into();
        }
        cx.notify();
    }
}

impl Render for Greeter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.tokens.clone();
        let (_, ink, secondary) = materials::frost_palette(&tokens);
        let mut panel = div()
            .w(px(360.))
            .max_w_full()
            .flex()
            .flex_col()
            .gap_4()
            .text_color(ink)
            .child(
                div()
                    .text_2xl()
                    .child(crate::top_bar::format_time(self.clock, Default::default())),
            )
            .children(crate::top_bar::format_date(
                self.clock,
                crate::services::shell_config::DateDisplay::Long,
            ))
            .child(div().text_2xl().child(self.config.user.clone()))
            .child(div().text_color(secondary).child(self.status.clone()));
        if let Some((prompt, secret)) = &self.prompt {
            let input = self.input.get_or_insert_with(|| {
                let input = cx.new(|cx| InputState::new(window, cx).masked(*secret));
                input.update(cx, |state, cx| state.focus(window, cx));
                input
            });
            panel = panel
                .child(div().child(prompt.clone()))
                .child(Input::new(input))
                .child(
                    materials::primary_control("greeter-submit", &tokens)
                        .child("Continue")
                        .on_click(cx.listener(|view, _, _, cx| view.submit(cx))),
                );
        } else if self.answer.is_none() {
            panel = panel.child(
                materials::primary_control("greeter-retry", &tokens)
                    .child("Try Again")
                    .on_click(cx.listener(|view, _, _, cx| view.begin(cx))),
            );
        }
        div()
            .id("greeter")
            .font_features(materials::tabular_numbers())
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_8()
            .bg(materials::to_rgba(tokens.paper.background))
            .on_key_down(cx.listener(|view, event: &gpui_kit::KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" {
                    if view.prompt.is_some() {
                        view.submit(cx);
                    } else if view.answer.is_none() {
                        view.begin(cx);
                    }
                }
            }))
            .child(panel)
    }
}
