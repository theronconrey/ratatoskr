//! Limits on what one account, connection or address can make the server do,
//! and the checking of passwords, which happens here and not on the hub's
//! thread.
//!
//! Every limit is a rate: so many at once, and then one more each time the
//! share of the period that one takes has passed. Nothing here is written
//! down, so a restart forgets it. What each limit is for, and what it costs,
//! is in `docs/operations/limits.md`.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, RandomState};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use tokio::sync::Semaphore;
use toskr_store::PasswordCheck;

/// The limits, as whoever runs the server sets them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// How many sign-ins may fail from one address in each window.
    pub sign_ins_per_address: u32,
    /// How many sign-ins may fail for one account in each window, from all
    /// addresses together, other than those its owner has signed in from.
    pub sign_ins_per_account: u32,
    /// The window the failed sign-ins are counted in.
    pub sign_in_window: Duration,
    /// How many requests one connection may make a minute. All of an
    /// account's connections together may make [`ACCOUNT_SHARE`] times as
    /// many.
    pub requests_per_minute: u32,
    /// How many updates and presences one connection may send a minute, and
    /// again [`ACCOUNT_SHARE`] times as many for all of an account's. An
    /// update counts once for every [`UPDATE_UNIT`] bytes or part of them.
    pub updates_per_minute: u32,
    /// How many connections one address may have at a time.
    pub connections_per_address: u32,
    /// How long a connection may stay without being signed in.
    pub sign_in_time: Duration,
    /// The reverse proxy in front of the server, which is believed when it
    /// says, in `X-Forwarded-For`, which address a connection is from.
    pub trusted_proxy: Option<IpAddr>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            sign_ins_per_address: 10,
            sign_ins_per_account: 50,
            sign_in_window: Duration::from_secs(15 * 60),
            requests_per_minute: 300,
            updates_per_minute: 1200,
            connections_per_address: 200,
            sign_in_time: Duration::from_secs(30),
            trusted_proxy: None,
        }
    }
}

/// How many times what one connection may ask for and send an account may
/// over all its connections.
pub const ACCOUNT_SHARE: u32 = 4;

/// The bytes of an update that count as one update.
pub const UPDATE_UNIT: usize = 4096;

/// The time spent on the waves' one thread that counts as one more request.
/// At the default of 300 requests a minute for a connection, and four times
/// that for an account, no account can have more than two fifths of it.
const REQUEST_TIME: Duration = Duration::from_millis(20);

/// The longest to sleep before looking at the clock again. The tests move
/// theirs.
const LOOK_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 60_000 });

/// How long an address an account has signed in from is remembered as its
/// owner's.
const KNOWN_FOR: Duration = Duration::from_secs(30 * 24 * 3600);

/// The most keys one limit keeps count of.
const MAX_KEYS: usize = 20_000;

/// So many at once, and one more each `interval`.
#[derive(Debug, Clone, Copy)]
struct Rate {
    interval: Duration,
    span: Duration,
}

impl Rate {
    fn new(count: u32, per: Duration) -> Self {
        let count = count.max(1);
        let interval = (per / count).max(Duration::from_nanos(1));
        Self {
            interval,
            span: interval * count,
        }
    }
}

/// What has been used of one rate, as the moment at which all of it will be
/// free again.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Used {
    until: Instant,
}

impl Used {
    /// How long until one more is allowed, if it is not allowed now.
    fn wait(self, rate: Rate, now: Instant) -> Option<Duration> {
        let after = self.until.saturating_duration_since(now) + rate.interval;
        after.checked_sub(rate.span).filter(|wait| !wait.is_zero())
    }

    /// Uses one, or says how long until one is allowed.
    fn take(&mut self, rate: Rate, now: Instant) -> Result<(), Duration> {
        match self.wait(rate, now) {
            Some(wait) => Err(wait),
            None => {
                self.until = self.until.max(now) + rate.interval;
                Ok(())
            }
        }
    }

