# Changelog

All notable changes to musid-dli are documented here. Versions follow the crate's Cargo.toml.

## 0.2.2 (2026-12-07)

Fix round from a second-model review, two judge rounds (2026-12-05), then the dependency line that review cleared (2026-12-05) and the two gates it broke (2026-12-07). No public item is removed and no signature changes; hosts that relied on a behaviour listed under **Changed behaviour** should read that section. This is the first release after 0.2.1 that carries the fixes, so it is what a `cargo add musid-dli` picks up.

### Added

- Transport: `ReqwestTransport` is public, `Transport` is implemented for `Arc<dyn Transport>` and `Box<dyn Transport>`, `Http::from_profile_with_max_body` sets a response-body cap per client, `transport::DEFAULT_MAX_RESPONSE_BYTES` names the default (16 MiB), and `TransportError::into_error(provider, label)` maps a failure to its typed class. Every provider's `with_transport` / `with_transports` constructor is public; they were compiled for tests only.
- LX JS engine: `NodeJsEngine::spawn_with_source(node, user_source, data_dir)` starts the shipped wrapper on one user script, `NodeJsEngine::set_timeout` sets how long one answer is waited for, `lx_js_engine::DEFAULT_TIMEOUT` is 15 s.
- The README quick start compiles under `source-netease` and runs as a doctest; the crate page carries the README under that feature.
- `Cargo.toml`: `[package.metadata.docs.rs] all-features = true`, so the next published build documents every feature-gated module; categories `api-bindings`, `asynchronous`, `network-programming` next to `multimedia::audio`; `.100x` and `verify` are excluded from the package.
- `Cargo.lock`: `url` 2.5.9 (RUSTSEC-2026-0592, stack overflow in `Url::origin()` on nested `blob:` URLs; the crate is reached only through non-default features).

### Dependencies

- RustCrypto on the 0.11 line (2026-12-05): `aes` 0.8 to 0.9, `md-5` 0.10 to 0.11, `sha1` 0.10 to 0.11, `sha2` 0.10 to 0.11, and `base64` 0.22 to 0.23. No public item changes: every digest was already returned as a hex string. A hash output no longer implements `LowerHex`, so the hex comes from `hex::encode` where the face pulls `hex` and from the new private `digest_hex` elsewhere; no feature gains a dependency. The all-features lock drops `aes 0.8.4`, `cipher 0.4.4`, `inout 0.1.4`, `md-5 0.10.6` and `sha2 0.10.9` (358 to 355 packages). `aes 0.9` declares MSRV 1.89, then equal to this crate's `rust-version` (the floor moved to 1.91 with `notify` 9.0 the same day; see the next bullet). Under `--all-features` a `base64 0.22.1` stays for reqwest 0.12 and ncm2mp3-core 0.3.2, and a `sha1 0.10.7` for rustypipe 0.11.4.
- `notify` 8.2 to 9.0 (2026-12-05) and, with it, this crate's `rust-version` from 1.89 to 1.91. notify 9.0.0 and its `notify-types` 2.3.1 declare MSRV 1.91, and that is the highest floor anywhere in the locked tree (measured with `cargo metadata --locked --all-features`: 365 packages, the next is `uuid 1.29.3` at 1.89.0). The watcher moved rather than staying on 8.2.2 because voicefox already pins `notify = "9.0"`, so a host that enables `local-watch` beside its own watcher now carries one notify instead of two. 9.0 also drops the `crossbeam-channel`/`flume` features (its internal channel is `std::sync::mpsc` unconditionally) and pulls `xxhash-rust`, which the poll watcher uses for its content fingerprints (`notify 9.0.0 src/poll.rs:90`); the inotify backend this crate runs on Linux does not touch it.

### Fixed

