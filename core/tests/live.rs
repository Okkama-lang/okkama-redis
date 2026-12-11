//! Integration tests against real servers started by `scripts/servers-up.sh`
//! (Redis and Valkey, plain and TLS ports, password and an ACL user).
//!
//! Settings come from the environment (`scripts/test-env.sh`). Without
//! `OKKAMA_REDIS_TEST_TARGETS` the tests print a note and pass locally; under
//! `CI` a missing server is a failure.

use okkama_redis_core::{Config, Error, Reply, Session, TlsConfig};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

struct Target {
    name: String,
    host: String,
    plain: u16,
    tls: u16,
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn targets() -> Vec<Target> {
    let Some(spec) = env("OKKAMA_REDIS_TEST_TARGETS") else {
        if env("CI").is_some() {
            panic!("OKKAMA_REDIS_TEST_TARGETS is not set; CI must start the test servers");
        }
        eprintln!("note: OKKAMA_REDIS_TEST_TARGETS not set; run `. scripts/test-env.sh && scripts/servers-up.sh`");
        return Vec::new();
    };
    let host = env("OKKAMA_REDIS_TEST_HOST").unwrap_or_else(|| "localhost".into());
    spec.split_whitespace()
        .map(|t| {
            let mut p = t.split(':');
            Target {
                name: p.next().unwrap().into(),
                host: host.clone(),
                plain: p.next().unwrap().parse().unwrap(),
                tls: p.next().unwrap().parse().unwrap(),
            }
        })
        .collect()
}

fn password() -> String {
    env("OKKAMA_REDIS_TEST_PASSWORD").expect("OKKAMA_REDIS_TEST_PASSWORD")
}

fn app_password() -> String {
    env("OKKAMA_REDIS_TEST_APP_PASSWORD").expect("OKKAMA_REDIS_TEST_APP_PASSWORD")
}

fn cert(name: &str) -> Vec<u8> {
    let dir = env("OKKAMA_REDIS_TEST_CERTS").expect("OKKAMA_REDIS_TEST_CERTS");
    std::fs::read(format!("{dir}/{name}")).unwrap_or_else(|e| panic!("{dir}/{name}: {e}"))
}

fn config(t: &Target, resp3: bool) -> Config {
    let mut c = Config::new(t.host.clone(), t.plain);
    c.password = Some(password());
    c.resp3 = resp3;
    c.connect_timeout = Duration::from_secs(3);
    c.command_timeout = Duration::from_secs(3);
    c
}

fn tls_config(t: &Target, resp3: bool) -> Config {
    let mut c = config(t, resp3);
    c.port = t.tls;
    c.tls = Some(TlsConfig { ca_pem: Some(cert("ca.pem")), ..TlsConfig::default() });
    c
}

static NEXT: AtomicU64 = AtomicU64::new(0);

/// A key prefix unique to this test run and call.
fn prefix(test: &str) -> String {
    let n = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("t:{}:{}:{test}:{n}:", std::process::id(), Instant::now().elapsed().as_nanos())
}

fn a(parts: &[&[u8]]) -> Vec<Vec<u8>> {
    parts.iter().map(|p| p.to_vec()).collect()
}

fn s(parts: &[&str]) -> Vec<Vec<u8>> {
    parts.iter().map(|p| p.as_bytes().to_vec()).collect()
}

/// Runs `body` for every target with RESP2 and RESP3.
fn each(test: &str, body: impl Fn(&Target, bool, &str)) {
    for t in targets() {
        for resp3 in [false, true] {
            let p = prefix(test);
            body(&t, resp3, &p);
        }
    }
}

fn open(t: &Target, resp3: bool) -> Session {
    Session::open(config(t, resp3)).unwrap_or_else(|e| panic!("{}: {e}", t.name))
}

fn cmd(session: &Session, args: Vec<Vec<u8>>) -> Reply {
    session.command(&args, None).unwrap_or_else(|e| panic!("{:?}: {e}", String::from_utf8_lossy(&args[0])))
}

/// The server-side id of the session's current connection.
fn client_id(session: &Session) -> i64 {
    cmd(session, s(&["CLIENT", "ID"])).into_int().unwrap()
}

/// Kills one connection from a separate admin session.
fn kill(t: &Target, id: i64) {
    let admin = open(t, false);
    let killed = cmd(&admin, s(&["CLIENT", "KILL", "ID", &id.to_string()])).into_int().unwrap();
    assert_eq!(killed, 1);
}

#[test]
fn strings_keys_ttl_and_binary_values() {
    each("strings", |t, resp3, p| {
        let c = open(t, resp3);
        let key = format!("{p}bin");
        let all: Vec<u8> = (0..=255u8).collect();
        cmd(&c, a(&[b"SET", key.as_bytes(), &all])).into_status().unwrap();
        assert_eq!(cmd(&c, s(&["GET", &key])).into_maybe_bytes().unwrap(), Some(all.clone()));
        assert_eq!(cmd(&c, s(&["STRLEN", &key])).into_int().unwrap(), 256);
        assert_eq!(cmd(&c, s(&["GET", &format!("{p}missing")])).into_maybe_bytes().unwrap(), None);
        // NX refuses an existing key: nil, not an error.
        assert_eq!(cmd(&c, s(&["SET", &key, "x", "NX"])).into_maybe_bytes().unwrap(), None);
        // TTL lifecycle.
        assert_eq!(cmd(&c, s(&["TTL", &key])).into_int().unwrap(), -1);
        assert_eq!(cmd(&c, s(&["EXPIRE", &key, "100"])).into_int().unwrap(), 1);
        let ttl = cmd(&c, s(&["PTTL", &key])).into_int().unwrap();
        assert!(ttl > 90_000 && ttl <= 100_000, "{ttl}");
        assert_eq!(cmd(&c, s(&["PERSIST", &key])).into_int().unwrap(), 1);
        assert_eq!(cmd(&c, s(&["TTL", &format!("{p}missing")])).into_int().unwrap(), -2);
        cmd(&c, s(&["SET", &format!("{p}short"), "v", "PX", "50"])).into_status().unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(cmd(&c, s(&["EXISTS", &format!("{p}short")])).into_int().unwrap(), 0);
        // Counters.
        let n = format!("{p}n");
        assert_eq!(cmd(&c, s(&["INCR", &n])).into_int().unwrap(), 1);
        assert_eq!(cmd(&c, s(&["INCRBY", &n, "41"])).into_int().unwrap(), 42);
        assert_eq!(cmd(&c, s(&["DECRBY", &n, "2"])).into_int().unwrap(), 40);
        assert_eq!(cmd(&c, s(&["INCRBYFLOAT", &n, "0.5"])).into_maybe_float().unwrap(), Some(40.5));
        // Overflow is a server error, and the connection stays usable.
        cmd(&c, s(&["SET", &n, &i64::MAX.to_string()])).into_status().unwrap();
        let e = c.command(&s(&["INCR", &n]), None).unwrap_err();
        assert!(matches!(&e, Error::Server { code, .. } if code == "ERR"), "{e:?}");
        assert_eq!(cmd(&c, s(&["PING"])).into_status().unwrap(), "PONG");
        // Multi-key.
        cmd(&c, s(&["MSET", &format!("{p}a"), "1", &format!("{p}b"), "2"])).into_status().unwrap();
        let got =
            cmd(&c, s(&["MGET", &format!("{p}a"), &format!("{p}zz"), &format!("{p}b")])).into_maybe_list().unwrap();
        assert_eq!(got, vec![Some(b"1".to_vec()), None, Some(b"2".to_vec())]);
        assert_eq!(cmd(&c, s(&["DEL", &format!("{p}a"), &format!("{p}b"), &key, &n])).into_int().unwrap(), 4);
        // Wrong type is a typed server error.
        cmd(&c, s(&["RPUSH", &format!("{p}l"), "x"])).into_int().unwrap();
        let e = c.command(&s(&["GET", &format!("{p}l")]), None).unwrap_err();
        assert!(matches!(&e, Error::Server { code, .. } if code == "WRONGTYPE"), "{e:?}");
        cmd(&c, s(&["DEL", &format!("{p}l")]));
    });
}

#[test]
fn hashes_lists_sets_and_sorted_sets() {
    each("collections", |t, resp3, p| {
        let c = open(t, resp3);
        let h = format!("{p}h");
        assert_eq!(cmd(&c, s(&["HSET", &h, "f1", "v1", "f2", "v2"])).into_int().unwrap(), 2);
        let mut pairs = cmd(&c, s(&["HGETALL", &h])).into_pairs().unwrap();
        assert_eq!(pairs.len(), 4);
        let mut fields: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        while !pairs.is_empty() {
            let v = pairs.remove(1);
            let k = pairs.remove(0);
            fields.push((k, v));
        }
        fields.sort();
        assert_eq!(fields, vec![(b"f1".to_vec(), b"v1".to_vec()), (b"f2".to_vec(), b"v2".to_vec())]);
        assert_eq!(cmd(&c, s(&["HINCRBY", &h, "n", "5"])).into_int().unwrap(), 5);
        assert_eq!(cmd(&c, s(&["HEXISTS", &h, "f1"])).into_int().unwrap(), 1);
        assert_eq!(
            cmd(&c, s(&["HMGET", &h, "f1", "nope"])).into_maybe_list().unwrap(),
            vec![Some(b"v1".to_vec()), None]
        );
        assert_eq!(cmd(&c, s(&["HDEL", &h, "f1"])).into_int().unwrap(), 1);
        assert_eq!(cmd(&c, s(&["HLEN", &h])).into_int().unwrap(), 2);

        let l = format!("{p}l");
        assert_eq!(cmd(&c, s(&["RPUSH", &l, "a", "b", "c"])).into_int().unwrap(), 3);
        assert_eq!(cmd(&c, s(&["LPUSH", &l, "z"])).into_int().unwrap(), 4);
        assert_eq!(cmd(&c, s(&["LRANGE", &l, "0", "-1"])).into_list().unwrap(), s(&["z", "a", "b", "c"]));
        assert_eq!(cmd(&c, s(&["LPOP", &l])).into_maybe_bytes().unwrap(), Some(b"z".to_vec()));
        assert_eq!(cmd(&c, s(&["RPOP", &l, "2"])).into_list().unwrap(), s(&["c", "b"]));
        assert_eq!(cmd(&c, s(&["LLEN", &l])).into_int().unwrap(), 1);
        // BLPOP on a non-empty list returns at once; on an empty one, nil after the block.
        assert_eq!(cmd(&c, s(&["BLPOP", &l, "1"])).into_list().unwrap(), vec![l.as_bytes().to_vec(), b"a".to_vec()]);
        let started = Instant::now();
        let r = c.command(&s(&["BLPOP", &l, "0.2"]), Some(Duration::from_secs(3))).unwrap();
        assert_eq!(r.into_list().unwrap(), Vec::<Vec<u8>>::new());
        assert!(started.elapsed() >= Duration::from_millis(150));

        let st = format!("{p}s");
        assert_eq!(cmd(&c, s(&["SADD", &st, "x", "y", "x"])).into_int().unwrap(), 2);
        assert_eq!(cmd(&c, s(&["SISMEMBER", &st, "x"])).into_int().unwrap(), 1);
        let mut members = cmd(&c, s(&["SMEMBERS", &st])).into_list().unwrap();
        members.sort();
        assert_eq!(members, s(&["x", "y"]));
        assert_eq!(cmd(&c, s(&["SCARD", &st])).into_int().unwrap(), 2);
        assert_eq!(cmd(&c, s(&["SREM", &st, "x"])).into_int().unwrap(), 1);

        let z = format!("{p}z");
        assert_eq!(cmd(&c, s(&["ZADD", &z, "1", "a", "2.5", "b", "inf", "c"])).into_int().unwrap(), 3);
        assert_eq!(cmd(&c, s(&["ZSCORE", &z, "b"])).into_maybe_float().unwrap(), Some(2.5));
        assert_eq!(cmd(&c, s(&["ZSCORE", &z, "c"])).into_maybe_float().unwrap(), Some(f64::INFINITY));
        assert_eq!(cmd(&c, s(&["ZSCORE", &z, "nope"])).into_maybe_float().unwrap(), None);
        assert_eq!(cmd(&c, s(&["ZRANK", &z, "b"])).into_maybe_int().unwrap(), Some(1));
        assert_eq!(cmd(&c, s(&["ZRANK", &z, "nope"])).into_maybe_int().unwrap(), None);
        assert_eq!(
            cmd(&c, s(&["ZRANGE", &z, "0", "-1", "WITHSCORES"])).into_pairs().unwrap(),
            s(&["a", "1", "b", "2.5", "c", "inf"])
        );
        assert_eq!(cmd(&c, s(&["ZINCRBY", &z, "1", "a"])).into_maybe_float().unwrap(), Some(2.0));
        assert_eq!(cmd(&c, s(&["ZRANGE", &z, "(2", "+inf", "BYSCORE"])).into_list().unwrap(), s(&["b", "c"]));
        assert_eq!(cmd(&c, s(&["ZCARD", &z])).into_int().unwrap(), 3);
        cmd(&c, s(&["DEL", &h, &l, &st, &z]));
    });
}

#[test]
fn scan_visits_every_key_with_a_cursor() {
    each("scan", |t, resp3, p| {
        let c = open(t, resp3);
        let keys: Vec<String> = (0..250).map(|i| format!("{p}k{i}")).collect();
        let mut mset = vec![b"MSET".to_vec()];
        for k in &keys {
            mset.push(k.as_bytes().to_vec());
            mset.push(b"v".to_vec());
        }
        cmd(&c, mset).into_status().unwrap();
        let mut cursor = b"0".to_vec();
        let mut seen = std::collections::BTreeSet::new();
        let mut rounds = 0;
        loop {
            let mut args = s(&["SCAN"]);
            args.push(cursor.clone());
            args.extend(s(&["MATCH", &format!("{p}*"), "COUNT", "50"]));
            let mut page = cmd(&c, args).into_scan().unwrap();
            cursor = page.remove(0);
            seen.extend(page);
            rounds += 1;
            if cursor == b"0" {
                break;
            }
        }
        assert!(rounds > 1);
        assert_eq!(seen.len(), 250);
        let h = format!("{p}h");
        cmd(&c, s(&["HSET", &h, "a", "1", "b", "2"]));
        let page = cmd(&c, s(&["HSCAN", &h, "0"])).into_scan().unwrap();
        assert_eq!(page.len(), 5);
        let mut del = s(&["DEL", &h]);
        del.extend(keys.iter().map(|k| k.as_bytes().to_vec()));
        assert_eq!(cmd(&c, del).into_int().unwrap(), 251);
    });
}

#[test]
fn pipeline_keeps_per_command_errors() {
    each("pipeline", |t, resp3, p| {
        let c = open(t, resp3);
        let k = format!("{p}k");
        let l = format!("{p}l");
        let batch = c
            .pipeline(
                &[s(&["SET", &k, "1"]), s(&["INCR", &k]), s(&["RPUSH", &l, "x"]), s(&["INCR", &l]), s(&["GET", &k])],
                false,
                None,
            )
            .unwrap();
        assert!(!batch.aborted);
        assert_eq!(batch.replies.len(), 5);
        assert_eq!(batch.replies[1], Reply::Int(2));
        assert!(matches!(&batch.replies[3], Reply::Error { code, .. } if code == "WRONGTYPE"));
        assert_eq!(batch.replies[4].clone().into_maybe_bytes().unwrap(), Some(b"2".to_vec()));
        assert!(c.pipeline(&[], false, None).unwrap().replies.is_empty());
        let e = c.pipeline(&[s(&["GET", &k]), s(&["MULTI"])], false, None).unwrap_err();
        assert_eq!(e.code(), "invalid_argument");
        cmd(&c, s(&["DEL", &k, &l]));
    });
}

#[test]
fn transactions_commit_abort_and_watch() {
    each("tx", |t, resp3, p| {
        let c = open(t, resp3);
        let k = format!("{p}k");
        let l = format!("{p}l");
        // All queued commands run; a runtime error in one does not undo the others.
        cmd(&c, s(&["RPUSH", &l, "x"]));
        let b = c.pipeline(&[s(&["SET", &k, "1"]), s(&["INCR", &l]), s(&["INCR", &k])], true, None).unwrap();
        assert!(!b.aborted);
        assert!(matches!(&b.replies[1], Reply::Error { code, .. } if code == "WRONGTYPE"));
        assert_eq!(b.replies[2], Reply::Int(2));
        // A command refused while queueing aborts the whole transaction: nothing runs.
        let e = c.pipeline(&[s(&["SET", &k, "100"]), s(&["INCR"])], true, None).unwrap_err();
        assert!(
            matches!(&e, Error::Server { code, message } if code == "EXECABORT" && message.contains("command 1")),
            "{e:?}"
        );
        assert_eq!(cmd(&c, s(&["GET", &k])).into_maybe_bytes().unwrap(), Some(b"2".to_vec()));
        // The connection is clean afterwards (no transaction left open).
        assert_eq!(cmd(&c, s(&["INCR", &k])).into_int().unwrap(), 3);
        // WATCH without interference commits.
        let w = c.watch(&[k.as_bytes().to_vec()]).unwrap();
        let v = cmd(&w, s(&["GET", &k])).into_maybe_bytes().unwrap().unwrap();
        assert_eq!(v, b"3");
        let b = w.pipeline(&[s(&["SET", &k, "4"])], true, None).unwrap();
        assert!(!b.aborted);
        w.close();
        // WATCH with a concurrent change aborts: nothing of the transaction runs.
        let w = c.watch(&[k.as_bytes().to_vec()]).unwrap();
        cmd(&c, s(&["SET", &k, "changed"]));
        let b = w.pipeline(&[s(&["SET", &k, "mine"]), s(&["SET", &format!("{p}side"), "1"])], true, None).unwrap();
        assert!(b.aborted);
        assert!(b.replies.is_empty());
        assert_eq!(cmd(&c, s(&["GET", &k])).into_maybe_bytes().unwrap(), Some(b"changed".to_vec()));
        assert_eq!(cmd(&c, s(&["EXISTS", &format!("{p}side")])).into_int().unwrap(), 0);
        w.close();
        assert_eq!(w.command(&s(&["PING"]), None).unwrap_err(), Error::Closed);
        // A WATCH session whose connection dies never reconnects.
        let w = c.watch(&[k.as_bytes().to_vec()]).unwrap();
        kill(t, client_id(&w));
        let e = w.pipeline(&[s(&["SET", &k, "lost"])], true, None).unwrap_err();
        assert!(e.outcome_unknown() || e == Error::WatchLost, "{e:?}");
        assert_eq!(w.command(&s(&["PING"]), None).unwrap_err(), Error::WatchLost);
        assert_eq!(cmd(&c, s(&["GET", &k])).into_maybe_bytes().unwrap(), Some(b"changed".to_vec()));
        cmd(&c, s(&["DEL", &k, &l]));
    });
}

#[test]
fn timeout_drops_the_connection_and_the_next_command_reconnects() {
    each("timeout", |t, resp3, p| {
        let c = open(t, resp3);
        let l = format!("{p}empty");
        let started = Instant::now();
        let e = c.command(&s(&["BLPOP", &l, "5"]), Some(Duration::from_millis(200))).unwrap_err();
        let took = started.elapsed();
        assert_eq!(e, Error::Timeout);
        assert!(e.outcome_unknown());
        assert!(took >= Duration::from_millis(200) && took < Duration::from_millis(1500), "{took:?}");
        assert!(!c.is_connected());
        assert_eq!(c.connects(), 1);
        // Not resent: the next command is a fresh one on a fresh connection.
        assert_eq!(cmd(&c, s(&["PING"])).into_status().unwrap(), "PONG");
        assert_eq!(c.connects(), 2);
        // The pipeline deadline covers all of its replies.
        let started = Instant::now();
        let e = c
            .pipeline(&[s(&["PING"]), s(&["BLPOP", &l, "5"]), s(&["PING"])], false, Some(Duration::from_millis(300)))
            .unwrap_err();
        assert_eq!(e, Error::Timeout);
        assert!(started.elapsed() < Duration::from_millis(1500));
    });
}

/// A stop flag that turns true `after` from now, from a helper thread.
fn stop_after(after: Duration) -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let setter = flag.clone();
    std::thread::spawn(move || {
        std::thread::sleep(after);
        setter.store(true, Ordering::SeqCst);
    });
    flag
}

