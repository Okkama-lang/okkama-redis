//! Redis/Valkey session logic for the `okkama-redis` package.
//!
//! This crate is plain Rust over the synchronous API of
//! [redis-rs](https://github.com/redis-rs/redis-rs). It knows nothing about
//! Okkama: the `native` crate maps it onto the extension ABI, and its own tests
//! run against real Redis and Valkey servers without the Okkama SDK.

pub mod config;
pub mod error;
pub mod reply;
pub mod session;

pub use config::{Config, TlsConfig};
pub use error::{Error, Result};
pub use reply::Reply;
pub use session::{Batch, Session};
