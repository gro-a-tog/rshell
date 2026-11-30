//! How the shell takes a well-known name on the session bus.

use zbus::blocking::Connection;
use zbus::fdo::RequestNameFlags;

/// Take `name` for `conn` and keep it until `conn` gives it up.
///
/// [`Connection::request_name`] also lets the next caller replace this one.
/// A second rshell, such as a test mode run beside the shell, would then take
/// the name from the running shell and leave it with nobody when it exits.
/// This request still replaces an owner that allows it, but it does not allow
/// its own replacement and does not wait behind an owner.
///
/// # Errors
///
/// Fails with [`zbus::Error::NameTaken`] when another connection owns `name`
/// and does not allow its replacement.
pub fn claim(conn: &Connection, name: &str) -> zbus::Result<()> {
    conn.request_name_with_flags(
        name,
        RequestNameFlags::ReplaceExisting | RequestNameFlags::DoNotQueue,
    )?;
    Ok(())
}
