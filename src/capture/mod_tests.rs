type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

use super::{controller::FRAME_QUEUE_CAPACITY, *};
use crate::capture::hyprland::BoundedFrameSender;
use std::{
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{channel, sync_channel},
    },
    thread,
    time::{Duration, Instant},
};

#[test]
fn test_capture_frame_to_render_image_xrgb_gets_opaque_alpha_channel() -> Result<()> {
    // -- Setup & Fixtures
    let frame = CapturedFrame {
        width: 1,
        height: 1,
        stride: 4,
        format: CapturePixelFormat::Xrgb8888,
        bytes: vec![1, 2, 3, 0],
        dropped_frames: 0,
    };

    // -- Exec
    let image = frame_to_render_image(&frame)?;

    // -- Check
    let bytes = image
        .as_bytes(0)
        .ok_or("Should contain one frame in the image")?;
    assert_eq!(bytes, &[1, 2, 3, 255]);

    Ok(())
}

#[test]
fn test_capture_frame_to_render_image_rejects_short_stride() -> Result<()> {
    // -- Setup & Fixtures
    let frame = CapturedFrame {
        width: 2,
        height: 1,
        stride: 4,
        format: CapturePixelFormat::Argb8888,
        bytes: vec![0; 4],
        dropped_frames: 0,
    };

    // -- Exec
    let error = frame_to_render_image(&frame)
        .err()
        .ok_or("Should reject the frame")?;

    // -- Check
    assert!(error.to_string().contains("smaller than"));

    Ok(())
}

#[test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_bounded_frame_sender_send_is_bounded_and_reports_drops() -> Result<()> {
    // -- Setup & Fixtures
    let (sender, receiver) = sync_channel(FRAME_QUEUE_CAPACITY);
    let mut sender = BoundedFrameSender::new(sender);
    let frame = CapturedFrame {
        width: 1,
        height: 1,
        stride: 4,
        format: CapturePixelFormat::Argb8888,
        bytes: vec![0; 4],
        dropped_frames: 0,
    };

    // -- Exec & Check
    // The first frame fits, and the second frame is dropped.
    sender.send(frame.clone())?;
    sender.send(frame.clone())?;
    let queued = receiver.recv()?;
    assert_eq!(queued.dropped_frames, 0);

    // The next frame fits after the queue drains and reports the drop.
    sender.send(frame.clone())?;
    let next = receiver.recv()?;
    assert_eq!(next.dropped_frames, 1);

    Ok(())
}

#[test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_stop_before_first_frame_does_not_wait_for_worker() -> Result<()> {
    // -- Setup & Fixtures
    let stop = Arc::new(AtomicBool::new(false));
    let visible = Arc::new(AtomicBool::new(true));
    let (started_sender, started_receiver) = channel();
    let (release_sender, release_receiver) = channel();
    let (done_sender, done_receiver) = channel();
    let worker = thread::Builder::new().spawn(move || {
        // A failed step drops `done_sender`, so the final receive fails the test.
        if started_sender.send(()).is_ok() && release_receiver.recv().is_ok() {
            let _ = done_sender.send(());
        }
    })?;
    started_receiver.recv_timeout(Duration::from_secs(1))?;
    let mut controller = CaptureController {
        stop,
        visible,
        worker: Some(worker),
    };

    // -- Exec
    let started = Instant::now();
    controller.stop();

    // -- Check
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "controller teardown waited for the worker"
    );
    // The worker is still running, and the detached worker finishes.
    release_sender.send(())?;
    done_receiver.recv_timeout(Duration::from_secs(1))?;

    Ok(())
}

#[test]
fn test_capture_route_to_string_matches_selected_protocols() -> Result<()> {
    // -- Exec & Check
    assert_eq!(
        CaptureRoute::ImageCopy.to_string(),
        "ext_image_copy_capture_v1"
    );
    assert_eq!(
        CaptureRoute::ScreencopyOutput.to_string(),
        "zwlr_screencopy_manager_v1"
    );

    Ok(())
}

