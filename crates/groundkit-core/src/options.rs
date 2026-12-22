//! Checks of option values that several plugins share. Named by their module (`options::seconds`):
//! they are not in the prelude.

use crate::Result;

/// Refuse a directory option that is empty, or names a file or a place under a file: it could never be
/// created. A directory that does not exist yet is fine.
pub fn check_directory(option: &str, text: &str) -> Result<()> {
    let refuse = |why: String| Err(crate::Error::Config(format!("{option}: {why}")));
    if text.is_empty() {
        return refuse("is empty".into());
    }
    match std::path::Path::new(text).ancestors().find(|path| path.exists()) {
        Some(found) if !found.is_dir() => {
            refuse(format!("{text:?} cannot be a directory: {} is a file", found.display()))
        }
        _ => Ok(()),
    }
}

/// The warning for a listener that other machines reach: there is no sign-in, so the operator is told
/// where the choice is made. `None` for a loopback address.
pub fn exposure_warning(option: &str, address: std::net::SocketAddr, risk: &str) -> Option<String> {
    (!address.ip().is_loopback())
        .then(|| format!("{option} {address} is not a loopback address and there is no sign-in: {risk}"))
}

/// Why `address` could not be listened on. A port in use is the usual reason: the message says so and names
/// `option`, which moves it.
pub fn listen_error(option: &str, address: &str, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AddrInUse => format!(
            "{address}: {error}: another program holds this port, often a GDS that is still running; \
             stop it or give another address with {option}"
        ),
        _ => format!("{address}: {error}"),
    }
}

/// The longest time an option may ask to wait: about thirty years, which every clock can add to now.
pub const MAX_SECONDS: f64 = 1e9;

/// A number of seconds as a duration; one that is negative, not a number or above `MAX_SECONDS` is refused.
pub fn seconds(option: &str, seconds: f64) -> Result<std::time::Duration> {
    let refused = || crate::Error::Config(format!("{option}: {seconds} is not between 0 and {MAX_SECONDS} seconds"));
    let duration = std::time::Duration::try_from_secs_f64(seconds).map_err(|_| refused())?;
    if seconds > MAX_SECONDS {
        return Err(refused());
    }
    Ok(duration)
}

/// Refuse an address that is not `host:port`.
pub fn check_address(option: &str, text: &str) -> Result<()> {
    match text.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => Ok(()),
        _ => Err(crate::Error::Config(format!("{option}: {text:?} is not an address (host:port, port 0 to 65535)"))),
    }
}