    /// Uses `count` whether or not they are free, and says how long to wait
    /// before acting on it: until one would have been allowed. What is
    /// booked next waits behind it, so no more than the rate is acted on.
    fn book(&mut self, rate: Rate, now: Instant, count: u32) -> Duration {
        let wait = self.wait(rate, now).unwrap_or_default();
        self.until = self.until.max(now) + rate.interval * count;
        wait
    }
}

/// One rate, counted for each of many keys. Only a hash of a key is kept, so
/// that a long one costs no more than a short one.
struct Counted {
    rate: Rate,
    hasher: RandomState,
    used: Mutex<HashMap<u64, Used>>,
}

impl Counted {
    fn new(count: u32, per: Duration) -> Self {
        Self {
            rate: Rate::new(count, per),
            hasher: RandomState::new(),
            used: Mutex::new(HashMap::new()),
        }
    }

    fn wait(&self, key: impl Hash, now: Instant) -> Option<Duration> {
        let used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.get(&self.hasher.hash_one(key))
            .and_then(|used| used.wait(self.rate, now))
    }

    fn take(&self, key: impl Hash, now: Instant) -> Result<(), Duration> {
        self.with(key, now, |used| used.take(self.rate, now))
    }

    fn book(&self, key: impl Hash, now: Instant, count: u32) -> Duration {
        self.with(key, now, |used| used.book(self.rate, now, count))
    }

    fn with<T>(&self, key: impl Hash, now: Instant, act: impl FnOnce(&mut Used) -> T) -> T {
        let key = self.hasher.hash_one(key);
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if used.len() >= MAX_KEYS && !used.contains_key(&key) {
            make_room(&mut used, now);
        }
        act(used.entry(key).or_insert(Used { until: now }))
    }

    /// Gives back one that was taken.
    fn give_back(&self, key: impl Hash) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(used) = used.get_mut(&self.hasher.hash_one(key))
            && let Some(before) = used.until.checked_sub(self.rate.interval)
        {
            used.until = before;
        }
    }
}

/// Forgets the keys that have nothing in use, and if that is not enough the
/// half that has the least: whoever is near a limit stays near it.
fn make_room(used: &mut HashMap<u64, Used>, now: Instant) {
    used.retain(|_, used| used.until > now);
    if used.len() >= MAX_KEYS {
        let mut ends: Vec<Instant> = used.values().map(|used| used.until).collect();
        let middle = ends.len() / 2;
        let (_, middle, _) = ends.select_nth_unstable(middle);
        let middle = *middle;
        used.retain(|_, used| used.until > middle);
    }
}

/// Tells the time. The tests have one they can move.
type Clock = Box<dyn Fn() -> Instant + Send + Sync>;

/// Checks a password. The tests have one that waits to be let go.
type Checker = Arc<dyn Fn(&PasswordCheck, &str) -> bool + Send + Sync>;

/// Keeps count for all of a server's connections.
pub(crate) struct Guard {
    trusted_proxy: Option<IpAddr>,
    failed_by_address: Counted,
    failed_by_account: Counted,
    /// The addresses each account has signed in from: one that is used up
    /// is one that is known.
    known: Counted,
    per_connection: Rate,
    per_account: Counted,
    pub(crate) request_time: Duration,
    updates_per_connection: Rate,
    updates_per_account: Counted,
    connections_per_address: u32,
    connections: Mutex<HashMap<IpAddr, u32>>,
    pub(crate) sign_in_time: Duration,
    /// One for each password that may be checked at the same time.
    pub(crate) checks: Semaphore,
    pub(crate) checker: Checker,
    pub(crate) clock: Clock,
}

/// One attempt to sign in, which counts as failed until it succeeds.
pub(crate) struct Attempt {
    account: String,
    from: IpAddr,
    /// Whether it was counted against the account.
    counted: bool,
}

