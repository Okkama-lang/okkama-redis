//! `redis/native`: the ABI-1 surface of okkama-redis.
//!
//! Everything that touches the network is `#[native(blocking)]`: it runs on
//! Okkama's blocking pool, never on the VM thread, and takes a trailing
//! `cancel: &Cancel` (docs/extensions.md, #1257). The core checks it between
//! waits of at most 10 ms: an Okkama cancellation or `Within` limit releases
//! the caller within one slice. A connection stopped mid-exchange is dropped
//! (which also ends a BLPOP on the server) and the command is never sent
//! again. No thread that reads the flag outlives a call. The functions here only
//! translate arguments into `okkama_redis_core` calls and core errors into
//! `Failure { code, message }`; the Okkama wrapper (`src/redis.ok`) turns those
//! into the typed `RedisError` enum.
//!
//! Argument conventions: a command is `@@byte` (name first, then arguments);
//! `timeout_ms` 0 means the connection's command timeout.

use okkama_ext::{Cancel, Failure, Shared, extension, native, state};
use okkama_redis_core::{Batch as CoreBatch, Config, Error, Reply, Session, TlsConfig};
use std::time::Duration;

/// A connection (an ordinary client or a WATCH session).
#[state(shared)]
pub struct Connection(Session);

/// The replies of a pipeline or transaction.
#[state]
pub struct Batch(CoreBatch);

fn fail(e: Error) -> Failure {
    Failure::new(e.code(), e.message())
}

fn invalid(message: &str) -> Failure {
    Failure::new("invalid_config", message)
}

fn millis(ms: i64, what: &str) -> Result<Duration, Failure> {
    if ms <= 0 {
        return Err(invalid(&format!("{what} must be positive")));
    }
    Ok(Duration::from_millis(ms as u64))
}

fn per_call(ms: i64) -> Result<Option<Duration>, Failure> {
    match ms {
        0 => Ok(None),
        ms if ms < 0 || ms > 86_400_000 => Err(Failure::new("invalid_argument", "timeout must be 0..86400000 ms")),
        ms => Ok(Some(Duration::from_millis(ms as u64))),
    }
}

/// Opens a connection; see `Options` in the Okkama wrapper for the meaning of
/// each setting. `idle_ms` 0 disables the idle check.
#[allow(clippy::too_many_arguments)]
#[native(blocking)]
fn connect(
    host: &str,
    port: i64,
    tls: bool,
    ca: Option<Vec<u8>>,
    cert: Option<Vec<u8>>,
    key: Option<Vec<u8>>,
    username: Option<String>,
    password: Option<Vec<u8>>,
    database: i64,
    resp3: bool,
    connect_ms: i64,
    command_ms: i64,
    idle_ms: i64,
    cancel: &Cancel,
) -> Result<Connection, Failure> {
    let port = u16::try_from(port).ok().filter(|p| *p > 0).ok_or_else(|| invalid("port must be 1..65535"))?;
    let password = match password {
        None => None,
        Some(bytes) => Some(String::from_utf8(bytes).map_err(|_| invalid("password must be UTF-8"))?),
    };
    if !tls && (ca.is_some() || cert.is_some() || key.is_some()) {
        return Err(invalid("certificates need TLS"));
    }
    let mut config = Config::new(host, port);
    config.tls = if tls { Some(TlsConfig { ca_pem: ca, client_cert_pem: cert, client_key_pem: key }) } else { None };
    config.username = username;
    config.password = password;
    config.database = database;
    config.resp3 = resp3;
    config.connect_timeout = millis(connect_ms, "connect timeout")?;
    config.command_timeout = millis(command_ms, "command timeout")?;
    config.idle_check = if idle_ms == 0 { None } else { Some(millis(idle_ms, "idle check")?) };
    Session::open_until(config, &|| cancel.requested()).map(Connection).map_err(fail)
}

/// Closes the connection and releases the handle. Returns at once: a command
/// already running finishes within its deadline (or its cancellation), queued
/// ones fail `closed`.
#[native(release)]
fn close(connection: Shared<Connection>) {
    connection.0.close();
}

/// Whether a connection is currently held (false after a dropped connection
/// until the next command reconnects).
#[native]
fn connected(connection: &Connection) -> bool {
    connection.0.is_connected()
}

/// Number of successful connects so far (1 after connect; 2 after one reconnect).
#[native]
fn connects(connection: &Connection) -> i64 {
    i64::try_from(connection.0.connects()).unwrap_or(i64::MAX)
}

/// Okkama floats are finite: an infinite score (`inf`, `-inf`) is refused.
fn finite(value: Option<f64>) -> Result<Option<f64>, Failure> {
    match value {
        Some(v) if !v.is_finite() => {
            Err(Failure::new("unexpected_reply", "the value is infinite, which an Okkama float cannot hold"))
        }
        other => Ok(other),
    }
}

fn run(connection: &Connection, command: Vec<Vec<u8>>, timeout_ms: i64, cancel: &Cancel) -> Result<Reply, Failure> {
    connection.0.command_until(&command, per_call(timeout_ms)?, &|| cancel.requested()).map_err(fail)
}

/// A status reply such as OK or PONG.
#[native(blocking)]
fn call_status(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<String, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_status().map_err(fail)
}

/// An integer reply.
#[native(blocking)]
fn call_int(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<i64, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_int().map_err(fail)
}

/// An integer or nil.
#[native(blocking)]
fn call_maybe_int(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Option<i64>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_maybe_int().map_err(fail)
}

