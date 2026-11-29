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

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_services_overview_state_set_visible_toggles_visibility() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = OverviewConfirmedState::default();
        assert!(!state.is_visible());

        // -- Exec & Check
        state.set_visible(true);
        assert!(state.is_visible());
        state.set_visible(false);
        assert!(!state.is_visible());

        Ok(())
    }
}

// endregion: --- Tests
