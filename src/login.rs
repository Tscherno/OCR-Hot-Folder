//! Login for the web page: one password, sessions in a cookie, a brake on guessing.
//! Sessions live in memory only; after a restart everybody logs in again.
use axum::http::{header, HeaderMap};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const COOKIE: &str = "hf_session";
/// Behind https. A name of its own: over http a browser may not replace a secure cookie.
const SECURE_COOKIE: &str = "__Host-hf_session";
/// Ends after a week without use, at the latest after 30 days.
const IDLE: Duration = Duration::from_secs(7 * 86_400);
const LONGEST: Duration = Duration::from_secs(30 * 86_400);
const MAX_SESSIONS: usize = 1000;
/// Wrong passwords per address before the first pause; the pause doubles up to 15 minutes.
const FREE_TRIES: u32 = 5;
const LONGEST_PAUSE: u64 = 900;

struct Session {
    since: Instant,
    used: Instant,
}

struct Tries {
    count: u32,
    /// Hashes of the wrong secrets so far, see `check`.
    wrong: Vec<[u8; 32]>,
    last: Instant,
    until: Instant,
}

pub struct Login {
    user: String,
    pass: String,
    /// By SHA-256 of the token in the cookie.
    sessions: Mutex<HashMap<[u8; 32], Session>>,
    tries: Mutex<HashMap<IpAddr, Tries>>,
}

/// Compare a secret without stopping at the first differing byte.
fn same_secret(given: &[u8], expected: &[u8]) -> bool {
    let mut diff = given.len() ^ expected.len();
    for (i, e) in expected.iter().enumerate() {
        diff |= (given.get(i).copied().unwrap_or(0) ^ e) as usize;
    }
    diff == 0
}

/// One counter per IPv4 address or IPv6 network.
fn origin(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v) => {
            let s = v.segments();
            IpAddr::from([s[0], s[1], s[2], s[3], 0, 0, 0, 0])
        }
        v4 => v4,
    }
}

fn key(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn tokens(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(name, _)| [COOKIE, SECURE_COOKIE].contains(name))
        .map(|(_, token)| token)
}

impl Login {
    pub fn new(user: String, pass: String) -> Login {
        Login { user, pass, sessions: Mutex::default(), tries: Mutex::default() }
    }

    /// Check a secret for this address. Err: seconds to wait, the secret was not looked at.
    fn check(&self, ip: IpAddr, given: &[u8], expected: &[u8], now: Instant) -> Result<bool, u64> {
        let mut tries = self.tries.lock().unwrap_or_else(|e| e.into_inner());
        let ip = origin(ip);
        if let Some(t) = tries.get(&ip) {
            if now < t.until {
                return Err((t.until - now).as_secs() + 1);
            }
        }
        if same_secret(given, expected) {
            return Ok(true);
        }
        if tries.len() >= 10_000 {
            tries.retain(|_, t| now.duration_since(t.last).as_secs() < LONGEST_PAUSE);
        }
        let t = tries.entry(ip).or_insert(Tries { count: 0, wrong: Vec::new(), last: now, until: now });
        // An hour without a wrong password starts anew.
        if now.duration_since(t.last).as_secs() > 3600 {
            t.count = 0;
            t.wrong.clear();
        }
        t.last = now;
        // The same wrong secret again is no guessing: an open page or a script that still sends
        // the old password every few seconds must not lock out everybody at this address.
        let hash: [u8; 32] = Sha256::digest(given).into();
        if t.wrong.contains(&hash) {
            return Ok(false);
        }
        if t.wrong.len() < 64 {
            t.wrong.push(hash);
        }
        t.count += 1;
        if t.count >= FREE_TRIES {
            t.until = now + Duration::from_secs((30u64 << (t.count - FREE_TRIES).min(5)).min(LONGEST_PAUSE));
        }
        Ok(false)
    }

    /// Right password: a new session token.
    pub fn log_in(&self, ip: IpAddr, password: &str) -> Result<Option<String>, u64> {
        self.log_in_at(ip, password, Instant::now())
    }

