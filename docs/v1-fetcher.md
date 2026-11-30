# The release fetcher (`pitagames-net`) — a real download behind the seam

Status: implemented and verified on macOS against a test-only loopback HTTP
server. Ticket #47 (spec #46), and its consumers are retrofitted by ticket #50:
`platform::proton_update::apply`, `platform::nr::BackendPin::fetch_and_unpack`
and `mods::tierb::deploy` already take a `&dyn Fetcher`, and the CLI fetch paths
(`proton update --apply`, `nr --fetch`, `mods tierb`) now drive it with
`HttpFetcher` when no fixture is given. The GUI DLSSNR panel no longer asks for a
package directory — it fetches, verifies and unpacks the pinned package itself on
the shared terminal. No asset has been fetched from the real hosts yet — only the
`#[ignore]`d live smoke test runs against `api.github.com`.

## Why this slice exists

`mods::release::Fetcher` is the **one** network seam (`get(url) -> Result<Vec<u8>,
FetchError>`, sync, whole-body), but the only implementation in the tree was the
test fixture `MapFetcher`. A pinned release could be resolved, verified and
unpacked — but never downloaded. The launcher could plan a mod install and not
perform one.

`pitagames-net` is the production side: `HttpFetcher` implements the **unchanged**
trait, so nothing below it knows whether the bytes came from the network or a
fixture.

## Why blocking, and why `ureq`

The trait is synchronous, and `mods` and `platform` are deliberately
runtime-free. `pitagames-net` therefore uses **`ureq`** (blocking, rustls, no
async runtime) rather than `reqwest`: `reqwest`'s *blocking* client spawns an
internal tokio runtime thread, which would drag `tokio` into `mods`/`platform`'s
build graph and reintroduce the "call a blocking client inside a tokio worker"
hazard. The plan's `reqwest (rustls)` row is the app-side async client (`art`,
`metadata`); this download path is intentionally separate.

## What `HttpFetcher` guarantees

| Requirement | How |
|---|---|
| Send a `User-Agent` | `PitaGames/<version>`; GitHub and GitLab answer **403** without one |
| Follow redirects | Both hosts 302 to a CDN; budget of 10 hops |
| Timeout for big archives | A **30-minute** whole-operation budget (headers *and* body), plus a 30 s connect timeout |
| Refuse an oversized body | A configurable response-size cap (**2 GiB** by default); a body over it is a `FetchError`, so a bad server cannot exhaust memory |
| One error shape | Non-2xx, connect/TLS/timeout failures and the cap breach all become `FetchError { url, message }`; a non-2xx names the status (`HTTP 404 Not Found`) |

Configuration is `HttpFetcher::builder()` — `user_agent`, `timeout`,
`connect_timeout`, `max_bytes`, `max_redirects` — with `HttpFetcher::new()`
taking the defaults.

### Error mapping

| Cause | `message` |
|---|---|
| Non-2xx status | `HTTP <code> <reason>` (e.g. `HTTP 404 Not Found`) |
| Body over the cap (`ureq::Error::BodyExceedsLimit`) | `response exceeds the <cap>-byte cap` |
| Connect refused / DNS / TLS / timeout | the underlying reason, kept readable (`timeout: …`, `TLS error: …`, `connection refused …`) |

## Known limit (recorded, per spec #46)

The trait is **whole-body**: `get` returns a `Vec<u8>`, so peak memory is roughly
**twice** the asset — the client buffers the whole response, and the caller (a
verifier/unpacker) holds it again. The 2 GiB cap bounds the worst case. A
streaming, progress-reporting fetcher is **deferred**; it would need a new seam,
not a change to this one.

### `unpack_zip` drops the Unix file mode (an extracted script is not executable)

A second, separate limit lives in the unpacker, not the client:
`mods::release::unpack_zip` writes each zip entry's bytes but **never restores its
Unix mode**, so an extracted **script** arrives non-executable. Ticket #55 hit it
with upstream's `helixsr-setup.sh`, which the HelixSR plan runs as a bare program
resolved through `PATH`; the app adapter works around it by `chmod`-ing the script
`0o755` before the run (`app::helixsr_install::make_setup_executable`, see
[`docs/m3.5-helixsr.md`](m3.5-helixsr.md)). A script run through an explicit
interpreter (`bash install.sh`) is unaffected today, but the gap is general: it
affects **any** extracted script. The **better fix** is in `unpack_zip`: read
`zip`'s `ZipFile::unix_mode()` and set it with `std::fs::set_permissions` (falling
back to a sensible default) so every consumer gets a faithful tree; that is a
change to `crates/mods`, deliberately not made in this documentation-only pass.

## Testing

All behaviour is covered by a **test-only loopback server** built on
`std::net::TcpListener` (no new dependency): the size cap (over the cap refused,
exactly at the cap allowed), non-2xx → `FetchError` with the status named, the
redirect hop, the `User-Agent` header, and a connection failure. The live smoke
test against `api.github.com` is `#[ignore]`d, so CI stays hermetic.
