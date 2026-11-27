//! Output routing policy for shell surfaces.
//!
//! The router keeps the compositor output name, focus state, and logical width
//! together. GPUI display IDs are resolved only after this policy chooses an
//! output. This keeps the selection rule testable without a display server.

use std::collections::{BTreeMap, BTreeSet};

use crate::services::hyprland::Monitor;

/// One compositor output known to the shell.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputRoute {
    name: String,
    focused: bool,
    origin: Option<[f32; 2]>,
    logical_width: Option<f32>,
    logical_height: Option<f32>,
}

impl OutputRoute {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether this output is the focused one.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The compositor's logical width, when a snapshot has supplied it.
    pub fn origin(&self) -> Option<[f32; 2]> {
        self.origin
    }

    pub fn logical_width(&self) -> Option<f32> {
        self.logical_width
    }

    pub fn logical_height(&self) -> Option<f32> {
        self.logical_height
    }
}

/// Selects the output that should carry an output-bound surface.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OutputRouter {
    outputs: BTreeMap<String, OutputRoute>,
}

impl OutputRouter {
    /// Replace the known outputs with a compositor snapshot.
    pub fn replace_monitors(&mut self, monitors: &[Monitor]) {
        self.outputs.clear();
        for monitor in monitors {
            let route = OutputRoute {
                name: monitor.name.clone(),
                focused: monitor.focused,
                origin: Some([monitor.x as f32, monitor.y as f32]),
                logical_width: Some(logical_dimension(monitor.width, monitor.scale)),
                logical_height: Some(logical_dimension(monitor.height, monitor.scale)),
            };
            self.outputs.insert(route.name.clone(), route);
        }
    }

    /// Record an output that appeared before its geometry snapshot arrived.
    pub fn add_monitor(&mut self, name: &str) {
        if name.is_empty() || self.outputs.contains_key(name) {
            return;
        }
        self.outputs.insert(
            name.to_owned(),
            OutputRoute {
                name: name.to_owned(),
                focused: false,
                origin: None,
                logical_width: None,
                logical_height: None,
            },
        );
    }

    /// Remove an output that disappeared.
    pub fn remove_monitor(&mut self, name: &str) -> bool {
        self.outputs.remove(name).is_some()
    }

    /// Mark one known output as focused.
    pub fn set_focused(&mut self, name: &str) -> bool {
        if !self.outputs.contains_key(name) {
            return false;
        }
        for route in self.outputs.values_mut() {
            route.focused = route.name == name;
        }
        true
    }

    pub fn outputs(&self) -> impl Iterator<Item = &OutputRoute> {
        self.outputs.values()
    }

    /// Select an available output.
    ///
    /// Try the preferred output, the current output, and then the focused output.
    /// The final fallback is deterministic by output name.
    pub fn select(
        &self,
        preferred: Option<&str>,
        current: Option<&str>,
        available: &BTreeSet<String>,
    ) -> Option<&OutputRoute> {
        for name in [preferred, current].into_iter().flatten() {
            if available.contains(name)
                && let Some(route) = self.outputs.get(name)
            {
                return Some(route);
            }
        }

        self.outputs
            .values()
            .find(|route| route.focused && available.contains(&route.name))
            .or_else(|| {
                self.outputs
                    .values()
                    .find(|route| available.contains(&route.name))
            })
    }
}

