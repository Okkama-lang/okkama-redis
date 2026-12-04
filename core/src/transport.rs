//! The connection under a session: the package's own TCP socket (plain or
//! rustls), the RESP parser of redis-rs, and the connection handshake.
//!
//! The package owns the socket so that a caller's stop request ends a wait
//! promptly: every read and write waits in slices of [`SLICE`] and looks at the
//! stop flag and the deadline between slices. A slice that times out has
//! consumed nothing, so the TLS layer and the parser never see it. A stopped
//! or timed-out exchange returns an error; the session then drops the link
//! (its protocol state is unknown) and closes the socket, which also ends a
//! blocking command (BLPOP...) on the server.

use crate::config::Config;
use crate::error::{Error, Result, connect_error};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// How long a read or write waits before it looks at the stop flag again.
/// It bounds how late a stop request is noticed.
pub const SLICE: Duration = Duration::from_millis(10);

/// A stop request: true once the caller no longer waits for the result
/// (Okkama cancellation, `Within`). It never turns false again.
pub type Stop<'a> = &'a dyn Fn() -> bool;

/// For callers that cannot be stopped.
pub fn never() -> bool {
    false
}

/// What a read or write returns, inside an `io::Error`, when the stop flag was
/// seen. The exchange it belongs to is abandoned mid-protocol.
#[derive(Debug)]
pub(crate) struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("stopped by the caller")
    }
}

impl std::error::Error for Stopped {}

/// The socket seen through a deadline and a stop flag, for one exchange.
struct Sliced<'a> {
    socket: &'a TcpStream,
    until: Instant,
    stop: Stop<'a>,
    read_armed: Option<Duration>,
    write_armed: Option<Duration>,
}

impl<'a> Sliced<'a> {
    fn new(socket: &'a TcpStream, until: Instant, stop: Stop<'a>) -> Self {
        Sliced { socket, until, stop, read_armed: None, write_armed: None }
    }

    /// The next slice to wait, or why not to wait any more.
    fn slice(&self) -> io::Result<Duration> {
        if (self.stop)() {
            return Err(io::Error::other(Stopped));
        }
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"));
        }
        Ok(left.min(SLICE))
    }
}

fn waits(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

impl Read for Sliced<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let slice = self.slice()?;
            if self.read_armed != Some(slice) {
                self.socket.set_read_timeout(Some(slice))?;
                self.read_armed = Some(slice);
            }
            match (&mut &*self.socket).read(buf) {
                Err(e) if waits(&e) => continue,
                other => return other,
            }
        }
    }
}

impl Write for Sliced<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            let slice = self.slice()?;
            if self.write_armed != Some(slice) {
                self.socket.set_write_timeout(Some(slice))?;
                self.write_armed = Some(slice);
            }
            match (&mut &*self.socket).write(buf) {
                Err(e) if waits(&e) => continue,
                other => return other,
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writes `packed` and reads `count` replies (push messages skipped).
fn talk<S: Read + Write>(
    stream: &mut S,
    parser: &mut redis::Parser,
    packed: &[u8],
    count: usize,
) -> redis::RedisResult<Vec<redis::Value>> {
    stream.write_all(packed)?;
    stream.flush()?;
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        match parser.parse_value(&mut *stream)? {
            redis::Value::Push { .. } => continue,
            v => out.push(v),
        }
    }
    Ok(out)
}

/// One established connection.
pub(crate) struct Link {
    socket: TcpStream,
    tls: Option<Box<rustls::ClientConnection>>,
    parser: redis::Parser,
}

impl Link {
    /// Connects, completes TLS and the handshake (HELLO or AUTH, SELECT, client
    /// name) within the connect timeout, or until `stop`.
    pub(crate) fn open(config: &Config, tls: Option<&Arc<rustls::ClientConfig>>, stop: Stop) -> Result<Link> {
        let until = Instant::now() + config.connect_timeout;
        let socket = dial(&config.host, config.port, until, stop)?;
        let _ = socket.set_nodelay(true);
        let tls = match tls {
            None => None,
            Some(tls) => {
                let name = rustls::pki_types::ServerName::try_from(config.host.clone())
                    .map_err(|_| Error::InvalidConfig("host is not a valid TLS server name".into()))?;
                let mut conn =
                    rustls::ClientConnection::new(tls.clone(), name).map_err(|e| Error::Tls(format!("TLS: {e}")))?;
                let mut io = Sliced::new(&socket, until, stop);
                while conn.is_handshaking() {
                    conn.complete_io(&mut io).map_err(|e| connect_error(e.into()))?;
                }
                Some(Box::new(conn))
            }
        };
        let mut link = Link { socket, tls, parser: redis::Parser::new() };
        link.handshake(config, until, stop)?;
        Ok(link)
    }