- Feature gate: `--no-default-features --features download` did not compile. The lofty 0.26 lyrics split put a `lyric_key_for` call and a `LYRIC_KEYS` read in `src/tag_write.rs` (lines 150, 221, 416), but both names lived in `src/local.rs`, which only compiles under `local`; `download` does not imply `local`. They now live in `src/lyric_key.rs` behind the same gate as `tag_write` (`any(local, download)`), so either feature alone builds and a host can write tags without pulling the whole scan stack. Found by the feature matrix job (run 47800688834), not by the build or the test matrix, which is why it is here.
- Transport: a retryable network failure, a 429 or a 5xx used to reach the host as the non-retryable `Error::Provider`; it now keeps its class (`Network`, `RateLimited`, `Unavailable`). A reqwest failure printed the whole request URL, signatures included; the URL is no longer in the text.
- Transport: a response body was buffered without limit (a 64 MiB answer was read whole); the read stops at the cap and fails. Every decompression step in the crate (kugou KRC, kuwo lyrics, migu MRC, qianqian gzip) reads through one bounded reader (`inflate::read_bounded`, 8 MiB).
- Retry: the transport classifiers and the download engine disagreed about 408 and kept two backoff curves. `retry::is_transient_status` (408, 429, 5xx) answers every reader, and the download piece retry waits on `transport::next_delay`.
- Resolve: a provider answer whose `expires_at_unix` had passed was handed to the host as a success and the next candidate was never tried; it is now a failure of that candidate (`InvalidResponse`, recorded in the health monitor and the negative cache, never stored in the stream cache).
- Download engine: strict chunk mode launched every piece of the plan at once, however many (4096 pieces for 4 GiB on a 1 MiB cap); at most `concurrency` pieces are in flight and no piece starts after one has failed. A reqwest failure and the candidate-fallback debug line carried the full stream URL (`vkey`, signatures); the error text has no URL and the log line prints the candidate index, the count and the host. `USER_AGENT` is `musid-dli/<crate version>` (it said 0.1).
- LX JS engine: a handler that never answered blocked the caller forever, and the shipped wrapper could not load any script (no argument was passed, the child's environment is cleared on purpose, and `node --permission` denies the `require`). The engine now waits at most `timeout`, kills the child on a timeout (`Error::Timeout`, then every later call fails), passes the user source as the wrapper's one argument and grants exactly that file to be read, reports a child that exits without an answer with its exit status and the tail of its stderr, reads at most 16 MiB per answer, and the wrapper leaves when the host closes the pipe.
- Kuwo: a web-primary stream was labelled `Lossless/Flac` (or `High/Mp3`) although the answer declares no tier; the label now follows what the address itself declares.
- Migu: three functions mapped a `formatType` to a tier and disagreed (ZQ32 was listed by the search parser and unknown to the resolve); one table answers every reader. A requested tier the resource does not list failed with `NotFound` beside lower-tier URLs the resolve had already collected; the closest tier at or below the request now stands in, else the lowest tier above it.
- QQ Music: the QR login walk followed any absolute `Location` and sent every harvested cookie to each hop; the walk now ends at the first address outside `qq.com` and makes no request for it.
- Migu: `substitute_index` compared the raw `StreamQuality` with the tier table, and `Unknown` sorts above every real tier, so a direct call with it stood in with the highest tier on the resource. The request is now heard through `requested_tier` inside the function; the resolve path behaves as before.
- Download engine: the candidate log line printed the userinfo of a stream URL (`user:password@host`); `url_host` now keeps only what follows the last `@`.
- LX JS engine: a user script shared the protocol's stdout, so one `console.log` line put the engine out of step for good (every later call failed on a parse error or an id mismatch) and the reader queued every line without bound. The shipped wrapper sends a script's `console` output and its writes to `process.stdout` to stderr before the user source is loaded and writes each answer through the saved `process.stdout.write`; the engine queues only lines that parse as a response envelope (8 at most), drops every other one, and stops the child when an answer is for another request.
- qianqian, joox: every HTTP status, a 403 or 404 included, reached the host as the retryable `Error::Network`; a refusal keeps its class as with the other providers (`Provider`, not retryable, for a 403 or 404; `Unavailable` for a 5xx).
- Download engine: a download that named an MD5 read the finished file twice, on the async worker (once by the transfer and once by the gate). A single connection is now hashed as it is written; a multipart download, whose pieces were written out of order, is read once, on the blocking pool.
- Download engine: a `DownloadProgress` handle handed to a second `download` (a retry of the host's, or the next file of a batch) failed a multipart download with `merged piece size mismatch`, because the byte count was read off the handle's running total. A transfer now counts its own bytes and every download starts the handle at zero.

### Changed behaviour

- `resolve_candidates*`: an expired provider answer is a `ResolveFailure` ("provider returned a stream URL that has already expired") instead of a success.
- Kuwo web primary: `quality: Unknown` / `format: Unknown` unless the address names a lossless format (`.flac`, `.wav` → `Lossless`); `.mp3` and the other lossless codecs in `AudioFormat` report the format with `quality: Unknown`.
- Migu: a missing requested tier resolves on the closest lower tier and `quality` reports the tier served.
- `NodeJsEngine::spawn(node, WRAPPER_SCRIPT, dir)` without a user source reports `engine closed the stream (exit status: 2): lx-bridge wrapper: no user source ...`; the shipped wrapper text gained an argument check and an exit on pipe close.
- Download engine strict chunk mode: no more than `concurrency` requests at once.
- Three identical `format_timestamp` copies (kuwo, kugou, migu) are one function, `lrc::format_timestamp`.
- LX JS engine: a user script's `console` output and its writes to `process.stdout` land on stderr (the engine's log, `lx_engine_stderr.log`), not on stdout, and a line on stdout that is not a response is dropped. An answer whose id is not the request's stops the engine: that call fails with `InvalidResponse` and every later call on that engine fails with `ProviderInternal` ("engine was stopped: an answer arrived for another request; start a new engine").
- qianqian, joox: a 403 or 404 from an API or lyric request is `Error::Provider` and not retryable (`provider qianqian failed: api request: HTTP 404`); it was the retryable `Error::Network` (`network error: HTTP 404`).
- Download engine: a `DownloadProgress` handle counts every `download` from zero, whatever an earlier `download` left in it.
- Search aggregation: at most 256 provider searches run at once, however many search providers the registry holds; the rest start as a slot frees. Every provider is still searched and the result keeps registry order. A registry under the limit, which is every usual one, sees no difference.

### Tests

- Clock-dependent tests (cache, artwork, lyrics cache, health, resolve) keep margins of a second or more on both sides of the clock; the TTL cache's earliest-expiry rule is tested without a clock.
- New tests pin every fix above, including the download engine against a gated local Range server and the LX engine against a real `node` when one is on `PATH`.
- Every decompression site (kugou KRC, kuwo lyrics, migu containers, qianqian gzip) refuses a 16 MiB expansion; the status faces agree over every `u16` value; `substitute_index` is checked over every subset of the four tiers against every `StreamQuality`; the in-flight bound is pinned at its clamp of 16 (64 workers on a 64-piece plan); `web_url_tier` has a case for every arm; a declared `Content-Length` over the limit is refused on its length before the body is read; the LX engine's timeout test fails at a bound it names instead of hanging.
- LX JS engine (with a `node` on `PATH`): a user source that logs while it works answers every request; output that reaches stdout past the wrapper is dropped; an answer to another request stops the engine; only a response line is an envelope; the answer queue holds 8 and the ninth send waits; the wrapper test pins both redirects by name.
- qianqian, joox: a 403 and a 404 on the search path are `Error::Provider`, not retryable, after one request.
- Download engine: the MD5 gate reads the finished file once at most (never on a single connection, once on a multipart download, never without an MD5), and a progress handle reused for a second download counts the download at hand. Search: no more than 256 provider searches are open at once (259 providers registered), and the merged result keeps registry order when every provider answers the same song.
- `verify/ledger.tsv` (the `100x verify` ledger): one row per property of the changed logic with its level, and a failing run on a planted defect per row under `verify/red/`; `100x verify status` reruns them. Two rows joined with the second review round (stdout carries the protocol only; the answer queue is bounded) and three with the open items (the MD5 gate, a transfer's own byte count, the search fan-out), so the ledger has 24 rows and `100x verify mutate` has planted 77 single-edit defects across them; every one is caught, none by a timeout. The folder is excluded from the package.

- Dev-only tooling on the same line: `qrcode` 0.14 to 0.15 and `rqrr` 0.7 to 0.11 (the smoke examples' terminal QR and the PNG round-trip test). Neither is compiled into the library; `cargo test --all-features` covers both paths. `cargo update` also lifted 50 transitive packages (rustls 0.23.48, hyper 1.13, uuid 1.29.3, regex 1.13.2, walkdir 2.5.1 and the rest).
- The lock pin in `src/lyrics.rs` names the audited lyrics-helper line as 0.6 now; it was still asserting 0.5 and failed on the upgraded lock.

- `digest_hex::lower` has a known-answer test; the kugou login-signature test and the two download MD5 tests hex their expected digest per byte, so they do not depend on the helper the code formats with.

### Docs

- README (both languages), the transport module docs and `docs/integration/TRANSPORT_DESIGN.md`: nine providers take one handle through `with_transport`; QQ Music and Migu take two through `with_transports`.
- The README no longer leaves loading a user script to the host (the engine runs it; putting a `JsBridgeProvider` on the engine is host-side), and `docs/LX_JS_BRIDGE.md` says once what the engine may read and has a row on stdout.
- `docs/integration/FEATURE_DEPENDENCY_MATRIX.md` and `docs/DEPENDENCY_AUDIT.md` name the versions of the RustCrypto 0.11 line and mark the `aes` and `base64` version-difference pairs closed on musid's side.

## 0.2.1 (2026-11-22)

Optimization release (post-integration-campaign audit round). Everything here is additive hardening; no breaking changes.

### Added: host transport injection

- `transport` is now a public module with root re-exports (`Http`, `Transport`, `ClientProfile`, `TransportRequest`, `TransportResponse`, `TransportError`, `HttpMethod`, `MockTransport`): hosts inject their proxy/timeout/pool budget through a `ClientProfile`, or a fully custom `Transport` implementation via `Http::new`. All eleven native providers expose `pub fn with_transport` (QQ Music and Migu: `with_transports`). `new()` callers are untouched (docs/integration/TRANSPORT_DESIGN.md §3.1).

### Fixed

- `transport::build_client` no longer silently drops a malformed proxy URL or substitutes a default client (losing the configured timeout) on builder failure: both paths warn and keep the configured budget.
- `local_scan::scan_stream` parallel engine: a user-callback panic (`on_event`/progress) used to deadlock the `thread::scope` join forever (workers parked on a discovery-done flag never set during unwind); a `DiscoveryDoneGuard` now wakes workers on unwind so the panic propagates. Pinned by a should-panic test.
- `lyrics_cache`: a narrowed-search put with only non-cacheable failures no longer inserts a TTL-0 entry that was born expired and occupied a capacity slot.

### Changed (performance)

- All three cache families (`TtlCache::get`, `StreamCache::get_in`, `NegativeCache::check`) take a READ lock on hits (double-checked: only expired hits escalate to the write lock) — concurrent cache hits no longer serialize.
- Link-parsing regexes (qianqian/migu/kuwo) compile once per process via a memoized cache instead of per call.

### Tests

- Parallel-scan cancellation from inside a running scan (progress-callback face) and the callback-panic propagation path; `LyricsCache` per-domain capacity eviction.

### Docs

- README: JOOX is shipped (was listed deferred), `source-joox` feature bullet, eleven-provider count, stale "download not exposed" bullet removed, transport-injection note.
- transport.rs module docs: twelve-feature count, host-injection sketch; TRANSPORT_DESIGN.md §3.1.

## 0.2.0 (2026-11-20)

Second release: the full integration campaign (M0-M6) plus the remaining tasks.md schedule. The crate grows from a NetEase-only adapter to an 11-provider aggregation library with a unified network/error/session core, a download engine and a local-library stack.

### Added: online providers (11 total, every one with offline fixture tests)

- QQ Music (zzc signing, vkey ladder, playlists, albums, charts, link parsing, QQ + WeChat scan login), Kugou (KRC word lyrics, signed v5 streams with legacy v3 fallback, QR login, playlists/charts/albums/artists fallback), Kuwo (yeelion lyrics incl. word-level lrcx, web-signed lossless, playlists/albums/charts/links/covers), Migu (TEA-decrypted MRC, signed search, H5 strategy streams, playlists/charts/albums/links), Bilibili (WBI-signed search and DASH, reference expansion, QR login, favorites, charts), Jamendo, Apple Music (preview-only by contract), 5sing, Qianqian and JOOX (both revived 2026-11-19 after live re-probes found their endpoints answering again).
- Optional YouTube Music provider (RustyPipe) and the LX Music JS bridge (JSON-lines envelope, in-tree Node engine, provider wrappers; host wires user scripts).

### Added: infrastructure

- Unified transport layer (src/transport.rs): injectable transport seam, per-provider client profiles, centralized retry policy reusing the pure classifier; 11 provider migrations verified.
- Unified error semantics: category() classification, structured metadata (provider, retryability, user hint), no credentials in errors; all providers categorized.
- Authentication: seven-state AuthState, provider+account session isolation, session file atomic writes/corruption recovery/redaction; Registry capability query surface with multi-instance keys.
- Download engine core (src/download.rs, feature download): Range probing, single/multipart/strict-bounded chunked fetch, per-piece retry, candidate CDN fallback with NetEase node rewrite, atomic .part staging, size/MD5 integrity, tag/lyric finish.
- Local library: streaming scanner with failure ledger, CUE containers as scan products, incremental scan with fingerprints and directory signatures, duplicate/missing/corrupt diagnostics, safe tag writing (temp file + atomic replace), embedded + sidecar lyrics, cover extraction with validated cache (feature local-cover), watcher event abstraction (feature local-watch, no runtime binding).

### Added: capability faces

- Artwork resolver trait + LocalArtwork (feature artwork / artwork-local).
- Lyrics cache with positive/negative/expiry domains (feature lyrics-cache), explainable matcher scoring with version-difference matrix, search pagination + cancellation handles + per-provider isolation, health semantics (unreachable/rate-limited/auth-expired/maintenance/unknown), StreamInfo semantics (advisory size, structured fallback endpoints with per-URL headers/size/expiry, checksum algorithm, Range/DASH consumption decisions) and the StreamInfo-to-DownloadRequest adapter.

### Changed

- Error/category and auth-state wiring across every provider (vip/region/copyright/session-expired map to explicit categories).
- Models carry serde-backward-compatible extensions; round-trip and old-JSON compatibility tests pin the shapes.

### Infrastructure

- GitHub Actions CI (nine jobs: fmt, clippy all-features -D warnings, default/all/no-default tests, per-feature isolated checks enumerated from cargo metadata, MSRV 1.89, tri-platform builds with NASM on Windows, docs -D warnings, dependency integrity, gate).
- Every capability ships with offline fixture tests (reconstructed or captured, provenance documented per tests/fixtures/README); live smoke examples per provider stay opt-in local tools.

### Deferred (recorded, with reasons)

- Soda: CENC-encrypted containers conflict with the StreamInfo-only contract until a host-side decryption contract exists.
- QRC 3DES (QQ word lyrics): no verifiable key reference.
- Kuwo/Migu artist endpoints: none exist upstream.
- Live verification of QR logins and the lossless web tier: human-required (docs/HUMAN_TEST_CHECKLIST.md).
