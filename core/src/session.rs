//! One logical client: a single connection, used by one command at a time.
//!
//! Lifecycle rules (they are the package's contract, see README "Semantics"):
//!
//! * `open` connects eagerly, so a bad address, TLS or credentials fail there.
//! * Every command runs under the session lock with a deadline. Its bytes are
//!   written, then its replies read; the deadline bounds the whole read phase.
//! * A server error reply leaves the connection in place.
//! * Any other failure (timeout, I/O error, protocol error) drops the
//!   connection. The failed command is reported (`Timeout` / `Disconnected`,
//!   outcome unknown) and is **never** sent again.
//! * The next command of an ordinary session connects anew (TCP, TLS, HELLO or
//!   AUTH, SELECT) before it is sent; if that fails it reports a connect error
//!   and was not sent.
//! * A WATCH session (`watch`) never reconnects: losing its connection loses the
//!   watch, and every later call fails with `WatchLost`.
//! * After an idle period, a PING checks the connection before the command is
//!   sent, so a connection the server closed while idle is replaced instead of
//!   turning the next command into an unknown outcome.
//! * `close` marks the session closed at once. A command already running
//!   finishes (bounded by its deadline), then the connection is dropped; commands
//!   that have not started fail with `Closed`.

use crate::config::Config;
use crate::error::{Error, Result, breaks_connection, command_error, connect_error};
use crate::reply::Reply;
use redis::ConnectionLike;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Commands refused on a shared session because they change connection state
/// that the package manages itself (transactions, database, protocol,
/// authentication) or switch the connection into push mode.
const REFUSED: &[&str] = &[
    "SUBSCRIBE",
    "PSUBSCRIBE",
    "SSUBSCRIBE",
    "UNSUBSCRIBE",
    "PUNSUBSCRIBE",
    "SUNSUBSCRIBE",
    "MONITOR",
    "SYNC",
    "PSYNC",
    "MULTI",
    "EXEC",
    "DISCARD",
    "WATCH",
    "UNWATCH",
    "SELECT",
    "HELLO",
    "AUTH",
    "QUIT",
    "RESET",
    "SWAPDB",
];

/// Largest number of commands in one pipeline or transaction.
pub const MAX_BATCH: usize = 100_000;

/// Result of a pipeline or transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    /// One reply per command, in order; error replies are `Reply::Error`.
    pub replies: Vec<Reply>,
    /// A transaction whose WATCHed keys changed: EXEC returned nil and no command
    /// of the transaction ran.
    pub aborted: bool,
}

struct State {
    conn: Option<redis::Connection>,
    last_used: Instant,
    connects: u64,
}

/// A client session.
pub struct Session {
    config: Config,
    client: redis::Client,
    pinned: bool,
    closed: AtomicBool,
    state: Mutex<State>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("config", &self.config).field("pinned", &self.pinned).finish()
    }
}

fn check_command(args: &[Vec<u8>]) -> Result<()> {
    let Some(name) = args.first() else {
        return Err(Error::InvalidArgument("a command needs a name".into()));
    };
    if name.is_empty() {
        return Err(Error::InvalidArgument("a command needs a name".into()));
    }
    let upper = String::from_utf8_lossy(name).to_ascii_uppercase();
    if REFUSED.contains(&upper.as_str()) {
        return Err(Error::InvalidArgument(format!("{upper} is managed by the package and cannot be sent directly")));
    }
    if upper == "CLIENT" {
        if let Some(sub) = args.get(1) {
            let sub = String::from_utf8_lossy(sub).to_ascii_uppercase();
            if sub == "REPLY" || sub == "TRACKING" {
                return Err(Error::InvalidArgument(format!("CLIENT {sub} would desynchronise replies")));
            }
        }
    }
    Ok(())
}

fn pack(args: &[Vec<u8>], out: &mut Vec<u8>) {
    let mut cmd = redis::Cmd::new();
    for a in args {
        cmd.arg(a.as_slice());
    }
    cmd.write_packed_command(out);
}

/// Sends `packed` and reads `count` replies, within `deadline` for the reads.
fn exchange(
    conn: &mut redis::Connection,
    packed: &[u8],
    count: usize,
    timeout: Duration,
) -> redis::RedisResult<Vec<redis::Value>> {
    conn.set_write_timeout(Some(timeout))?;
    conn.send_packed_command(packed)?;
    let deadline = Instant::now() + timeout;
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "deadline").into());
        }
        conn.set_read_timeout(Some(left))?;
        match conn.recv_response()? {
            redis::Value::Push { .. } => continue,
            v => out.push(v),
        }
    }
    Ok(out)
}

