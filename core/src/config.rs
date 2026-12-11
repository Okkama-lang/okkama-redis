//! Connection settings and their validation.

use crate::error::{Error, Result};
use std::fmt;
use std::sync::Arc;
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
        if let Some(u) = &self.username
            && (u.is_empty() || u.chars().any(|c| c.is_whitespace() || c.is_control()))
        {
            return bad("username must be nonempty without spaces or control characters");
        }
        if let Some(p) = &self.password
            && p.is_empty()
        {
            return bad("password must be nonempty");
        }
        if self.database < 0 || self.database > i64::from(i32::MAX) {
            return bad("database must be 0..2147483647");
        }
        for (name, d) in [("connect timeout", self.connect_timeout), ("command timeout", self.command_timeout)] {
            if d.is_zero() || d > MAX_TIMEOUT {
                return Err(Error::InvalidConfig(format!("{name} must be 1 ms..24 h")));
            }
        }
        if let Some(d) = self.idle_check
            && (d.is_zero() || d > MAX_TIMEOUT)
        {
            return bad("idle check must be 1 ms..24 h");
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

    /// The rustls client settings for `tls` (no network activity): the CA
    /// certificates given, or the operating system's roots, and the client
    /// certificate for mutual TLS. `None` without TLS.
    pub(crate) fn tls_client(&self) -> Result<Option<Arc<rustls::ClientConfig>>> {
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer};
        self.validate()?;
        let Some(tls) = &self.tls else {
            return Ok(None);
        };
        let refused = |what: &str| Error::InvalidConfig(format!("TLS material refused ({what})"));
        let mut roots = rustls::RootCertStore::empty();
        match &tls.ca_pem {
            Some(pem) => {
                let certs = CertificateDer::pem_slice_iter(pem).collect::<std::result::Result<Vec<_>, _>>();
                let certs = certs.map_err(|_| refused("CA certificate"))?;
                if certs.is_empty() {
                    return Err(refused("CA certificate"));
                }
                for cert in certs {
                    roots.add(cert).map_err(|_| refused("CA certificate"))?;
                }
            }
            None => {
                // Certificates the platform cannot parse are skipped; an empty
                // store makes every handshake fail verification.
                for cert in rustls_native_certs::load_native_certs().certs {
                    let _ = roots.add(cert);
                }
            }
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(|_| refused("protocol versions"))?
            .with_root_certificates(roots);
        let config = match (&tls.client_cert_pem, &tls.client_key_pem) {
            (Some(cert), Some(key)) => {
                let chain = CertificateDer::pem_slice_iter(cert).collect::<std::result::Result<Vec<_>, _>>();
                let chain = chain.map_err(|_| refused("client certificate"))?;
                let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| refused("client key"))?;
                builder.with_client_auth_cert(chain, key).map_err(|_| refused("client certificate and key"))?
            }
            _ => builder.with_no_client_auth(),
        };
        Ok(Some(Arc::new(config)))
    }
}