    fn log_in_at(&self, ip: IpAddr, password: &str, now: Instant) -> Result<Option<String>, u64> {
        if !self.check(ip, password.as_bytes(), self.pass.as_bytes(), now)? {
            return Ok(None);
        }
        // Only here: a script that logs in all the time must not reset the brake for others.
        self.tries.lock().unwrap_or_else(|e| e.into_inner()).remove(&origin(ip));
        let mut raw = [0u8; 32];
        if getrandom::fill(&mut raw).is_err() {
            return Ok(None);
        }
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|_, v| alive(v, now));
        if s.len() >= MAX_SESSIONS {
            if let Some(oldest) = s.iter().min_by_key(|(_, v)| v.used).map(|(k, _)| *k) {
                s.remove(&oldest);
            }
        }
        s.insert(key(&token), Session { since: now, used: now });
        Ok(Some(token))
    }

    pub fn log_out(&self, headers: &HeaderMap) {
        for t in tokens(headers) {
            self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&key(t));
        }
    }

    /// Logged in through the page.
    pub fn has_session(&self, headers: &HeaderMap) -> bool {
        self.session(headers, Instant::now())
    }

    /// For scripts: "Authorization: Basic".
    pub fn script_allowed(&self, ip: IpAddr, headers: &HeaderMap) -> bool {
        self.basic(ip, headers, Instant::now())
    }

    fn session(&self, headers: &HeaderMap, now: Instant) -> bool {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        tokens(headers).any(|t| match s.get_mut(&key(t)) {
            Some(v) if alive(v, now) => {
                v.used = now;
                true
            }
            _ => false,
        })
    }

    fn basic(&self, ip: IpAddr, headers: &HeaderMap, now: Instant) -> bool {
        use base64::Engine;
        headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Basic "))
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b.trim()).ok())
            .is_some_and(|b| self.check(ip, &b, format!("{}:{}", self.user, self.pass).as_bytes(), now) == Ok(true))
    }
}

fn alive(s: &Session, now: Instant) -> bool {
    now.duration_since(s.used) < IDLE && now.duration_since(s.since) < LONGEST
}