#[test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_stop_does_not_stall() -> Result<()> {
    // -- Setup & Fixtures
    let stop = Arc::new(AtomicBool::new(false));
    let visible = Arc::new(AtomicBool::new(true));
    let (release_sender, release_receiver) = channel();
    let (done_sender, done_receiver) = channel();
    let worker = thread::Builder::new().spawn(move || {
        // A failed receive drops `done_sender`, so the final receive fails the test.
        if release_receiver.recv().is_ok() {
            let _ = done_sender.send(());
        }
    })?;
    let mut controller = CaptureController {
        stop,
        visible,
        worker: Some(worker),
    };

    // -- Exec
    let started = Instant::now();
    controller.stop();

    // -- Check
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "controller teardown waited for the worker"
    );
    // The worker is still running, and the detached worker finishes.
    release_sender.send(())?;
    done_receiver.recv_timeout(Duration::from_secs(1))?;

    Ok(())
}

#[test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_start_without_a_display_reports_no_compositor() -> Result<()> {
    // -- Exec
    // A shell built for a test has no display to hand over.
    let (_controller, _frames, statuses) =
        CaptureController::start(CaptureOptions::default(), None)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failure = None;
    while failure.is_none() && Instant::now() < deadline {
        if let Ok(CaptureStatus::Error(reason)) = statuses.recv_timeout(Duration::from_millis(50)) {
            failure = Some(reason.to_string());
        }
    }

    // -- Check
    assert_eq!(
        failure.as_deref(),
        Some("failed to connect to the Wayland compositor: Could not find wayland compositor")
    );

    Ok(())
}

#[test]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_start_connects_to_the_display_it_is_handed() -> Result<()> {
    // -- Setup & Fixtures
    let decoy = crate::services::display_socket::Decoy::new("capture")?;

    // -- Exec
    let (_controller, _frames, statuses) =
        CaptureController::start(CaptureOptions::default(), Some(decoy.socket.clone()))?;
    // The decoy closes the connection, so the worker cannot go on.
    let connected = decoy.connected_within(Duration::from_secs(5));
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failed = false;
    while !failed && Instant::now() < deadline {
        failed = matches!(
            statuses.recv_timeout(Duration::from_millis(50)),
            Ok(CaptureStatus::Error(_))
        );
    }

    // -- Check
    assert!(connected, "Should connect to the display it was handed");
    assert!(failed, "Should report that the display went away");

    Ok(())
}

#[test]
#[ignore = "requires a mapped Hyprland window and its address"]
#[expect(
    clippy::disallowed_macros,
    reason = "tells the person running this ignored live test which variable to set"
)]
#[expect(clippy::disallowed_methods, reason = "legacy: lane 13")]
fn test_capture_start_mapped_window_produces_live_frame() -> Result<()> {
    // -- Setup & Fixtures
    let Ok(address) = std::env::var("RSHELL_CAPTURE_TEST_ADDRESS") else {
        eprintln!("Set RSHELL_CAPTURE_TEST_ADDRESS to run the live mapping check");
        return Ok(());
    };
    let address = u64::from_str_radix(address.trim_start_matches("0x"), 16)?;
    // A live test: whoever names the window runs it beside that window's
    // compositor, so the display comes from the environment.
    let display = crate::services::display_socket::DisplaySocket::from_env();

    // -- Exec
    let (_controller, frames, statuses) = CaptureController::start(
        CaptureOptions {
            target_address: Some(address),
            ..Default::default()
        },
        display,
    )?;

    // -- Check
    let frame = frames.recv_timeout(Duration::from_secs(8)).map_err(|err| {
        format!(
            "no mapped frame: {err}; {:?}",
            statuses.try_iter().collect::<Vec<_>>()
        )
    })?;
    assert!(frame.width > 0 && frame.height > 0);

    Ok(())
}