impl Guard {
    pub(crate) fn new(limits: &Limits) -> Self {
        let minute = Duration::from_secs(60);
        // Checking passwords leaves a processor for the waves, where there
        // is more than one.
        let processors = std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            trusted_proxy: limits.trusted_proxy.map(|ip| ip.to_canonical()),
            failed_by_address: Counted::new(limits.sign_ins_per_address, limits.sign_in_window),
            failed_by_account: Counted::new(limits.sign_ins_per_account, limits.sign_in_window),
            known: Counted::new(1, KNOWN_FOR),
            per_connection: Rate::new(limits.requests_per_minute, minute),
            per_account: Counted::new(
                limits.requests_per_minute.saturating_mul(ACCOUNT_SHARE),
                minute,
            ),
            request_time: REQUEST_TIME,
            updates_per_connection: Rate::new(limits.updates_per_minute, minute),
            updates_per_account: Counted::new(
                limits.updates_per_minute.saturating_mul(ACCOUNT_SHARE),
                minute,
            ),
            connections_per_address: limits.connections_per_address,
            connections: Mutex::new(HashMap::new()),
            sign_in_time: limits.sign_in_time,
            checks: Semaphore::new(processors.saturating_sub(1).max(1)),
            checker: Arc::new(|check, password| check.verify(password).unwrap_or(false)),
            clock: Box::new(Instant::now),
        }
    }

    /// The address a connection is counted under: the one it comes from, or
    /// if that is the trusted proxy, the one the proxy says it is for.
    pub(crate) fn address(&self, peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
        let peer = peer.ip().to_canonical();
        if self.trusted_proxy != Some(peer) {
            return network(peer);
        }
        // A proxy adds the address it was reached from at the end. What
        // stands before that is only what the client said.
        let named = headers
            .get_all("x-forwarded-for")
            .iter()
            .next_back()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit(',').next())
            .and_then(|last| last.trim().parse::<IpAddr>().ok());
        network(named.map_or(peer, |ip| ip.to_canonical()))
    }

    /// What a new connection has used of a rate: nothing.
    pub(crate) fn new_connection(&self) -> Used {
        Used {
            until: (self.clock)(),
        }
    }

    /// Counts a request by `account` on a connection, or says how long
    /// until one is allowed.
    pub(crate) fn request(&self, connection: &mut Used, account: &str) -> Result<(), Duration> {
        let now = (self.clock)();
        connection.take(self.per_connection, now)?;
        self.per_account.take(account, now)
    }

    /// Counts what a request turned out to cost, so that a few that are slow
    /// to answer use up as much as many that are not.
    pub(crate) fn spent(&self, account: &str, time: Duration) {
        let more = time.as_nanos() / self.request_time.as_nanos().max(1);
        if more > 0 {
            let more = u32::try_from(more).unwrap_or(u32::MAX);
            self.per_account.book(account, (self.clock)(), more);
        }
    }

    /// Counts an update of `bytes` bytes from `account` on a connection,
    /// and says when to take it. Updates are never refused: a client would
    /// have to keep and send again what was, so it is slowed down instead.
    pub(crate) fn update(&self, connection: &mut Used, account: &str, bytes: usize) -> Instant {
        let now = (self.clock)();
        let count = u32::try_from(bytes.div_ceil(UPDATE_UNIT).max(1)).unwrap_or(u32::MAX);
        let wait = connection.book(self.updates_per_connection, now, count);
        now + wait.max(self.updates_per_account.book(account, now, count))
    }

    /// Counts a presence with the updates, if there is room for it.
    pub(crate) fn presence(&self, connection: &mut Used, account: &str) -> bool {
        let now = (self.clock)();
        connection.take(self.updates_per_connection, now).is_ok()
            && self.updates_per_account.take(account, now).is_ok()
    }

    /// A place for one more connection from an address, unless it has as
    /// many as it may.
    pub(crate) fn connect(self: &Arc<Self>, from: IpAddr) -> Option<Place> {
        let mut held = self.held();
        let count = held.entry(from).or_insert(0);
        if *count >= self.connections_per_address {
            return None;
        }
        *count += 1;
        Some(Place {
            guard: Arc::clone(self),
            from,
        })
    }

    fn held(&self) -> MutexGuard<'_, HashMap<IpAddr, u32>> {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until a moment has come, by the guard's clock.
    pub(crate) async fn until(&self, moment: Instant) {
        loop {
            let left = moment.saturating_duration_since((self.clock)());
            if left.is_zero() {
                return;
            }
            tokio::time::sleep(left.min(LOOK_AGAIN)).await;
        }
    }

    /// Waits for a turn to check a password.
    pub(crate) async fn turn(&self) -> Option<tokio::sync::SemaphorePermit<'_>> {
        self.checks.acquire().await.ok()
    }

    /// How long until an attempt to sign in is allowed, if none is now.
    /// Nothing is counted: this is asked before waiting for a turn, so that
    /// what is sure to be refused does not wait.
    pub(crate) fn no_attempt(&self, from: IpAddr, address: &str) -> Option<Duration> {
        let now = (self.clock)();
        let account = account_key(address);
        // Signing in counts as a request once it has succeeded; an account
        // that has made too many does not have its password checked.
        self.per_account
            .wait(account.as_str(), now)
            .or_else(|| self.failed_by_address.wait(from, now))
            .or_else(|| {
                self.failed_by_account
                    .wait(account.as_str(), now)
                    .filter(|_| !self.is_known(&account, from, now))
            })
    }

    /// Whether an account's owner has signed in from an address. From
    /// there, it is held only to the address's own limit: failures
    /// elsewhere do not shut them out.
    fn is_known(&self, account: &String, from: IpAddr, now: Instant) -> bool {
        self.known.wait((account, from), now).is_some()
    }

    /// Counts an attempt to sign in as failed, before it is known whether it
    /// will be, so that many made at once cannot all slip in under the
    /// limit. Says how long until one is allowed, if it is not.
    ///
    /// An address that is not an account's is counted like any other, so
    /// that being refused does not tell which accounts exist.
    pub(crate) fn attempt(&self, from: IpAddr, address: &str) -> Result<Attempt, Duration> {
        let now = (self.clock)();
        let account = account_key(address);
        if let Some(wait) = self.per_account.wait(account.as_str(), now) {
            return Err(wait);
        }
        self.failed_by_address.take(from, now)?;
        let counted = !self.is_known(&account, from, now);
        if counted && let Err(wait) = self.failed_by_account.take(account.as_str(), now) {
            self.failed_by_address.give_back(from);
            return Err(wait);
        }
        Ok(Attempt {
            account,
            from,
            counted,
        })
    }

    /// Records that an attempt came to nothing through no fault of whoever
    /// made it: it is not counted as a failure, nor as having signed in.
    pub(crate) fn not_made(&self, attempt: &Attempt) {
        self.failed_by_address.give_back(attempt.from);
        if attempt.counted {
            self.failed_by_account.give_back(attempt.account.as_str());
        }
    }

    /// Records that an attempt did not fail after all.
    pub(crate) fn succeeded(&self, attempt: &Attempt) {
        let now = (self.clock)();
        self.not_made(attempt);
        let _ = self.known.take((&attempt.account, attempt.from), now);
        let _ = self.per_account.take(attempt.account.as_str(), now);
    }
}

