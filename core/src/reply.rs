//! Replies normalised across RESP2 and RESP3, and the shapes the package reads
//! them as.
//!
//! RESP3 adds maps, sets, doubles, booleans, big numbers and verbatim strings.
//! The shapes below accept both protocol versions, so a typed operation gives
//! the same result on either: a map and a flat RESP2 array of pairs both read
//! as pairs, a double and a bulk-string number both read as a float.

use crate::error::{Error, Result};

/// One reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Nil,
    Int(i64),
    /// Bulk string (binary safe); also RESP3 verbatim strings.
    Bytes(Vec<u8>),
    /// Simple string such as `OK` or `QUEUED`.
    Status(String),
    Double(f64),
    Bool(bool),
    /// Array, RESP3 set or push.
    Array(Vec<Reply>),
    Map(Vec<(Reply, Reply)>),
    /// RESP3 big number, as decimal text.
    BigNumber(String),
    /// Error reply inside a pipeline or transaction result.
    Error {
        code: String,
        message: String,
    },
}

impl From<redis::Value> for Reply {
    fn from(v: redis::Value) -> Self {
        use redis::Value as V;
        match v {
            V::Nil => Reply::Nil,
            V::Int(i) => Reply::Int(i),
            V::BulkString(b) => Reply::Bytes(b),
            V::Array(a) | V::Set(a) => Reply::Array(a.into_iter().map(Reply::from).collect()),
            V::SimpleString(s) => Reply::Status(s),
            V::Okay => Reply::Status("OK".into()),
            V::Map(m) => Reply::Map(m.into_iter().map(|(k, v)| (Reply::from(k), Reply::from(v))).collect()),
            V::Attribute { data, .. } => Reply::from(*data),
            V::Double(d) => Reply::Double(d),
            V::Boolean(b) => Reply::Bool(b),
            V::VerbatimString { text, .. } => Reply::Bytes(text.into_bytes()),
            V::BigNumber(n) => Reply::BigNumber(String::from_utf8_lossy(&n).into_owned()),
            V::Push { data, .. } => Reply::Array(data.into_iter().map(Reply::from).collect()),
            V::ServerError(e) => {
                Reply::Error { code: e.code().to_owned(), message: e.details().unwrap_or("").to_owned() }
            }
            _ => Reply::Error { code: "CLIENT".into(), message: "reply type not supported by okkama-redis".into() },
        }
    }
}

/// Formats a score the way Redis prints it in RESP2 (`3`, `1.5`, `inf`, `-inf`).
pub fn format_double(d: f64) -> String {
    if d.is_infinite() {
        if d > 0.0 { "inf".into() } else { "-inf".into() }
    } else if d.is_nan() {
        "nan".into()
    } else {
        format!("{d}")
    }
}

/// Parses a float reply text as Redis prints it (`inf`, `-inf`, `+inf` included).
pub fn parse_double(b: &[u8]) -> Option<f64> {
    let s = std::str::from_utf8(b).ok()?;
    match s {
        "inf" | "+inf" | "infinity" | "+infinity" => Some(f64::INFINITY),
        "-inf" | "-infinity" => Some(f64::NEG_INFINITY),
        _ => s.parse::<f64>().ok().filter(|d| !d.is_nan()),
    }
}

