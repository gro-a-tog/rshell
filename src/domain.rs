//! Plain Rust shell state.
//!
//! This module contains no GPUI types. Views read this state and send typed
//! actions back through the application coordinator.
//!
//! Adapter metadata (numeric workspace numbers, compositor window addresses)
//! is stored next to the domain identity. It is never used as the identity
//! itself, so renumbering or re-addressing a resource does not change who owns
//! it.

use std::{collections::BTreeMap, fmt};

/// A stable identity for a compositor output.
///
/// GPUI exposes a UUID for a display. The string form keeps the domain and
/// adapter code independent from the UUID crate while preserving the exact
/// stable identity reported by the platform.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct OutputIdentity(String);

impl OutputIdentity {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OutputIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Identifies one compositor session.
///
/// A session generation changes when the compositor connection is replaced.
/// State and results must never cross that boundary.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SessionGeneration(u64);

impl SessionGeneration {
    pub const INITIAL: Self = Self(1);

    pub fn value(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// A stable workspace identity.
///
/// The external Hyprland workspace number is adapter metadata. It can change
/// while the identity stays the same.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WorkspaceId(u64);

impl WorkspaceId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A stable window identity.
///
/// The compositor window address belongs in adapter metadata. The domain only
/// keeps this stable identifier.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WindowId(String);

impl WindowId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WindowId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A notification identity assigned by the owning notification server.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NotificationId {
    owner: String,
    serial: u32,
}

impl NotificationId {
    pub fn new(owner: impl Into<String>, serial: u32) -> Self {
        Self {
            owner: owner.into(),
            serial,
        }
    }

    pub fn serial(&self) -> u32 {
        self.serial
    }
}

impl fmt::Display for NotificationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.serial)
    }
}

/// An output known to the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Output {
    id: OutputIdentity,
}

impl Output {
    pub fn new(id: OutputIdentity) -> Self {
        Self { id }
    }

    pub fn id(&self) -> &OutputIdentity {
        &self.id
    }
}

/// A workspace known to the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Workspace {
    id: WorkspaceId,
    number: u32,
    name: Option<String>,
}

