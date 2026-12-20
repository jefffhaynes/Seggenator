//! Checks that keep other web pages and other hosts away from the API socket and the file
//! upload.

use std::fmt;

use axum::http::HeaderMap;
use axum::http::header::{HOST, ORIGIN};

/// Hosts the server answers to, before the `:port`.
const LOOPBACK_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// A random token of 128 bits, as 32 hex digits.
pub(crate) fn random_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system's random source works");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Why a request was refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Host,
    Origin(String),
    Token,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Host => f.write_str("The Host header does not name this server."),
            Refusal::Origin(o) => write!(f, "Pages from {o} may not use this server's API."),
            Refusal::Token => {
                f.write_str("Missing or wrong token. Open the app with the URL the server printed.")
            }
        }
    }
}

#[derive(Debug)]
pub(crate) struct Guard {
    port: u16,
    token: String,
    extra_origins: Vec<String>,
}

impl Guard {
    pub(crate) fn new(port: u16, token: String, extra_origins: Vec<String>) -> Self {
        Guard {
            port,
            token,
            extra_origins,
        }
    }

    /// The request's `host:port` when it names this server on a loopback name.
    pub(crate) fn check_host(&self, headers: &HeaderMap) -> Option<String> {
        let host = headers.get(HOST)?.to_str().ok()?.to_ascii_lowercase();
        self.is_own_host(&host).then_some(host)
    }

    fn is_own_host(&self, host: &str) -> bool {
        LOOPBACK_HOSTS
            .iter()
            .any(|name| host == format!("{name}:{}", self.port))
    }

    /// Checks a request for the API socket or a file upload, with the token it carried.
    pub(crate) fn check_request(&self, headers: &HeaderMap, token: &str) -> Result<(), Refusal> {
        self.check_host(headers).ok_or(Refusal::Host)?;
        // Browsers always send Origin on a WebSocket handshake and on a POST. A request
        // without one comes from a program, which the token alone admits.
        if let Some(origin) = headers.get(ORIGIN) {
            let origin = origin.to_str().unwrap_or("").to_ascii_lowercase();
            let own = origin
                .strip_prefix("http://")
                .is_some_and(|host| self.is_own_host(host));
            let listed = self
                .extra_origins
                .iter()
                .any(|o| o.trim_end_matches('/').eq_ignore_ascii_case(&origin));
            if !own && !listed {
                return Err(Refusal::Origin(origin));
            }
        }
        if !constant_time_eq(token.as_bytes(), self.token.as_bytes()) {
            return Err(Refusal::Token);
        }
        Ok(())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(host: &str, origin: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(HOST, HeaderValue::from_str(host).unwrap());
        if let Some(o) = origin {
            h.insert(ORIGIN, HeaderValue::from_str(o).unwrap());
        }
        h
    }

    fn guard() -> Guard {
        Guard::new(4000, "secret".into(), vec!["http://localhost:5173".into()])
    }

    #[test]
    fn own_origin_and_token_pass() {
        let g = guard();
        for host in ["127.0.0.1:4000", "localhost:4000", "[::1]:4000"] {
            let origin = format!("http://{host}");
            assert_eq!(
                g.check_request(&headers(host, Some(&origin)), "secret"),
                Ok(())
            );
        }
        assert_eq!(
            g.check_request(
                &headers("127.0.0.1:4000", Some("http://localhost:5173")),
                "secret"
            ),
            Ok(())
        );
        assert_eq!(
            g.check_request(&headers("127.0.0.1:4000", None), "secret"),
            Ok(())
        );
    }

    #[test]
    fn foreign_pages_hosts_and_tokens_are_refused() {
        let g = guard();
        assert_eq!(
            g.check_request(
                &headers("127.0.0.1:4000", Some("https://evil.example")),
                "secret"
            ),
            Err(Refusal::Origin("https://evil.example".into()))
        );
        // DNS rebinding: the page's origin and Host both name the attacker's domain.
        assert_eq!(
            g.check_request(
                &headers("evil.example:4000", Some("http://evil.example:4000")),
                "secret"
            ),
            Err(Refusal::Host)
        );
        assert_eq!(
            g.check_request(&headers("127.0.0.1:4001", None), "secret"),
            Err(Refusal::Host)
        );
        assert_eq!(
            g.check_request(
                &headers("127.0.0.1:4000", Some("http://127.0.0.1:4000")),
                "guess"
            ),
            Err(Refusal::Token)
        );
    }

    #[test]
    fn tokens_are_random_and_long() {
        let a = random_token();
        assert_eq!(a.len(), 32);
        assert_ne!(a, random_token());
    }
}
