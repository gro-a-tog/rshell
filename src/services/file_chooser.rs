//! A folder chooser, shown by the desktop portal.
//!
//! rshell's surfaces are layer surfaces, and a compositor cannot export one
//! as the parent of a dialog. GPUI's `prompt_for_paths` asks for that export,
//! and Hyprland answers with a protocol error that ends the shell's Wayland
//! connection. So rshell asks `org.freedesktop.portal.FileChooser` itself,
//! with no parent window.
//!
//! Every request runs on the `rshell-file-chooser` worker thread, which takes
//! one [`Request`] at a time and answers each with one [`Answer`]. The thread
//! waits there while the chooser is open, and closes the chooser when the
//! asker no longer wants it.

use std::{
    collections::HashMap,
    ffi::OsString,
    future::{Future, poll_fn},
    os::unix::ffi::OsStringExt,
    path::PathBuf,
    pin::{Pin, pin},
    sync::mpsc::{self, SyncSender},
    task::Poll,
    time::Duration,
};

use log::warn;
use zbus::{
    MatchRule, Message, MessageStream,
    blocking::{Connection, connection::Builder, fdo::DBusProxy},
    export::futures_core::Stream,
    message::Type,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

use crate::{Error, Failure};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";
const BUS: &str = "org.freedesktop.DBus";

/// Longest the portal may take to accept a request. The chooser itself stays
/// open as long as the person needs.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// The `response` of a request the person confirmed.
pub const RESPONSE_CHOSEN: u32 = 0;

/// The `response` of a request the person cancelled.
pub const RESPONSE_CANCELLED: u32 = 1;

/// A chooser to show, for one folder.
#[derive(Clone, Debug)]
pub struct Request {
    /// The chooser's title.
    pub title: String,

    /// Open for as long as the asker wants the chooser. The asker keeps the
    /// sender, and dropping it closes the chooser.
    pub wanted: async_channel::Receiver<()>,
}

/// What the person did with the chooser.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Choice {
    Folder(PathBuf),
    Cancelled,
}

/// The worker's answer to one [`Request`]: the choice, or why no chooser
/// could ask for one.
pub type Answer = Result<Choice, Failure>;

/// What a portal request ended with: the `response` code and the `uris` of
/// its `Response` signal.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Reply {
    pub response: u32,
    pub uris: Vec<String>,
}

/// Where the chooser is shown. Tests use a fake backend.
pub trait Backend: Send + 'static {
    /// Show a chooser for one folder under `title`, and wait for the person.
    /// When `wanted` closes first, close the chooser and return `None`.
    fn choose_folder(
        &self,
        title: &str,
        wanted: &async_channel::Receiver<()>,
    ) -> crate::Result<Option<Reply>>;
}

/// The real backend: the desktop portal on the session bus.
struct Portal;

impl Backend for Portal {
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn choose_folder(
        &self,
        title: &str,
        wanted: &async_channel::Receiver<()>,
    ) -> crate::Result<Option<Reply>> {
        if wanted.is_closed() {
            return Ok(None);
        }
        let connection = Builder::session()?.method_timeout(CALL_TIMEOUT).build()?;
        // The portal documentation asks a client to listen for the answer
        // before it sends the request. This connection serves one request, so
        // it queues every signal from here on, and the loop below picks the
        // one on the request's path.
        let mut messages = MessageStream::from(connection.inner());
        listen(&connection)?;
        // An empty `parent_window` asks for a chooser with no parent.
        let options = HashMap::from([("directory", Value::from(true))]);
        let handle: OwnedObjectPath = connection
            .call_method(
                Some(PORTAL),
                PORTAL_PATH,
                Some(FILE_CHOOSER),
                "OpenFile",
                &("", title, options),
            )?
            .body()
            .deserialize()?;
        loop {
            let message = match zbus::block_on(next_message(&mut messages, wanted)) {
                Wait::Message(Some(message)) => message?,
                Wait::Message(None) => break,
                Wait::Unwanted => {
                    // The portal ends the dialog and sends no `Response`.
                    let closed =
                        connection.call_method(Some(PORTAL), &*handle, Some(REQUEST), "Close", &());
                    if let Err(error) = closed {
                        warn!("could not close the folder chooser: {error}");
                    }
                    return Ok(None);
                }
            };
            let header = message.header();
            if header.message_type() != Type::Signal {
                continue;
            }
            let member = header.member().map(|member| member.as_str());
            let interface = header.interface().map(|interface| interface.as_str());
            match (interface, member) {
                (Some(REQUEST), Some("Response")) if header.path() == Some(&*handle) => {
                    let (response, mut results): (u32, HashMap<String, OwnedValue>) =
                        message.body().deserialize()?;
                    let uris = results
                        .remove("uris")
                        .and_then(|uris| Vec::<String>::try_from(uris).ok())
                        .unwrap_or_default();
                    return Ok(Some(Reply { response, uris }));
                }
                (Some(BUS), Some("NameOwnerChanged")) => {
                    let (_, _, owner): (String, String, String) = message.body().deserialize()?;
                    if owner.is_empty() {
                        return Err("The desktop portal left the bus before it answered".into());
                    }
                }
                _ => {}
            }
        }
        Err("The session bus closed before the desktop portal answered".into())
    }
}