impl Reply {
    /// The reply's kind, for diagnostics and the generic reply accessors.
    pub fn kind(&self) -> &'static str {
        match self {
            Reply::Nil => "nil",
            Reply::Int(_) => "int",
            Reply::Bytes(_) => "bytes",
            Reply::Status(_) => "status",
            Reply::Double(_) => "double",
            Reply::Bool(_) => "bool",
            Reply::Array(_) => "array",
            Reply::Map(_) => "map",
            Reply::BigNumber(_) => "bignumber",
            Reply::Error { .. } => "error",
        }
    }

    fn unexpected(&self, wanted: &str) -> Error {
        Error::UnexpectedReply(format!("expected {wanted}, got {}", self.kind()))
    }

    /// An error reply as `Err(Error::Server)`, anything else unchanged.
    pub fn check(self) -> Result<Reply> {
        match self {
            Reply::Error { code, message } => Err(Error::Server { code, message }),
            other => Ok(other),
        }
    }

    /// Scalar as bytes: bulk, status, integer and double as their decimal text.
    fn scalar_bytes(self) -> std::result::Result<Vec<u8>, Reply> {
        match self {
            Reply::Bytes(b) => Ok(b),
            Reply::Status(s) => Ok(s.into_bytes()),
            Reply::Int(i) => Ok(i.to_string().into_bytes()),
            Reply::Double(d) => Ok(format_double(d).into_bytes()),
            Reply::BigNumber(n) => Ok(n.into_bytes()),
            Reply::Bool(b) => Ok(if b { b"1".to_vec() } else { b"0".to_vec() }),
            other => Err(other),
        }
    }

    /// A status reply (`OK` and the like).
    pub fn into_status(self) -> Result<String> {
        match self.check()? {
            Reply::Status(s) => Ok(s),
            other => Err(other.unexpected("a status")),
        }
    }

    /// An integer; RESP3 booleans read as 0/1.
    pub fn into_int(self) -> Result<i64> {
        match self.check()? {
            Reply::Int(i) => Ok(i),
            Reply::Bool(b) => Ok(i64::from(b)),
            other => Err(other.unexpected("an integer")),
        }
    }

    /// An integer or nil (for example TTL-like replies of some servers, or
    /// LPOS/ZRANK without a match).
    pub fn into_maybe_int(self) -> Result<Option<i64>> {
        match self.check()? {
            Reply::Nil => Ok(None),
            Reply::Int(i) => Ok(Some(i)),
            Reply::Bool(b) => Ok(Some(i64::from(b))),
            other => Err(other.unexpected("an integer or nil")),
        }
    }

    /// A bulk string or nil. Status, integer and double replies read as their text.
    pub fn into_maybe_bytes(self) -> Result<Option<Vec<u8>>> {
        match self.check()? {
            Reply::Nil => Ok(None),
            other => other.scalar_bytes().map(Some).map_err(|r| r.unexpected("a string or nil")),
        }
    }

    /// A float or nil: a RESP3 double, an integer, or a bulk string with a number.
    pub fn into_maybe_float(self) -> Result<Option<f64>> {
        match self.check()? {
            Reply::Nil => Ok(None),
            Reply::Double(d) => Ok(Some(d)),
            Reply::Int(i) => Ok(Some(i as f64)),
            Reply::Bytes(b) => {
                parse_double(&b).map(Some).ok_or_else(|| Error::UnexpectedReply("expected a number".into()))
            }
            other => Err(other.unexpected("a float or nil")),
        }
    }

    /// An array of strings without nils. A nil reply reads as an empty list.
    pub fn into_list(self) -> Result<Vec<Vec<u8>>> {
        match self.check()? {
            Reply::Nil => Ok(Vec::new()),
            Reply::Array(items) => items
                .into_iter()
                .map(|r| match r {
                    Reply::Error { code, message } => Err(Error::Server { code, message }),
                    other => other.scalar_bytes().map_err(|r| r.unexpected("a string element")),
                })
                .collect(),
            other => Err(other.unexpected("an array")),
        }
    }

    /// An array of strings where elements may be nil (MGET, HMGET).
    pub fn into_maybe_list(self) -> Result<Vec<Option<Vec<u8>>>> {
        match self.check()? {
            Reply::Nil => Ok(Vec::new()),
            Reply::Array(items) => items
                .into_iter()
                .map(|r| match r {
                    Reply::Nil => Ok(None),
                    other => other.scalar_bytes().map(Some).map_err(|r| r.unexpected("a string or nil element")),
                })
                .collect(),
            other => Err(other.unexpected("an array")),
        }
    }

    /// Field/value or member/score pairs, flattened: `[k1, v1, k2, v2, ...]`.
    /// Accepts a RESP3 map, a flat RESP2 array of even length, and a RESP3 array
    /// of two-element arrays (ZRANGE WITHSCORES). Doubles are formatted as Redis
    /// prints them in RESP2.
    pub fn into_pairs(self) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let push = |out: &mut Vec<Vec<u8>>, r: Reply| -> Result<()> {
            out.push(r.scalar_bytes().map_err(|r| r.unexpected("a string in a pair"))?);
            Ok(())
        };
        match self.check()? {
            Reply::Nil => {}
            Reply::Map(entries) => {
                for (k, v) in entries {
                    push(&mut out, k)?;
                    push(&mut out, v)?;
                }
            }
            Reply::Array(items)
                if items.iter().all(|i| matches!(i, Reply::Array(p) if p.len() == 2)) && !items.is_empty() =>
            {
                for item in items {
                    if let Reply::Array(pair) = item {
                        for r in pair {
                            push(&mut out, r)?;
                        }
                    }
                }
            }
            Reply::Array(items) => {
                if items.len() % 2 != 0 {
                    return Err(Error::UnexpectedReply("expected pairs, got an odd number of elements".into()));
                }
                for r in items {
                    push(&mut out, r)?;
                }
            }
            other => return Err(other.unexpected("pairs")),
        }
        Ok(out)
    }

    /// A SCAN-family reply `[cursor, [items...]]` flattened to `[cursor, items...]`.
    /// HSCAN/ZSCAN items stay flat pairs.
    pub fn into_scan(self) -> Result<Vec<Vec<u8>>> {
        match self.check()? {
            Reply::Array(mut parts) if parts.len() == 2 => {
                let items = parts.pop().unwrap_or(Reply::Nil);
                let cursor = parts.pop().unwrap_or(Reply::Nil).scalar_bytes().map_err(|r| r.unexpected("a cursor"))?;
                let mut out = vec![cursor];
                out.extend(items.into_list()?);
                Ok(out)
            }
            other => Err(other.unexpected("a scan reply")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(s: &str) -> Reply {
        Reply::Bytes(s.as_bytes().to_vec())
    }

    #[test]
    fn scalars_read_across_protocols() {
        assert_eq!(Reply::Int(5).into_int().unwrap(), 5);
        assert_eq!(Reply::Bool(true).into_int().unwrap(), 1);
        assert_eq!(Reply::Nil.into_maybe_bytes().unwrap(), None);
        assert_eq!(b("x").into_maybe_bytes().unwrap(), Some(b"x".to_vec()));
        assert_eq!(Reply::Status("OK".into()).into_status().unwrap(), "OK");
        assert_eq!(Reply::Double(1.5).into_maybe_float().unwrap(), Some(1.5));
        assert_eq!(b("2.25").into_maybe_float().unwrap(), Some(2.25));
        assert_eq!(b("inf").into_maybe_float().unwrap(), Some(f64::INFINITY));
        assert_eq!(b("-inf").into_maybe_float().unwrap(), Some(f64::NEG_INFINITY));
        assert!(b("abc").into_maybe_float().is_err());
    }

    #[test]
    fn error_replies_become_server_errors() {
        let e = Reply::Error { code: "WRONGTYPE".into(), message: "Operation against a key".into() };
        match e.into_int() {
            Err(Error::Server { code, .. }) => assert_eq!(code, "WRONGTYPE"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shapes_refuse_the_wrong_kind() {
        assert!(matches!(b("x").into_int(), Err(Error::UnexpectedReply(_))));
        assert!(matches!(Reply::Int(1).into_list(), Err(Error::UnexpectedReply(_))));
        assert!(matches!(Reply::Array(vec![Reply::Nil]).into_list(), Err(Error::UnexpectedReply(_))));
    }

    #[test]
    fn pairs_from_resp2_and_resp3() {
        let resp2 = Reply::Array(vec![b("f"), b("1"), b("g"), b("2")]);
        let resp3 = Reply::Map(vec![(b("f"), b("1")), (b("g"), b("2"))]);
        assert_eq!(resp2.into_pairs().unwrap(), resp3.into_pairs().unwrap());
        let scored = Reply::Array(vec![
            Reply::Array(vec![b("a"), Reply::Double(1.0)]),
            Reply::Array(vec![b("b"), Reply::Double(2.5)]),
        ]);
        let flat = Reply::Array(vec![b("a"), b("1"), b("b"), b("2.5")]);
        assert_eq!(scored.into_pairs().unwrap(), flat.into_pairs().unwrap());
        assert!(Reply::Array(vec![b("a")]).into_pairs().is_err());
    }

    #[test]
    fn maybe_list_keeps_nils() {
        let r = Reply::Array(vec![b("a"), Reply::Nil]);
        assert_eq!(r.into_maybe_list().unwrap(), vec![Some(b"a".to_vec()), None]);
    }

    #[test]
    fn scan_flattens_cursor_and_items() {
        let r = Reply::Array(vec![b("17"), Reply::Array(vec![b("k1"), b("k2")])]);
        assert_eq!(r.into_scan().unwrap(), vec![b"17".to_vec(), b"k1".to_vec(), b"k2".to_vec()]);
    }

    #[test]
    fn doubles_print_like_redis() {
        assert_eq!(format_double(3.0), "3");
        assert_eq!(format_double(1.5), "1.5");
        assert_eq!(format_double(f64::INFINITY), "inf");
        assert_eq!(format_double(f64::NEG_INFINITY), "-inf");
    }
}