    /// Sends `packed` and reads `count` replies before `timeout` ends, or until
    /// `stop`. Any error leaves the link in an unknown protocol state.
    pub(crate) fn exchange(
        &mut self,
        packed: &[u8],
        count: usize,
        timeout: Duration,
        stop: Stop,
    ) -> redis::RedisResult<Vec<redis::Value>> {
        self.exchange_until(packed, count, Instant::now() + timeout, stop)
    }

    fn exchange_until(
        &mut self,
        packed: &[u8],
        count: usize,
        until: Instant,
        stop: Stop,
    ) -> redis::RedisResult<Vec<redis::Value>> {
        let mut io = Sliced::new(&self.socket, until, stop);
        match self.tls.as_deref_mut() {
            None => talk(&mut io, &mut self.parser, packed, count),
            Some(conn) => talk(&mut rustls::Stream::new(conn, &mut io), &mut self.parser, packed, count),
        }
    }

    fn handshake(&mut self, config: &Config, until: Instant, stop: Stop) -> Result<()> {
        let mut commands: Vec<Vec<Vec<u8>>> = Vec::new();
        let auth = match (&config.password, config.resp3) {
            (_, true) => {
                let mut hello = vec![b"HELLO".to_vec(), b"3".to_vec()];
                if let Some(password) = &config.password {
                    let user = config.username.as_deref().unwrap_or("default");
                    hello.extend([b"AUTH".to_vec(), user.as_bytes().to_vec(), password.as_bytes().to_vec()]);
                }
                commands.push(hello);
                Some(0)
            }
            (Some(password), false) => {
                let mut auth = vec![b"AUTH".to_vec()];
                if let Some(user) = &config.username {
                    auth.push(user.as_bytes().to_vec());
                }
                auth.push(password.as_bytes().to_vec());
                commands.push(auth);
                Some(0)
            }
            (None, false) => None,
        };
        let select = (config.database != 0).then(|| {
            commands.push(vec![b"SELECT".to_vec(), config.database.to_string().into_bytes()]);
            commands.len() - 1
        });
        // Answers are ignored: servers before Redis 7.2 do not know SETINFO.
        commands.push(vec![b"CLIENT".to_vec(), b"SETINFO".to_vec(), b"LIB-NAME".to_vec(), b"okkama-redis".to_vec()]);
        commands.push(vec![
            b"CLIENT".to_vec(),
            b"SETINFO".to_vec(),
            b"LIB-VER".to_vec(),
            env!("CARGO_PKG_VERSION").as_bytes().to_vec(),
        ]);
        let mut packed = Vec::new();
        for c in &commands {
            pack(c, &mut packed);
        }
        let replies = self.exchange_until(&packed, commands.len(), until, stop).map_err(connect_error)?;
        if let Some(i) = auth
            && let Some(redis::Value::ServerError(e)) = replies.get(i)
        {
            return Err(refused(e, true));
        }
        if let Some(i) = select
            && let Some(redis::Value::ServerError(e)) = replies.get(i)
        {
            return Err(refused(e, false));
        }
        Ok(())
    }
}

/// A refused handshake command: credentials (auth) or anything else.
fn refused(e: &redis::ServerError, auth: bool) -> Error {
    let code = e.code();
    let detail = e.details().unwrap_or("");
    let text = if detail.is_empty() { code.to_owned() } else { format!("{code} {detail}") };
    if code == "ERR" && detail.to_ascii_lowercase().starts_with("unknown command") {
        return Error::Connect(format!("handshake refused: {text}"));
    }
    if auth || matches!(code, "WRONGPASS" | "NOAUTH" | "NOPERM") {
        Error::Auth(text)
    } else {
        Error::Connect(format!("handshake refused: {text}"))
    }
}

/// Packs one command in RESP.
pub(crate) fn pack(args: &[Vec<u8>], out: &mut Vec<u8>) {
    let mut cmd = redis::Cmd::new();
    for a in args {
        cmd.arg(a.as_slice());
    }
    cmd.write_packed_command(out);
}