impl Workspace {
    pub fn new(id: WorkspaceId, number: u32) -> Self {
        Self {
            id,
            number,
            name: None,
        }
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn id(&self) -> WorkspaceId {
        self.id
    }

    /// The external number. Adapter metadata, not domain identity.
    pub fn number(&self) -> u32 {
        self.number
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

const MAX_WINDOW_TITLE_CHARS: usize = 512;

fn truncate_chars(value: String, limit: usize) -> String {
    if value.chars().count() <= limit {
        value
    } else {
        value.chars().take(limit).collect()
    }
}

/// An open window known to the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    id: WindowId,
    app_id: Option<String>,
    title: String,
    workspace: Option<WorkspaceId>,
    output: Option<OutputIdentity>,
}

impl Window {
    pub fn new(
        id: WindowId,
        title: impl Into<String>,
        workspace: Option<WorkspaceId>,
        output: Option<OutputIdentity>,
    ) -> Self {
        Self {
            id,
            app_id: None,
            title: truncate_chars(title.into(), MAX_WINDOW_TITLE_CHARS),
            workspace,
            output,
        }
    }

    pub fn with_app_id(mut self, app_id: impl Into<String>) -> Self {
        self.app_id = Some(app_id.into());
        self
    }

    pub fn id(&self) -> &WindowId {
        &self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn app_id(&self) -> Option<&str> {
        self.app_id.as_deref()
    }

    pub fn workspace(&self) -> Option<WorkspaceId> {
        self.workspace
    }

    #[cfg(test)]
    pub fn output(&self) -> Option<&OutputIdentity> {
        self.output.as_ref()
    }
}

/// One notification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notification {
    id: NotificationId,
    app_name: String,
    desktop_entry: Option<String>,
    summary: String,
    body: String,
}

impl Notification {
    pub fn new(
        id: NotificationId,
        app_name: impl Into<String>,
        summary: impl Into<String>,
        body: impl Into<String>,
    ) -> Self {
        Self {
            id,
            app_name: app_name.into(),
            desktop_entry: None,
            summary: summary.into(),
            body: body.into(),
        }
    }

    pub fn with_desktop_entry(mut self, desktop_entry: impl Into<String>) -> Self {
        self.desktop_entry = Some(desktop_entry.into());
        self
    }

    pub fn desktop_entry(&self) -> Option<&str> {
        self.desktop_entry.as_deref()
    }

    pub fn id(&self) -> &NotificationId {
        &self.id
    }

    pub fn app_name(&self) -> &str {
        &self.app_name
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn body(&self) -> &str {
        &self.body
    }
}

/// Ownership of the floating layout mode.
///
/// One workspace owns the mode at a time. Renumbering that workspace does not
/// transfer ownership because ownership is keyed by the stable identity.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FloatMode {
    owner: Option<WorkspaceId>,
}

impl FloatMode {
    #[cfg(test)]
    pub fn owner(&self) -> Option<WorkspaceId> {
        self.owner
    }

    pub fn is_owned_by(&self, workspace: WorkspaceId) -> bool {
        self.owner == Some(workspace)
    }

    pub fn assign(&mut self, workspace: WorkspaceId) {
        self.owner = Some(workspace);
    }

    pub fn clear(&mut self) {
        self.owner = None;
    }
}

/// Confirmed backend state.
///
/// Pending user actions live in the coordinator, not here. This type only
/// holds state the backend already confirmed.
#[derive(Clone, Debug)]
pub struct ShellState {
    session: SessionGeneration,
    outputs: BTreeMap<OutputIdentity, Output>,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    windows: BTreeMap<WindowId, Window>,
    active_workspace: Option<WorkspaceId>,
    focused_window: Option<WindowId>,
    float_mode: FloatMode,
}

impl Default for ShellState {
    fn default() -> Self {
        Self {
            session: SessionGeneration::INITIAL,
            outputs: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            windows: BTreeMap::new(),
            active_workspace: None,
            focused_window: None,
            float_mode: FloatMode::default(),
        }
    }
}

impl ShellState {
    pub fn session(&self) -> SessionGeneration {
        self.session
    }

    pub fn outputs(&self) -> impl Iterator<Item = &Output> {
        self.outputs.values()
    }

    #[cfg(test)]
    pub fn output_count(&self) -> usize {
        self.outputs.len()
    }

    pub fn has_output(&self, id: &OutputIdentity) -> bool {
        self.outputs.contains_key(id)
    }

    pub fn add_output(&mut self, output: Output) {
        self.outputs.insert(output.id().clone(), output);
    }

    /// Remove an output and every window that was on it.
    ///
    /// Output removal is hotplug, not a compositor reconnect. The session
    /// generation does not change here.
    pub fn remove_output(&mut self, id: &OutputIdentity) -> bool {
        if self.outputs.remove(id).is_none() {
            return false;
        }
        self.windows
            .retain(|_, window| window.output.as_ref() != Some(id));
        self.clear_focus_if_window_gone();
        true
    }

    pub fn workspaces(&self) -> impl Iterator<Item = &Workspace> {
        self.workspaces.values()
    }

    pub fn workspace_count(&self) -> usize {
        self.workspaces.len()
    }

    pub fn has_workspace(&self, id: WorkspaceId) -> bool {
        self.workspaces.contains_key(&id)
    }

    pub fn workspace(&self, id: WorkspaceId) -> Option<&Workspace> {
        self.workspaces.get(&id)
    }

    pub fn add_workspace(&mut self, workspace: Workspace) {
        self.workspaces.insert(workspace.id(), workspace);
    }

    /// Rekey a workspace whose compositor ID also serves as its domain ID.
    pub fn change_workspace_id(&mut self, old_id: WorkspaceId, new_number: u32) -> bool {
        let new_id = WorkspaceId::new(u64::from(new_number));
        if new_number == 0 || self.has_workspace(new_id) {
            return false;
        }
        let Some(mut workspace) = self.workspaces.remove(&old_id) else {
            return false;
        };
        if workspace.name() == Some(workspace.number.to_string().as_str()) {
            workspace.name = Some(new_number.to_string());
        }
        workspace.id = new_id;
        workspace.number = new_number;
        self.add_workspace(workspace);

        for window in self.windows.values_mut() {
            if window.workspace == Some(old_id) {
                window.workspace = Some(new_id);
            }
        }
        if self.active_workspace == Some(old_id) {
            self.active_workspace = Some(new_id);
        }
        if self.float_mode.is_owned_by(old_id) {
            self.float_mode.assign(new_id);
        }
        true
    }

    pub fn remove_workspace(&mut self, id: WorkspaceId) -> bool {
        if self.workspaces.remove(&id).is_none() {
            return false;
        }
        self.windows
            .retain(|_, window| window.workspace != Some(id));
        if self.active_workspace == Some(id) {
            self.active_workspace = None;
        }
        if self.float_mode.is_owned_by(id) {
            self.float_mode.clear();
        }
        self.clear_focus_if_window_gone();
        true
    }

    pub fn windows(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    #[cfg(test)]
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    pub fn has_window(&self, id: &WindowId) -> bool {
        self.windows.contains_key(id)
    }

    pub fn window(&self, id: &WindowId) -> Option<&Window> {
        self.windows.get(id)
    }

    /// Add a window and drop references that the confirmed state cannot back.
    pub fn add_window(&mut self, mut window: Window) {
        if let Some(workspace) = window.workspace
            && !self.workspaces.contains_key(&workspace)
        {
            window.workspace = None;
        }
        if let Some(output) = &window.output
            && !self.outputs.contains_key(output)
        {
            window.output = None;
        }
        self.windows.insert(window.id().clone(), window);
    }

    pub fn remove_window(&mut self, id: &WindowId) -> bool {
        if self.windows.remove(id).is_none() {
            return false;
        }
        if self.focused_window.as_ref() == Some(id) {
            self.focused_window = None;
        }
        true
    }

    /// Change only the display name of an existing workspace.
    pub fn set_workspace_name(&mut self, id: WorkspaceId, name: Option<String>) -> bool {
        let Some(workspace) = self.workspaces.get_mut(&id) else {
            return false;
        };
        workspace.name = name;
        true
    }

    /// Change only the title of an existing window.
    pub fn set_window_title(&mut self, id: &WindowId, title: impl Into<String>) -> bool {
        let Some(window) = self.windows.get_mut(id) else {
            return false;
        };
        window.title = truncate_chars(title.into(), MAX_WINDOW_TITLE_CHARS);
        true
    }

    /// Move a window to another workspace, or to no workspace at all.
    pub fn set_window_workspace(&mut self, id: &WindowId, workspace: Option<WorkspaceId>) -> bool {
        let Some(window) = self.windows.get_mut(id) else {
            return false;
        };
        window.workspace = workspace.filter(|workspace| self.workspaces.contains_key(workspace));
        true
    }

    pub fn active_workspace(&self) -> Option<WorkspaceId> {
        self.active_workspace
    }

    pub fn focused_window(&self) -> Option<&WindowId> {
        self.focused_window.as_ref()
    }

    /// Set or clear the focused window from confirmed compositor state.
    pub fn set_focused_window(&mut self, id: Option<WindowId>) -> bool {
        match id {
            Some(id) => self.focus_window(&id),
            None => {
                self.focused_window = None;
                true
            }
        }
    }

    pub fn focus_window(&mut self, id: &WindowId) -> bool {
        let Some(window) = self.windows.get(id) else {
            return false;
        };
        let workspace = window.workspace;
        self.focused_window = Some(id.clone());
        if let Some(workspace) = workspace {
            self.active_workspace = Some(workspace);
        }
        true
    }

    #[cfg(test)]
    pub fn float_mode_owner(&self) -> Option<WorkspaceId> {
        self.float_mode.owner()
    }

    /// Toggle floating layout ownership for one workspace.
    #[cfg(test)]
    pub fn toggle_float(&mut self, workspace: WorkspaceId) -> bool {
        if !self.workspaces.contains_key(&workspace) {
            return false;
        }
        if self.float_mode.is_owned_by(workspace) {
            self.float_mode.clear();
        } else {
            self.float_mode.assign(workspace);
        }
        true
    }

    /// Set the active workspace. Returns false if the workspace is unknown.
    pub fn set_active_workspace(&mut self, id: WorkspaceId) -> bool {
        if !self.workspaces.contains_key(&id) {
            return false;
        }
        self.active_workspace = Some(id);
        true
    }

    /// Start a new compositor session.
    ///
    /// Every compositor-scoped reference from the previous session becomes
    /// obsolete and is dropped.
    pub fn reset_for_new_session(&mut self) -> SessionGeneration {
        self.session = self.session.next();
        self.clear_compositor_state();
        self.session
    }

    /// Drop compositor-scoped state without changing the session generation.
    ///
    /// Used when a fresh snapshot replaces the previous confirmed picture.
    pub fn clear_compositor_state(&mut self) {
        self.outputs.clear();
        self.workspaces.clear();
        self.windows.clear();
        self.active_workspace = None;
        self.focused_window = None;
        self.float_mode.clear();
    }

    fn clear_focus_if_window_gone(&mut self) {
        let focused_removed = self
            .focused_window
            .as_ref()
            .is_some_and(|focused| !self.windows.contains_key(focused));
        if focused_removed {
            self.focused_window = None;
        }
    }
}

/// A typed user action that a service adapter must perform.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    FocusWorkspace(WorkspaceId),
    ActivateWindow(WindowId),
}

/// Identifies one in-flight action.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ActionId(u64);

impl ActionId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A request handed to a service adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActionRequest {
    pub id: ActionId,
    pub generation: SessionGeneration,
    pub action: Action,
}

/// The typed result of an action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ActionResult {
    Completed {
        action: ActionId,
        generation: SessionGeneration,
    },
    Failed {
        action: ActionId,
        generation: SessionGeneration,
        message: crate::Failure,
    },
}

impl ActionResult {
    pub fn action(&self) -> ActionId {
        match self {
            Self::Completed { action, .. } | Self::Failed { action, .. } => *action,
        }
    }