/// What ended a wait for the portal.
enum Wait {
    /// The connection's next message, or `None` when the connection closed.
    Message(Option<zbus::Result<Message>>),

    /// The asker no longer wants the chooser.
    Unwanted,
}

/// Wait for the next of `messages`, or for `wanted` to close, whichever
/// comes first.
async fn next_message(messages: &mut MessageStream, wanted: &async_channel::Receiver<()>) -> Wait {
    let mut unwanted = pin!(wanted.recv());
    poll_fn(|cx| {
        if unwanted.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Wait::Unwanted);
        }
        Pin::new(&mut *messages).poll_next(cx).map(Wait::Message)
    })
    .await
}

/// Ask the bus for the portal's answers, and for the news that the portal
/// left the bus, so the worker never waits for a portal that is gone.
fn listen(connection: &Connection) -> zbus::Result<()> {
    let bus = DBusProxy::new(connection)?;
    let response = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(PORTAL)?
        .interface(REQUEST)?
        .member("Response")?
        .build();
    let owner = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(BUS)?
        .interface(BUS)?
        .member("NameOwnerChanged")?
        .arg(0, PORTAL)?
        .build();
    bus.add_match_rule(response)?;
    bus.add_match_rule(owner)?;
    Ok(())
}

/// The local path of a `file://` URI, or `None` for any other URI.
fn path_from_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // The path follows an empty host or `localhost`.
    let mut rest = rest.strip_prefix("localhost").unwrap_or(rest).as_bytes();
    if rest.first() != Some(&b'/') {
        return None;
    }
    let mut path = Vec::with_capacity(rest.len());
    while let [byte, tail @ ..] = rest {
        if *byte == b'%' {
            let (high, low) = (hex_digit(*tail.first()?)?, hex_digit(*tail.get(1)?)?);
            path.push(high << 4 | low);
            rest = &tail[2..];
        } else {
            path.push(*byte);
            rest = tail;
        }
    }
    Some(PathBuf::from(OsString::from_vec(path)))
}

