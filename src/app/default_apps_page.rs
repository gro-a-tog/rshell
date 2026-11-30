//! The Default Apps page of Settings.

use std::sync::mpsc::SyncSender;

use gpui_kit::{Context, Entity, FontWeight, IntoElement, Render, Window, div, prelude::*, px};
use log::error;

use super::ShellApp;
use crate::services::default_apps::{self, Category, Command, Reading, Update};
use crate::theme::{ControlState, materials};
use crate::{Error, Failure};

/// A request the worker has not answered yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Pending {
    Read,
    Change(Category),
}

/// What the page shows for one category.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Row {
    pub category: Category,

    /// The default application's name, or the state the row is in.
    pub value: String,

    /// Whether a click shows the row's choices.
    pub enabled: bool,

    /// The registered applications, listed while the row is open.
    pub choices: Vec<Choice>,

    /// Why the row is unavailable, or why its last change failed.
    pub note: Option<String>,
}

/// One application a category can open in.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Choice {
    /// Desktop file id.
    pub id: String,
    pub name: String,

    /// Whether this is the default in effect.
    pub selected: bool,
}

pub(super) struct DefaultAppsPage {
    shell: Entity<ShellApp>,

    /// The worker's queue. `None` before the page first opens and after the
    /// worker stops.
    commands: Option<SyncSender<Command>>,

    /// Why no worker runs.
    unavailable: Option<Failure>,

    /// The latest reading of each category. Empty until the first answer.
    readings: Vec<(Category, Reading)>,

    /// The request in flight. The page sends one at a time, so the next
    /// answer always belongs to it.
    pending: Option<Pending>,

    /// The category whose choices are listed.
    open: Option<Category>,

    /// The category whose last change failed, and why.
    change_error: Option<(Category, Failure)>,
}

impl DefaultAppsPage {
    pub(super) fn new(shell: Entity<ShellApp>) -> Self {
        Self {
            shell,
            commands: None,
            unavailable: None,
            readings: Vec::new(),
            pending: None,
            open: None,
            change_error: None,
        }
    }

    /// Show the page: start the worker on first use, then read every category.
    pub(super) fn open(&mut self, cx: &mut Context<Self>) {
        if self.commands.is_none() && self.unavailable.is_none() {
            if self.shell.read(cx).offline_mode {
                self.unavailable =
                    Some(Error::custom("Default apps are unavailable offline").into());
            } else {
                match default_apps::watch() {
                    Ok(worker) => self.connect(worker, cx),
                    Err(error) => {
                        error!("could not start the default apps worker: {error}");
                        self.unavailable = Some(Error::from(error).into());
                    }
                }
            }
        }
        self.request(Command::Read, Pending::Read, cx);
        cx.notify();
    }

    /// Use `worker` for every request, and apply its answers as they arrive.
    pub(super) fn connect(
        &mut self,
        (commands, updates): (SyncSender<Command>, async_channel::Receiver<Update>),
        cx: &mut Context<Self>,
    ) {
        self.commands = Some(commands);
        cx.spawn(async move |page, cx| {
            while let Ok(update) = updates.recv().await {
                if page.update(cx, |page, cx| page.apply(update, cx)).is_err() {
                    return;
                }
            }
            let _ = page.update(cx, |page, cx| page.stop(cx));
        })
        .detach();
    }

    /// List or hide the choices of `category`.
    pub(super) fn toggle_choices(&mut self, category: Category, cx: &mut Context<Self>) {
        self.open = (self.open != Some(category)).then_some(category);
        self.change_error = None;
        cx.notify();
    }

    /// Ask the worker to make `application` the default for `category`.
    pub(super) fn choose(
        &mut self,
        category: Category,
        application: String,
        cx: &mut Context<Self>,
    ) {
        self.change_error = None;
        let command = Command::SetDefault {
            category,
            application,
        };
        self.request(command, Pending::Change(category), cx);
    }

