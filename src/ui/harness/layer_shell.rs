use std::{collections::HashMap, rc::Rc};

use gpui_kit::{
    AnyWindowHandle, App, Bounds, Context, DisplayEvent, DisplayId, Entity, FocusHandle, Focusable,
    Global, PlatformDisplay, Render, Subscription, Window, WindowBackgroundAppearance,
    WindowBounds, WindowOptions, component::button::ButtonVariants, div, layer_shell, point,
    prelude::*, px, rgba, size,
};

use crate::Result;

const NAMESPACE: &str = "rshell.layer-shell-test";
const SURFACE_SIZE: (f32, f32) = (800., 120.);
const CONTROL_REGION_SIZE: (f32, f32) = (360., 72.);
const EXCLUSIVE_ZONE: f32 = 36.;

pub use crate::domain::{OutputIdentity, SessionGeneration};

/// The key used for a per-output layer-shell surface.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SurfaceKey {
    pub output: OutputIdentity,
    pub generation: SessionGeneration,
}

/// A small registry that enforces the session and output boundary.
///
/// The registry is deliberately independent from GPUI windows. It makes the
/// lifecycle rule testable without a compositor and prevents a stale output
/// index from becoming a permanent identity.
#[derive(Debug)]
pub struct SurfaceRegistry<T> {
    generation: SessionGeneration,
    entries: HashMap<SurfaceKey, T>,
}

impl<T> SurfaceRegistry<T> {
    pub fn new(generation: SessionGeneration) -> Self {
        Self {
            generation,
            entries: HashMap::new(),
        }
    }

    pub fn generation(&self) -> SessionGeneration {
        self.generation
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_output(&self, output: &OutputIdentity) -> bool {
        self.entries
            .keys()
            .any(|key| key.generation == self.generation && &key.output == output)
    }

    pub fn insert(&mut self, output: OutputIdentity, value: T) -> Option<T> {
        self.entries.insert(
            SurfaceKey {
                output,
                generation: self.generation,
            },
            value,
        )
    }

    pub fn get(&self, output: &OutputIdentity) -> Option<&T> {
        self.entries.get(&SurfaceKey {
            output: output.clone(),
            generation: self.generation,
        })
    }

    pub fn remove_output(&mut self, output: &OutputIdentity) -> Vec<T> {
        let keys: Vec<_> = self
            .entries
            .keys()
            .filter(|key| key.generation == self.generation && &key.output == output)
            .cloned()
            .collect();

        keys.into_iter()
            .filter_map(|key| self.entries.remove(&key))
            .collect()
    }
}

/// A layer-shell window tracked by the adapter.
#[derive(Clone, Copy, Debug)]
struct SurfaceEntry {
    display_id: DisplayId,
    window: AnyWindowHandle,
}

/// Owns the layer-shell surfaces for one compositor session.
#[derive(Debug)]
pub struct LayerShellAdapter {
    registry: SurfaceRegistry<SurfaceEntry>,
}

impl Default for LayerShellAdapter {
    fn default() -> Self {
        Self {
            registry: SurfaceRegistry::new(SessionGeneration::INITIAL),
        }
    }
}

impl LayerShellAdapter {
    pub fn generation(&self) -> SessionGeneration {
        self.registry.generation()
    }

    pub fn surface_count(&self) -> usize {
        self.registry.len()
    }

    pub fn contains_output(&self, output: &OutputIdentity) -> bool {
        self.registry.contains_output(output)
    }

    pub fn register(
        &mut self,
        output: OutputIdentity,
        display_id: DisplayId,
        window: AnyWindowHandle,
    ) {
        self.registry
            .insert(output, SurfaceEntry { display_id, window });
    }

