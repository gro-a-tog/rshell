//! The on-screen display: a single-line frost pill under the bar.
//!
//! [`Osd`] is the one place that holds the notice and its expiry.
//! [`Osd::show`] publishes a message and [`Osd::fail`] a failure, and nothing
//! else writes the notice. A failure reaches the pill as a plain sentence
//! (HIG 7.4), and its raw error goes to Diagnostics and the log. The bar never
//! draws the notice (HIG 7.1): the pill is a layer surface of its own, centred
//! under the bar on the bar's output. It takes no keyboard focus and no
//! pointer input.
//!
//! The pill slides out from behind the bar's glass and back (design language
//! 6.1), and a new notice replaces the old one in place. Under reduced motion
//! it crossfades instead (6.5).

use std::time::Instant;

use gpui_kit::assets::IconName;
use gpui_kit::{Pixels, SharedString, Size, TextRun, WindowTextSystem};

use super::mishap::Mishap;
use super::*;
use crate::services::diagnostics::FailureHistory;

/// How long an OSD notice stays on screen.
pub(super) const OSD_DURATION: Duration = Duration::from_secs(2);

/// Namespace of the pill's layer-shell surface.
pub(super) const NAMESPACE: &str = "rshell-osd";

/// The width `system_menu::icon` draws an icon at, in px.
const ICON_SIZE: f32 = 15.;

/// What the pill shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Notice {
    /// The result of an action, or a level, in ink.
    Message(String),

    /// A failed action, as its sentence in danger ink with an icon.
    Failure(Mishap),
}

/// The OSD notice, its expiry, and the surface that shows it.
///
/// Each notice gets a fresh deadline, so a later notice is never cleared by
/// the deadline of an earlier one.
#[derive(Default)]
pub(super) struct Osd {
    notice: Option<Notice>,
    expires_at: Option<Instant>,

    /// Counts every change to the notice, so `sync_osd` re-renders the pill
    /// whether or not the caller notified.
    revision: u64,
    synced_revision: u64,
    window: Option<AnyWindowHandle>,
    request: Option<DeferredWindowRequest>,
}

/// How far the pill has emerged: 0 behind the bar, 1 in place.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Presence {
    from: f32,
    target: f32,
    started: Instant,
}

/// How the pill moves, from the motion tokens and the reduced-motion
/// preference.
#[derive(Clone, Copy)]
struct PillMotion {
    /// The full slide, or the crossfade that replaces it under reduced motion.
    duration: Duration,
    reduced: bool,
    enter: CubicBezier,
    leave: CubicBezier,
}

/// Where the pill is drawn: its offset from its resting place in px, and its
/// opacity.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    offset: f32,
    opacity: f32,
}

/// The pill's root view.
struct Pill {
    shell: Entity<ShellApp>,

    /// The notice drawn. It stays while the pill leaves.
    notice: Notice,
    presence: Presence,

    /// The viewport and surface size of the last resize request, so a
    /// compositor that keeps another size is asked once.
    sized: Option<(Size<Pixels>, Size<Pixels>)>,

    /// Whether the pill has asked the shell to close its surface.
    left: bool,
    _observe: Subscription,
}

// region:    --- Notice

impl Notice {
    /// The one line the pill shows.
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Message(message) => message.clone(),
            Self::Failure(mishap) => mishap.sentence(),
        }
    }

    /// The failed action, when the notice is a failure.
    pub(crate) fn failure(&self) -> Option<&Mishap> {
        match self {
            Self::Message(_) => None,
            Self::Failure(mishap) => Some(mishap),
        }
    }
}

// endregion: --- Notice

// region:    --- Osd

impl Osd {
    /// Show a message in the pill.
    pub(super) fn show(&mut self, message: impl Into<String>) {
        self.publish(Notice::Message(message.into()));
    }

    /// Show a failure in the pill, as its sentence in the danger tone. The
    /// raw `detail` goes to `history`, which Diagnostics lists, and to the
    /// log. It never reaches the pill.
    pub(super) fn fail(
        &mut self,
        mishap: Mishap,
        detail: impl Into<crate::Failure>,
        history: &mut FailureHistory,
    ) {
        let detail = detail.into();
        let action = mishap.action();
        warn!("{action} failed: {detail}");
        history.record(action, detail);
        self.publish(Notice::Failure(mishap));
    }