    /// What the page shows, one row per category.
    pub(super) fn rows(&self, cx: &gpui_kit::App) -> Vec<Row> {
        let catalog = self.shell.read(cx).app_catalog();
        let name = |id: &str| {
            catalog
                .get(id.strip_suffix(".desktop").unwrap_or(id))
                .map_or_else(|| id.to_owned(), |entry| entry.name.clone())
        };
        Category::ALL
            .into_iter()
            .map(|category| {
                let reading = self
                    .readings
                    .iter()
                    .find(|(read, _)| *read == category)
                    .map(|(_, reading)| reading);
                let association = reading.and_then(|reading| reading.as_ref().ok());
                let value = match (reading, association) {
                    _ if self.pending == Some(Pending::Change(category)) => "Changing…".to_owned(),
                    (_, Some(association)) => association
                        .default
                        .as_deref()
                        .map_or_else(|| "No default".to_owned(), name),
                    (None, _) if self.unavailable.is_none() => "Checking…".to_owned(),
                    _ => "Unavailable".to_owned(),
                };
                let choices = association
                    .map(|association| {
                        association
                            .applications
                            .iter()
                            .map(|id| Choice {
                                id: id.clone(),
                                name: name(id),
                                selected: association.default.as_ref() == Some(id),
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let note = self
                    .change_error
                    .as_ref()
                    .filter(|(failed, _)| *failed == category)
                    .map(|(_, error)| error)
                    .or_else(|| reading.and_then(|reading| reading.as_ref().err()))
                    .map(ToString::to_string);
                Row {
                    category,
                    value,
                    enabled: self.commands.is_some()
                        && self.pending.is_none()
                        && !choices.is_empty(),
                    choices,
                    note,
                }
            })
            .collect()
    }

    fn request(&mut self, command: Command, pending: Pending, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let Some(commands) = &self.commands else {
            return;
        };
        match commands.try_send(command) {
            Ok(()) => self.pending = Some(pending),
            // The queue holds the one request in flight, so it only refuses
            // a request once the worker is gone.
            Err(error) => {
                error!("the default apps worker refused a request: {error}");
                self.stop(cx);
            }
        }
        cx.notify();
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Read(readings) => self.readings = readings,
            Update::Changed {
                category,
                reading,
                error,
            } => {
                if let Some((_, current)) =
                    self.readings.iter_mut().find(|(read, _)| *read == category)
                {
                    *current = reading;
                }
                if error.is_none() {
                    self.open = None;
                }
                self.change_error = error.map(|error| (category, error));
            }
        }
        self.pending = None;
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.commands = None;
        self.pending = None;
        self.unavailable = Some(Error::custom("The default apps worker stopped").into());
        cx.notify();
    }
}

impl Render for DefaultAppsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = self.shell.read(cx).tokens().clone();
        let (_, _, secondary) = materials::frost_palette(&tokens);
        let caption = |text: String| div().text_size(px(12.)).text_color(secondary).child(text);
        let mut page = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_color(secondary)
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Default Apps"),
            )
            .child(caption(
                "Choose which apps open files and links for your user.".to_owned(),
            ))
            .children(
                self.unavailable
                    .as_ref()
                    .map(|reason| caption(reason.to_string())),
            );
        for (index, row) in self.rows(cx).into_iter().enumerate() {
            let category = row.category;
            let label = category.label();
            let state = if row.enabled {
                ControlState::Resting
            } else {
                ControlState::Disabled
            };
            page = page.child(
                materials::control(("default-app", index), &tokens, state)
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .aria_label(format!("{label}, {}", row.value))
                    .child(label)
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_color(secondary)
                            .child(row.value),
                    )
                    .when(row.enabled, |control| {
                        control.on_click(
                            cx.listener(move |page, _, _, cx| page.toggle_choices(category, cx)),
                        )
                    }),
            );
            if self.open == Some(category) {
                for choice in row.choices {
                    page = page.child(self.choice(choice, category, row.enabled, &tokens, cx));
                }
            }
            page = page.children(row.note.map(caption));
        }
        page
    }
}

impl DefaultAppsPage {
    /// One application under an open row. The default in effect is bold and
    /// labelled, so colour is not the only sign of it.
    fn choice(
        &self,
        choice: Choice,
        category: Category,
        enabled: bool,
        tokens: &crate::theme::Tokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (_, _, secondary) = materials::frost_palette(tokens);
        let label = category.label();
        let Choice { id, name, selected } = choice;
        let state = match (selected, enabled) {
            (true, _) => ControlState::Focused,
            (false, true) => ControlState::Resting,
            (false, false) => ControlState::Disabled,
        };
        materials::control(format!("default-app-choice-{id}"), tokens, state)
            .ml_3()
            .justify_between()
            .gap_2()
            .aria_label(if selected {
                format!("{label}: {name}, the default")
            } else {
                format!("{label}: {name}")
            })
            .when(selected, |control| control.font_weight(FontWeight::BOLD))
            .child(div().min_w(px(0.)).truncate().child(name))
            .when(selected, |control| {
                control.child(div().text_color(secondary).child("Default"))
            })
            .when(!selected && enabled, |control| {
                control.on_click(
                    cx.listener(move |page, _, _, cx| page.choose(category, id.clone(), cx)),
                )
            })
    }
}