/// Convert compositor pixels and scale into logical pixels.
fn logical_dimension(pixels: i64, scale: f64) -> f32 {
    let scale = if scale > 0.0 { scale as f32 } else { 1.0 };
    (pixels as f32 / scale).max(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, focused: bool, width: i64, scale: f64) -> Monitor {
        Monitor {
            id: 0,
            name: name.to_owned(),
            focused,
            x: 0,
            y: 0,
            width,
            height: 1080,
            scale,
            active_workspace: Some(1),
        }
    }

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn bar_stays_on_current_output_until_removed_or_overridden() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.),
            monitor("DP-2", false, 1920, 1.),
        ]);
        let both = names(&["DP-1", "DP-2"]);
        router.set_focused("DP-2");
        assert_eq!(
            router.select(None, Some("DP-1"), &both).unwrap().name(),
            "DP-1"
        );
        assert_eq!(
            router
                .select(Some("DP-2"), Some("DP-1"), &both)
                .unwrap()
                .name(),
            "DP-2"
        );
        assert_eq!(
            router
                .select(None, Some("DP-1"), &names(&["DP-2"]))
                .unwrap()
                .name(),
            "DP-2"
        );
    }

    #[test]
    fn an_absent_preferred_output_uses_the_focused_output() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        let selected = router
            .select(Some("DP-missing"), None, &names(&["DP-1", "DP-2"]))
            .expect("a focused output");

        assert_eq!(selected.name(), "DP-2");
    }

    #[test]
    fn a_present_preferred_output_wins_over_focus() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        let selected = router
            .select(Some("DP-1"), None, &names(&["DP-1", "DP-2"]))
            .expect("the preferred output");

        assert_eq!(selected.name(), "DP-1");
    }

    #[test]
    fn an_unavailable_preferred_output_falls_back_to_focus() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        let selected = router
            .select(Some("DP-1"), None, &names(&["DP-2"]))
            .expect("the focused surviving output");

        assert_eq!(selected.name(), "DP-2");
    }

    #[test]
    fn the_fallback_output_is_deterministic() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-2", false, 2560, 1.0),
            monitor("DP-1", false, 1920, 1.0),
        ]);

        let selected = router
            .select(None, None, &names(&["DP-1", "DP-2"]))
            .expect("a surviving output");

        assert_eq!(selected.name(), "DP-1");
    }

    #[test]
    fn removal_uses_the_same_output_in_both_event_orders() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.0),
            monitor("DP-2", false, 2560, 1.0),
        ]);

        // The GPUI display removal arrives first. The compositor still lists
        // DP-1, but DP-1 is not available as a display.
        let display_first = router
            .select(None, None, &names(&["DP-2"]))
            .expect("the surviving output")
            .name()
            .to_owned();
        router.remove_monitor("DP-1");
        let display_first_after = router
            .select(None, None, &names(&["DP-2"]))
            .expect("the surviving output")
            .name()
            .to_owned();

        // The compositor removal arrives first. The later display removal does
        // not change the selected output.
        let mut compositor_first = OutputRouter::default();
        compositor_first.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.0),
            monitor("DP-2", false, 2560, 1.0),
        ]);
        compositor_first.remove_monitor("DP-1");
        let compositor_first_after = compositor_first
            .select(None, None, &names(&["DP-2"]))
            .expect("the surviving output")
            .name()
            .to_owned();

        assert_eq!(display_first, "DP-2");
        assert_eq!(display_first_after, display_first);
        assert_eq!(compositor_first_after, display_first);
    }

    #[test]
    fn a_preferred_output_returns_after_hotplug() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.0),
            monitor("DP-2", false, 2560, 1.0),
        ]);

        assert!(router.remove_monitor("DP-1"));
        let fallback = router
            .select(Some("DP-1"), None, &names(&["DP-2"]))
            .expect("the surviving output");
        assert_eq!(fallback.name(), "DP-2");

        router.add_monitor("DP-1");
        let preferred = router
            .select(Some("DP-1"), None, &names(&["DP-1", "DP-2"]))
            .expect("the returned output");
        assert_eq!(preferred.name(), "DP-1");
    }

    #[test]
    fn a_snapshot_keeps_the_compositor_logical_size() {
        let mut router = OutputRouter::default();
        router.replace_monitors(&[monitor("DP-1", true, 1920, 4.0 / 3.0)]);

        let selected = router
            .select(None, None, &names(&["DP-1"]))
            .expect("the output");
        assert_eq!(selected.logical_width(), Some(1440.0));
        assert_eq!(selected.logical_height(), Some(810.0));
    }
}