    /// The notice on screen, until it expires.
    pub(super) fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    fn publish(&mut self, notice: Notice) {
        self.notice = Some(notice);
        self.expires_at = Some(Instant::now() + OSD_DURATION);
        self.revision = self.revision.wrapping_add(1);
    }

    /// Drop the notice once its deadline has passed.
    fn expire(&mut self, now: Instant) {
        if self.expires_at.is_some_and(|deadline| now >= deadline) {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.notice = None;
        self.expires_at = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Whether the notice changed since the last call.
    fn take_change(&mut self) -> bool {
        let changed = self.revision != self.synced_revision;
        self.synced_revision = self.revision;
        changed
    }
}

// endregion: --- Osd

// region:    --- ShellApp

impl ShellApp {
    /// Expire the notice, and open the pill when a notice has no surface.
    pub(super) fn sync_osd(&mut self, now: Instant, cx: &mut Context<Self>) {
        self.osd.expire(now);
        if self.osd.take_change() {
            cx.notify();
        }
        if self.osd.notice.is_some() && self.osd.window.is_none() && self.osd.request.is_none() {
            self.open_osd(cx);
        }
    }

    fn open_osd(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = self.osd.notice.clone() else {
            return;
        };
        let request = DeferredWindowRequest::default();
        self.osd.request = Some(request.clone());
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                gpui_kit::point(px(0.), px(0.)),
                surface_size(&notice, &self.tokens, self.bar_width(), cx),
            ))),
            display_id: self.bar_target.as_ref().map(|target| target.display_id),
            titlebar: None,
            focus: false,
            window_background: WindowBackgroundAppearance::Transparent,
            kind: gpui_kit::WindowKind::LayerShell(layer_shell::LayerShellOptions {
                namespace: NAMESPACE.to_owned(),
                layer: layer_shell::Layer::Overlay,
                anchor: layer_shell::Anchor::TOP,
                exclusive_zone: Some(px(-1.)),
                // The surface starts at the bar's bottom edge, so that edge
                // clips the pill as it slides out.
                margin: Some((px(top_bar::BAR_HEIGHT), px(0.), px(0.), px(0.))),
                keyboard_interactivity: layer_shell::KeyboardInteractivity::None,
                ..Default::default()
            }),
            ..Default::default()
        };
        let shell = cx.entity();
        defer_window_open(
            cx,
            request,
            "OSD pill",
            options,
            move |window, cx| {
                // The pill is never a pointer target, so a click reaches the
                // application below it.
                window.set_input_region(Some(&[]));
                cx.new(|cx| Pill {
                    _observe: cx.observe(&shell, |_, _, cx| cx.notify()),
                    shell,
                    notice,
                    presence: Presence::entering(Instant::now()),
                    sized: None,
                    left: false,
                })
            },
            |shell, handle| {
                shell.osd.request = None;
                shell.osd.window = Some(handle);
            },
            |shell| {
                shell.osd.request = None;
                shell.osd.clear();
            },
        );
    }

    /// Close the pill's surface. A notice that is still current opens a new
    /// one on the next sync.
    pub(super) fn close_osd(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.osd.request.take() {
            request.cancel();
        }
        if let Some(window) = self.osd.window.take() {
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// Close the surface `pill` once it has slid away, unless a new notice
    /// arrived in the meantime.
    fn finish_osd(&mut self, pill: AnyWindowHandle, cx: &mut Context<Self>) {
        if self.osd.notice.is_none() && self.osd.window == Some(pill) {
            self.close_osd(cx);
        }
    }

    /// The logical width of the bar's output, when the compositor reported it.
    fn bar_width(&self) -> Option<f32> {
        self.bar_target.as_ref().map(|target| target.logical_width)
    }
}

// endregion: --- ShellApp

// region:    --- Presence

impl Presence {
    /// A pill that starts behind the bar and comes out.
    fn entering(now: Instant) -> Self {
        Self {
            from: 0.,
            target: 1.,
            started: now,
        }
    }

    /// The presence at `now`, when a full move takes `duration`. A move that
    /// was turned around partway takes its share.
    fn at(&self, now: Instant, duration: Duration) -> f32 {
        let distance = (self.target - self.from).abs();
        let full = duration.as_secs_f32() * distance;
        if full <= 0. {
            return self.target;
        }
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        self.from + (self.target - self.from) * (elapsed / full).min(1.)
    }

    /// Head for `target` from wherever the pill is at `now`.
    fn turn(&mut self, target: f32, now: Instant, duration: Duration) {
        if self.target != target {
            *self = Self {
                from: self.at(now, duration),
                target,
                started: now,
            };
        }
    }

    fn leaving(&self) -> bool {
        self.target == 0.
    }
}

// endregion: --- Presence

// region:    --- PillMotion

impl PillMotion {
    fn new(tokens: &Tokens) -> Self {
        let motion = tokens.motion;
        let reduced = tokens.preferences().reduced_motion;
        Self {
            duration: if reduced {
                motion.reduced
            } else {
                motion.durations.small
            },
            reduced,
            enter: motion.ease_out,
            leave: motion.ease_in_out,
        }
    }

    /// The pose at `presence`, for a pill that travels `travel` px from behind
    /// the bar to its place.
    ///
    /// The pill slides at full opacity, because the bar's edge hides the part
    /// still behind it. Under reduced motion it stays in place and crossfades.
    fn pose(&self, presence: f32, leaving: bool, travel: f32) -> Pose {
        if self.reduced {
            return Pose {
                offset: 0.,
                opacity: presence,
            };
        }
        let ease = if leaving { self.leave } else { self.enter };
        Pose {
            offset: -travel * (1. - ease.ease(presence)),
            opacity: 1.,
        }
    }
}

// endregion: --- PillMotion

// region:    --- Pill

impl Render for Pill {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = self.shell.read(cx);
        let tokens = shell.surface_tokens(NAMESPACE, None, window);
        let bar_width = shell.bar_width();
        let current = shell.osd.notice().cloned();
        let osd = tokens.meniscus().osd;
        let motion = PillMotion::new(&tokens);
        let now = Instant::now();

        match current {
            Some(notice) => {
                self.notice = notice;
                self.left = false;
                self.presence.turn(1., now, motion.duration);
            }
            None => self.presence.turn(0., now, motion.duration),
        }
        let presence = self.presence.at(now, motion.duration);
        if presence != self.presence.target {
            window.request_animation_frame();
        } else if self.presence.leaving() && !self.left {
            self.left = true;
            let shell = self.shell.clone();
            let pill = window.window_handle();
            cx.defer(move |cx| shell.update(cx, |shell, cx| shell.finish_osd(pill, cx)));
        }

        let viewport = window.viewport_size();
        let size = surface_size(&self.notice, &tokens, bar_width, cx);
        if self.sized != Some((viewport, size)) {
            self.sized = Some((viewport, size));
            if size != viewport {
                window.resize(size);
            }
        }

        // The surface is wider and taller than the pill by the gap, so the
        // compositor's blur is inset to the pill. It is asked for only while
        // the pill is in place, because the blur region does not move.
        if presence == 1. {
            window.set_client_inset(px(osd.gap));
            window.set_client_corner_radii(px(osd.height / 2.).into());
            window.set_background_appearance(materials::glass_window_background(&tokens));
        } else {
            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
        }

        let pose = motion.pose(presence, self.presence.leaving(), osd.gap + osd.height);
        let failure = self.notice.failure().is_some();
        let text = SharedString::from(self.notice.text());
        let (tint, ink, _) = materials::frost_palette(&tokens);
        let ink = if failure {
            materials::to_rgba(tokens.colors.danger)
        } else {
            ink
        };
        let (edge, light) = rims(&tokens);
        let radius = osd.height / 2.;

        div()
            .size_full()
            .overflow_hidden()
            .font(materials::ui_font(cx))
            .child(
                div()
                    .id("osd-pill")
                    .aria_label(text.clone())
                    .absolute()
                    .top(px(osd.gap + pose.offset))
                    .left(px(osd.gap))
                    .w(size.width - px(2. * osd.gap))
                    .h(px(osd.height))
                    .opacity(pose.opacity)
                    .rounded(px(radius))
                    .bg(tint)
                    .border_1()
                    .border_color(edge)
                    .children(light.map(|light| {
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(radius - 1.))
                            .border_1()
                            .border_color(light)
                    }))
                    .child(
                        div()
                            .size_full()
                            .px(px(osd.padding - 1.))
                            .flex()
                            .items_center()
                            .gap(px(osd.icon_gap))
                            .text_size(px(top_bar::BODY_SIZE))
                            .text_color(ink)
                            .children(failure.then(|| {
                                system_menu::icon(IconName::CircleAlert, ink).flex_shrink_0()
                            }))
                            .child(div().min_w(px(0.)).truncate().child(text)),
                    ),
            )
    }
}

