//! One logical client: a single connection, used by one command at a time.
//!
//! Lifecycle rules (they are the package's contract, see README "Semantics"):
//!
//! * `open` connects eagerly, so a bad address, TLS or credentials fail there.
//! * One command at a time holds the connection, with a deadline. Its bytes are
//!   written, then its replies read; the deadline bounds the whole exchange.
//! * A caller may pass a stop request (`*_until`). It is checked between waits
//!   of at most [`SLICE`](crate::SLICE): while waiting for the connection, while
//!   connecting and while exchanging. A stop before anything was sent leaves
//!   the connection in place; a stop during the exchange drops it (its protocol
//!   state is unknown), which also ends a blocking command on the server. Either
//!   way the result is `Cancelled` and the command is never sent again.
//! * A server error reply leaves the connection in place.
//! * Any other failure (timeout, stop, I/O error, protocol error) drops the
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
//!   finishes (bounded by its deadline or its stop request), then the connection
//!   is dropped; commands that have not started fail with `Closed`.

use crate::config::Config;
use crate::error::{Error, Result, breaks_connection, command_error};
use crate::reply::Reply;
use crate::transport::{Link, SLICE, Stop, never, pack};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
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
    /// The idle connection; a running command holds it outside the lock.
    conn: Option<Link>,
    /// A command holds the connection (or is connecting).
    busy: bool,
    /// The busy command holds a connection.
    lent: bool,
    last_used: Instant,
    connects: u64,
}

/// A client session.
pub struct Session {
    config: Config,
    tls: Option<Arc<rustls::ClientConfig>>,
    pinned: bool,
    closed: AtomicBool,
    state: Mutex<State>,
    turn: Condvar,
}

/// The connection lent to one command; its drop gives the turn back (also on
/// a panic, which loses the connection).
struct Turn<'a> {
    session: &'a Session,
    link: Option<Link>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut st = self.session.lock();
        st.busy = false;
        st.lent = false;
        if !self.session.is_closed() {
            st.conn = self.link.take();
        }
        drop(st);
        self.session.turn.notify_one();
    }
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
    if upper == "CLIENT"
        && let Some(sub) = args.get(1)
    {
        let sub = String::from_utf8_lossy(sub).to_ascii_uppercase();
        if sub == "REPLY" || sub == "TRACKING" {
            return Err(Error::InvalidArgument(format!("CLIENT {sub} would desynchronise replies")));
        }
    }
    Ok(())
}

impl Session {
    /// Validates `config` and connects.
    pub fn open(config: Config) -> Result<Session> {
        Session::open_until(config, &never)
    }

