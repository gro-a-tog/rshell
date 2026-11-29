//! Run a PAM conversation over the greetd socket.

use std::{
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::Path,
    time::Duration,
};

use serde::{Deserialize, Serialize};

const MAX_FRAME: usize = 64 * 1024;

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Request<'a> {
    CreateSession { username: &'a str },
    PostAuthMessageResponse { response: Option<&'a str> },
    StartSession { cmd: &'a [String], env: [String; 0] },
    CancelSession,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Success,
    Error {
        error_type: String,
    },
    AuthMessage {
        auth_message_type: MessageType,
        auth_message: String,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MessageType {
    Visible,
    Secret,
    Info,
    Error,
}

pub enum Update {
    Prompt { text: String, secret: bool },
    Notice(String),
    Failed(String),
    Started,
}

pub fn authenticate(
    path: &Path,
    user: &str,
    cmd: &[String],
    updates: &async_channel::Sender<Update>,
    answers: &async_channel::Receiver<String>,
) {
    let result = (|| {
        let mut socket = UnixStream::connect(path)?;
        if !rustix::net::sockopt::socket_peercred(&socket)?
            .uid
            .is_root()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "greetd peer is not root",
            ));
        }
        socket.set_read_timeout(Some(Duration::from_secs(90)))?;
        socket.set_write_timeout(Some(Duration::from_secs(3)))?;
        let result = converse(&mut socket, user, cmd, updates, answers);
        if result.is_err() {
            let _ = socket.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = exchange(&mut socket, Request::CancelSession);
        }
        result
    })();
    let update = match result {
        Ok(()) => Update::Started,
        Err(error) => Update::Failed(error.to_string()),
    };
    let _ = updates.send_blocking(update);
}

fn converse(
    socket: &mut UnixStream,
    user: &str,
    cmd: &[String],
    updates: &async_channel::Sender<Update>,
    answers: &async_channel::Receiver<String>,
) -> io::Result<()> {
    let mut reply = exchange(socket, Request::CreateSession { username: user })?;
    loop {
        match reply {
            Response::Success => {
                return match exchange(socket, Request::StartSession { cmd, env: [] })? {
                    Response::Success => Ok(()),
                    _ => Err(io::Error::other("greetd could not start the session")),
                };
            }
            Response::Error { error_type } => {
                return Err(io::Error::other(if error_type == "auth_error" {
                    "Authentication failed"
                } else {
                    "greetd could not authenticate the session"
                }));
            }
            Response::AuthMessage {
                auth_message_type,
                auth_message,
            } => {
                let mut answer = match auth_message_type {
                    MessageType::Visible | MessageType::Secret => {
                        updates
                            .send_blocking(Update::Prompt {
                                text: auth_message,
                                secret: matches!(auth_message_type, MessageType::Secret),
                            })
                            .map_err(io::Error::other)?;
                        Some(answers.recv_blocking().map_err(io::Error::other)?)
                    }
                    MessageType::Info | MessageType::Error => {
                        updates
                            .send_blocking(Update::Notice(auth_message))
                            .map_err(io::Error::other)?;
                        None
                    }
                };
                let result = exchange(
                    socket,
                    Request::PostAuthMessageResponse {
                        response: answer.as_deref(),
                    },
                );
                if let Some(answer) = answer.take() {
                    answer.into_bytes().fill(0);
                }
                reply = result?;
            }
        }
    }
}

fn exchange(socket: &mut UnixStream, request: Request<'_>) -> io::Result<Response> {
    let mut payload = serde_json::to_vec(&request)?;
    if payload.len() > MAX_FRAME {
        return Err(io::Error::other("greetd request exceeds the size limit"));
    }
    let written = socket
        .write_all(&(payload.len() as u32).to_ne_bytes())
        .and_then(|()| socket.write_all(&payload));
    payload.fill(0);
    written?;
    let mut header = [0; 4];
    socket.read_exact(&mut header)?;
    let size = u32::from_ne_bytes(header) as usize;
    if size > MAX_FRAME {
        return Err(io::Error::other("greetd response exceeds the size limit"));
    }
    let mut payload = vec![0; size];
    socket.read_exact(&mut payload)?;
    serde_json::from_slice(&payload).map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read_request(socket: &mut UnixStream) -> Value {
        let mut header = [0; 4];
        socket.read_exact(&mut header).unwrap();
        let mut frame = vec![0; u32::from_ne_bytes(header) as usize];
        socket.read_exact(&mut frame).unwrap();
        serde_json::from_slice(&frame).unwrap()
    }

    fn send_reply(socket: &mut UnixStream, response: Value) {
        let response = serde_json::to_vec(&response).unwrap();
        socket
            .write_all(&(response.len() as u32).to_ne_bytes())
            .unwrap();
        socket.write_all(&response).unwrap();
    }

    #[test]
    fn greetd_authentication_handles_notice_and_secret_before_starting() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let (updates, update_rx) = async_channel::bounded(2);
        let (answers, answer_rx) = async_channel::bounded(1);
        answers.try_send("fixture".into()).unwrap();
        let server = std::thread::spawn(move || {
            assert_eq!(
                read_request(&mut server),
                json!({"type":"create_session","username":"test"})
            );
            send_reply(
                &mut server,
                json!({
                    "type":"auth_message","auth_message_type":"info","auth_message":"Scan fingerprint"
                }),
            );
            assert_eq!(
                read_request(&mut server),
                json!({"type":"post_auth_message_response","response":null})
            );
            send_reply(
                &mut server,
                json!({
                    "type":"auth_message","auth_message_type":"secret","auth_message":"Password"
                }),
            );
            assert_eq!(
                read_request(&mut server),
                json!({"type":"post_auth_message_response","response":"fixture"})
            );
            send_reply(&mut server, json!({"type":"success"}));
            assert_eq!(
                read_request(&mut server),
                json!({
                    "type":"start_session","cmd":["start-hyprland","--fixture"],"env":[]
                })
            );
            send_reply(&mut server, json!({"type":"success"}));
        });
        let cmd = ["start-hyprland".into(), "--fixture".into()];
        converse(&mut client, "test", &cmd, &updates, &answer_rx).unwrap();
        server.join().unwrap();
        assert!(
            matches!(update_rx.try_recv().unwrap(), Update::Notice(text) if text == "Scan fingerprint")
        );
        assert!(
            matches!(update_rx.try_recv().unwrap(), Update::Prompt { text, secret: true } if text == "Password")
        );
    }

    #[test]
    fn greetd_rejects_oversized_frames_before_reading_the_body() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        server
            .write_all(&((MAX_FRAME + 1) as u32).to_ne_bytes())
            .unwrap();
        assert!(
            exchange(&mut client, Request::CancelSession)
                .err()
                .unwrap()
                .to_string()
                .contains("size limit")
        );
    }
}