    pub fn remove_output(&mut self, output: &OutputIdentity) -> Vec<AnyWindowHandle> {
        self.registry
            .remove_output(output)
            .into_iter()
            .map(|entry| entry.window)
            .collect()
    }

    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    pub fn remove_display(&mut self, display_id: DisplayId) -> Vec<AnyWindowHandle> {
        let mut removed = Vec::new();
        let outputs: Vec<_> = self
            .registry
            .entries
            .keys()
            .filter(|key| key.generation == self.registry.generation)
            .filter_map(|key| {
                self.registry
                    .get(&key.output)
                    .filter(|entry| entry.display_id == display_id)
                    .map(|_| key.output.clone())
            })
            .collect();

        for output in outputs {
            removed.extend(self.remove_output(&output));
        }
        if self.registry.is_empty() {
            eprintln!("rshell layer-shell test: no layer surfaces remain");
        }
        removed
    }
}

/// Holds the test adapter for the lifetime of the application.
struct LayerShellTestGlobal {
    _entity: Entity<LayerShellTestApp>,
    _display_subscription: Subscription,
}

impl Global for LayerShellTestGlobal {}

/// The application-side test harness for S01.
pub struct LayerShellTestApp {
    adapter: LayerShellAdapter,
    underlay: Option<AnyWindowHandle>,
    underlay_focus: Option<FocusHandle>,
}

impl LayerShellTestApp {
    fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            adapter: LayerShellAdapter::default(),
            underlay: None,
            underlay_focus: None,
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let displays = cx.displays();
        if displays.is_empty() {
            return Err("the compositor reported no outputs".into());
        }

        self.open_underlay(displays[0].clone(), cx)?;
        self.reconcile_outputs(cx);
        if self.adapter.surface_count() == 0 {
            return Err("failed to open a layer-shell surface on any output".into());
        }
        Ok(())
    }

    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn open_underlay(
        &mut self,
        display: Rc<dyn PlatformDisplay>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let bounds = display.bounds();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                bounds.size,
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("rshell underlay".into()),
                ..Default::default()
            }),
            focus: true,
            app_id: Some("rshell-underlay".to_owned()),
            ..Default::default()
        };

        let handle = cx
            .open_window(options, |window, cx| {
                let view = cx.new(UnderlayView::new);
                window.focus(&view.focus_handle(cx), cx);
                view
            })
            .map_err(|error| format!("failed to open the underlay window: {error:#}"))?;

        let focus = handle
            .read(cx)
            .map_err(|error| format!("failed to read the underlay focus handle: {error:#}"))?
            .focus_handle
            .clone();

        self.underlay = Some(handle.into());
        self.underlay_focus = Some(focus);
        eprintln!(
            "rshell layer-shell test: underlay opened on display_id={:?}",
            display.id()
        );
        Ok(())
    }

    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn reconcile_outputs(&mut self, cx: &mut Context<Self>) {
        let displays = cx.displays();

        for display in displays {
            let identity = match display.uuid() {
                Ok(uuid) => OutputIdentity::new(uuid.to_string()),
                Err(error) => {
                    eprintln!(
                        "rshell layer-shell test: output {:?} has no stable UUID: {error:#}",
                        display.id()
                    );
                    continue;
                }
            };

            if self.adapter.contains_output(&identity) {
                continue;
            }

            match self.open_layer_surface(display, identity, cx) {
                Ok(()) => {}
                Err(error) => {
                    eprintln!("rshell layer-shell test: {error}");
                }
            }
        }
    }

    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn open_layer_surface(
        &mut self,
        display: Rc<dyn PlatformDisplay>,
        identity: OutputIdentity,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let display_id = display.id();
        let bounds = display.bounds();
        let underlay = self.underlay;
        let underlay_focus = self.underlay_focus.clone();
        let output_label = identity.as_str().to_owned();

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                bounds.origin,
                size(px(SURFACE_SIZE.0), px(SURFACE_SIZE.1)),
            ))),
            focus: false,
            show: true,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Top,
                anchor: layer_shell::Anchor::TOP | layer_shell::Anchor::LEFT,
                exclusive_zone: Some(px(EXCLUSIVE_ZONE)),
                exclusive_edge: Some(layer_shell::Anchor::TOP),
                margin: Some((px(0.), px(0.), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::OnDemand,
            }),
            display_id: Some(display_id),
            window_background: WindowBackgroundAppearance::Transparent,
            app_id: Some("rshell".to_owned()),
            ..Default::default()
        };

        let handle = cx
            .open_window(options, |window, cx| {
                let view = cx.new(|cx| {
                    LayerSurfaceView::new(cx, output_label.clone(), underlay, underlay_focus)
                });
                window.set_input_region(Some(&[view.read(cx).control_region]));
                view
            })
            .map_err(|error| {
                format!("failed to open layer surface for output {output_label}: {error:#}")
            })?;

        let window = AnyWindowHandle::from(handle);
        self.adapter.register(identity, display_id, window);
        eprintln!(
            "rshell layer-shell test: layer surface opened output={output_label} display_id={display_id:?} generation={} namespace={NAMESPACE} exclusive_zone={EXCLUSIVE_ZONE} input_region={CONTROL_REGION_SIZE:?} surfaces={}",
            self.adapter.generation().value(),
            self.adapter.surface_count()
        );
        Ok(())
    }

    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn handle_display_event(&mut self, event: DisplayEvent, cx: &mut Context<Self>) {
        eprintln!("rshell layer-shell test: display event={event:?}");
        // GPUI 0.3.11 does not expose compositor connection lifecycle events.
        // Output removal is hotplug, not proof that the compositor session changed.
        match event {
            DisplayEvent::Removed(display_id) => {
                let windows = self.adapter.remove_display(display_id);
                for window in windows {
                    if let Err(error) = window.update(cx, |_, window, _| window.remove_window()) {
                        eprintln!(
                            "rshell layer-shell test: failed to remove surface for display_id={display_id:?}: {error:#}"
                        );
                    }
                }
                eprintln!(
                    "rshell layer-shell test: display removed display_id={display_id:?}; session generation remains {}",
                    self.adapter.generation().value()
                );
            }
            DisplayEvent::Added(_) | DisplayEvent::Changed { .. } => {
                self.reconcile_outputs(cx);
            }
            _ => {}
        }
    }
}