impl Session {
    /// Validates `config` and connects.
    pub fn open(config: Config) -> Result<Session> {
        let client = config.client()?;
        let conn = client.get_connection_with_timeout(config.connect_timeout).map_err(connect_error)?;
        let session = Session {
            config,
            client,
            pinned: false,
            closed: AtomicBool::new(false),
            state: Mutex::new(State { conn: Some(conn), last_used: Instant::now(), connects: 1 }),
        };
        // Without credentials the handshake sends no AUTH, so a server that
        // requires one only says so on the first command: ask now, so that
        // `open` reports it as an authentication failure.
        match session.command(&[b"PING".to_vec()], None) {
            Ok(_) => Ok(session),
            Err(Error::Server { code, message }) if matches!(code.as_str(), "NOAUTH" | "WRONGPASS" | "NOPERM") => {
                Err(Error::Auth(format!("{code} {message}").trim().to_owned()))
            }
            Err(e) => Err(e),
        }
    }

    /// The settings this session was opened with.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Whether this is a WATCH session.
    pub fn is_watch(&self) -> bool {
        self.pinned
    }

    /// Number of successful connects so far (1 after `open`).
    pub fn connects(&self) -> u64 {
        self.lock().connects
    }

    /// Whether a connection is currently held (it may still turn out dead).
    pub fn is_connected(&self) -> bool {
        self.lock().conn.is_some()
    }