// endregion: --- Pill

// region:    --- Support

/// The frost rim: the dark outer line and the light inner one (design
/// language 2.3). High contrast draws its one solid edge instead (2.4).
fn rims(tokens: &Tokens) -> (gpui_kit::Rgba, Option<gpui_kit::Rgba>) {
    if tokens.preferences().high_contrast {
        return (materials::to_rgba(tokens.fallbacks.edge), None);
    }
    let rim = tokens.meniscus().frost.rim;
    (
        materials::to_rgba(rim.dark),
        Some(materials::to_rgba(rim.light)),
    )
}

/// The surface's size for `notice`: the pill hugging its line, with the gap
/// around it. The pill is never wider than the token allows or than the
/// bar's output, and never narrower than a circle.
fn surface_size(
    notice: &Notice,
    tokens: &Tokens,
    bar_width: Option<f32>,
    cx: &App,
) -> Size<Pixels> {
    let osd = tokens.meniscus().osd;
    let text = SharedString::from(notice.text());
    let run = TextRun {
        len: text.len(),
        font: materials::ui_font(cx),
        color: Default::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = WindowTextSystem::new(cx.text_system().clone())
        .shape_line(text, px(top_bar::BODY_SIZE), &[run], None)
        .width();
    let icon = if notice.failure().is_some() {
        ICON_SIZE + osd.icon_gap
    } else {
        0.
    };
    let widest = bar_width.map_or(osd.max_width, |bar| osd.max_width.min(bar - 2. * osd.gap));
    let pill = (f32::from(line).ceil() + 1. + icon + 2. * osd.padding)
        .min(widest)
        .max(osd.height);
    size(px(pill + 2. * osd.gap), px(osd.height + 2. * osd.gap))
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
impl Osd {
    /// The pill's surface, when it is open.
    pub(super) fn window(&self) -> Option<AnyWindowHandle> {
        self.window
    }

    /// When the notice expires.
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.expires_at
    }
}

/// What the pill draws, for the scenario tests.
#[cfg(test)]
pub(super) struct Drawn {
    pub text: String,
    pub failure: bool,

    /// The pill's offset from its resting place in px, halfway through its
    /// entrance.
    pub halfway_offset: f32,
    pub halfway_opacity: f32,
    pub duration: Duration,
}

/// Read what the pill in `window` draws.
#[cfg(test)]
pub(super) fn drawn(
    window: AnyWindowHandle,
    cx: &mut gpui_kit::TestAppContext,
) -> core::result::Result<Drawn, Box<dyn std::error::Error>> {
    let pill = window.downcast::<Pill>().ok_or("Should be the OSD pill")?;
    Ok(pill.update(cx, |pill, _, cx| {
        let tokens = pill.shell.read(cx).tokens().clone();
        let osd = tokens.meniscus().osd;
        let motion = PillMotion::new(&tokens);
        let halfway = motion.pose(0.5, false, osd.gap + osd.height);
        Drawn {
            text: pill.notice.text(),
            failure: pill.notice.failure().is_some(),
            halfway_offset: halfway.offset,
            halfway_opacity: halfway.opacity,
            duration: motion.duration,
        }
    })?)
}

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::theme::{Meniscus, Preferences};

    #[test]
    fn test_app_osd_show_gives_each_notice_its_own_deadline() -> Result<()> {
        // -- Setup & Fixtures
        let mut osd = Osd::default();
        assert_eq!(osd.notice(), None);

        // -- Exec
        osd.show("first");
        let first = osd.deadline().ok_or("Should have a deadline")?;
        std::thread::sleep(Duration::from_millis(2));
        osd.show("second");
        let second = osd.deadline().ok_or("Should have a deadline")?;

        // -- Check
        assert_eq!(osd.notice(), Some(&Notice::Message("second".to_owned())));
        assert!(second > first);
        // The first notice's deadline does not clear the second.
        osd.expire(first);
        assert_eq!(osd.notice(), Some(&Notice::Message("second".to_owned())));
        osd.expire(second);
        assert_eq!(osd.notice(), None);
        assert_eq!(osd.deadline(), None);

        Ok(())
    }

    #[test]
    fn test_app_osd_fail_shows_the_sentence_and_keeps_the_raw_error_for_diagnostics() -> Result<()>
    {
        // -- Setup & Fixtures
        let mut osd = Osd::default();
        let mut history = FailureHistory::default();

        // -- Exec
        osd.fail(
            Mishap::Volume,
            crate::Error::custom("wpctl: os error 2"),
            &mut history,
        );

        // -- Check
        let notice = osd.notice().ok_or("Should hold the failure")?;
        assert_eq!(notice.text(), "Couldn't change the volume");
        assert_eq!(notice.failure(), Some(&Mishap::Volume));
        // The raw error is kept for Diagnostics.
        let recorded = history.entries().next().ok_or("Should record the error")?;
        assert_eq!(recorded.action, "Read or adjust volume");
        assert_eq!(recorded.message.to_string(), "wpctl: os error 2");

        Ok(())
    }

    #[test]
    fn test_app_osd_take_change_reports_each_change_once() -> Result<()> {
        // -- Setup & Fixtures
        let mut osd = Osd::default();
        assert!(!osd.take_change());

        // -- Exec & Check
        osd.show("saved");
        assert!(osd.take_change());
        assert!(!osd.take_change());
        osd.clear();
        assert!(osd.take_change());

        Ok(())
    }

    #[test]
    fn test_app_osd_duration_is_two_seconds() -> Result<()> {
        // -- Exec & Check
        assert_eq!(OSD_DURATION, Duration::from_secs(2));

        Ok(())
    }

    #[test]
    fn test_app_osd_presence_at_moves_linearly_and_stops_at_its_target() -> Result<()> {
        // -- Setup & Fixtures
        let start = Instant::now();
        let duration = Duration::from_millis(160);
        let presence = Presence::entering(start);

        // -- Exec & Check
        assert_eq!(presence.at(start, duration), 0.);
        assert_eq!(presence.at(start + duration / 2, duration), 0.5);
        assert_eq!(presence.at(start + duration * 3, duration), 1.);

        Ok(())
    }

    #[test]
    fn test_app_osd_presence_turn_reverses_from_where_the_pill_is() -> Result<()> {
        // -- Setup & Fixtures
        let start = Instant::now();
        let duration = Duration::from_millis(160);
        let mut presence = Presence::entering(start);
        let halfway = start + duration / 2;

        // -- Exec
        presence.turn(0., halfway, duration);

        // -- Check
        assert!(presence.leaving());
        assert_eq!(presence.at(halfway, duration), 0.5);
        // Half the way back takes half the time.
        assert_eq!(presence.at(halfway + duration / 2, duration), 0.);
        // Turning to the target it already has changes nothing.
        let unchanged = presence;
        presence.turn(0., halfway + duration, duration);
        assert_eq!(presence, unchanged);

        Ok(())
    }

    #[test]
    fn test_app_osd_pill_motion_pose_slides_out_from_behind_the_bar() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::default();
        let motion = PillMotion::new(&tokens);
        let travel = 48.;

        // -- Exec & Check
        assert_eq!(motion.duration, tokens.motion.durations.small);
        let hidden = motion.pose(0., false, travel);
        assert_eq!(hidden.offset, -travel);
        assert_eq!(hidden.opacity, 1.);
        let halfway = motion.pose(0.5, false, travel);
        assert!(-travel < halfway.offset && halfway.offset < 0.);
        assert_eq!(halfway.opacity, 1.);
        let leaving = motion.pose(0.5, true, travel);
        assert!(-travel < leaving.offset && leaving.offset < 0.);
        assert_eq!(
            motion.pose(1., false, travel),
            Pose {
                offset: 0.,
                opacity: 1.
            }
        );

        Ok(())
    }

    #[test]
    fn test_app_osd_pill_motion_pose_reduced_motion_crossfades_in_place() -> Result<()> {
        // -- Setup & Fixtures
        let tokens = Tokens::new(
            Meniscus::default(),
            Preferences {
                reduced_motion: true,
                ..Preferences::default()
            },
        );
        let motion = PillMotion::new(&tokens);

        // -- Exec & Check
        assert_eq!(motion.duration, Duration::from_millis(120));
        for leaving in [false, true] {
            for presence in [0., 0.25, 1.] {
                assert_eq!(
                    motion.pose(presence, leaving, 48.),
                    Pose {
                        offset: 0.,
                        opacity: presence
                    }
                );
            }
        }

        Ok(())
    }
}

// endregion: --- Tests
