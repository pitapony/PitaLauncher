//! Integration tests for [`pitagames_net::HttpFetcher`].
//!
//! Every test drives a **test-only loopback HTTP server** built on
//! `std::net::TcpListener` — no network, no new dependency. The live smoke test
//! at the bottom is `#[ignore]`d so CI stays hermetic.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use pitagames_mods::release::Fetcher;
use pitagames_net::{HttpFetcher, USER_AGENT};

// -- the loopback server ----------------------------------------------------

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// One canned response.
struct Response {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Response {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn status(code: u16) -> Self {
        Self {
            status: code,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    fn redirect(to: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".to_string(), to.to_string())],
            body: Vec::new(),
        }
    }
}

type Handler = Arc<dyn Fn(&Request) -> Response + Send + Sync + 'static>;

/// A single-threaded-accept, thread-per-connection loopback server.
struct Server {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    fn start(handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_thread = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let handler = Arc::clone(&handler);
                let seen = Arc::clone(&seen_thread);
                thread::spawn(move || serve_one(stream, &handler, &seen));
            }
        });
        Self { addr, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn requests(&self) -> Vec<Request> {
        self.seen.lock().unwrap().clone()
    }
}

fn serve_one(mut stream: TcpStream, handler: &Handler, seen: &Mutex<Vec<Request>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap() == 0 {
        return;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let request = Request {
        method,
        path,
        headers,
    };
    let response = handler(&request);
    seen.lock().unwrap().push(request);

    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason(response.status),
        response.body.len()
    );
    for (key, value) in &response.headers {
        head.push_str(&format!("{key}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        302 => "Found",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

// -- tests ------------------------------------------------------------------

#[test]
fn fetches_a_body() {
    let server = Server::start(Arc::new(|_: &Request| Response::ok("hello")));
    let body = HttpFetcher::new().get(&server.url("/file")).unwrap();
    assert_eq!(body, b"hello");
}

#[test]
fn sends_a_user_agent() {
    let server = Server::start(Arc::new(|_: &Request| Response::ok("ok")));
    HttpFetcher::new().get(&server.url("/")).unwrap();
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].header("user-agent"), Some(USER_AGENT));
}

#[test]
fn a_body_over_the_cap_is_refused() {
    let server = Server::start(Arc::new(|_: &Request| Response::ok(vec![b'x'; 100])));
    let fetcher = HttpFetcher::builder().max_bytes(16).build();
    let url = server.url("/big");

    let error = fetcher.get(&url).unwrap_err();

    assert_eq!(error.url, url);
    assert!(
        error.message.contains("16"),
        "the cap must be named: {}",
        error.message
    );
    assert!(
        error.message.to_lowercase().contains("cap"),
        "the message must say it hit the cap: {}",
        error.message
    );
}

#[test]
fn a_body_exactly_at_the_cap_is_allowed() {
    let server = Server::start(Arc::new(|_: &Request| Response::ok(vec![b'x'; 16])));
    let fetcher = HttpFetcher::builder().max_bytes(16).build();
    let body = fetcher.get(&server.url("/exact")).unwrap();
    assert_eq!(body.len(), 16);
}

#[test]
fn a_non_2xx_status_is_refused_with_the_status_named() {
    let server = Server::start(Arc::new(|_: &Request| Response::status(404)));
    let url = server.url("/missing");

    let error = HttpFetcher::new().get(&url).unwrap_err();

    assert_eq!(error.url, url);
    assert!(
        error.message.contains("404"),
        "the status code must be named: {}",
        error.message
    );
    assert!(
        error.message.contains("Not Found"),
        "the status reason should be named: {}",
        error.message
    );
}

#[test]
fn a_500_is_refused_too() {
    let server = Server::start(Arc::new(|_: &Request| Response::status(500)));
    let error = HttpFetcher::new().get(&server.url("/boom")).unwrap_err();
    assert!(error.message.contains("500"), "{}", error.message);
}

#[test]
fn follows_a_redirect() {
    let server = Server::start(Arc::new(|request: &Request| match request.path.as_str() {
        "/from" => Response::redirect("/to"),
        "/to" => Response::ok("arrived"),
        _ => Response::status(404),
    }));

    let body = HttpFetcher::new().get(&server.url("/from")).unwrap();

    assert_eq!(body, b"arrived");
    let paths: Vec<String> = server
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    assert_eq!(paths, ["/from", "/to"], "the client must follow the hop");
}

#[test]
fn a_connection_failure_is_a_fetch_error() {
    // Bind then drop, so the address is almost certainly refused.
    let addr = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let url = format!("http://{addr}/gone");

    let error = HttpFetcher::new().get(&url).unwrap_err();

    assert_eq!(error.url, url);
    assert!(!error.message.is_empty());
}

#[test]
#[ignore = "live network; run with `--ignored`"]
fn live_fetch_github_release_api() {
    // GitHub answers 403 to a release API request with no User-Agent; a JSON
    // body proves the UA and the redirect/TLS path both work against the host.
    let url = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases/latest";
    let body = HttpFetcher::new().get(url).unwrap();
    assert!(
        body.starts_with(b"{"),
        "a GitHub release response is a JSON object"
    );
}
