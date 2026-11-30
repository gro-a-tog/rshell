//! How the shell takes a well-known name on the session bus.

use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

/// Whether a connection owns a well-known name it asked the bus for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// The connection owns the name.
    Owned,

    /// Another connection owns the name and keeps it. This connection is in
    /// the bus's queue for the name, and the bus gives it the name once every
    /// connection ahead of it has left.
    Waiting,
}

/// Ask the bus for `name`, or report how an earlier request for it stands.
///
/// The first call for a name asks the bus. The request replaces an owner that
/// allows it, and otherwise waits in the name's queue. It never allows its own
/// replacement. A second rshell, such as a test mode run beside the shell,
/// therefore waits behind the running shell and leaves the name with it, and
/// a shell that starts while the old one still runs takes the name when the
/// old one exits.
///
/// zbus follows a name it waits for: it listens for the bus's `NameAcquired`
/// signal and records the arrival. A later call for the same name answers
/// from that record without asking the bus again, so a caller that got
/// [`Claim::Waiting`] calls this again to learn whether the name has arrived.
///
/// # Errors
///
/// Fails when `name` is not a valid well-known name, or when the bus does not
/// answer the request. Waiting for the name is not an error.
pub fn claim(conn: &Connection, name: &str) -> zbus::Result<Claim> {
    match conn.request_name_with_flags(name, RequestNameFlags::ReplaceExisting.into())? {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(Claim::Owned),
        RequestNameReply::InQueue => Ok(Claim::Waiting),
        // The bus sends this reply only to a request that does not queue.
        RequestNameReply::Exists => Err(zbus::Error::NameTaken),
    }
}