    /// Validates `config` and connects, until `stop`.
    pub fn open_until(config: Config, stop: Stop) -> Result<Session> {
        let tls = config.tls_client()?;
        let conn = Link::open(&config, tls.as_ref(), stop)?;
        let session = Session {
            config,
            tls,
            pinned: false,
            closed: AtomicBool::new(false),
            state: Mutex::new(State {
                conn: Some(conn),
                busy: false,
                lent: false,
                last_used: Instant::now(),
                connects: 1,
            }),
            turn: Condvar::new(),
        };
        // Without credentials the handshake sends no AUTH, so a server that
        // requires one only says so on the first command: ask now, so that
        // `open` reports it as an authentication failure.
        match session.command_until(&[b"PING".to_vec()], None, stop) {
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
        let st = self.lock();
        st.conn.is_some() || st.lent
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

    /// Waits for the connection's turn, until `stop`.
    fn take_turn(&self, stop: Stop) -> Result<Turn<'_>> {
        let mut st = self.lock();
        while st.busy {
            if stop() {
                return Err(Error::Cancelled);
            }
            st = match self.turn.wait_timeout(st, SLICE) {
                Ok((g, _)) => g,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        if self.is_closed() {
            st.conn = None;
            return Err(Error::Closed);
        }
        st.busy = true;
        let link = st.conn.take();
        st.lent = link.is_some();
        Ok(Turn { session: self, link })
    }

    /// Runs one exchange of `count` replies with the rules above.
    fn run(&self, packed: &[u8], count: usize, timeout: Option<Duration>, stop: Stop) -> Result<Vec<redis::Value>> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if stop() {
            return Err(Error::Cancelled);
        }
        let mut turn = self.take_turn(stop)?;
        let idle_for = self.lock().last_used.elapsed();
        if let (Some(idle), Some(conn)) = (self.config.idle_check, turn.link.as_mut())
            && idle_for >= idle
        {
            let mut ping = Vec::new();
            pack(&[b"PING".to_vec()], &mut ping);
            match conn.exchange(&ping, 1, self.config.command_timeout, stop) {
                Ok(_) => {}
                Err(e) => {
                    turn.link = None;
                    if matches!(command_error(e), Error::Cancelled) {
                        return Err(Error::Cancelled);
                    }
                }
            }
        }
        if turn.link.is_none() {
            if self.pinned {
                return Err(Error::WatchLost);
            }
            turn.link = Some(Link::open(&self.config, self.tls.as_ref(), stop)?);
            let mut st = self.lock();
            st.connects += 1;
            st.lent = true;
        }
        let conn = turn.link.as_mut().expect("connected above");
        let result = conn.exchange(packed, count, timeout.unwrap_or(self.config.command_timeout), stop);
        self.lock().last_used = Instant::now();
        if let Err(e) = &result
            && breaks_connection(e)
        {
            turn.link = None;
        }
        result.map_err(command_error)
    }

    /// Sends one command and returns its reply; an error reply is `Err(Server)`.
    /// `timeout` overrides the session's command timeout for this call.
    pub fn command(&self, args: &[Vec<u8>], timeout: Option<Duration>) -> Result<Reply> {
        self.command_until(args, timeout, &never)
    }

    /// `command`, until `stop`.
    pub fn command_until(&self, args: &[Vec<u8>], timeout: Option<Duration>, stop: Stop) -> Result<Reply> {
        check_command(args)?;
        let mut packed = Vec::new();
        pack(args, &mut packed);
        let mut values = self.run(&packed, 1, timeout, stop)?;
        Reply::from(values.pop().unwrap_or(redis::Value::Nil)).check()
    }

    /// Sends `commands` in one round trip. With `atomic`, they are wrapped in
    /// MULTI/EXEC: either EXEC runs all of them (each reply may still be an
    /// error reply — Redis does not roll back), or the transaction is refused
    /// as a whole (`Err(Server{EXECABORT})`, nothing ran), or a WATCH conflict
    /// aborts it (`aborted`, nothing ran).
    pub fn pipeline(&self, commands: &[Vec<Vec<u8>>], atomic: bool, timeout: Option<Duration>) -> Result<Batch> {
        self.pipeline_until(commands, atomic, timeout, &never)
    }

    /// `pipeline`, until `stop`.
    pub fn pipeline_until(
        &self,
        commands: &[Vec<Vec<u8>>],
        atomic: bool,
        timeout: Option<Duration>,
        stop: Stop,
    ) -> Result<Batch> {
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
        let values = self.run(&packed, count, timeout, stop)?;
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
        self.watch_until(keys, &never)
    }

    /// `watch`, until `stop`.
    pub fn watch_until(&self, keys: &[Vec<u8>], stop: Stop) -> Result<Session> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if keys.is_empty() {
            return Err(Error::InvalidArgument("WATCH needs at least one key".into()));
        }
        let mut watched = Session::open_until(self.config.clone(), stop)?;
        watched.pinned = true;
        let mut args = vec![b"WATCH".to_vec()];
        args.extend(keys.iter().cloned());
        let mut packed = Vec::new();
        pack(&args, &mut packed);
        watched.run(&packed, 1, None, stop)?.pop().map(Reply::from).unwrap_or(Reply::Nil).into_status()?;
        Ok(watched)
    }

    /// Closes the session. Returns at once; see the module documentation.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.lock().conn = None;
        self.turn.notify_all();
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
