# okkama-redis

Redis and Valkey client for [Okkama](https://github.com/Okkama-lang/okkama): a Blade package
(`redis`) with a native extension (C ABI 1, Rust SDK `okkama-ext`) over the synchronous API of
[redis-rs](https://github.com/redis-rs/redis-rs).

Status: 0.1.0, work in progress on branch `work/redis-package`. Not released, not tagged.

License: not chosen yet. The owner has not picked a license for this repository; until he does,
no license is granted. Do not add one without his decision.

## Requirements and compatibility

| Component | Version | Notes |
|---|---|---|
| Okkama / Blade | 0.7.2 (released archives) | `okkama run --ext`, `blade build/run` with `[native]` |
| Okkama Rust SDK | `okkama-ext` 0.1.0, ABI 1 (Okkama #1238, commit d208221d1) | **not published yet**, see Install |
| Rust | 1.97 or later (edition 2024) | builds the extension through Blade |
| redis-rs | 1.8.3 (pinned), features `tls-rustls` only | rustls 0.23 with the `ring` provider |
| Redis | 7.4.2 | tested; any Redis ≥ 6 should work (RESP3 needs ≥ 6) |
| Valkey | 8.1.12 | tested |

| Platform | Package (Okkama suites, quickstart) | Rust core (live tests) |
|---|---|---|
| macOS arm64 | verified locally | verified locally |
| Linux x86_64 | verified locally under emulation (see Platforms) | verified in CI |

## Install

A project depends on the package by path or git like any Blade package and opts into its native
code:

```toml
[dependencies]
redis = { path = "../okkama-redis", version = "0.1.0" }

[native]
allow = ["redis"]
```

`blade sync` installs it into `pkg/redis`; `blade build` compiles the extension with
`cargo build --release --locked` (Rust toolchain required) and `blade run` loads it.

**Until the SDK is published.** `native/Cargo.toml` asks for `okkama-ext = "0.1.0"` as it will be
on crates.io. Point Cargo at a local SDK checkout in your project's `.cargo/config.toml`
(outside this repository; nothing here refers to a local path):

```toml
[patch.crates-io]
okkama-ext = { path = "/path/to/okkama/okkama-rs/crates/okkama-ext" }
```

From a clean checkout of this repository, the whole path (copy into a fresh project as
`pkg/redis`, `blade sync`, `blade build`, `blade run` of the quickstart, all Okkama suites) is one
script, see [Tests](#tests).

## Quickstart

This is `examples/quickstart.ok`, executed by `scripts/okkama-tests.sh` through `blade run`
(`scripts/check-readme.sh` keeps the two identical). It expects `OKKAMA_REDIS_PORT` and
`OKKAMA_REDIS_PASSWORD`.

<!-- quickstart:begin -->
```okkama
module quickstart;

import "pkg/redis/src/redis" take Options, Client, Command, Value, RedisError;
import "os/environment" take Environment;
import "io/stdout" take Stdout;
import "time/duration" take Duration;

async main() is int {
    let env = Environment();
    let out = Stdout();
    // Connect: host and port, a password (or username: and password: for an
    // ACL user); TLS is tls: true with ca: the PEM of your CA.
    let client = await Options(
        host: "localhost",
        port: env.int("OKKAMA_REDIS_PORT"),
        password: env.text("OKKAMA_REDIS_PASSWORD"),
        command_timeout: Duration(seconds: 2.rat())
    ).connect();

    // Strings, counters and expiry.
    await client.set(key: "quickstart:greeting", value: "hello", ttl: Duration(seconds: 60.rat()));
    let greeting = await client.get("quickstart:greeting") else Value(data: []);
    out.writeln(greeting.string());
    out.writeln("visits: " + (await client.increment("quickstart:visits")).string());

    // A hash.
    await client.hash_set("quickstart:user", ["name": "Ada", "lang": "Okkama"]);
    out.writeln(
        "lang: " + (await client.hash_get("quickstart:user", "lang") else Value(data: [])).string()
    );

    // A pipeline: one round trip, replies in order.
    let replies = await client.pipeline([
        Command("INCR", ["quickstart:visits"]),
        Command("GET", ["quickstart:greeting"])
    ]);
    out.writeln("pipeline: " + replies.int(0).string() + " " +
        (replies.value(1) else Value(data: [])).string());

    // A transaction: MULTI/EXEC, the commands run together.
    let done = await client.transaction([
        Command("SET", ["quickstart:a", "1"]),
        Command("INCR", ["quickstart:a"])
    ]);
    out.writeln("transaction: " + done.int(1).string());

    // Optimistic locking: WATCH, read, then commit unless the key changed.
    let watch = await client.watch(["quickstart:a"]);
    let current = (await watch.get("quickstart:a") else Value(data: [])).int();
    match await watch.commit([Command("SET", ["quickstart:a", (current * 10).string()])]) {
        case Maybe.some(r): out.writeln("watched commit: " + r.status(0));
        case Maybe.none: out.writeln("watched key changed; retry");
    }

    // Typed errors.
    let wrong = try {
        await client.hash_get("quickstart:greeting", "x");
        "no error";
    }
    catch RedisError.server(code, _) {
        code;
    };
    out.writeln("error: " + wrong);

    await client.delete(
        ["quickstart:greeting", "quickstart:visits", "quickstart:user", "quickstart:a"]
    );
    0;
}
```
<!-- quickstart:end -->

TLS and an ACL user (a fragment; `File` and `Path` come from `fs/file` and `fs/path`):

```okkama
let client = await Options(host: "cache.example.net", port: 6380, tls: true,
    ca: File(Path("ca.pem")).binary().bytes(), username: "app", password: secret).connect();
```

Output of the quickstart:

```text
hello
visits: 1
lang: Okkama
pipeline: 2 hello
transaction: 2
watched commit: OK
error: WRONGTYPE
```

## API

`import "pkg/redis/src/redis" take Options, Client, ...;`

Calls with defaulted parameters are either fully positional or fully named
(`client.set(key: k, value: v, ttl: t)`); Okkama does not mix the two.

### Types

| Type | What it is |
|---|---|
| `Options` | Connection settings, all named and optional: `host` (`"localhost"`), `port` (6379), `tls` (false), `ca`, `client_certificate`, `client_key` (PEM `@byte`, empty = unused), `username`, `password` (empty = none), `database` (0), `resp3` (false), `connect_timeout` (5 s), `command_timeout` (5 s), `idle_check` (30 s, zero disables). `async connect() is Client`. |
| `Client` | One connection, shared in turn by concurrent tasks. Closed on scope exit or by `close()` (idempotent). |
| `Value` | A Redis string: `bytes()`, `string()` (UTF-8 or `not_utf8`), `int()`, `float()` (or `not_a_number`). |
| `Command` | `Command("SET", ["k", "v"])` or `Command(@@byte)` for binary names/arguments. |
| `Replies` | Replies of `pipeline`, `transaction`, `command`, by index: `size`, `kind`, `error`, `status`, `int`, `maybe_int`, `value`, `float`, `values`, `maybe_values`, `pairs`, `aborted`. Reading an error reply throws `RedisError.server`. |
| `Watch` | Dedicated WATCH connection: `get`, `hash_get`, `command`, `commit(@Command) is Maybe<Replies>` (none = a watched key changed, nothing ran). |
| `ScanPage`, `KeyStream` | One SCAN step (`cursor`, `keys`, `finished`); all matching keys lazily via `for await client.keys(pattern: …) -> key`. |
| `Condition` | `always`, `if_absent` (NX), `if_present` (XX) for `set`. |
| `Expiry` | `missing`, `never`, `after(milliseconds)` from `expiry`. |
| `Scored`, `Popped` | Sorted-set member with score; key and value of a blocking pop. |

### Client commands

| Group | Actions (Redis command) |
|---|---|
| Server | `ping` (PING), `database_size` (DBSIZE) |
| Keys / TTL | `exists` (EXISTS), `delete` (DEL), `expire(key, Duration)` (PEXPIRE), `persist`, `expiry` (PTTL), `rename` |
| Strings | `get`, `set(key, @byte or string, when, ttl)` (SET NX/XX PX), `take` (GETDEL), `get_many` (MGET), `set_many` (MSET), `append`, `length` (STRLEN) |
| Counters | `increment` / `decrement` (INCRBY/DECRBY), `increment_float` (INCRBYFLOAT) |
| Hashes | `hash_set` (HSET), `hash_get`, `hash_get_many` (HMGET), `hash_entries` (HGETALL), `hash_delete`, `hash_exists`, `hash_increment` (HINCRBY), `hash_size` (HLEN) |
| Lists | `list_push_front`/`list_push_back` (LPUSH/RPUSH), `list_pop_front`/`list_pop_back`, `list_range` (LRANGE), `list_size` (LLEN), `list_wait_pop_front(keys, Duration)` (BLPOP) |
| Sets | `set_add`, `set_remove`, `set_members`, `set_contains`, `set_size` |
| Sorted sets | `sorted_add(key, %member:score)` (ZADD), `sorted_score`, `sorted_rank`, `sorted_increment`, `sorted_remove`, `sorted_size`, `sorted_range` (ZRANGE WITHSCORES), `sorted_range_by_score(key, min, max)` (ZRANGE BYSCORE) |
| Iteration | `scan(cursor, pattern, count)`, `keys(pattern, count)` |
| Batches | `pipeline(@Command)`, `transaction(@Command)`, `watch(@string) is Watch`, `command(Command)` |
| Diagnostics | `connected()`, `connects()` (1 + number of reconnects) |

Binary keys and any other command go through `Command(@@byte)` and `command`/`pipeline`.
Commands that change connection state the package manages (MULTI, EXEC, DISCARD, WATCH,
UNWATCH, SELECT, SWAPDB, AUTH, HELLO, QUIT, RESET, (P/S)SUBSCRIBE and unsubscribe, MONITOR,
SYNC, PSYNC, CLIENT REPLY, CLIENT TRACKING) are refused with `invalid_argument` before sending.

### Errors

Everything the package throws is `RedisError`. The case says what is known about the command:

| Case | Command sent? | Meaning |
|---|---|---|
| `invalid_config(message)` | no | `Options` refused before connecting |
| `invalid_argument(message)` | no | refused command or argument |
| `connect_failed(message)` | no | refused, unreachable, DNS, connect timeout |
| `tls_failed(message)` | no | handshake or certificate/host-name verification failed |
| `auth_failed(message)` | no | WRONGPASS / NOAUTH at connect |
| `closed` | no | client (or watch) closed |
| `watch_lost` | no | the WATCH connection had already broken |
| `server(code, message)` | yes, refused or failed | error reply: `code` is `ERR`, `WRONGTYPE`, `NOPERM`, `EXECABORT`, `MOVED`, ... |
| `unexpected_reply(message)` | yes | reply shape not what the action expects (also an infinite score) |
| `timeout` | **unknown** | no reply within the deadline; connection dropped |
| `disconnected(message)` | **unknown** | connection broke mid-command; connection dropped |
| `not_utf8(offset)`, `not_a_number(text)` | (reading a `Value`) | value is not text / not a number |
| `failed(code, message)` | - | any other native failure |

Messages never contain the password, the client key or command arguments. Native failures are
`NativeFailure` with domain `redis/native`; the wrapper translates every one of them.

## Semantics

**One connection per client.** Commands of one `Client` run one at a time (a lock in the
extension); concurrent Okkama tasks share it in turn. For parallelism open several clients.

**Deadlines.** `connect_timeout` bounds TCP, TLS, HELLO/AUTH and SELECT. `command_timeout` bounds
each command or batch from writing to its last reply (the write uses it as a socket timeout,
the replies share one deadline). `list_wait_pop_front` uses `wait + command_timeout`.

**After a timeout or a broken connection** the command's outcome is unknown: the server may or
may not have executed it. The connection is dropped, the error is thrown, and **the command is
never sent again** - not by the package, not on reconnect. The next command of the client
reconnects (TCP, TLS, AUTH, SELECT of the configured database) before it is sent; if that fails
it throws `connect_failed`/`tls_failed`/`auth_failed` and was not sent. `connects()` counts
reconnects. Retrying a non-idempotent write after `timeout`/`disconnected` is the caller's
decision.

**Idle check.** If the connection was idle for `idle_check`, a PING precedes the next command; a
connection the server closed meanwhile is replaced before the command is sent, so it does not
turn into an unknown outcome.

**Pipelines** send all commands in one write and read all replies; each reply keeps its place,
error replies included. **Transactions** (`transaction`, `Watch.commit`) wrap them in MULTI/EXEC:
a command refused while queueing (unknown command, wrong arity) aborts the whole transaction
(`server("EXECABORT", "...; command N refused: ...")`, nothing ran); a command failing while
executing (WRONGTYPE...) keeps an error reply in its place and the others still ran - Redis does
not roll back. A timeout or disconnect during a transaction is an unknown outcome like any other.

**WATCH** opens a separate connection with the same options and sends `WATCH keys` on it; reads go
through `Watch`, and `commit` runs MULTI/EXEC on that connection. `none` means a watched key
changed and nothing ran. A watch session never reconnects: once its connection breaks, the watch
is gone and every later call throws `watch_lost`. It closes on scope exit.

**Close** returns at once. A command already running finishes (bounded by its deadline) and its
connection is then dropped; commands not yet started throw `closed`. Release of the native
handle is deterministic (`destroy`).

**Blocking calls, other tasks, cancellation.** Every network operation is an ABI-1 async native
(`#[native(blocking)]`): Okkama runs it on its blocking pool (Tokio `spawn_blocking`), not on the
VM thread. Other tasks keep running meanwhile (tested: a 20 ms ticker keeps ticking during a
600 ms BLPOP). But ABI 1 cannot interrupt a running native call, and the SDK does not let a
blocking function see the cancellation flag (Okkama #1257). Therefore:

- `future.cancel()` on a running command, or `Within`/`Before` around it, settle only when the
  native call returns: at its reply or at its deadline (`command_timeout`, or the BLPOP wait).
  Tested: cancelling a 500 ms BLPOP after 50 ms throws `Cancelled` after ~500 ms; `Within` with
  100 ms throws `TimedOut` after ~500 ms. Keep `command_timeout` as short as the latency you can
  afford to wait on cancellation.
- Until then the command is live on the server. A cancelled command may have run; a cancelled
  pop may have removed a value that nobody receives (tested). Treat cancellation like `timeout`:
  outcome unknown.
- The connection is in a defined state afterwards: if the call got its reply, the connection is
  intact and reused; if it hit its deadline, it was dropped and the next command reconnects.

## Support boundaries

| Feature | Status |
|---|---|
| Standalone Redis / Valkey, TCP, TLS (verified, mutual TLS optional), AUTH, ACL users, RESP2/RESP3, logical databases | supported, tested |
| Pub/Sub (SUBSCRIBE, PSUBSCRIBE, SSUBSCRIBE) | **not supported**: refused before sending (PUBLISH can be sent with `command`, untested) |
| Streams (XADD, XREAD, consumer groups) | **not provided** as typed actions and **not tested**; simple stream commands can be sent with `command` at your own risk, blocking XREAD has the cancellation limits above |
| Sentinel | **not supported** |
| Cluster | **not supported**: `MOVED`/`ASK`/`CROSSSLOT` surface as `server` errors |
| Unix sockets | not supported |
| Client-side caching / CLIENT TRACKING, MONITOR | refused |
| Scripts (EVAL, FCALL) | via `command`, untested |
| Infinite sorted-set scores | Okkama floats are finite: reading `inf` throws `unexpected_reply` / `not_a_number` |
| Disabling certificate verification | not possible by design |
| Connection pooling | not provided (one connection per `Client`) |

## Design: why redis-rs, synchronously

- **redis-rs 1.8.3** (BSD-3-Clause): the reference Rust client, maintained, supports RESP2 and
  RESP3, ACL `AUTH user pass` and HELLO, database selection, rustls with system roots or a custom
  CA plus mutual TLS, and Valkey (same protocol; both tested). Its `Value` type covers RESP3, so
  the package normalises replies itself (`core/src/reply.rs`) and both protocols give the same
  results. Its error type distinguishes server error codes from I/O errors.
- **Synchronous API, no async runtime in the extension.** ABI 1's async exports already run
  `execute` on Okkama's blocking pool and cannot be interrupted; an async client (redis-rs `aio`,
  `fred`, valkey-glide) would need its own Tokio runtime inside the library, which does not share
  Okkama's reactor and still has to block `execute` until done. The synchronous client gives the
  same scheduling with fewer dependencies, and its socket timeouts make every deadline hard. A
  handle-and-poll design (start an operation, then poll it from Okkama in short slices) could
  release a cancelled caller sooner; it is not used yet because the SDK route for this belongs in
  the SDK (#1257) and the deadline already bounds the wait.
- **rustls (ring)** instead of native-tls/OpenSSL: no system TLS library to link, the same
  verification on macOS and Linux, and no "insecure" feature compiled in.
- Weight: 91 crates in `native/Cargo.lock` (redis-rs brings `url`/`idna`), a 2.6 MB extension on
  macOS arm64. `fred` and valkey-glide were rejected for being async-only or much heavier.
- **Own lifecycle layer** (`core/src/session.rs`) instead of redis-rs reconnect helpers: those are
  async-only, and the package must guarantee that a failed command is never resent and that a
  WATCH connection never silently reconnects.

## Layout

| Path | Contents |
|---|---|
| `src/redis.ok` | the public Okkama module |
| `src/native.ok` | native declarations (`redis/native`) |
| `native/` | the cdylib: SDK glue only |
| `core/` | Rust session/error/reply logic over redis-rs, with its own unit and live tests; no SDK |
| `tests/*.ok` | Okkama suites (commands, batches, lifecycle) |
| `examples/quickstart.ok` | the README quickstart |
| `scripts/` | test servers, certificates, toolchain install, test runner, README check |

## Tests

Servers (Docker): Redis 7.4.2 and Valkey 8.1.12, each with a plain and a TLS port, a password for
the default user and a restricted ACL user `app`, throwaway certificates generated by
`scripts/test-certs.sh`. Credentials are test-only values in `scripts/test-env.sh`, overridable
by environment.

```sh
. scripts/test-env.sh
scripts/servers-up.sh                     # starts both containers (idempotent)

# Rust core: unit tests, then live tests against both servers, RESP2 and RESP3
cargo test --manifest-path core/Cargo.toml --locked --lib
cargo test --manifest-path core/Cargo.toml --locked --test live

# Okkama: a fresh Blade project with this repository copied as pkg/redis;
# blade sync, blade build, blade run (quickstart), then every tests/*.ok suite
# with `okkama run -t` on each server and protocol. okkama and blade 0.7.2 on PATH.
OKKAMA_EXT_SDK=/path/to/okkama/okkama-rs/crates/okkama-ext scripts/okkama-tests.sh
OKKAMA_EXT_CHECK=1 OKKAMA_EXT_SDK=... scripts/okkama-tests.sh   # with checked ABI views

scripts/servers-down.sh                   # stop them when done
```

`scripts/install-okkama.sh 0.7.2 macos-aarch64 PREFIX` installs a released toolchain after
checking its `.sha256`.

What the suites cover: binary values, SET conditions/TTL, counters and typed server errors,
hashes, lists with blocking pops, sets, sorted sets, SCAN pages and the key stream, raw commands;
pipelines with error replies, transactions (runtime error, EXECABORT), WATCH commit/conflict/lost;
AUTH and ACL failures without secrets in messages, verified TLS (wrong CA, system roots, host-name
mismatch, mutual TLS), connect failures, timeouts with reconnect, killed connections with and
without the idle check, close, a concurrent ticker during a slow command, eight tasks sharing a
client, cancellation and `Within` around a blocked command.

## CI

[`.github/workflows/ci.yml`](.github/workflows/ci.yml), on pushes and pull requests, read-only
token, no secrets:

- **core** (Ubuntu x86_64): `cargo fmt --check` (core, native), clippy `-D warnings`,
  `--locked` build, unit tests, live tests against Redis and Valkey containers over RESP2/RESP3.
- **okkama**: installs released Okkama 0.7.2 (checksum verified), `okkama fmt --check`,
  `okkama check`, README/quickstart identity, and a clean Blade project that installs a copy of
  this repository as `pkg/redis`, runs `blade sync` and type-checks the quickstart and all suites.
- **extension**: builds the native extension, runs `blade build`/`blade run` and the Okkama suites
  against both servers. **Blocked** by Okkama #1238: it needs `okkama-ext`, which is not
  published and is not vendored here, so the job fails with that reason (never green) until the
  SDK resolves from crates.io. When it does, `native/Cargo.lock` must be refreshed once (today it
  records the SDK as a patched path).

## Platforms

- **macOS arm64**: verified locally end to end with the released 0.7.2 archive: core live tests;
  a clean Blade project with `pkg/redis` (`blade sync`, `blade build`, `blade run` of the
  quickstart); all Okkama suites on Redis 7.4.2 and Valkey 8.1.12 over RESP2 and RESP3, also with
  `OKKAMA_EXT_CHECK=1`.
- **Linux x86_64**: the core live tests run in CI on Ubuntu 24.04. The extension and Okkama suites
  were verified locally only under emulation: the extension cross-compiled for
  `x86_64-unknown-linux-gnu` (rustc 1.99 in an arm64 container; rustc itself crashes under QEMU),
  then the released Linux 0.7.2 `okkama` ran the quickstart and all suites against both servers
  and protocols in an emulated amd64 container (`blade sync` there, `okkama run --ext` instead of
  `blade build`). A native Linux x86_64 run of `blade build`/`blade run` waits for the CI job above.
