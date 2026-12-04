//! Errors of the package, classified by what the caller can conclude.
//!
//! Every variant has a stable `code()` that crosses the native boundary and is
//! mapped to the Okkama `RedisError` enum. Messages never contain the password,
//! the client key or the command arguments; they carry the server's error text
//! (for `Server`) or a short description of what failed.

use std::fmt;

/// What went wrong, and therefore whether a command may have run.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The configuration was refused before any network activity.
    InvalidConfig(String),
    /// A command or argument was refused before anything was sent.
    InvalidArgument(String),
    /// No connection could be established; the command was not sent.
    Connect(String),
    /// The TLS handshake or certificate verification failed; nothing was sent.
    Tls(String),
    /// The server refused the credentials during the handshake; nothing was sent.
    Auth(String),
    /// No reply arrived within the command deadline. The command may or may not
    /// have run; the connection was dropped.
    Timeout,
    /// The connection broke while a command was in flight. The command may or
    /// may not have run; the connection was dropped.
    Disconnected(String),
    /// The server answered with an error reply: the command was received and
    /// refused (or failed) by the server.
    Server { code: String, message: String },
    /// The server answered with a reply of a shape the operation does not expect.
    /// The command did run.
    UnexpectedReply(String),
    /// The client was closed.
    Closed,
    /// The dedicated connection of a WATCH session was lost; the watch is gone
    /// and nothing more is sent on this session.
    WatchLost,
    /// The caller stopped waiting (Okkama cancellation or `Within`). If the
    /// command had been sent, it may or may not have run; the connection was
    /// dropped, since its protocol state is unknown.
    Cancelled,
}

impl Error {
    /// Stable code for the native boundary.
    pub fn code(&self) -> &'static str {
        match self {
            Error::InvalidConfig(_) => "invalid_config",
            Error::InvalidArgument(_) => "invalid_argument",
            Error::Connect(_) => "connect_failed",
            Error::Tls(_) => "tls_failed",
            Error::Auth(_) => "auth_failed",
            Error::Timeout => "timeout",
            Error::Disconnected(_) => "disconnected",
            Error::Server { .. } => "server",
            Error::UnexpectedReply(_) => "unexpected_reply",
            Error::Closed => "closed",
            Error::WatchLost => "watch_lost",
            Error::Cancelled => "cancelled",
        }
    }

    /// Message for the native boundary. For `Server` it is `CODE message`, so
    /// the Okkama wrapper can split off the Redis error code at the first space.
    pub fn message(&self) -> String {
        match self {
            Error::InvalidConfig(m)
            | Error::InvalidArgument(m)
            | Error::Connect(m)
            | Error::Tls(m)
            | Error::Auth(m)
            | Error::Disconnected(m)
            | Error::UnexpectedReply(m) => m.clone(),
            Error::Timeout => "no reply within the command timeout; outcome unknown".into(),
            Error::Server { code, message } => {
                if message.is_empty() {
                    code.clone()
                } else {
                    format!("{code} {message}")
                }
            }
            Error::Closed => "client is closed".into(),
            Error::WatchLost => "the WATCH connection was lost; the watch no longer holds".into(),
            Error::Cancelled => "cancelled; outcome unknown".into(),
        }
    }

    /// True when a command was possibly executed by the server although the
    /// caller got no reply (`Timeout`, `Disconnected`, `Cancelled`).
    pub fn outcome_unknown(&self) -> bool {
        matches!(self, Error::Timeout | Error::Disconnected(_) | Error::Cancelled)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.message())
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Splits a server error into its code and message.
pub(crate) fn server_error(e: &redis::ServerError) -> Error {
    Error::Server { code: e.code().to_owned(), message: e.details().unwrap_or("").to_owned() }
}