/// Resolves and connects on a helper thread (neither can be interrupted),
/// waiting for it until `until` and while not stopped. A helper still running
/// after a stop or the deadline finishes on its own and closes what it opened;
/// it never sees the stop flag.
fn dial(host: &str, port: u16, until: Instant, stop: Stop) -> Result<TcpStream> {
    if stop() {
        return Err(Error::Cancelled);
    }
    let (sender, receiver) = mpsc::channel();
    let target = (host.to_owned(), port);
    thread::Builder::new()
        .name("redis-dial".into())
        .spawn(move || {
            let _ = sender.send(connect_any(&target.0, target.1, until));
        })
        .map_err(|e| Error::Connect(format!("cannot start a connect thread: {}", e.kind())))?;
    loop {
        match receiver.recv_timeout(SLICE) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stop() {
                    return Err(Error::Cancelled);
                }
                if Instant::now() >= until {
                    return Err(Error::Connect("connect timeout".into()));
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::Connect("the connect thread ended without an answer".into()));
            }
        }
    }
}

fn connect_any(host: &str, port: u16, until: Instant) -> Result<TcpStream> {
    let addresses = (host, port).to_socket_addrs().map_err(|_| Error::Connect("cannot resolve the host".into()))?;
    let mut last = Error::Connect("the host has no address".into());
    for address in addresses {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(Error::Connect("connect timeout".into()));
        }
        match TcpStream::connect_timeout(&address, left) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = connect_error(e.into()),
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn pair() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        (client, server)
    }

    #[test]
    fn a_silent_read_ends_soon_after_stop() {
        let (client, _server) = pair();
        let flag = AtomicBool::new(false);
        let stop = || flag.load(Ordering::SeqCst);
        let started = Instant::now();
        let error = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(50));
                flag.store(true, Ordering::SeqCst);
            });
            let mut io = Sliced::new(&client, Instant::now() + Duration::from_secs(5), &stop);
            io.read(&mut [0u8; 8]).unwrap_err()
        });
        let took = started.elapsed();
        assert!(error.get_ref().is_some_and(|e| e.is::<Stopped>()), "{error:?}");
        assert!(took >= Duration::from_millis(50) && took < Duration::from_millis(500), "{took:?}");
    }

    #[test]
    fn a_silent_read_times_out_at_the_deadline() {
        let (client, _server) = pair();
        let started = Instant::now();
        let mut io = Sliced::new(&client, Instant::now() + Duration::from_millis(60), &never);
        let error = io.read(&mut [0u8; 8]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(60) && took < Duration::from_millis(500), "{took:?}");
    }

    #[test]
    fn slices_do_not_lose_bytes_of_a_reply() {
        let (client, mut server) = pair();
        let mut parser = redis::Parser::new();
        let writer = thread::spawn(move || {
            // One reply in three pieces, each after more than a slice.
            for part in [&b"*2\r\n$5\r\nhel"[..], b"lo\r\n:4", b"2\r\n"] {
                thread::sleep(SLICE * 3);
                server.write_all(part).unwrap();
            }
            server
        });
        let mut io = Sliced::new(&client, Instant::now() + Duration::from_secs(5), &never);
        let value = parser.parse_value(&mut io).unwrap();
        assert_eq!(
            value,
            redis::Value::Array(vec![redis::Value::BulkString(b"hello".to_vec()), redis::Value::Int(42)])
        );
        drop(writer.join().unwrap());
    }

    #[test]
    fn a_stop_requested_before_dialing_opens_nothing() {
        let config = Config::new("127.0.0.1", 1);
        let stop = || true;
        assert_eq!(Link::open(&config, None, &stop).err().map(|e| e.code()), Some("cancelled"));
    }

    #[test]
    fn handshake_refusals_are_classified() {
        let refusal = |text: &[u8], auth| match redis::parse_redis_value(text).unwrap() {
            redis::Value::ServerError(e) => refused(&e, auth),
            other => panic!("{other:?}"),
        };
        assert_eq!(refusal(b"-WRONGPASS invalid username-password pair\r\n", true).code(), "auth_failed");
        assert_eq!(
            refusal(b"-NOAUTH HELLO must be called with the client already authenticated\r\n", true).code(),
            "auth_failed"
        );
        assert_eq!(refusal(b"-ERR invalid password\r\n", true).code(), "auth_failed");
        assert_eq!(refusal(b"-ERR unknown command 'HELLO'\r\n", true).code(), "connect_failed");
        assert_eq!(refusal(b"-ERR DB index is out of range\r\n", false).code(), "connect_failed");
        assert_eq!(refusal(b"-NOPERM no permission\r\n", false).code(), "auth_failed");
    }
}