/// Opens the S01 test harness.
pub fn open(cx: &mut App) -> Result<()> {
    let entity = cx.new(LayerShellTestApp::new);
    let subscription = cx.observe_displays({
        let entity = entity.clone();
        move |event, cx| {
            entity.update(cx, |app, cx| app.handle_display_event(event, cx));
        }
    });

    cx.set_global(LayerShellTestGlobal {
        _entity: entity.clone(),
        _display_subscription: subscription,
    });

    entity.update(cx, |app, cx| app.start(cx))
}

/// The ordinary xdg-shell window used to verify click-through and focus return.
struct UnderlayView {
    focus_handle: FocusHandle,
    clicks: usize,
}

impl UnderlayView {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            clicks: 0,
        }
    }
}

impl Focusable for UnderlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for UnderlayView {
    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let on_click = cx.listener(|view, _, _, cx| {
            view.clicks += 1;
            eprintln!(
                "rshell layer-shell test: underlay click count={}",
                view.clicks
            );
            cx.notify();
        });

        div()
            .id("underlay-click-target")
            .size_full()
            .bg(rgba(0x18202cff))
            .on_click(on_click)
            .child(
                div()
                    .p_4()
                    .child("rshell underlay: clicks outside the layer input region arrive here"),
            )
    }
}

/// The layer-shell surface and its real GPUI Kit controls.
struct LayerSurfaceView {
    output: String,
    underlay: Option<AnyWindowHandle>,
    underlay_focus: Option<FocusHandle>,
    control_region: Bounds<gpui_kit::Pixels>,
    last_bounds: Option<Bounds<gpui_kit::Pixels>>,
    clicks: usize,
}

impl LayerSurfaceView {
    fn new(
        _cx: &mut Context<Self>,
        output: String,
        underlay: Option<AnyWindowHandle>,
        underlay_focus: Option<FocusHandle>,
    ) -> Self {
        Self {
            output,
            underlay,
            underlay_focus,
            control_region: Bounds::new(
                point(px(0.), px(0.)),
                size(px(CONTROL_REGION_SIZE.0), px(CONTROL_REGION_SIZE.1)),
            ),
            last_bounds: None,
            clicks: 0,
        }
    }
}

