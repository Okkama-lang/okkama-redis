# okkama-redis

Redis and Valkey client for [Okkama](https://github.com/Okkama-lang/okkama): a Blade package
(`redis`) with a native extension (C ABI 1, Rust SDK `okkama-ext`): synchronous Rust that owns
its socket and uses the RESP parser of [redis-rs](https://github.com/redis-rs/redis-rs).

Status: 0.1.0, work in progress on branch `work/redis-package`. Not released, not tagged.

License: MIT OR Apache-2.0, at your option; see [License](#license).

## Requirements and compatibility

| Component | Version | Notes |
|---|---|---|
| Okkama / Blade | 0.7.3 (released archives); 0.7.2 for the previous SDK revision | `okkama run --ext`, `blade build/run` with `[native]` |
| Okkama Rust SDK | `okkama-ext` 0.1.0 (with `okkama-ext-abi`, `okkama-ext-macros` 0.1.0), ABI 1 | **not published yet**, see Install; `native/Cargo.lock` records the candidate packaged from Okkama `31325422a` (the SDK under MIT OR Apache-2.0, LICENSE-MIT and LICENSE-APACHE in each crate; PR #1342 into release/074), checksums `033bca71…c4ff` (`okkama-ext`), `c533945a…da04` (`okkama-ext-abi`), `b1371e19…141f2b` (`okkama-ext-macros`); the runs below used 183536218 (#1238, #1256, #1257, #1289, #1290, #1301, #1324, #1325, #1326); see [docs/verification.md](docs/verification.md). Needs `#[native(blocking)]` with `cancel: &Cancel` (#1257); no newer host |
| Rust | 1.97 or later (edition 2024) | builds the extension through Blade |
| redis-rs | 1.8.3 (pinned), no features | only its RESP parser, value type and command packing |
| rustls | 0.23 with the `ring` provider, `rustls-native-certs` 0.8 | TLS; the operating system's roots unless a CA is given |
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

**Until the SDK is published.** `native/Cargo.toml` asks for `okkama-ext = "0.1.0"` from
crates.io, and `native/Cargo.lock` records the three SDK packages as crates.io packages with the
checksums of the candidate `.crate` files. Nothing in a project changes: Cargo is pointed at a
directory source that holds those `.crate` files and the crates.io packages of the lock, made by

```sh
scripts/sdk-candidate-source.sh DIR_WITH_THE_SDK_CRATES /path/to/sdk-source
```

which prints the configuration for `$CARGO_HOME/config.toml` (a dedicated, empty `CARGO_HOME`
is simplest):

```toml
[source.crates-io]
replace-with = "okkama-sdk-candidate"

[source.okkama-sdk-candidate]
directory = "/path/to/sdk-source"
```

`blade build` then runs `cargo build --release --locked` as it will with the published SDK, which
checks every package against the lock's checksum. A different SDK candidate needs
`scripts/sdk-candidate-source.sh --refresh-lock` (rewrites the SDK entries of
`native/Cargo.lock`); once the SDK is on crates.io the configuration goes away, and the lock is
refreshed once more if the published `.crate` files differ from the candidate.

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

A cancelled call (`future.cancel()`, `Within`, `Before`) throws Okkama's `Cancelled` or
`TimedOut`, not a `RedisError`. Its outcome is **unknown**, as for `timeout`; see
[cancellation](#cancellation).

Messages never contain the password, the client key or command arguments. Native failures are
`NativeFailure` with domain `redis/native`; the wrapper translates every one of them.

## Semantics

**One connection per client.** Commands of one `Client` run one at a time (a lock in the
extension); concurrent Okkama tasks share it in turn. For parallelism open several clients.

**Deadlines.** `connect_timeout` bounds DNS, TCP, TLS, HELLO/AUTH and SELECT. `command_timeout`
bounds each command or batch from writing to its last reply (one deadline for the write and all
replies; the socket waits in 10 ms slices against it). `list_wait_pop_front` uses
`wait + command_timeout`.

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

**Close** returns at once. A command already running finishes (bounded by its deadline, or ended
by its cancellation) and its connection is then dropped; commands not yet started throw `closed`.
Release of the native handle is deterministic (`destroy`).

**Blocking calls, other tasks.** Every network operation is an ABI-1 async native
(`#[native(blocking)]`): Okkama runs it on its blocking pool (Tokio `spawn_blocking`), not on the
VM thread. Other tasks keep running meanwhile (tested: a 20 ms ticker keeps ticking during a
600 ms BLPOP).

<a id="cancellation"></a>**Cancellation.** Every network operation takes the SDK's cancellation
flag (`cancel: &Cancel`, Okkama #1257) and the core checks it between waits of at most 10 ms:
while waiting for the client's connection, while connecting (DNS and TCP on a helper thread, TLS,
HELLO/AUTH) and while sending and reading. So `future.cancel()` on a running command, or
`Within`/`Before` around it, releases the caller within about one slice, whatever the deadline.
Measured on macOS arm64 against local Redis: a 5 s BLPOP cancelled after 100 ms threw `Cancelled`
0.1-11 ms after `cancel()` (10 runs, median about 2.6 ms); `Within` with 100 ms threw `TimedOut`
after 105-109 ms. Tested: a cancelled BLPOP is released within a second, with a 5 s wait.

- **A cancelled command's outcome is unknown**, as after `timeout`: the server may have run it.
  The package never sends it again.
- **The connection is never reused in an unknown state.** A cancellation that arrives before
  anything was sent (for example while the call waits for another task's command) sends nothing
  and keeps the connection. A cancellation during the exchange drops the connection, and the next
  command reconnects (`connects()` grows by one).
- **Dropping the connection ends a blocking command on the server.** The socket is closed, so the
  server stops holding the cancelled BLPOP; a value pushed afterwards stays in the list (tested,
  by watching the connection leave `CLIENT LIST`).

**Known gap: a cancelled pop can lose its value.** `list_pop_front`/`list_pop_back` (LPOP/RPOP),
`take` (GETDEL) and `list_wait_pop_front` (BLPOP) remove the value on the server when they run.
If the call is cancelled after the server ran it but before the program received the reply, the
host discards the result, and the value is gone: neither in Redis nor in the program. For BLPOP
the window is from the moment a value arrives until the server sees the connection close; a
`Within` whose limit falls just as a value arrives loses it in about a third of the rounds
(docs/verification.md). The SDK candidate has `Taken<T>` (Okkama #1290) for giving a discarded
value back; this package does not use it yet, so the window stays open. Do not cancel or bound
these calls with `Within` when every value must be processed, or use the reliable-queue pattern
with LMOVE/BLMOVE: move the value atomically to a processing list, handle it, then remove it
from there. A cancelled move leaves the value in the processing list, where a recovery step finds
it. The package has no typed action for LMOVE/BLMOVE yet; send them with `command`:

```okkama
// Waits up to 5 s for a job; the server moves it to jobs:processing atomically.
let moved = await client.command(
    Command("BLMOVE", ["jobs", "jobs:processing", "LEFT", "RIGHT", "5"])
);
if moved.kind(0) != "nil" {
    let job = (moved.value(0) else Value(data: [])).string();
    // ... handle job, then acknowledge it:
    await client.command(Command("LREM", ["jobs:processing", "1", job]));
}
```

## Support boundaries

| Feature | Status |
|---|---|
| Standalone Redis / Valkey, TCP, TLS (verified, mutual TLS optional), AUTH, ACL users, RESP2/RESP3, logical databases | supported, tested |
| Pub/Sub (SUBSCRIBE, PSUBSCRIBE, SSUBSCRIBE) | **not supported**: refused before sending (PUBLISH can be sent with `command`, untested) |
| Streams (XADD, XREAD, consumer groups) | **not provided** as typed actions and **not tested**; simple stream commands can be sent with `command` at your own risk; a cancelled XREAD/XREADGROUP has an unknown outcome like any other command |
| Sentinel | **not supported** |
| Cluster | **not supported**: `MOVED`/`ASK`/`CROSSSLOT` surface as `server` errors |
| Unix sockets | not supported |
| Client-side caching / CLIENT TRACKING, MONITOR | refused |
| Scripts (EVAL, FCALL) | via `command`, untested |
| Infinite sorted-set scores | Okkama floats are finite: reading `inf` throws `unexpected_reply` / `not_a_number` |
| Disabling certificate verification | not possible by design |
| Connection pooling | not provided (one connection per `Client`) |
| LMOVE / BLMOVE | no typed action yet; send with `command` (see the reliable-queue pattern above) |

## Design: own socket, redis-rs's parser, synchronously

- **redis-rs 1.8.3** (BSD-3-Clause), features off: the reference Rust implementation of RESP2 and
  RESP3. The package uses its parser (`redis::Parser`), its `Value` type (which covers RESP3, so
  the package normalises replies itself in `core/src/reply.rs` and both protocols give the same
  results) and its command packing. Valkey speaks the same protocol (both tested).
- **Own socket and handshake** (`core/src/transport.rs`). The synchronous redis-rs connection
  hides its socket, so a blocked read could only end at its deadline. The package opens the TCP
  connection itself, runs rustls over it, and sends the handshake (HELLO 3 with AUTH, or AUTH,
  then SELECT and CLIENT SETINFO) in one round trip. Every read and write waits in 10 ms slices
  and checks the deadline and the cancellation flag between them; a slice that times out consumes
  nothing, so TLS and the parser never see it. No helper thread polls the flag: the blocking-pool
  thread does, and returns. DNS and TCP connect, which cannot be interrupted, run on a short-lived
  helper thread that never sees the flag and closes what it opened if nobody waits any more.
- **Synchronous, no async runtime in the extension.** ABI 1's async exports already run
  `execute` on Okkama's blocking pool; an async client (redis-rs `aio`, `fred`, valkey-glide)
  would need its own Tokio runtime inside the library, which does not share Okkama's reactor and
  still has to block `execute` until done.
- **rustls (ring)** instead of native-tls/OpenSSL: no system TLS library to link, the same
  verification on macOS and Linux, and no "insecure" switch. System roots come from
  `rustls-native-certs`; a CA in `Options` replaces them.
- Weight: about 90 crates in `native/Cargo.lock` (redis-rs brings `url`/`idna`). `fred` and
  valkey-glide were rejected for being async-only or much heavier.
- **Own lifecycle layer** (`core/src/session.rs`): a failed or cancelled command is never resent,
  a connection in an unknown protocol state is never reused, and a WATCH connection never
  silently reconnects.

## Layout

| Path | Contents |
|---|---|
| `src/redis.ok` | the public Okkama module |
| `src/native.ok` | native declarations (`redis/native`) |
| `native/` | the cdylib: SDK glue only |
| `core/` | Rust transport (socket, TLS, handshake), session, error and reply logic, with its own unit and live tests; no SDK |
| `tests/*.ok` | Okkama suites (commands, batches, lifecycle) |
| `examples/quickstart.ok` | the README quickstart |
| `scripts/` | test servers, certificates, toolchain install, test runner, README check, SDK candidate source |
| `docs/verification.md` | verification runs: inputs (SDK, host, images) and results |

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
# with `okkama run -t` on each server and protocol. okkama and blade 0.7.3 on PATH;
# until the SDK is published, OKKAMA_EXT_SOURCE is the directory source of Install.
OKKAMA_EXT_SOURCE=/path/to/sdk-source scripts/okkama-tests.sh
OKKAMA_EXT_CHECK=1 OKKAMA_EXT_SOURCE=... scripts/okkama-tests.sh   # with checked ABI views

scripts/servers-down.sh                   # stop them when done
```

`scripts/install-okkama.sh 0.7.3 macos-aarch64 PREFIX` installs a released toolchain after
checking its `.sha256`. The images are pinned by digest in `scripts/test-env.sh`;
`OKKAMA_REDIS_TEST_CONTAINER_PREFIX` and `OKKAMA_REDIS_TEST_TARGETS` (names and ports) keep
parallel runs apart.

What the suites cover: binary values, SET conditions/TTL, counters and typed server errors,
hashes, lists with blocking pops, sets, sorted sets, SCAN pages and the key stream, raw commands;
pipelines with error replies, transactions (runtime error, EXECABORT), WATCH commit/conflict/lost;
AUTH and ACL failures without secrets in messages, verified TLS (wrong CA, system roots, host-name
mismatch, mutual TLS), connect failures, timeouts with reconnect, killed connections with and
without the idle check, close, a concurrent ticker during a slow command, eight tasks sharing a
client, cancellation and `Within` releasing a blocked command within a slice (the server lets go
of a cancelled BLPOP, the next command reconnects), cancellation of a command waiting for its turn.
The core live tests cover the same stops in Rust (before sending, while waiting for the
connection, during BLPOP, a pipeline, connect and WATCH).

## CI

[`.github/workflows/ci.yml`](.github/workflows/ci.yml), on pushes and pull requests, read-only
token, no secrets:

- **core** (Ubuntu x86_64): `cargo fmt --check` (core, native), clippy `-D warnings`,
  `--locked` build, unit tests, live tests against Redis and Valkey containers over RESP2/RESP3.
- **okkama**: installs released Okkama 0.7.3 (sha256 checked against the release and the pin in
  the workflow), `okkama fmt --check`, `okkama lint` (warnings and errors fail by its exit code;
  notes are shown in the log and do not), `okkama check`, README/quickstart identity, and a clean Blade project that installs a copy of
  this repository as `pkg/redis`, runs `blade sync` and type-checks the quickstart and all suites.
- **extension**: builds the native extension, runs `blade build`/`blade run` and the Okkama suites
  against both servers. **Blocked** by Okkama #1238: it needs `okkama-ext`, which is not
  published and is not vendored here, so the job fails with that reason (never green) until the
  SDK resolves from crates.io. `native/Cargo.lock` records the SDK candidate's checksums; if the
  published `.crate` files differ, it is refreshed once (`scripts/sdk-candidate-source.sh
  --refresh-lock` with the published files).

## Platforms

- **macOS arm64**: verified locally on the previous lock (CANDIDATE run, see
  [docs/verification.md](docs/verification.md)) with the released Okkama 0.7.3 and the SDK
  packaged from Okkama release/074 at 183536218 as crates.io packages (directory source, empty
  `CARGO_HOME`, `env -i`): a clean Blade project with `pkg/redis` (`blade sync`, `blade build`,
  `blade run` of the quickstart), all Okkama suites on Redis 7.4.2 and Valkey 8.1.12 (arm64
  images) over RESP2 and RESP3 with `OKKAMA_EXT_CHECK=0` and `=1`, and the core live tests.
  Earlier: d79ec7cc4 (by path) with the released 0.7.2.
- **Linux x86_64**: the core live tests run in CI on Ubuntu 24.04. The extension and Okkama suites
  were verified locally under emulation for the previous revision only (before cancellation):
  the extension cross-compiled for `x86_64-unknown-linux-gnu`, the released Linux 0.7.2 `okkama`
  ran the quickstart and all suites against both servers and protocols in an emulated amd64
  container. This revision has not been run there; a native Linux x86_64 run of
  `blade build`/`blade run` waits for the CI job above.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this package by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

The native library is built from `native/` and `core/` together with the Rust crates pinned in
`native/Cargo.lock` and the Okkama Rust SDK. Those keep their own licenses, and whoever
distributes a built library has to follow them too. The SDK crates (`okkama-ext`,
`okkama-ext-abi`, `okkama-ext-macros`) are MIT OR Apache-2.0 from the SDK revision whose
checksums `native/Cargo.lock` records (Okkama `31325422a`, #1238) on; SDK revisions before it,
such as d79ec7cc4 and 183536218, were GPL-3.0-only.
