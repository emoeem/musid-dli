# LX Music JS custom-source bridge (design)

Status: **implemented behind `lx-js-bridge` up to the provider wrapper layer** (envelope types, an in-tree NodeJsEngine child process that runs one user script under a timeout, and JsBridgeProvider wrappers, unit-tested against a fake engine); wiring the engine into the provider wrappers for a host's script is a host-side step. This document fixes the contract so any host (VoiceFox included) can implement it without musid-dli growing a JS runtime dependency.

## What LX Music custom sources are

LX Music custom sources are user-supplied JavaScript files implementing a well-known protocol: each source registers handlers for `init`, and per-source `musicUrl`/`lyric`/`pic` requests over an internal API (`@/utils/musicSdk`-style). VoiceFox already runs them through a hardened Node.js child process (`js/engine.rs`: `node --permission`, wrapper script in the cache dir, JSON-lines over stdio).

## Design goals

1. **No JS engine in the default build.** The bridge lives behind an optional feature (`lx-js-bridge`) and speaks to any engine process through the same JSON-lines protocol. musid-dli's core stays free of Node/rquickjs/boa.
2. **No implicit trust.** A user script is untrusted code: the engine process must run with filesystem read access limited to the script itself and its declared data dir, no env inheritance, and network access is the script's whole point (so it cannot be disabled, but the host never passes session cookies into the engine).
3. **musid-dli stays the contract owner.** The bridge implements musid-dli's own `MusicProvider` traits (`TrackSearch`, `StreamResolver`, `LyricsProvider`) by translating to/from the LX protocol messages. Host apps see ordinary Rust providers.

## Protocol (JSON-lines over stdio)

Each request is one JSON object per line; each response is one JSON object per line, in order. The child's stdout carries these lines and nothing else (see "stdout" under Security boundary).

```text
→ {"id": 1, "cmd": "init", "params": {"sourceId": "my-source", "version": "1.0"}}
← {"id": 1, "ok": true}
→ {"id": 2, "cmd": "musicUrl", "params": {"songId": "...", "quality": "320k"}}
← {"id": 2, "ok": true, "result": {"url": "https://...", "headers": {}}}
← {"id": 2, "ok": false, "error": "vip required"}
→ {"id": 3, "cmd": "lyric", "params": {"songId": "..."}}
← {"id": 3, "ok": true, "result": {"lyric": "[00:00]...", "tlyric": null}}
→ {"id": 4, "cmd": "search", "params": {"keyword": "...", "type": "song", "page": 1, "limit": 20}}
← {"id": 4, "ok": true, "result": {"items": [...], "total": 100}}
```

## Security boundary

| Concern | Decision |
|---|---|
| Engine | The host picks Node, rquickjs, boa, or any sandbox. musid-dli defines the transport contract, and ships one Node engine (`NodeJsEngine`) that honours it. |
| Timeout | `NodeJsEngine` waits at most `timeout` for one answer (`DEFAULT_TIMEOUT`, 15 s; `set_timeout` changes it). A child that does not answer in time is killed and the call fails with `Error::Timeout`; every later call on that engine fails with `ProviderInternal`, so the host starts a new engine. |
| Orphans | The child is killed when the engine is dropped, stopped or times out. The shipped wrapper also exits when the host closes its end of the pipe, so a script that keeps a timer running does not outlive the host. |
| Answer size | One answer line is read up to 16 MiB. A longer line is not buffered: the child is killed and the call fails with `InvalidResponse`. |
| stdout | The protocol and nothing else. The shipped wrapper sends a user script's own output (`console` calls, writes to `process.stdout`) to stderr, where it lands in the engine's log. The engine queues only lines that parse as a response envelope and drops every other one (a script can still reach stdout with `fs.writeSync(1, ...)`, which the sandbox allows), so a script that logs while it works cannot stand between a request and its answer. At most 8 answers wait in the engine's queue: a wrapper that answers requests nobody made waits on a full pipe instead of growing the host's memory. |
| Filesystem | The child runs under `node --permission`. The wrapper is the entry point and the only other allowed read is the user source (`--allow-fs-read=<user source>`), passed as the wrapper's one argument by `NodeJsEngine::spawn_with_source`. Under `--permission` a bare `require` of any other file is denied. |
| Secrets | Session cookies never enter the engine; JS sources are anonymous by contract |
| Results | A bridge response is wrapped as a classified provider error, never a panic: sandbox/bridge-infrastructure failures → `ProviderInternal`, response-envelope violations (an answer whose id is not the request's) → `InvalidResponse`, a missing contract result (`url`/`lyric`) → `UnsupportedOperation`; the message text is preserved in the `detail` slot (AUTH_REGISTRY_DESIGN.md §9.8). After an answer to another request the engine is stopped, because the next answer could not be told from a late one, and every later call says so. The `JsBridgeEngine` seam (`lx_js::response_value`) keeps the legacy `Error::Provider` for engine-reported failures |
| Auth | The bridge never registers an `AuthenticationProvider`: LX custom sources have no login flow |

## Trait mapping

| musid-dli capability | LX cmd | Notes |
|---|---|---|
| `TrackSearch::search` | `search` | keyword/page/limit passthrough |
| `StreamResolver::resolve` | `musicUrl` | quality strings follow LX conventions (`128k`/`320k`/`flac`) |
| `LyricsProvider::lyrics` | `lyric` | plain LRC text; no timing data in v1 |
| `AuthenticationProvider` | not exposed | no login flow in LX custom sources |
| charts/albums/playlists | not exposed | LX custom sources are music-only |

## Scaffold

`src/lx_js.rs` defines the request/response envelope types and a `JsBridgeEngine` trait (send a request line, receive a response line) so the host can plug its own engine. `src/lx_js_engine.rs` ships an in-tree `NodeJsEngine` (Node child process, wrapper script, JSON-lines over stdio). `NodeJsEngine::spawn_with_source(node, user_source, data_dir)` starts the shipped `WRAPPER_SCRIPT` on one user script and is the way to run a script; `NodeJsEngine::spawn(node, wrapper, data_dir)` starts a host-written wrapper that needs no user source (the shipped one exits at once without its argument, and the failure reports the exit status and the tail of the child's stderr, which goes to `data_dir/lx_engine_stderr.log`). `src/lx_js_provider.rs` implements `JsBridgeProvider`, which realizes `TrackSearch`, `StreamResolver` and `LyricsProvider` over any engine by translating errors into provider errors and keeping contract-unexposed commands (auth, charts, albums, playlists, `pic`) out of the trait surface. All provider tests run against a fake engine; there is no online smoke for this feature, because user scripts are untrusted inputs and no anonymous endpoint exists to probe. Engine wiring with a real user script is the host's step.

## Non-goals

- Bundling a JS runtime into musid-dli.
- Supporting the full LX Music desktop plugin API (toasts, settings UI, etc.).
- Caching decrypted media locally (see Soda's rejection reason in PROVIDER_EVALUATION.md).