    pub fn generation(&self) -> SessionGeneration {
        match self {
            Self::Completed { generation, .. } | Self::Failed { generation, .. } => *generation,
        }
    }
}

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    #[test]
    fn test_domain_remove_output_removes_its_windows_without_new_session() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        let output = Output::new(OutputIdentity::new("output-a"));
        state.add_output(output.clone());

        let workspace = Workspace::new(WorkspaceId::new(1), 1);
        state.add_workspace(workspace.clone());

        let window = Window::new(
            WindowId::new("window-a"),
            "Terminal",
            Some(workspace.id()),
            Some(output.id().clone()),
        );
        state.add_window(window);
        assert!(state.focus_window(&WindowId::new("window-a")));

        // -- Exec
        assert!(state.remove_output(output.id()));

        // -- Check
        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);
        assert_eq!(state.session(), SessionGeneration::INITIAL);

        Ok(())
    }

    #[test]
    fn test_domain_remove_workspace_clears_its_windows_and_float_owner() -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        let workspace = Workspace::new(WorkspaceId::new(1), 1);
        state.add_workspace(workspace.clone());
        state.add_window(Window::new(
            WindowId::new("window-a"),
            "Terminal",
            Some(workspace.id()),
            None,
        ));
        assert!(state.focus_window(&WindowId::new("window-a")));
        assert!(state.toggle_float(workspace.id()));

        // -- Exec
        assert!(state.remove_workspace(workspace.id()));

        // -- Check
        assert_eq!(state.window_count(), 0);
        assert_eq!(state.focused_window(), None);
        assert_eq!(state.float_mode_owner(), None);

        Ok(())
    }

    #[test]
    fn test_domain_reset_for_new_session_advances_generation_and_drops_compositor_state()
    -> Result<()> {
        // -- Setup & Fixtures
        let mut state = ShellState::default();
        let output = Output::new(OutputIdentity::new("output-a"));
        state.add_output(output.clone());
        let workspace = Workspace::new(WorkspaceId::new(1), 1);
        state.add_workspace(workspace);
        state.add_window(Window::new(
            WindowId::new("window-a"),
            "Terminal",
            Some(WorkspaceId::new(1)),
            Some(output.id().clone()),
        ));

        // -- Exec
        let generation = state.reset_for_new_session();

        // -- Check
        assert_eq!(generation, SessionGeneration::INITIAL.next());
        assert_eq!(state.output_count(), 0);
        assert_eq!(state.workspace_count(), 0);
        assert_eq!(state.window_count(), 0);

        Ok(())
    }
}

// endregion: --- Tests