/// Whether the server still has a connection with this id.
fn alive(admin: &Session, id: i64) -> bool {
    let list = cmd(admin, s(&["CLIENT", "LIST", "ID", &id.to_string()]));
    let text = match list {
        Reply::Bytes(b) => b,
        Reply::Status(t) => t.into_bytes(),
        other => panic!("CLIENT LIST: {other:?}"),
    };
    !text.is_empty()
}

#[test]
fn a_stop_ends_a_blocking_command_promptly_and_the_server_lets_go() {
    each("stop-blpop", |t, resp3, p| {
        let c = open(t, resp3);
        let admin = open(t, false);
        let l = format!("{p}queue");
        let id = client_id(&c);
        let flag = stop_after(Duration::from_millis(100));
        let stop = || flag.load(Ordering::SeqCst);
        let started = Instant::now();
        let e = c.command_until(&s(&["BLPOP", &l, "5"]), Some(Duration::from_secs(8)), &stop).unwrap_err();
        let took = started.elapsed();
        assert_eq!(e, Error::Cancelled);
        assert!(e.outcome_unknown());
        // Released within a few slices of the stop request, far from the 5 s wait.
        assert!(took >= Duration::from_millis(100) && took < Duration::from_millis(600), "{took:?}");
        // The connection was in the middle of BLPOP: it is dropped, not reused...
        assert!(!c.is_connected());
        // ...and closing it ended the BLPOP on the server: nothing is blocked
        // on the list any more, so a value pushed now stays there.
        let deadline = Instant::now() + Duration::from_secs(1);
        while alive(&admin, id) {
            assert!(Instant::now() < deadline, "the server still holds the cancelled connection");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(cmd(&admin, s(&["RPUSH", &l, "kept"])).into_int().unwrap(), 1);
        assert_eq!(cmd(&admin, s(&["LLEN", &l])).into_int().unwrap(), 1);
        // The next command is a fresh one on a fresh connection.
        assert_eq!(cmd(&c, s(&["LPOP", &l])).into_maybe_bytes().unwrap(), Some(b"kept".to_vec()));
        assert_eq!(c.connects(), 2);
        // A pipeline and a transaction stop the same way.
        let flag = stop_after(Duration::from_millis(50));
        let stop = || flag.load(Ordering::SeqCst);
        let started = Instant::now();
        let e = c.pipeline_until(&[s(&["PING"]), s(&["BLPOP", &l, "5"])], false, None, &stop).unwrap_err();
        assert_eq!(e, Error::Cancelled);
        assert!(started.elapsed() < Duration::from_millis(600), "{:?}", started.elapsed());
        assert_eq!(cmd(&c, s(&["PING"])).into_status().unwrap(), "PONG");
        assert_eq!(c.connects(), 3);
    });
}

#[test]
fn a_stop_before_sending_keeps_the_connection() {
    each("stop-early", |t, resp3, p| {
        let c = open(t, resp3);
        let k = format!("{p}k");
        let e = c.command_until(&s(&["INCR", &k]), None, &|| true).unwrap_err();
        assert_eq!(e, Error::Cancelled);
        assert!(c.is_connected());
        assert_eq!(c.connects(), 1);
        // Nothing was sent: the counter starts at 1.
        assert_eq!(cmd(&c, s(&["INCR", &k])).into_int().unwrap(), 1);
        assert_eq!(c.connects(), 1);
        cmd(&c, s(&["DEL", &k]));
    });
}

#[test]
fn a_stop_while_waiting_for_the_connection_leaves_the_running_command_alone() {
    each("stop-turn", |t, resp3, p| {
        let c = Arc::new(open(t, resp3));
        let l = format!("{p}empty");
        let k = format!("{p}k");
        let running = {
            let c = c.clone();
            let l = l.clone();
            std::thread::spawn(move || c.command(&s(&["BLPOP", &l, "0.6"]), None))
        };
        std::thread::sleep(Duration::from_millis(100));
        let flag = stop_after(Duration::from_millis(50));
        let stop = || flag.load(Ordering::SeqCst);
        let started = Instant::now();
        let e = c.command_until(&s(&["INCR", &k]), None, &stop).unwrap_err();
        assert_eq!(e, Error::Cancelled);
        assert!(started.elapsed() < Duration::from_millis(400), "{:?}", started.elapsed());
        // The BLPOP that held the connection ends normally, on the same connection.
        assert_eq!(running.join().unwrap().unwrap().into_list().unwrap(), Vec::<Vec<u8>>::new());
        assert_eq!(c.connects(), 1);
        assert_eq!(cmd(&c, s(&["EXISTS", &k])).into_int().unwrap(), 0);
    });
}

#[test]
fn a_stop_during_connect_or_watch_ends_it() {
    each("stop-connect", |t, resp3, _| {
        let e = Session::open_until(config(t, resp3), &|| true).unwrap_err();
        assert_eq!(e, Error::Cancelled);
        let c = open(t, resp3);
        let e = c.watch_until(&[b"k".to_vec()], &|| true).unwrap_err();
        assert_eq!(e, Error::Cancelled);
        assert_eq!(cmd(&c, s(&["PING"])).into_status().unwrap(), "PONG");
    });
}

#[test]
fn disconnect_is_reported_once_then_the_session_recovers() {
    each("disconnect", |t, resp3, p| {
        let mut cfg = config(t, resp3);
        cfg.idle_check = None;
        let c = Session::open(cfg).unwrap();
        let k = format!("{p}k");
        kill(t, client_id(&c));
        // The killed connection is only noticed when used: the command's outcome is unknown.
        let e = c.command(&s(&["INCR", &k]), None).unwrap_err();
        assert!(e.outcome_unknown(), "{e:?}");
        assert_eq!(e.code(), "disconnected");
        // Recovery: a fresh connection, nothing resent.
        assert_eq!(cmd(&c, s(&["INCR", &k])).into_int().unwrap(), 1);
        assert_eq!(c.connects(), 2);
        // With the idle check, a dead idle connection is replaced before sending.
        let mut cfg = config(t, resp3);
        cfg.idle_check = Some(Duration::from_millis(1));
        let c = Session::open(cfg).unwrap();
        kill(t, client_id(&c));
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(cmd(&c, s(&["INCR", &k])).into_int().unwrap(), 2);
        assert_eq!(c.connects(), 2);
        cmd(&c, s(&["DEL", &k]));
    });
}

#[test]
fn authentication_and_acl() {
    for t in targets() {
        for resp3 in [false, true] {
            let mut cfg = config(&t, resp3);
            cfg.password = None;
            let e = Session::open(cfg).unwrap_err();
            assert_eq!(e.code(), "auth_failed", "{}: {e:?}", t.name);
            let mut cfg = config(&t, resp3);
            cfg.password = Some("wrong-test-password".into());
            let e = Session::open(cfg).unwrap_err();
            assert_eq!(e.code(), "auth_failed", "{}: {e:?}", t.name);
            assert!(!e.message().contains("wrong-test-password"));
            let mut cfg = config(&t, resp3);
            cfg.username = Some("app".into());
            cfg.password = Some(app_password());
            let app = Session::open(cfg.clone()).unwrap();
            assert_eq!(cmd(&app, s(&["SET", "app:okkama-redis-test", "1"])).into_status().unwrap(), "OK");
            let e = app.command(&s(&["SET", "other:key", "1"]), None).unwrap_err();
            assert!(matches!(&e, Error::Server { code, .. } if code == "NOPERM"), "{e:?}");
            let e = app.command(&s(&["FLUSHDB"]), None).unwrap_err();
            assert!(matches!(&e, Error::Server { code, .. } if code == "NOPERM"), "{e:?}");
            cmd(&app, s(&["DEL", "app:okkama-redis-test"]));
            cfg.password = Some("wrong-app-password".into());
            let e = Session::open(cfg).unwrap_err();
            assert_eq!(e.code(), "auth_failed");
            assert!(!e.message().contains("wrong-app-password"));
            assert!(!format!("{e:?}").contains("wrong-app-password"));
        }
    }
}

#[test]
fn tls_is_verified() {
    for t in targets() {
        for resp3 in [false, true] {
            let c = Session::open(tls_config(&t, resp3)).unwrap_or_else(|e| panic!("{}: {e}", t.name));
            assert_eq!(cmd(&c, s(&["PING"])).into_status().unwrap(), "PONG");
            // Mutual TLS with a client certificate is accepted too.
            let mut cfg = tls_config(&t, resp3);
            cfg.tls.as_mut().unwrap().client_cert_pem = Some(cert("client.pem"));
            cfg.tls.as_mut().unwrap().client_key_pem = Some(cert("client.key"));
            assert_eq!(cmd(&Session::open(cfg).unwrap(), s(&["PING"])).into_status().unwrap(), "PONG");
            // An unrelated CA, the system store, and a host name outside the certificate all fail.
            let mut cfg = tls_config(&t, resp3);
            cfg.tls = Some(TlsConfig { ca_pem: Some(cert("other-ca.pem")), ..TlsConfig::default() });
            let e = Session::open(cfg).unwrap_err();
            assert_eq!(e.code(), "tls_failed", "{e:?}");
            let mut cfg = tls_config(&t, resp3);
            cfg.tls = Some(TlsConfig::default());
            assert_eq!(Session::open(cfg).unwrap_err().code(), "tls_failed");
            let mut cfg = tls_config(&t, resp3);
            cfg.host = "127.0.0.1".into();
            let e = Session::open(cfg).unwrap_err();
            assert_eq!(e.code(), "tls_failed", "{e:?}");
            // TLS to the plain port fails without hanging past the connect timeout.
            let mut cfg = tls_config(&t, resp3);
            cfg.port = t.plain;
            cfg.connect_timeout = Duration::from_millis(500);
            let started = Instant::now();
            assert!(Session::open(cfg).is_err());
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }
}

#[test]
fn close_is_bounded_and_final() {
    each("close", |t, resp3, p| {
        let c = Arc::new(open(t, resp3));
        let l = format!("{p}empty");
        let worker = {
            let c = c.clone();
            let l = l.clone();
            std::thread::spawn(move || c.command(&s(&["BLPOP", &l, "0.5"]), Some(Duration::from_secs(3))))
        };
        std::thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        c.close();
        assert!(started.elapsed() < Duration::from_millis(50));
        // The command already running finishes normally (nil after its block).
        assert_eq!(worker.join().unwrap().unwrap().into_list().unwrap(), Vec::<Vec<u8>>::new());
        assert!(!c.is_connected());
        assert_eq!(c.command(&s(&["PING"]), None).unwrap_err(), Error::Closed);
        assert_eq!(c.pipeline(&[s(&["PING"])], false, None).unwrap_err(), Error::Closed);
        assert_eq!(c.watch(&[b"k".to_vec()]).unwrap_err(), Error::Closed);
    });
}

#[test]
fn concurrent_callers_share_one_session() {
    each("concurrent", |t, resp3, p| {
        let c = Arc::new(open(t, resp3));
        let k = format!("{p}n");
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let c = c.clone();
                let k = k.clone();
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        c.command(&s(&["INCR", &k]), None).unwrap().into_int().unwrap();
                    }
                })
            })
            .collect();
        for th in threads {
            th.join().unwrap();
        }
        assert_eq!(cmd(&c, s(&["GET", &k])).into_maybe_bytes().unwrap(), Some(b"400".to_vec()));
        assert_eq!(c.connects(), 1);
        cmd(&c, s(&["DEL", &k]));
    });
}

#[test]
fn database_selection_survives_reconnect() {
    each("db", |t, resp3, p| {
        let mut cfg = config(t, resp3);
        cfg.database = 3;
        cfg.idle_check = None;
        let c = Session::open(cfg).unwrap();
        let k = format!("{p}k");
        cmd(&c, s(&["SET", &k, "in-3"]));
        let zero = open(t, resp3);
        assert_eq!(cmd(&zero, s(&["EXISTS", &k])).into_int().unwrap(), 0);
        kill(t, client_id(&c));
        assert!(c.command(&s(&["PING"]), None).is_err());
        assert_eq!(cmd(&c, s(&["GET", &k])).into_maybe_bytes().unwrap(), Some(b"in-3".to_vec()));
        cmd(&c, s(&["DEL", &k]));
    });
}