fn hex_digit(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// Show the chooser on `backend` and read the portal's reply. A chooser
/// closed for the asker chooses nothing.
fn answer(backend: &impl Backend, request: &Request) -> Answer {
    let Some(reply) = backend.choose_folder(&request.title, &request.wanted)? else {
        return Ok(Choice::Cancelled);
    };
    match reply.response {
        RESPONSE_CHOSEN => {
            let uri = reply
                .uris
                .first()
                .ok_or_else(|| Error::custom("The desktop portal chose no folder"))?;
            let path = path_from_uri(uri).ok_or_else(|| {
                Error::custom(format!(
                    "The desktop portal chose {uri}, which is no local folder"
                ))
            })?;
            Ok(Choice::Folder(path))
        }
        RESPONSE_CANCELLED => Ok(Choice::Cancelled),
        response => Err(Error::custom(format!(
            "The desktop portal ended the folder chooser with response {response}"
        ))
        .into()),
    }
}

/// Start the worker on the desktop portal.
pub fn watch() -> std::io::Result<(SyncSender<Request>, async_channel::Receiver<Answer>)> {
    watch_with(Portal)
}

/// Start the worker on `backend`. It stops when either channel end is dropped.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
fn watch_with(
    backend: impl Backend,
) -> std::io::Result<(SyncSender<Request>, async_channel::Receiver<Answer>)> {
    let (requests, queue) = mpsc::sync_channel(1);
    let (answers, receiver) = async_channel::unbounded();
    std::thread::Builder::new()
        .name(crate::services::thread_name::FILE_CHOOSER.into())
        .spawn(move || {
            while let Ok(request) = queue.recv() {
                if answers.send_blocking(answer(&backend, &request)).is_err() {
                    break;
                }
            }
        })?;
    Ok((requests, receiver))
}

// region:    --- Test Support

/// Test doubles, shared with the scenario tests.
#[cfg(test)]
pub mod fake {
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Arc, Mutex, PoisonError};

    use super::{Answer, Backend, Reply, Request, answer};

    /// What a session bus without a portal answers.
    pub const NO_PORTAL: &str = "org.freedesktop.DBus.Error.ServiceUnknown: The name \
         org.freedesktop.portal.Desktop was not provided by any .service files";

    #[derive(Default)]
    struct State {
        reply: Reply,
        failure: Option<&'static str>,
        titles: Vec<String>,
        closed: usize,
    }

    /// A portal kept in memory. Clones share it. Until told otherwise, the
    /// person confirms the chooser without a folder.
    #[derive(Clone, Default)]
    pub struct FakeBackend(Arc<Mutex<State>>);

    impl FakeBackend {
        /// End every request with `response` and `uris`.
        pub fn with_reply(self, response: u32, uris: &[&str]) -> Self {
            self.state().reply = Reply {
                response,
                uris: uris.iter().map(|&uri| uri.to_owned()).collect(),
            };
            self
        }

        /// Fail every request with `failure`, as a bus or a portal does.
        pub fn with_failure(self, failure: &'static str) -> Self {
            self.state().failure = Some(failure);
            self
        }

        /// The title of every chooser asked for.
        pub fn titles(&self) -> Vec<String> {
            self.state().titles.clone()
        }

        /// How many choosers were closed because the asker left.
        pub fn closed(&self) -> usize {
            self.state().closed
        }

        #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
        fn state(&self) -> std::sync::MutexGuard<'_, State> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    impl Backend for FakeBackend {
        /// The person answers when the worker runs, which a scenario decides.
        /// An asker that left by then finds the chooser closed.
        fn choose_folder(
            &self,
            title: &str,
            wanted: &async_channel::Receiver<()>,
        ) -> crate::Result<Option<Reply>> {
            let mut state = self.state();
            state.titles.push(title.to_owned());
            if wanted.is_closed() {
                state.closed += 1;
                return Ok(None);
            }
            match state.failure {
                Some(failure) => Err(failure.into()),
                None => Ok(Some(state.reply.clone())),
            }
        }
    }

    /// A worker that the test thread runs by hand.
    ///
    /// GPUI's test scheduler rejects a wake from another thread, so a
    /// scenario answers the panel's requests itself, with the worker's own
    /// `answer`.
    pub struct ManualWorker {
        backend: FakeBackend,
        requests: mpsc::Receiver<Request>,
        answers: async_channel::Sender<Answer>,
    }

    impl ManualWorker {
        /// A worker on `backend`, and the channel ends `watch` would return.
        pub fn new(
            backend: FakeBackend,
        ) -> (Self, (SyncSender<Request>, async_channel::Receiver<Answer>)) {
            let (requests, queue) = mpsc::sync_channel(1);
            let (answers, receiver) = async_channel::unbounded();
            let worker = Self {
                backend,
                requests: queue,
                answers,
            };
            (worker, (requests, receiver))
        }

        /// Answer every request that is queued.
        pub fn answer_requests(&self) -> crate::Result<()> {
            while let Ok(request) = self.requests.try_recv() {
                self.answers
                    .try_send(answer(&self.backend, &request))
                    .map_err(crate::Error::custom_from_err)?;
            }
            Ok(())
        }
    }
}