/// One of the connections an address may have, for as long as this is kept.
/// It goes with whatever serves the connection, so that however that ends,
/// the place is free again.
pub(crate) struct Place {
    guard: Arc<Guard>,
    from: IpAddr,
}

impl Place {
    /// The address it is counted for.
    pub(crate) fn from(&self) -> IpAddr {
        self.from
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self.guard.held();
        if let Some(count) = held.get_mut(&self.from) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.from);
            }
        }
    }
}

/// An account's address as the store compares them.
fn account_key(address: &str) -> String {
    address.trim().to_lowercase()
}

/// What an address is counted as: itself, or for IPv6 the /64 it is in,
/// which is the least that one customer is given.
fn network(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(ip) => Ipv6Addr::from_bits(ip.to_bits() & !u128::from(u64::MAX)).into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rate_allows_its_count_at_once_and_then_one_at_a_time() {
        let rate = Rate::new(3, Duration::from_secs(60));
        let start = Instant::now();
        let mut used = Used { until: start };
        for _ in 0..3 {
            assert_eq!(used.take(rate, start), Ok(()));
        }
        let second = Duration::from_secs(1);
        assert_eq!(used.take(rate, start), Err(20 * second));
        // Being refused uses nothing.
        assert_eq!(used.take(rate, start + 19 * second), Err(second));
        assert_eq!(used.take(rate, start + 20 * second), Ok(()));
        assert_eq!(used.take(rate, start + 20 * second), Err(20 * second));
        // However long it is left, no more than the count is saved up.
        let later = start + 1000 * second;
        for _ in 0..3 {
            assert_eq!(used.take(rate, later), Ok(()));
        }
        assert!(used.take(rate, later).is_err());
    }

    #[test]
    fn many_keys_are_forgotten_before_the_one_at_its_limit() {
        let counted = Counted::new(5, Duration::from_secs(60));
        let now = Instant::now();
        while counted.take("guessed at", now).is_ok() {}
        for key in 0..2 * MAX_KEYS {
            counted.take(key, now).unwrap();
        }
        assert!(counted.used.lock().unwrap().len() <= MAX_KEYS);
        assert!(counted.take("guessed at", now).is_err());
    }

    #[tokio::test]
    async fn a_place_is_free_again_when_its_task_is_dropped() {
        let guard = Arc::new(Guard::new(&Limits {
            connections_per_address: 1,
            ..Limits::default()
        }));
        let from = IpAddr::from([192, 0, 2, 1]);
        let place = guard.connect(from).unwrap();
        assert!(guard.connect(from).is_none());
        let task = tokio::spawn(async move {
            let _place = place;
            std::future::pending::<()>().await;
        });
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(guard.connect(from).is_some());
        // Nothing is kept for an address that has no connection.
        assert!(guard.held().is_empty());
    }

    #[test]
    fn only_the_trusted_proxy_is_believed_about_an_address() {
        let guard = |proxy: Option<&str>| {
            Guard::new(&Limits {
                trusted_proxy: proxy.map(|ip| ip.parse().unwrap()),
                ..Limits::default()
            })
        };
        let seen = |guard: &Guard, peer: &str, forwarded: &[&str]| {
            let mut headers = HeaderMap::new();
            for value in forwarded {
                headers.append("x-forwarded-for", value.parse().unwrap());
            }
            guard
                .address(SocketAddr::new(peer.parse().unwrap(), 4000), &headers)
                .to_string()
        };
        let said = ["203.0.113.9"];
        assert_eq!(seen(&guard(None), "127.0.0.1", &said), "127.0.0.1");
        let proxied = guard(Some("127.0.0.1"));
        assert_eq!(seen(&proxied, "198.51.100.7", &said), "198.51.100.7");
        assert_eq!(seen(&proxied, "127.0.0.1", &said), "203.0.113.9");
        // The same proxy, seen by a server that listens on IPv6.
        assert_eq!(seen(&proxied, "::ffff:127.0.0.1", &said), "203.0.113.9");
        // Only what the proxy itself added counts, not what the client sent.
        assert_eq!(
            seen(&proxied, "127.0.0.1", &["192.0.2.1, 203.0.113.9"]),
            "203.0.113.9"
        );
        assert_eq!(
            seen(&proxied, "127.0.0.1", &["192.0.2.1", "203.0.113.9"]),
            "203.0.113.9"
        );
        for unusable in [&[][..], &["nonsense"][..]] {
            assert_eq!(seen(&proxied, "127.0.0.1", unusable), "127.0.0.1");
        }
        // Every address of one IPv6 network counts as one.
        assert_eq!(
            seen(&proxied, "2001:db8:1:2:3:4:5:6", &[]),
            seen(&proxied, "2001:db8:1:2::9", &[])
        );
        assert_ne!(
            seen(&proxied, "2001:db8:1:2::9", &[]),
            seen(&proxied, "2001:db8:1:3::9", &[])
        );
    }
}
