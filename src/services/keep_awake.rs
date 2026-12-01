//! A session-owned logind inhibitor for idle and sleep.

use std::time::Duration;
use zbus::{
    blocking::{Proxy, connection::Builder},
    zvariant::OwnedFd,
};

#[expect(clippy::disallowed_methods, reason = "legacy: lane 12")]
pub fn acquire() -> zbus::Result<OwnedFd> {
    let connection = Builder::system()?
        .method_timeout(Duration::from_secs(2))
        .build()?;
    let logind = Proxy::new(
        &connection,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )?;
    logind.call(
        "Inhibit",
        &("idle:sleep", "rshell", "Keep Awake is enabled", "block"),
    )
}