// endregion: --- Test Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::fake::{FakeBackend, NO_PORTAL};
    use super::*;

    /// A request and the asker's hold on its chooser.
    fn request() -> (Request, async_channel::Sender<()>) {
        let (keep, wanted) = async_channel::bounded(1);
        let request = Request {
            title: "Select slideshow folder".to_owned(),
            wanted,
        };
        (request, keep)
    }

    #[test]
    fn test_services_file_chooser_answer_chosen_folder_is_its_local_path() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default().with_reply(
            RESPONSE_CHOSEN,
            &["file:///home/ada/My%20Pictures/caf%C3%A9"],
        );

        // -- Exec
        let answer = answer(&backend, &request().0);

        // -- Check
        assert_eq!(
            answer,
            Ok(Choice::Folder(PathBuf::from("/home/ada/My Pictures/café")))
        );
        assert_eq!(backend.titles(), ["Select slideshow folder"]);

        Ok(())
    }

    #[test]
    fn test_services_file_chooser_answer_cancelled_chooser_chooses_nothing() -> Result<()> {
        // -- Setup & Fixtures
        // A cancelled request still carries the folder the chooser showed.
        let backend = FakeBackend::default().with_reply(RESPONSE_CANCELLED, &["file:///home/ada"]);

        // -- Exec & Check
        assert_eq!(answer(&backend, &request().0), Ok(Choice::Cancelled));

        Ok(())
    }

    #[test]
    fn test_services_file_chooser_answer_no_portal_is_the_bus_error() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default().with_failure(NO_PORTAL);

        // -- Exec & Check
        assert_eq!(
            answer(&backend, &request().0),
            Err(Error::custom(NO_PORTAL).into())
        );

        Ok(())
    }

    #[test]
    fn test_services_file_chooser_answer_portal_error_names_the_response() -> Result<()> {
        // -- Exec & Check
        // Response 2 is a request the portal ended itself.
        assert_eq!(
            answer(&FakeBackend::default().with_reply(2, &[]), &request().0),
            Err(
                Error::custom("The desktop portal ended the folder chooser with response 2").into()
            )
        );
        // A confirmed request has to name a local folder.
        assert_eq!(
            answer(&FakeBackend::default(), &request().0),
            Err(Error::custom("The desktop portal chose no folder").into())
        );
        let remote = FakeBackend::default().with_reply(RESPONSE_CHOSEN, &["sftp://host/pictures"]);
        assert_eq!(
            answer(&remote, &request().0),
            Err(Error::custom(
                "The desktop portal chose sftp://host/pictures, which is no local folder"
            )
            .into())
        );

        Ok(())
    }

    #[test]
    fn test_services_file_chooser_path_from_uri_decodes_local_uris_only() -> Result<()> {
        // -- Exec & Check
        for (uri, path) in [
            ("file:///", Some("/")),
            ("file:///srv/wall%20papers", Some("/srv/wall papers")),
            ("file://localhost/srv/a%2Fb", Some("/srv/a/b")),
            ("file:///srv/100%25", Some("/srv/100%")),
            // A cut-off or malformed escape.
            ("file:///srv/%2", None),
            ("file:///srv/%zz", None),
            // Another host, a relative path, and another scheme.
            ("file://nas/srv", None),
            ("file://srv", None),
            ("https://example.org/srv", None),
            ("/srv", None),
        ] {
            assert_eq!(path_from_uri(uri), path.map(PathBuf::from), "{uri}");
        }

        Ok(())
    }

    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn test_services_file_chooser_watch_with_answers_each_request_in_turn() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default().with_reply(RESPONSE_CHOSEN, &["file:///srv/walls"]);

        // -- Exec
        let (requests, answers) = watch_with(backend.clone())?;
        let (request, _keep) = request();
        requests.send(request.clone())?;
        let first = answers.recv_blocking()?;
        requests.send(request)?;
        let second = answers.recv_blocking()?;

        // -- Check
        assert_eq!(first, Ok(Choice::Folder(PathBuf::from("/srv/walls"))));
        assert_eq!(second, first);
        assert_eq!(backend.titles().len(), 2);
        assert_eq!(backend.closed(), 0);

        Ok(())
    }

    #[test]
    fn test_services_file_chooser_answer_asker_that_left_closes_the_chooser() -> Result<()> {
        // -- Setup & Fixtures
        let backend = FakeBackend::default().with_reply(RESPONSE_CHOSEN, &["file:///srv/walls"]);
        let (request, keep) = request();

        // -- Exec
        drop(keep);
        let answer = answer(&backend, &request);

        // -- Check
        // The chooser was closed, and the folder it showed is not chosen.
        assert_eq!(answer, Ok(Choice::Cancelled));
        assert_eq!(backend.closed(), 1);

        Ok(())
    }
}

// endregion: --- Tests

// region:    --- Session Bus Tests