/// Classifies an error from the connection handshake (TCP, TLS, HELLO/AUTH,
/// SELECT). Nothing of the caller's command was sent at that point.
pub(crate) fn connect_error(e: redis::RedisError) -> Error {
    if stopped(&e) {
        return Error::Cancelled;
    }
    if let Some(tls) = tls_cause(&e) {
        return Error::Tls(tls);
    }
    if let redis::ErrorKind::Server(_) | redis::ErrorKind::Extension | redis::ErrorKind::AuthenticationFailed = e.kind()
    {
        let code = e.code().unwrap_or("");
        let detail = e.detail().unwrap_or("");
        let auth_like = matches!(code, "WRONGPASS" | "NOAUTH" | "NOPERM")
            || e.kind() == redis::ErrorKind::AuthenticationFailed
            || detail.contains("password")
            || detail.contains("AUTH");
        let text = if detail.is_empty() { code.to_owned() } else { format!("{code} {detail}").trim().to_owned() };
        return if auth_like { Error::Auth(text) } else { Error::Connect(format!("handshake refused: {text}")) };
    }
    if e.kind() == redis::ErrorKind::InvalidClientConfig {
        return Error::InvalidConfig(sanitize(&e));
    }
    if e.is_timeout() {
        return Error::Connect("connect timeout".into());
    }
    Error::Connect(sanitize(&e))
}

/// Classifies an error of an established connection while a command was in flight.
pub(crate) fn command_error(e: redis::RedisError) -> Error {
    if stopped(&e) {
        return Error::Cancelled;
    }
    if e.is_timeout() {
        return Error::Timeout;
    }
    if let Some(errors) = e.clone().into_server_errors()
        && let Some((_, first)) = errors.first()
    {
        return server_error(first);
    }
    if let redis::ErrorKind::Server(_) | redis::ErrorKind::Extension = e.kind() {
        return Error::Server {
            code: e.code().unwrap_or("ERR").to_owned(),
            message: e.detail().unwrap_or("").to_owned(),
        };
    }
    Error::Disconnected(sanitize(&e))
}

/// True when the error leaves the connection unusable (anything but a server
/// error reply).
pub(crate) fn breaks_connection(e: &redis::RedisError) -> bool {
    !matches!(e.kind(), redis::ErrorKind::Server(_) | redis::ErrorKind::Extension)
}

fn io_error(e: &redis::RedisError) -> Option<&std::io::Error> {
    // redis-rs keeps the cause as `Arc<dyn Error + Send + Sync>`.
    let source = std::error::Error::source(e)?;
    if let Some(io) = source.downcast_ref::<std::io::Error>() {
        return Some(io);
    }
    let shared = source.downcast_ref::<std::sync::Arc<dyn std::error::Error + Send + Sync>>()?;
    (**shared).downcast_ref::<std::io::Error>()
}

/// Whether the caller's stop request ended the I/O.
fn stopped(e: &redis::RedisError) -> bool {
    io_error(e).and_then(|io| io.get_ref()).is_some_and(|inner| inner.is::<crate::transport::Stopped>())
}

fn tls_cause(e: &redis::RedisError) -> Option<String> {
    let io = io_error(e)?;
    let inner = io.get_ref()?;
    let rustls_error = inner.downcast_ref::<rustls::Error>()?;
    Some(format!("TLS: {rustls_error}"))
}

/// Text of a redis-rs error without anything that could carry a secret. redis-rs
/// never prints passwords in its errors; this keeps only the category and the
/// I/O error kind or detail, and drops anything resembling a URL.
fn sanitize(e: &redis::RedisError) -> String {
    if let Some(io) = io_error(e) {
        return format!("I/O error: {}", io_kind(io.kind()));
    }
    let detail = e.detail().unwrap_or("");
    let category = e.category();
    let text = if detail.is_empty() { category.to_owned() } else { format!("{category}: {detail}") };
    if text.contains("://") { category.to_owned() } else { text }
}

fn io_kind(kind: std::io::ErrorKind) -> &'static str {
    use std::io::ErrorKind as K;
    match kind {
        K::ConnectionRefused => "connection refused",
        K::ConnectionReset => "connection reset",
        K::ConnectionAborted => "connection aborted",
        K::NotConnected => "not connected",
        K::BrokenPipe => "broken pipe",
        K::UnexpectedEof => "connection closed by peer",
        K::TimedOut | K::WouldBlock => "timed out",
        K::AddrNotAvailable => "address not available",
        K::HostUnreachable => "host unreachable",
        K::NetworkUnreachable => "network unreachable",
        K::NotFound => "host not found",
        K::InvalidInput => "invalid input",
        K::InvalidData => "invalid data",
        K::PermissionDenied => "permission denied",
        _ => "other",
    }
}
