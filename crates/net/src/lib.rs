//! The production network client behind [`mods::release::Fetcher`].
//!
//! The seam is sync and whole-body, so this crate is deliberately **blocking**:
//! it pulls no async runtime, which keeps `mods` and `platform` runtime-free.
//!
//! [`mods::release::Fetcher`]: pitagames_mods::release::Fetcher

use std::time::Duration;

use pitagames_mods::release::{FetchError, Fetcher};

/// The `User-Agent` every request carries.
///
/// GitHub and GitLab answer **403** to a release API request with no user agent,
/// so this is not decoration: it is what makes the pinned-release fetch work.
pub const USER_AGENT: &str = concat!("PitaGames/", env!("CARGO_PKG_VERSION"));

/// The default response-size cap: 2 GiB.
///
/// Sized comfortably above the largest asset the launcher pins (a
/// multi-hundred-MB Proton build) and low enough to bound a whole-body read; a
/// caller may lower it with [`HttpFetcherBuilder::max_bytes`].
pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// The default overall timeout: 30 minutes.
///
/// A whole-body read of a multi-hundred-MB archive over a domestic link fits
/// comfortably; a stalled server still gives up in bounded time.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// The default connection-setup timeout: 30 seconds.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// The default redirect budget: 10 hops — the hosts' CDN hand-offs are one.
const DEFAULT_MAX_REDIRECTS: u32 = 10;

/// The production [`Fetcher`]: an HTTP client over rustls.
///
/// It sends a [`USER_AGENT`], follows redirects, refuses a body over its cap and
/// maps every failure into a [`FetchError`] naming the URL and the reason.
#[derive(Debug, Clone)]
pub struct HttpFetcher {
    agent: ureq::Agent,
    max_bytes: u64,
}

impl HttpFetcher {
    /// A fetcher with the default configuration.
    pub fn new() -> Self {
        Self::builder().build()
    }

    /// Start configuring a fetcher.
    pub fn builder() -> HttpFetcherBuilder {
        HttpFetcherBuilder::default()
    }

    /// The response-size cap in bytes.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }
}

impl Default for HttpFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher for HttpFetcher {
    fn get(&self, url: &str) -> Result<Vec<u8>, FetchError> {
        let mut response = self
            .agent
            .get(url)
            .call()
            .map_err(|error| FetchError::new(url, describe(&error)))?;
        response
            .body_mut()
            .with_config()
            .limit(self.max_bytes)
            .read_to_vec()
            .map_err(|error| FetchError::new(url, describe(&error)))
    }
}

/// Build a [`HttpFetcher`] with non-default settings.
#[derive(Debug, Clone)]
pub struct HttpFetcherBuilder {
    user_agent: String,
    timeout: Duration,
    connect_timeout: Duration,
    max_bytes: u64,
    max_redirects: u32,
}

impl Default for HttpFetcherBuilder {
    fn default() -> Self {
        Self {
            user_agent: USER_AGENT.to_string(),
            timeout: DEFAULT_TIMEOUT,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            max_bytes: DEFAULT_MAX_BYTES,
            max_redirects: DEFAULT_MAX_REDIRECTS,
        }
    }
}

impl HttpFetcherBuilder {
    /// Override the `User-Agent` header.
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// Override the timeout covering the whole request and its body.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override the connection-setup timeout.
    pub fn connect_timeout(mut self, connect_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self
    }

    /// Override the response-size cap, in bytes.
    pub fn max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Override how many redirects are followed.
    pub fn max_redirects(mut self, max_redirects: u32) -> Self {
        self.max_redirects = max_redirects;
        self
    }

    /// Build the fetcher.
    pub fn build(self) -> HttpFetcher {
        let agent = ureq::Agent::config_builder()
            .user_agent(self.user_agent)
            .timeout_global(Some(self.timeout))
            .timeout_connect(Some(self.connect_timeout))
            .max_redirects(self.max_redirects)
            .build()
            .new_agent();
        HttpFetcher {
            agent,
            max_bytes: self.max_bytes,
        }
    }
}

/// Human-readable reason for a [`ureq::Error`].
fn describe(error: &ureq::Error) -> String {
    match error {
        ureq::Error::StatusCode(code) => match ureq::http::StatusCode::from_u16(*code) {
            Ok(status) => match status.canonical_reason() {
                Some(reason) => format!("HTTP {code} {reason}"),
                None => format!("HTTP {code}"),
            },
            Err(_) => format!("HTTP {code}"),
        },
        ureq::Error::BodyExceedsLimit(limit) => {
            format!("response exceeds the {limit}-byte cap")
        }
        ureq::Error::ConnectionFailed => "connection failed".to_string(),
        ureq::Error::HostNotFound => "host not found".to_string(),
        ureq::Error::Timeout(_) => format!("timed out: {error}"),
        ureq::Error::Rustls(_) | ureq::Error::Tls(_) => format!("TLS error: {error}"),
        other => other.to_string(),
    }
}