#[cfg(test)]
mod dbus_tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;

    /// How long the fixture portal may take to see a request.
    const SEEN_WITHIN: Duration = Duration::from_secs(5);

    #[test]
    #[ignore = "requires dbus-run-session"]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 14")]
    fn test_services_file_chooser_portal_choose_folder_private_bus_asks_without_a_parent()
    -> Result<()> {
        // -- Setup & Fixtures
        let (calls, called) = mpsc::channel();
        let (closed, closes) = mpsc::channel();
        let portal = Builder::session()?
            .name(PORTAL)?
            .serve_at(PORTAL_PATH, FixturePortal { calls, closed })?
            .build()?;
        let (keep, wanted) = async_channel::bounded::<()>(1);
        let ask = || {
            let wanted = wanted.clone();
            std::thread::Builder::new()
                .spawn(move || Portal.choose_folder("Select slideshow folder", &wanted))
        };
        let uris = vec!["file:///srv/wall%20papers".to_owned()];

        // -- Exec
        let asking = ask()?;
        let call = called.recv_timeout(SEEN_WITHIN)?;
        portal.emit_signal(
            Some(call.sender.as_str()),
            call.handle.as_str(),
            REQUEST,
            "Response",
            &(
                RESPONSE_CHOSEN,
                HashMap::from([("uris", Value::from(uris.clone()))]),
            ),
        )?;
        let reply = asking.join().map_err(|_| "Should not panic")??;

        // -- Check
        assert_eq!(call.parent_window, "");
        assert_eq!(call.title, "Select slideshow folder");
        assert!(call.directory, "Should ask for a folder");
        assert_eq!(
            reply,
            Some(Reply {
                response: RESPONSE_CHOSEN,
                uris
            })
        );

        // -- Exec & Check
        // A portal that leaves the bus ends the wait.
        let asking = ask()?;
        called.recv_timeout(SEEN_WITHIN)?;
        portal.release_name(PORTAL)?;
        let left = asking.join().map_err(|_| "Should not panic")?;
        assert_eq!(
            left.map_err(Failure::from),
            Err(Error::custom("The desktop portal left the bus before it answered").into())
        );

        // -- Exec & Check
        // An asker that leaves closes the request, which gets no answer.
        portal.request_name(PORTAL)?;
        let asking = ask()?;
        let call = called.recv_timeout(SEEN_WITHIN)?;
        drop(keep);
        let closed = asking.join().map_err(|_| "Should not panic")??;
        assert_eq!(closed, None);
        assert_eq!(closes.recv_timeout(SEEN_WITHIN)?, call.handle);

        Ok(())
    }

    // -- Test Support

    /// One `OpenFile` call the fixture portal received.
    struct Call {
        sender: String,
        handle: String,
        parent_window: String,
        title: String,
        directory: bool,
    }

    /// A portal on the private bus. It reports each request and leaves the
    /// answer to the test.
    struct FixturePortal {
        calls: mpsc::Sender<Call>,
        closed: mpsc::Sender<String>,
    }

    /// The request object of one `OpenFile` call. It reports its path when
    /// the asker closes it.
    struct FixtureRequest {
        handle: String,
        closed: mpsc::Sender<String>,
    }

    #[zbus::interface(name = "org.freedesktop.portal.Request")]
    impl FixtureRequest {
        fn close(&self) -> zbus::fdo::Result<()> {
            self.closed
                .send(self.handle.clone())
                .map_err(|_| zbus::fdo::Error::Failed("The test stopped listening".to_owned()))
        }
    }

    #[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
    impl FixturePortal {
        async fn open_file(
            &self,
            #[zbus(header)] header: zbus::message::Header<'_>,
            #[zbus(object_server)] server: &zbus::ObjectServer,
            parent_window: String,
            title: String,
            mut options: HashMap<String, OwnedValue>,
        ) -> zbus::fdo::Result<OwnedObjectPath> {
            let sender = header
                .sender()
                .ok_or_else(|| zbus::fdo::Error::Failed("Should name its sender".to_owned()))?
                .to_string();
            // The documented path of a request.
            let caller = sender.trim_start_matches(':').replace('.', "_");
            let handle = format!("{PORTAL_PATH}/request/{caller}/fixture");
            let directory = options
                .remove("directory")
                .is_some_and(|directory| bool::try_from(directory) == Ok(true));
            let path = OwnedObjectPath::try_from(handle.as_str()).map_err(zbus::Error::from)?;
            let request = FixtureRequest {
                handle: handle.clone(),
                closed: self.closed.clone(),
            };
            server.at(&path, request).await?;
            self.calls
                .send(Call {
                    sender,
                    handle,
                    parent_window,
                    title,
                    directory,
                })
                .map_err(|_| zbus::fdo::Error::Failed("The test stopped listening".to_owned()))?;
            Ok(path)
        }
    }
}

// endregion: --- Session Bus Tests
