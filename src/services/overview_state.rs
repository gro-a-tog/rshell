//! Integrated live overview state.
//!
//! Pure Rust state (no GPUI, no D-Bus).

/// State of the overview surface.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum OverviewState {
    #[default]
    Hidden,
    Visible,
}

/// Confirmed overview state.
#[derive(Clone, Debug, Default)]
pub struct OverviewConfirmedState {
    state: OverviewState,
}

impl OverviewConfirmedState {
    pub fn new() -> Self {
        Self {
            state: OverviewState::Hidden,
        }
    }

    pub fn is_visible(&self) -> bool {
        matches!(self.state, OverviewState::Visible)
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.state = if visible {
            OverviewState::Visible
        } else {
            OverviewState::Hidden
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_show_hide_toggles_visibility() {
        let mut state = OverviewConfirmedState::new();
        assert!(!state.is_visible());
        state.set_visible(true);
        assert!(state.is_visible());
        state.set_visible(false);
        assert!(!state.is_visible());
    }
}