/// A string or nil.
#[native(blocking)]
fn call_bytes(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Option<Vec<u8>>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_maybe_bytes().map_err(fail)
}

/// A float or nil.
#[native(blocking)]
fn call_float(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Option<f64>, Failure> {
    finite(run(&connection, command, timeout_ms, cancel)?.into_maybe_float().map_err(fail)?)
}

/// An array of strings (nil reads as empty).
#[native(blocking)]
fn call_list(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Vec<Vec<u8>>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_list().map_err(fail)
}

/// An array of strings with nil elements.
#[native(blocking)]
fn call_maybe_list(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Vec<Option<Vec<u8>>>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_maybe_list().map_err(fail)
}

/// Pairs flattened to `[k1, v1, k2, v2, ...]` (HGETALL, WITHSCORES).
#[native(blocking)]
fn call_pairs(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Vec<Vec<u8>>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_pairs().map_err(fail)
}

/// A SCAN-family reply flattened to `[cursor, items...]`.
#[native(blocking)]
fn call_scan(
    connection: Shared<Connection>,
    command: Vec<Vec<u8>>,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Vec<Vec<u8>>, Failure> {
    run(&connection, command, timeout_ms, cancel)?.into_scan().map_err(fail)
}

/// Sends the commands in one round trip; `atomic` wraps them in MULTI/EXEC.
#[native(blocking)]
fn pipeline(
    connection: Shared<Connection>,
    commands: Vec<Vec<Vec<u8>>>,
    atomic: bool,
    timeout_ms: i64,
    cancel: &Cancel,
) -> Result<Batch, Failure> {
    let stop = || cancel.requested();
    connection.0.pipeline_until(&commands, atomic, per_call(timeout_ms)?, &stop).map(Batch).map_err(fail)
}

/// A dedicated connection with the same settings that WATCHes `keys`.
#[native(blocking)]
fn watch(connection: Shared<Connection>, keys: Vec<Vec<u8>>, cancel: &Cancel) -> Result<Connection, Failure> {
    connection.0.watch_until(&keys, &|| cancel.requested()).map(Connection).map_err(fail)
}

fn reply(batch: &Batch, index: i64) -> Result<Reply, Failure> {
    usize::try_from(index)
        .ok()
        .and_then(|i| batch.0.replies.get(i))
        .cloned()
        .ok_or_else(|| Failure::new("invalid_argument", "reply index out of range"))
}

/// Number of replies (0 for an aborted transaction).
#[native]
fn batch_size(batch: &Batch) -> i64 {
    batch.0.replies.len() as i64
}

/// Whether a WATCH conflict aborted the transaction (nothing ran).
#[native]
fn batch_aborted(batch: &Batch) -> bool {
    batch.0.aborted
}

/// The reply's kind: nil, int, bytes, status, double, bool, array, map, bignumber or error.
#[native]
fn batch_kind(batch: &Batch, index: i64) -> Result<String, Failure> {
    Ok(reply(batch, index)?.kind().to_owned())
}

/// `CODE message` of an error reply, none for any other reply.
#[native]
fn batch_error(batch: &Batch, index: i64) -> Result<Option<String>, Failure> {
    Ok(match reply(batch, index)? {
        Reply::Error { code, message } => Some(if message.is_empty() { code } else { format!("{code} {message}") }),
        _ => None,
    })
}

#[native]
fn batch_status(batch: &Batch, index: i64) -> Result<String, Failure> {
    reply(batch, index)?.into_status().map_err(fail)
}

#[native]
fn batch_int(batch: &Batch, index: i64) -> Result<i64, Failure> {
    reply(batch, index)?.into_int().map_err(fail)
}

#[native]
fn batch_maybe_int(batch: &Batch, index: i64) -> Result<Option<i64>, Failure> {
    reply(batch, index)?.into_maybe_int().map_err(fail)
}

#[native]
fn batch_bytes(batch: &Batch, index: i64) -> Result<Option<Vec<u8>>, Failure> {
    reply(batch, index)?.into_maybe_bytes().map_err(fail)
}

#[native]
fn batch_float(batch: &Batch, index: i64) -> Result<Option<f64>, Failure> {
    finite(reply(batch, index)?.into_maybe_float().map_err(fail)?)
}

#[native]
fn batch_list(batch: &Batch, index: i64) -> Result<Vec<Vec<u8>>, Failure> {
    reply(batch, index)?.into_list().map_err(fail)
}

#[native]
fn batch_maybe_list(batch: &Batch, index: i64) -> Result<Vec<Option<Vec<u8>>>, Failure> {
    reply(batch, index)?.into_maybe_list().map_err(fail)
}

#[native]
fn batch_pairs(batch: &Batch, index: i64) -> Result<Vec<Vec<u8>>, Failure> {
    reply(batch, index)?.into_pairs().map_err(fail)
}

/// Releases the replies.
#[native(release)]
fn batch_release(batch: &Batch) {
    let _ = batch;
}

extension!(
    "redis/native",
    [
        connect,
        close,
        connected,
        connects,
        call_status,
        call_int,
        call_maybe_int,
        call_bytes,
        call_float,
        call_list,
        call_maybe_list,
        call_pairs,
        call_scan,
        pipeline,
        watch,
        batch_size,
        batch_aborted,
        batch_kind,
        batch_error,
        batch_status,
        batch_int,
        batch_maybe_int,
        batch_bytes,
        batch_float,
        batch_list,
        batch_maybe_list,
        batch_pairs,
        batch_release
    ],
    states: [Connection, Batch]
);
