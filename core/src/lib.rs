//! Redis/Valkey session logic for the `okkama-redis` package.
//!
//! This crate is plain, synchronous Rust. It owns the socket, the rustls
//! session and the handshake (`transport`), and uses
//! [redis-rs](https://github.com/redis-rs/redis-rs) only for its RESP parser,
//! value type and command packing. Every call can take a stop request, checked
//! between waits of at most [`SLICE`]. It knows nothing about Okkama: the
//! `native` crate maps it onto the extension ABI, and its own tests run against
//! real Redis and Valkey servers without the Okkama SDK.

pub mod config;
pub mod error;
pub mod reply;
pub mod session;
pub mod transport;

pub use config::{Config, TlsConfig};
pub use error::{Error, Result};
pub use reply::Reply;
pub use session::{Batch, Session};
pub use transport::{SLICE, Stop, never};