    /// Whether `close` was called.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(poisoned) => {
                let mut g = poisoned.into_inner();
                g.conn = None;
                g
            }
        }
    }

    fn connect(&self) -> Result<redis::Connection> {
        self.client.get_connection_with_timeout(self.config.connect_timeout).map_err(connect_error)
    }

    /// Runs one exchange of `count` replies under the lock with the rules above.
    fn run(&self, packed: &[u8], count: usize, timeout: Option<Duration>) -> Result<Vec<redis::Value>> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let mut st = self.lock();
        if self.is_closed() {
            st.conn = None;
            return Err(Error::Closed);
        }
        let idle_for = st.last_used.elapsed();
        if let (Some(idle), Some(conn)) = (self.config.idle_check, st.conn.as_mut()) {
            if idle_for >= idle {
                let mut ping = Vec::new();
                pack(&[b"PING".to_vec()], &mut ping);
                if exchange(conn, &ping, 1, self.config.command_timeout).is_err() || !conn.is_open() {
                    st.conn = None;
                }
            }
        }
        if st.conn.is_none() {
            if self.pinned {
                return Err(Error::WatchLost);
            }
            let conn = self.connect()?;
            st.conn = Some(conn);
            st.connects += 1;
        }
        let conn = st.conn.as_mut().expect("connected above");
        let result = exchange(conn, packed, count, timeout.unwrap_or(self.config.command_timeout));
        st.last_used = Instant::now();
        let keep = match &result {
            Ok(_) => st.conn.as_ref().is_some_and(|c| c.is_open()),
            Err(e) => !breaks_connection(e),
        };
        if !keep || self.is_closed() {
            st.conn = None;
        }
        result.map_err(command_error)
    }

    /// Sends one command and returns its reply; an error reply is `Err(Server)`.
    /// `timeout` overrides the session's command timeout for this call.
    pub fn command(&self, args: &[Vec<u8>], timeout: Option<Duration>) -> Result<Reply> {
        check_command(args)?;
        let mut packed = Vec::new();
        pack(args, &mut packed);
        let mut values = self.run(&packed, 1, timeout)?;
        Reply::from(values.pop().unwrap_or(redis::Value::Nil)).check()
    }

    /// Sends `commands` in one round trip. With `atomic`, they are wrapped in
    /// MULTI/EXEC: either EXEC runs all of them (each reply may still be an
    /// error reply — Redis does not roll back), or the transaction is refused
    /// as a whole (`Err(Server{EXECABORT})`, nothing ran), or a WATCH conflict
    /// aborts it (`aborted`, nothing ran).
    pub fn pipeline(&self, commands: &[Vec<Vec<u8>>], atomic: bool, timeout: Option<Duration>) -> Result<Batch> {
        if commands.len() > MAX_BATCH {
            return Err(Error::InvalidArgument(format!("at most {MAX_BATCH} commands per batch")));
        }
        for c in commands {
            check_command(c)?;
        }
        if commands.is_empty() && !self.pinned {
            return Ok(Batch { replies: Vec::new(), aborted: false });
        }
        let mut packed = Vec::new();
        if atomic {
            pack(&[b"MULTI".to_vec()], &mut packed);
        }
        for c in commands {
            pack(c, &mut packed);
        }
        if atomic {
            pack(&[b"EXEC".to_vec()], &mut packed);
        }
        let count = commands.len() + if atomic { 2 } else { 0 };
        let values = self.run(&packed, count, timeout)?;
        let mut replies: Vec<Reply> = values.into_iter().map(Reply::from).collect();
        if !atomic {
            return Ok(Batch { replies, aborted: false });
        }
        let exec = replies.pop().unwrap_or(Reply::Nil);
        // replies[0] is MULTI's OK, then one QUEUED (or error) per command.
        if let Some(Reply::Error { code, message }) = replies.first() {
            return Err(Error::Server { code: code.clone(), message: message.clone() });
        }
        match exec {
            Reply::Array(items) => {
                if items.len() != commands.len() {
                    return Err(Error::UnexpectedReply("EXEC returned a different number of replies".into()));
                }
                Ok(Batch { replies: items, aborted: false })
            }
            Reply::Nil => Ok(Batch { replies: Vec::new(), aborted: true }),
            Reply::Error { code, message } => {
                let first = replies.iter().enumerate().skip(1).find_map(|(i, r)| match r {
                    Reply::Error { code, message } => Some(format!("command {} refused: {code} {message}", i - 1)),
                    _ => None,
                });
                let message = match first {
                    Some(detail) => format!("{message}; {detail}").trim_start_matches("; ").to_owned(),
                    None => message,
                };
                Err(Error::Server { code, message })
            }
            other => Err(Error::UnexpectedReply(format!("EXEC returned {}", other.kind()))),
        }
    }

    /// Opens a dedicated connection with the same settings and WATCHes `keys`
    /// on it. Use the returned session for reads and finish with an atomic
    /// `pipeline`; it never reconnects.
    pub fn watch(&self, keys: &[Vec<u8>]) -> Result<Session> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if keys.is_empty() {
            return Err(Error::InvalidArgument("WATCH needs at least one key".into()));
        }
        let mut watched = Session::open(self.config.clone())?;
        watched.pinned = true;
        let mut args = vec![b"WATCH".to_vec()];
        args.extend(keys.iter().cloned());
        let mut packed = Vec::new();
        pack(&args, &mut packed);
        watched.run(&packed, 1, None)?.pop().map(Reply::from).unwrap_or(Reply::Nil).into_status()?;
        Ok(watched)
    }

    /// Closes the session. Returns at once; see the module documentation.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut st) = self.state.try_lock() {
            st.conn = None;
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_changing_commands_are_refused_before_sending() {
        for name in ["multi", "EXEC", "Subscribe", "select", "HELLO", "auth", "watch"] {
            let e = check_command(&[name.as_bytes().to_vec()]).unwrap_err();
            assert_eq!(e.code(), "invalid_argument", "{name}");
        }
        assert!(check_command(&[b"CLIENT".to_vec(), b"reply".to_vec(), b"off".to_vec()]).is_err());
        assert!(check_command(&[b"CLIENT".to_vec(), b"SETNAME".to_vec(), b"x".to_vec()]).is_ok());
        assert!(check_command(&[]).is_err());
        assert!(check_command(&[Vec::new()]).is_err());
        assert!(check_command(&[b"GET".to_vec(), b"k".to_vec()]).is_ok());
    }

    #[test]
    fn packing_is_binary_safe() {
        let mut out = Vec::new();
        pack(&[b"SET".to_vec(), vec![0, 255, b'\r', b'\n']], &mut out);
        assert_eq!(out, b"*2\r\n$3\r\nSET\r\n$4\r\n\x00\xff\r\n\r\n".to_vec());
    }

    #[test]
    fn open_refuses_invalid_config_without_network() {
        let mut c = Config::new("", 6379);
        assert_eq!(Session::open(c.clone()).unwrap_err().code(), "invalid_config");
        c.host = "localhost".into();
        c.username = Some("u".into());
        assert_eq!(Session::open(c).unwrap_err().code(), "invalid_config");
    }

    #[test]
    fn connect_refused_is_a_connect_error() {
        // Port 1 on loopback is closed on CI runners and developer machines.
        let mut c = Config::new("127.0.0.1", 1);
        c.connect_timeout = Duration::from_millis(500);
        let e = Session::open(c).unwrap_err();
        assert_eq!(e.code(), "connect_failed", "{e:?}");
        assert!(!e.outcome_unknown());
    }
}
