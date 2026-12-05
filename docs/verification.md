# Verification

Runs of this package against a given Okkama host and Rust SDK. A CANDIDATE run uses an SDK that is
not published yet; before the release only what gets a different input (another SDK archive,
another host build) or was not checked on the final host is repeated.

## host 0.7.4 candidate 54f9821b4, Packages 47511766886, macOS arm64 (2026-12-05)

A repeat of the host-dependent checks on the 0.7.4 candidate host. The SDK archives are the same
as in the CANDIDATE run below (not repacked; sha256 checked again), so the Rust core, the `.crate`
hashes and LICENSE are not repeated.

| Input | Value |
|---|---|
| Host | Okkama release/074 at `54f9821b4fe67c15a02775acc302229247e8301a`, Packages run https://github.com/Okkama-lang/okkama/actions/runs/47511766886 (artifacts only, no release): `okkama-0.7.4-nightly.20261205.54f9821-macos-aarch64.tar.gz`, sha256 `c6bab5edc851b2859235b7d002e90646a72e4ada61544f7b63e15cc06ea0621e` as its `.sha256`; `okkama --version`, `blade --version`, `sparrow --version` print 0.7.4 |
| SDK | the three `.crate` of the CANDIDATE run below (183536218): `514da5d2…3554`, `50951a79…4699`, `be7ae499…9211` |
| Rust | rustc 1.97.1, cargo 1.97.1 |
| Redis / Valkey | the same pinned images as below, linux/arm64 natively |
| Run link | none: a local run (package CI cannot fetch another repository's artifacts without a token) |

Results:

| Check | Redis 7.4.2 | Valkey 8.1.12 |
|---|---|---|
| Clean Blade under `env -i` (empty `HOME`, `CARGO_HOME` with the source replacement only): `blade sync`, `blade build` | ok, no warnings | |
| `blade run` (quickstart) | output as in the README, exit 0 | output as in the README, exit 0 |
| `blade run --no-native` | `Native symbol "redis/native@0::connect/13" is not registered`, exit 1, as intended | |
| `okkama ext declare` of the built extension | the 31 declarations of `src/native.ok`, same order and types (the output adds doc comments and wraps long lines) | |
| Okkama suites, `OKKAMA_EXT_CHECK=0` (28 tests × RESP2, RESP3) | 56/56 | 56/56 |
| Okkama suites, `OKKAMA_EXT_CHECK=1` | 56/56 | 56/56 |
| Cancellation, timeouts, `Within`/`Before` (#1335): the six lifecycle tests, three more runs of the lifecycle suite (`OKKAMA_EXT_CHECK=1`, `0`, `1`) | 12/12 each | |

The 28 tests include two added with this run, which also pass on the released 0.7.3: `Within`
gives the value of a command that finishes before its limit (the connection stays), and `Before`
ends a blocking command at its deadline (`TimedOut`, the next command reconnects).

Boundary measurement (not a test): `Within` of 100 ms around BLPOP while another connection
pushes a value 90–110 ms after the start, 42 rounds per server and protocol. On 0.7.4 the round
gives the value 14–15 times, `TimedOut` with the value still in the list 10–14 times, and
`TimedOut` with the value gone 13–17 times; on 0.7.3 the same within noise (13–15, 12–15, 12–16).
No round gave the value with the list not empty or the connection replaced. The value that is
gone is the known gap of a cancelled pop (README, Semantics): the extension returned it after the
cancellation and the host discarded it, which #1335 does not change.

`okkama lint src/redis.ok` on this host: the same eight `note[accessor]` notes as on 0.7.3.

## CANDIDATE run, SDK release/074 at 183536218, macOS arm64 (2026-12-05)

Not a release acceptance: the SDK is a candidate, packaged locally, not from crates.io.

| Input | Value |
|---|---|
| Package revision | `work/redis-074-sdk-candidate`, the commit that adds this section |
| SDK | Okkama `release/074` at `183536218c4974dbe638a881cd6d367ef29e029f`, packaged with `package()` of that commit's `tools/sdk/check.py` (git archive, `publish` lifted in the copy, file list as `tools/sdk/package-files.txt`, `cargo package` with verification) |
| `okkama-ext-abi-0.1.0.crate` | `514da5d29c86586aa61706bfe736e4fcc135dc39fb5e3d5f6d82501f8a8e3554` |
| `okkama-ext-macros-0.1.0.crate` | `50951a7998385bfa24c90fdb6b473339191c8af81a6381095d5aa902a7404699` |
| `okkama-ext-0.1.0.crate` | `be7ae499fa33d0f86a050ad5617bd84e6b1868ef93a1817e1c9d1b85d4a39211` |
| LICENSE | in each `.crate` and in each unpacked crate of the consumer's directory source, byte for byte the Okkama repository's (`check_legal`; sha256 `3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986`) |
| Host | released Okkama 0.7.3 (ABI 1), `okkama-0.7.3-macos-aarch64.tar.gz` sha256 `4a59e1f363728b38f4a67c8eec4f9d969309bd57c4129be559959a07e5649891`, as its `.sha256` and the GitHub asset digest |
| Rust | rustc 1.97.1 (8bab26f4f 2026-07-14), cargo 1.97.1 |
| Redis | 7.4.2, `redis:7.4.2-alpine@sha256:02419de7eddf55aa5bcf49efb74e88fa8d931b4d77c07eff8a6b2144472b6952`, linux/arm64 natively |
| Valkey | 8.1.12, `valkey/valkey:8.1.12-alpine@sha256:9971099af41c36e887aabdfe22b80c0fe45df949163dfc9cb434febc57cfc3fc`, linux/arm64 natively |
| Run link | none: a local run (the branch is not pushed; the CI extension job waits for the published SDK) |

How:

1. `native/Cargo.lock` records the three SDK packages from crates.io with the sha256 above
   (`scripts/sdk-candidate-source.sh --refresh-lock CRATES_DIR SOURCE_DIR`). `native/Cargo.toml`
   keeps `okkama-ext = "0.1.0"`: no path, git or `[patch]`.
2. A consumer outside every repository, under `env -i` with an empty `HOME` and a `CARGO_HOME`
   whose only file is the `[source.crates-io]` replacement by that directory source; `PATH` has
   only Okkama 0.7.3, the Rust toolchain, `/usr/bin` and `/bin`: `blade new app`, the dependency
   `redis = { path = …, version = "0.1.0" }` with `[native] allow = ["redis"]`, the quickstart as
   `src/main.ok`, `blade sync`, `blade build` (`cargo build --release --locked`), `blade run`.
3. `scripts/servers-up.sh`, then `scripts/okkama-tests.sh` in the same environment with
   `OKKAMA_EXT_SOURCE`, once with `OKKAMA_EXT_CHECK=0` and once with `=1`; then
   `cargo test --manifest-path core/Cargo.toml --locked --test live`; `scripts/servers-down.sh`.

Results:

| Check | Redis 7.4.2 | Valkey 8.1.12 |
|---|---|---|
| `blade sync` / `blade build` | ok, no warnings | |
| `blade run` (quickstart) | output as in the README, exit 0 | output as in the README, exit 0 |
| Okkama suites, `OKKAMA_EXT_CHECK=0` (26 tests × RESP2, RESP3) | 52/52 | 52/52 |
| Okkama suites, `OKKAMA_EXT_CHECK=1` | 52/52 | 52/52 |
| Core live tests (each runs both servers, RESP2 and RESP3) | 16/16 | |

Earlier candidate runs, same scenario and results: SDK 26001a65b (macros' minimal versions,
Taken, watcher, state bytes) and 09bfbfb6c, both with the released 0.7.3.