/// Set-Cookie value; an empty token deletes the cookie. Scripts of a page cannot read it.
pub fn cookie(token: &str, https: bool) -> String {
    let age = if token.is_empty() { 0 } else { LONGEST.as_secs() };
    let (name, secure) = if https { (SECURE_COOKIE, "; Secure") } else { (COOKIE, "") };
    format!("{name}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

/// The visitor's address. "X-Forwarded-For" counts only if the request comes from a proxy in
/// HF_TRUSTED_PROXIES; anybody else could write any address into it.
pub fn visitor(peer: IpAddr, headers: &HeaderMap, proxies: &[IpAddr]) -> IpAddr {
    let mut ip = peer.to_canonical();
    let chain: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).collect();
    for hop in chain.iter().rev() {
        if !proxies.contains(&ip) {
            break;
        }
        match hop.trim().parse::<IpAddr>() {
            Ok(next) => ip = next.to_canonical(),
            Err(_) => break,
        }
    }
    ip
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 7));

    fn with(name: header::HeaderName, v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(name, v.parse().unwrap());
        h
    }

    #[test]
    fn sessions_start_expire_and_end() {
        let l = Login::new("admin".into(), "geheim".into());
        let now = Instant::now();
        assert_eq!(l.log_in_at(IP, "falsch", now), Ok(None));
        assert_eq!(l.log_in_at(IP, "", now), Ok(None));
        let t = l.log_in_at(IP, "geheim", now).unwrap().unwrap();
        assert_eq!(t.len(), 64);
        let h = with(header::COOKIE, &format!("a=b; hf_session={t}"));
        assert!(l.session(&h, now));
        assert!(!l.session(&with(header::COOKIE, "hf_session=abc"), now));
        assert!(!l.session(&HeaderMap::new(), now));
        // Kept alive by use, but not beyond 30 days; unused it ends after a week.
        let day = Duration::from_secs(86_400);
        for d in 1..=5 {
            assert!(l.session(&h, now + day * 6 * d - day * d.min(1)));
        }
        assert!(!l.session(&h, now + day * 31));
        let t = l.log_in_at(IP, "geheim", now).unwrap().unwrap();
        let h = with(header::COOKIE, &format!("hf_session={t}"));
        assert!(!l.session(&h, now + day * 8));
        let t = l.log_in_at(IP, "geheim", now).unwrap().unwrap();
        let h = with(header::COOKIE, &format!("hf_session={t}"));
        l.log_out(&h);
        assert!(!l.session(&h, now));
    }

    #[test]
    fn guessing_is_slowed_down() {
        let l = Login::new("admin".into(), "geheim".into());
        let now = Instant::now();
        for i in 0..FREE_TRIES {
            assert_eq!(l.log_in_at(IP, &format!("x{i}"), now), Ok(None));
        }
        assert!(l.log_in_at(IP, "geheim", now).is_err());
        // The way for scripts is braked by the same counter; other addresses are not.
        let basic = with(header::AUTHORIZATION, "Basic YWRtaW46Z2VoZWlt");
        assert!(!l.basic(IP, &basic, now));
        assert!(l.basic("10.0.0.8".parse().unwrap(), &basic, now));
        let later = now + Duration::from_secs(31);
        assert_eq!(l.log_in_at(IP, "x", later), Ok(None));
        assert!(l.log_in_at(IP, "geheim", later + Duration::from_secs(31)).is_err(), "the pause doubles");
        assert!(l.log_in_at(IP, "geheim", later + Duration::from_secs(62)).unwrap().is_some());
        assert!(l.basic(IP, &basic, later + Duration::from_secs(62)));
    }

    #[test]
    fn an_old_password_sent_again_and_again_locks_nobody_out() {
        let l = Login::new("admin".into(), "geheim".into());
        let now = Instant::now();
        let old = with(header::AUTHORIZATION, "Basic YWRtaW46YWx0");
        for s in 0..4000 {
            assert!(!l.basic(IP, &old, now + Duration::from_secs(2 * s)));
        }
        let now = now + Duration::from_secs(8000);
        assert_eq!(l.log_in_at(IP, "vertippt", now), Ok(None));
        assert!(!l.basic(IP, &old, now));
        assert!(l.log_in_at(IP, "geheim", now).unwrap().is_some());
        // Different guesses still count, also with the old password in between.
        for i in 0..FREE_TRIES {
            let _ = l.log_in_at(IP, &format!("y{i}"), now);
            l.basic(IP, &old, now);
        }
        assert!(l.log_in_at(IP, "geheim", now).is_err());
    }

    #[test]
    fn visitors_behind_a_proxy() {
        let proxy: IpAddr = "172.18.0.1".parse().unwrap();
        let h = with("x-forwarded-for".parse().unwrap(), "1.1.1.1, 9.9.9.9");
        let nine: IpAddr = "9.9.9.9".parse().unwrap();
        assert_eq!(visitor(proxy, &h, &[proxy]), nine, "only the entry written by the proxy counts");
        assert_eq!(visitor(proxy, &h, &[]), proxy);
        assert_eq!(visitor(IP, &h, &[proxy]), IP);
        assert_eq!(visitor(proxy, &HeaderMap::new(), &[proxy]), proxy);
        assert_eq!(visitor("::ffff:172.18.0.1".parse().unwrap(), &h, &[proxy]), nine);
    }

    #[test]
    fn https_and_http_side_by_side() {
        let l = Login::new("admin".into(), "geheim".into());
        let t = l.log_in(IP, "geheim").unwrap().unwrap();
        assert!(cookie(&t, true).starts_with("__Host-hf_session=") && cookie(&t, true).ends_with("; Secure"));
        let h = with(header::COOKIE, &format!("__Host-hf_session=alt; hf_session={t}"));
        assert!(l.has_session(&h));
        l.log_out(&h);
        assert!(!l.has_session(&h));
    }

    #[test]
    fn basic_login_for_scripts() {
        let l = Login::new("admin".into(), "geheim".into());
        let now = Instant::now();
        for (h, ok) in [("Basic YWRtaW46Z2VoZWlt", true), ("Basic YWRtaW46Z2VoZWkt", false), ("Basic !", false), ("Bearer x", false)] {
            assert_eq!(l.basic(IP, &with(header::AUTHORIZATION, h), now), ok, "{h}");
        }
    }
}