impl Render for LayerSurfaceView {
    #[expect(
        clippy::disallowed_macros,
        reason = "the --layer-shell-test tool prints what it observes"
    )]
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = window.bounds();
        if self.last_bounds != Some(bounds) {
            eprintln!(
                "rshell layer-shell test: surface={} bounds={bounds:?}",
                self.output
            );
            window.set_input_region(Some(&[self.control_region]));
            self.last_bounds = Some(bounds);
        }

        let on_record_click = cx.listener(|view, _, _, cx| {
            view.clicks += 1;
            eprintln!(
                "rshell layer-shell test: layer control click output={} count={}",
                view.output, view.clicks
            );
            cx.notify();
        });

        let on_focus_underlay = cx.listener(|view, _, _, cx| {
            let Some(underlay) = view.underlay else {
                return;
            };
            let focus = view.underlay_focus.clone();
            let local_focus_requested = focus.is_some();
            if let Err(error) = underlay.update(cx, move |_, window, cx| {
                window.activate_window();
                if let Some(focus) = focus {
                    window.focus(&focus, cx);
                }
            }) {
                eprintln!(
                    "rshell layer-shell test: failed to request underlay activation: {error:#}"
                );
            } else {
                eprintln!(
                    "rshell layer-shell test: underlay activation requested output={} local_focus_requested={local_focus_requested}; compositor focus remains pending live verification",
                    view.output
                );
            }
        });

        let on_resize = cx.listener(|view, _, window, _| {
            window.resize(size(px(360.), px(72.)));
            eprintln!(
                "rshell layer-shell test: requested resize output={}",
                view.output
            );
        });

        div().size_full().child(
            div()
                .w(px(CONTROL_REGION_SIZE.0))
                .h(px(CONTROL_REGION_SIZE.1))
                .p_2()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .bg(rgba(0x293241f0))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            gpui_kit::component::button::Button::new(format!(
                                "record-{}-click",
                                self.output
                            ))
                            .primary()
                            .label("Record click")
                            .on_click(on_record_click),
                        )
                        .child(
                            gpui_kit::component::button::Button::new(format!(
                                "focus-{}-underlay",
                                self.output
                            ))
                            .label("Focus underlay")
                            .on_click(on_focus_underlay),
                        )
                        .child(
                            gpui_kit::component::button::Button::new(format!(
                                "resize-{}-surface",
                                self.output
                            ))
                            .label("Resize surface")
                            .on_click(on_resize),
                        ),
                )
                .child(
                    div()
                        .text_color(rgba(0xf2f4f8ff))
                        .child(format!("S01 output {}", self.output)),
                ),
        )
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_ui_harness_layer_shell_insert_scopes_surfaces_by_output_identity() -> Result<()> {
        // -- Setup & Fixtures
        let mut registry = SurfaceRegistry::new(SessionGeneration::INITIAL);
        let first = OutputIdentity::new("output-a");
        let second = OutputIdentity::new("output-b");

        // -- Exec
        registry.insert(first.clone(), 1);
        registry.insert(second.clone(), 2);

        // -- Check
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.get(&first), Some(&1));
        assert_eq!(registry.get(&second), Some(&2));
        assert!(registry.contains_output(&first));

        Ok(())
    }

    #[test]
    fn test_ui_harness_layer_shell_remove_output_keeps_other_outputs() -> Result<()> {
        // -- Setup & Fixtures
        let mut registry = SurfaceRegistry::new(SessionGeneration::INITIAL);
        let first = OutputIdentity::new("output-a");
        let second = OutputIdentity::new("output-b");
        registry.insert(first.clone(), 1);
        registry.insert(second.clone(), 2);

        // -- Exec
        let removed = registry.remove_output(&first);

        // -- Check
        assert_eq!(removed, vec![1]);
        assert!(!registry.contains_output(&first));
        assert!(registry.contains_output(&second));

        Ok(())
    }

    #[test]
    fn test_ui_harness_layer_shell_remove_output_last_keeps_session_generation() -> Result<()> {
        // -- Setup & Fixtures
        let mut registry = SurfaceRegistry::new(SessionGeneration::INITIAL);
        let output = OutputIdentity::new("output-a");
        registry.insert(output.clone(), 1);

        // -- Exec
        let removed = registry.remove_output(&output);

        // -- Check
        assert_eq!(removed, vec![1]);
        assert!(registry.is_empty());
        assert_eq!(registry.generation(), SessionGeneration::INITIAL);

        Ok(())
    }
}

// endregion: --- Tests
