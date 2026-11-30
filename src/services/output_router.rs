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

/// A rectangle on an output, in logical px from the output's top-left corner.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Area {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the two rectangles share at least one pixel.
    pub const fn intersects(&self, other: &Area) -> bool {
        self.width > 0
            && self.height > 0
            && other.width > 0
            && other.height > 0
            && self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }

    /// This rectangle with `margin` px added on every side.
    pub const fn grown(self, margin: i32) -> Area {
        Area::new(
            self.x - margin,
            self.y - margin,
            self.width + 2 * margin,
            self.height + 2 * margin,
        )
    }

    /// The part of this rectangle on an output of `size` px, or `None` when
    /// no part of it is.
    pub fn clipped(self, size: [i32; 2]) -> Option<Area> {
        let (left, top) = (self.x.max(0), self.y.max(0));
        let right = (self.x + self.width).min(size[0]);
        let bottom = (self.y + self.height).min(size[1]);
        (right > left && bottom > top).then(|| Area::new(left, top, right - left, bottom - top))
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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_output_router_area_intersects_needs_a_shared_pixel() -> Result<()> {
        // -- Setup & Fixtures
        let bar = Area::new(0, 0, 1280, 36);

        // -- Exec & Check
        assert!(bar.intersects(&Area::new(100, 20, 300, 200)));
        // A window that starts on the row below the bar only touches it.
        assert!(!bar.intersects(&Area::new(0, 36, 1280, 684)));
        assert!(!bar.intersects(&Area::new(100, 10, 0, 10)));
        assert!(bar.grown(8).intersects(&Area::new(0, 36, 1280, 684)));

        Ok(())
    }

    #[test]
    fn test_services_output_router_area_clipped_keeps_the_part_on_the_output() -> Result<()> {
        // -- Exec & Check
        assert_eq!(
            Area::new(0, 0, 1280, 36).grown(20).clipped([1280, 720]),
            Some(Area::new(0, 0, 1280, 56))
        );
        assert_eq!(Area::new(1300, 0, 50, 50).clipped([1280, 720]), None);

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_stays_on_current_output_until_removed_or_overridden()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.),
            monitor("DP-2", false, 1920, 1.),
        ]);
        let both = names(&["DP-1", "DP-2"]);
        router.set_focused("DP-2");

        // -- Exec & Check
        assert_eq!(
            router
                .select(None, Some("DP-1"), &both)
                .ok_or("Should keep the current output")?
                .name(),
            "DP-1"
        );
        assert_eq!(
            router
                .select(Some("DP-2"), Some("DP-1"), &both)
                .ok_or("Should select the override")?
                .name(),
            "DP-2"
        );
        assert_eq!(
            router
                .select(None, Some("DP-1"), &names(&["DP-2"]))
                .ok_or("Should select the surviving output")?
                .name(),
            "DP-2"
        );

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_absent_preferred_output_uses_focused_output() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        // -- Exec
        let selected = router
            .select(Some("DP-missing"), None, &names(&["DP-1", "DP-2"]))
            .ok_or("Should select a focused output")?;

        // -- Check
        assert_eq!(selected.name(), "DP-2");

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_present_preferred_output_wins_over_focus() -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        // -- Exec
        let selected = router
            .select(Some("DP-1"), None, &names(&["DP-1", "DP-2"]))
            .ok_or("Should select the preferred output")?;

        // -- Check
        assert_eq!(selected.name(), "DP-1");

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_unavailable_preferred_output_falls_back_to_focus()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", false, 1920, 1.0),
            monitor("DP-2", true, 2560, 1.0),
        ]);

        // -- Exec
        let selected = router
            .select(Some("DP-1"), None, &names(&["DP-2"]))
            .ok_or("Should select the focused surviving output")?;

        // -- Check
        assert_eq!(selected.name(), "DP-2");

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_fallback_output_is_deterministic() -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-2", false, 2560, 1.0),
            monitor("DP-1", false, 1920, 1.0),
        ]);

        // -- Exec
        let selected = router
            .select(None, None, &names(&["DP-1", "DP-2"]))
            .ok_or("Should select a surviving output")?;

        // -- Check
        assert_eq!(selected.name(), "DP-1");

        Ok(())
    }

    #[test]
    fn test_services_output_router_remove_monitor_same_output_in_both_event_orders() -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.0),
            monitor("DP-2", false, 2560, 1.0),
        ]);

        // -- Exec
        // The GPUI display removal arrives first. The compositor still lists
        // DP-1, but DP-1 is not available as a display.
        let display_first = router
            .select(None, None, &names(&["DP-2"]))
            .ok_or("Should select the surviving output")?
            .name()
            .to_owned();
        router.remove_monitor("DP-1");
        let display_first_after = router
            .select(None, None, &names(&["DP-2"]))
            .ok_or("Should select the surviving output")?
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
            .ok_or("Should select the surviving output")?
            .name()
            .to_owned();

        // -- Check
        assert_eq!(display_first, "DP-2");
        assert_eq!(display_first_after, display_first);
        assert_eq!(compositor_first_after, display_first);

        Ok(())
    }

    #[test]
    fn test_services_output_router_add_monitor_preferred_output_returns_after_hotplug() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[
            monitor("DP-1", true, 1920, 1.0),
            monitor("DP-2", false, 2560, 1.0),
        ]);

        // -- Exec & Check
        assert!(router.remove_monitor("DP-1"));
        let fallback = router
            .select(Some("DP-1"), None, &names(&["DP-2"]))
            .ok_or("Should select the surviving output")?;
        assert_eq!(fallback.name(), "DP-2");

        router.add_monitor("DP-1");
        let preferred = router
            .select(Some("DP-1"), None, &names(&["DP-1", "DP-2"]))
            .ok_or("Should select the returned output")?;
        assert_eq!(preferred.name(), "DP-1");

        Ok(())
    }

    #[test]
    fn test_services_output_router_select_keeps_compositor_logical_size() -> Result<()> {
        // -- Setup & Fixtures
        let mut router = OutputRouter::default();
        router.replace_monitors(&[monitor("DP-1", true, 1920, 4.0 / 3.0)]);

        // -- Exec
        let selected = router
            .select(None, None, &names(&["DP-1"]))
            .ok_or("Should select the output")?;

        // -- Check
        assert_eq!(selected.logical_width(), Some(1440.0));
        assert_eq!(selected.logical_height(), Some(810.0));

        Ok(())
    }

    // -- Test Support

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
        }
    }

    fn names(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }
}

// endregion: --- Tests
