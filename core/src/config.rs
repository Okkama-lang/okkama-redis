//! Connection settings and their validation.

use crate::error::{Error, Result};
use std::fmt;
use std::time::Duration;

/// Longest accepted timeout or idle interval.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// TLS settings. Server certificates are always verified, including the host
/// name; there is no switch to disable verification.
#[derive(Clone, Default)]
pub struct TlsConfig {
    /// PEM CA certificates that replace the system trust store. `None` uses the
    /// operating system's roots.
    pub ca_pem: Option<Vec<u8>>,
    /// PEM client certificate chain for mutual TLS (together with `client_key_pem`).
    pub client_cert_pem: Option<Vec<u8>>,
    /// PEM private key for mutual TLS.
    pub client_key_pem: Option<Vec<u8>>,
}

/// Where and how to connect.
#[derive(Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub tls: Option<TlsConfig>,
    /// ACL user; requires `password`. Without it, `password` authenticates the
    /// `default` user (`AUTH password`).
    pub username: Option<String>,
    pub password: Option<String>,
    /// Logical database selected after every (re)connect.
    pub database: i64,
    /// Speak RESP3 (`HELLO 3`) instead of RESP2.
    pub resp3: bool,
    /// Bound on TCP connect, TLS handshake and the HELLO/AUTH/SELECT exchange.
    pub connect_timeout: Duration,
    /// Default bound on sending a command and receiving its reply.
    pub command_timeout: Duration,
    /// When the connection has been idle for longer than this, a PING precedes
    /// the next command; if the PING fails the connection is replaced before the
    /// command is sent. `None` disables the check.
    pub idle_check: Option<Duration>,
}

impl fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsConfig")
            .field("ca_pem", &self.ca_pem.as_ref().map(|_| "<set>"))
            .field("client_cert_pem", &self.client_cert_pem.as_ref().map(|_| "<set>"))
            .field("client_key_pem", &self.client_key_pem.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("tls", &self.tls)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("database", &self.database)
            .field("resp3", &self.resp3)
            .field("connect_timeout", &self.connect_timeout)
            .field("command_timeout", &self.command_timeout)
            .field("idle_check", &self.idle_check)
            .finish()
    }
}

impl Config {
    /// Plain TCP to `host:port`, RESP2, database 0, 5 s connect and command
    /// timeouts, idle check after 30 s.
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            tls: None,
            username: None,
            password: None,
            database: 0,
            resp3: false,
            connect_timeout: Duration::from_secs(5),
            command_timeout: Duration::from_secs(5),
            idle_check: Some(Duration::from_secs(30)),
        }
    }

    /// Refuses settings that cannot work, before any network activity.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::InvalidConfig(m.to_owned()));
        if self.host.is_empty() || self.host.len() > 253 {
            return bad("host must be 1..253 bytes");
        }
        if self.host.chars().any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == '@') {
            return bad("host must be a DNS name or an IP address");
        }
        if self.port == 0 {
            return bad("port must be 1..65535");
        }
        if self.username.is_some() && self.password.is_none() {
            return bad("a username needs a password");
        }
        if let Some(u) = &self.username {
            if u.is_empty() || u.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return bad("username must be nonempty without spaces or control characters");
            }
        }
        if let Some(p) = &self.password {
            if p.is_empty() {
                return bad("password must be nonempty");
            }
        }
        if self.database < 0 || self.database > i64::from(i32::MAX) {
            return bad("database must be 0..2147483647");
        }
        for (name, d) in [("connect timeout", self.connect_timeout), ("command timeout", self.command_timeout)] {
            if d.is_zero() || d > MAX_TIMEOUT {
                return Err(Error::InvalidConfig(format!("{name} must be 1 ms..24 h")));
            }
        }
        if let Some(d) = self.idle_check {
            if d.is_zero() || d > MAX_TIMEOUT {
                return bad("idle check must be 1 ms..24 h");
            }
        }
        if let Some(tls) = &self.tls {
            if tls.client_cert_pem.is_some() != tls.client_key_pem.is_some() {
                return bad("mutual TLS needs both a client certificate and a key");
            }
            for pem in [&tls.ca_pem, &tls.client_cert_pem, &tls.client_key_pem].into_iter().flatten() {
                if !pem.windows(11).any(|w| w == b"-----BEGIN ") {
                    return bad("TLS material must be PEM");
                }
            }
        }
        Ok(())
    }

    /// A redis-rs client for these settings (no network activity).
    pub(crate) fn client(&self) -> Result<redis::Client> {
        use redis::{ConnectionAddr, IntoConnectionInfo, ProtocolVersion, RedisConnectionInfo};
        self.validate()?;
        let addr = match &self.tls {
            None => ConnectionAddr::Tcp(self.host.clone(), self.port),
            Some(_) => {
                ConnectionAddr::TcpTls { host: self.host.clone(), port: self.port, insecure: false, tls_params: None }
            }
        };
        let mut redis_info = RedisConnectionInfo::default()
            .set_db(self.database)
            .set_protocol(if self.resp3 { ProtocolVersion::RESP3 } else { ProtocolVersion::RESP2 })
            .set_lib_name("okkama-redis", env!("CARGO_PKG_VERSION"));
        if let Some(u) = &self.username {
            redis_info = redis_info.set_username(u);
        }
        if let Some(p) = &self.password {
            redis_info = redis_info.set_password(p);
        }
        let info = addr
            .into_connection_info()
            .map_err(|_| Error::InvalidConfig("address refused".into()))?
            .set_redis_settings(redis_info);
        let built = match &self.tls {
            None => redis::Client::open(info),
            Some(tls) if tls.ca_pem.is_none() && tls.client_cert_pem.is_none() => redis::Client::open(info),
            Some(tls) => redis::Client::build_with_tls(
                info,
                redis::TlsCertificates {
                    client_tls: match (&tls.client_cert_pem, &tls.client_key_pem) {
                        (Some(cert), Some(key)) => {
                            Some(redis::ClientTlsConfig { client_cert: cert.clone(), client_key: key.clone() })
                        }
                        _ => None,
                    },
                    root_cert: tls.ca_pem.clone(),
                },
            ),
        };
        built.map_err(|e| Error::InvalidConfig(format!("TLS material refused ({})", e.category())))
    }
}
