//! LX Music JS bridge engine: spawns a hardened Node.js child process
//! (`node --permission`) with a generated wrapper script and talks JSON-lines
//! over stdio. Aligned with VoiceFox's `js/engine.rs` transport shape; the
//! protocol contract is docs/LX_JS_BRIDGE.md.
//!
//! Security: the wrapper script and the user's custom-source file are the
//! only files the child can read; no env inheritance; the session cookies
//! never enter the process.
//!
//! Supervision: one answer is waited for at most `timeout`
//! ([`NodeJsEngine::set_timeout`], [`DEFAULT_TIMEOUT`] by default). A child
//! that does not answer in time, or whose output ends without an answer, is
//! killed and the failure is reported; every later call on that engine fails
//! at once, so the host starts a new one.
//!
//! stdout carries the protocol and nothing else. The shipped wrapper sends a
//! user script's own output (`console` calls, writes to `process.stdout`)
//! to stderr, where it lands in the engine's log, and the engine drops every
//! other line: a script that logs while it works cannot put its output
//! between a request and its answer.
//!
//! Errors are classified per the host contract (slice `lx-js-error-mapping`,
//! AUTH_REGISTRY_DESIGN.md §8 item 9 / §9.8): sandbox / bridge-infrastructure
//! failures → `ProviderInternal`, response-envelope violations →
//! `InvalidResponse`, a missing contract result → `UnsupportedOperation`.
//! A handler that does not answer in time is [`Error::Timeout`], a category
//! of its own. Message texts are byte-identical to the pre-slice catch-all
//! values and ride the `detail` slot.
use crate::lx_js::{JsRequest, JsResponse};
use crate::{Error, ErrorDetail, Result};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Classification constructors for the bridge error mapping (slice
/// `lx-js-error-mapping`, AUTH_REGISTRY_DESIGN.md §8 item 9 / §9.8). The
/// pre-slice catch-all was `Error::Provider { provider: "lx-js", message }`;
/// every message text below is carried over **byte-identically** into the
/// controlled [`ErrorDetail`] slot, so only the category layer changes
/// (slice compatibility clause). All three landings are non-retryable,
/// matching the legacy `ErrorCategory::Provider` behavior.
///
/// - [`sandbox_error`] — the JS sandbox / bridge infrastructure itself
///   failed (spawn, pipes, stream closed, local bridge-layer internal
///   failure): `ProviderInternal` ("provider 自身内部错误（JS 沙箱…）",
///   design §1.1).
/// - [`response_contract_error`] — the child answered, but the response
///   violates the JSON-lines envelope contract (unparseable payload, id
///   out of order): `InvalidResponse` ("缺字段/不可解析", design §1.1).
/// - [`missing_result_error`] — the child answered `ok:true` but the
///   contract-mandated result artifact (`url` / `lyric`) is absent: the
///   source cannot deliver this operation's product →
///   `UnsupportedOperation` (slice anchor: 契约缺失→UnsupportedOperation).
fn sandbox_error(detail: impl Into<String>) -> Error {
    Error::ProviderInternal {
        provider: Some("lx-js".into()),
        detail: Some(ErrorDetail::new(detail)),
    }
}

/// See [`sandbox_error`] for the classification contract.
fn response_contract_error(detail: impl Into<String>) -> Error {
    Error::InvalidResponse {
        provider: Some("lx-js".into()),
        code: None,
        detail: Some(ErrorDetail::new(detail)),
    }
}

/// See [`sandbox_error`] for the classification contract.
fn missing_result_error(detail: impl Into<String>) -> Error {
    Error::UnsupportedOperation {
        provider: Some("lx-js".into()),
        detail: Some(ErrorDetail::new(detail)),
    }
}

/// `ok:false` is a *contract-valid* response: the sandboxed handler itself
/// failed and the engine reported it. The cause text is unstructured
/// user-source free text ("vip required", …), so no finer category is
/// invented by parsing it (§9.7 residual precedent); the honest structural
/// landing is `ProviderInternal` — the provider failed internally, as
/// opposed to the request envelope being wrong. Text byte-identical to the
/// pre-slice message.
fn handler_failure(label: &str, error: Option<String>) -> Error {
    sandbox_error(format!(
        "{label}: {}",
        error.unwrap_or_else(|| "unknown engine error".into())
    ))
}

/// How long one answer is waited for unless the host sets another limit:
/// the same 15 seconds a provider request gets
/// (`transport::ClientProfile::provider_default`).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

/// Longest answer line the engine reads. A user script is untrusted code, so
/// one answer must not grow the host's memory without bound.
const MAX_ANSWER_BYTES: u64 = 16 * 1024 * 1024;

/// How much of the child's stderr an infrastructure failure reports.
const STDERR_TAIL_BYTES: u64 = 512;

/// How many answers may wait for the engine before the reader thread stops
/// reading the child's output. One request has one answer, so a full queue
/// is a wrapper answering requests nobody made: the child then waits on a
/// full pipe instead of growing the host's memory.
const ANSWER_QUEUE: usize = 8;

/// How long a child that closed its output is given to exit before it is
/// reported without an exit status.
const EXIT_GRACE: Duration = Duration::from_secs(1);

/// One answer read from the child's output by the reader thread.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Line(String),
    /// A line past [`MAX_ANSWER_BYTES`]: the rest of it is not read.
    TooLong,
}

/// Read one answer line into `Answer::Line`. `None` is the end of the
/// output. A last line without a newline still counts as a line.
fn read_answer(reader: &mut impl BufRead) -> Option<Answer> {
    let mut line = String::new();
    // `Take` stops `read_line` at the limit instead of after the newline.
    let read = (&mut *reader)
        .take(MAX_ANSWER_BYTES)
        .read_line(&mut line)
        .unwrap_or(0);
    if read == 0 {
        return None;
    }
    let complete = (read as u64) < MAX_ANSWER_BYTES || line.ends_with('\n');
    Some(if complete {
        Answer::Line(line)
    } else {
        Answer::TooLong
    })
}

/// The text for a child that ended its output without an answer: the exit
/// status when it has one, then the tail of its stderr.
fn closed_message(status: Option<ExitStatus>, stderr_tail: &str) -> String {
    // `ExitStatus` renders its own "exit status: N" or "signal: ...".
    let status = status
        .map(|status| format!(" ({status})"))
        .unwrap_or_default();
    let stderr_tail = stderr_tail.trim();
    let stderr = if stderr_tail.is_empty() {
        String::new()
    } else {
        format!(": {stderr_tail}")
    };
    format!("engine closed the stream{status}{stderr}")
}

/// Whether a line of the child's output is a response envelope. Everything
/// else on stdout is the user script's own output.
fn is_envelope(line: &str) -> bool {
    serde_json::from_str::<JsResponse>(line.trim()).is_ok()
}

/// The queue between the reader thread and the engine, bounded to
/// [`ANSWER_QUEUE`] answers.
fn answer_channel() -> (mpsc::SyncSender<Answer>, mpsc::Receiver<Answer>) {
    mpsc::sync_channel(ANSWER_QUEUE)
}

/// Read the child's output to its end and queue every response envelope.
/// A line that is not one is dropped: it reached stdout past the wrapper
/// (`fs.writeSync(1, ...)` is allowed in the sandbox), and it is neither an
/// answer nor anything the host needs to hold. Returns whether the output
/// ended on a line past [`MAX_ANSWER_BYTES`], which is queued before that.
fn forward_answers(reader: &mut impl BufRead, sender: &mpsc::SyncSender<Answer>) -> bool {
    while let Some(answer) = read_answer(reader) {
        match &answer {
            Answer::TooLong => {
                let _ = sender.send(answer);
                return true;
            }
            Answer::Line(line) if is_envelope(line) => {}
            // Not an envelope: the user script's own output.
            Answer::Line(_) => continue,
        }
        // A receiver that is gone means the engine was dropped. A full queue
        // waits here.
        if sender.send(answer).is_err() {
            break;
        }
    }
    false
}

pub struct NodeJsEngine {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    /// Answer lines from the reader thread, which owns the child's stdout.
    answers: Mutex<Receiver<Answer>>,
    next_id: AtomicU64,
    timeout: Duration,
    /// Where the child's stderr goes, read back when it ends without an answer.
    stderr_log: PathBuf,
    /// Why the engine can no longer answer, once it cannot.
    stopped: Mutex<Option<&'static str>>,
}

impl NodeJsEngine {
    /// Start the shipped [`WRAPPER_SCRIPT`] on one user script.
    ///
    /// `user_source` is the user's custom-source file (relative paths are
    /// taken from the current directory). It is passed to the wrapper as its
    /// one argument and it is the only file, besides the wrapper, the child
    /// may read.
    ///
    /// ```no_run
    /// use musid_dli::lx_js_engine::NodeJsEngine;
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let mut engine = NodeJsEngine::spawn_with_source("node", "my-source.js", "/tmp/lx-bridge")?;
    /// let url = engine.music_url("song-id", "320k")?;
    /// let lyric = engine.lyric("song-id")?;
    /// # let _ = (url, lyric);
    /// # Ok(())
    /// # }
    /// ```
    pub fn spawn_with_source(node_path: &str, user_source: &str, data_dir: &str) -> Result<Self> {
        Self::start(
            node_path,
            Some(user_source),
            data_dir,
            DEFAULT_TIMEOUT,
            WRAPPER_SCRIPT,
        )
    }

    /// Start a host-written wrapper script.
    ///
    /// The wrapper is the child's entry point and the only file the child may
    /// read, and the child inherits no environment variable. The shipped
    /// [`WRAPPER_SCRIPT`] needs a user source, so it belongs to
    /// [`Self::spawn_with_source`]; started here it exits at once.
    pub fn spawn(node_path: &str, wrapper_script: &str, data_dir: &str) -> Result<Self> {
        Self::start(node_path, None, data_dir, DEFAULT_TIMEOUT, wrapper_script)
    }

    /// Longest wait for one answer, from the next request on.
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout.max(Duration::from_millis(1));
    }

    fn start(
        node_path: &str,
        user_source: Option<&str>,
        data_dir: &str,
        timeout: Duration,
        wrapper_script: &str,
    ) -> Result<Self> {
        let data_dir = Path::new(data_dir);
        std::fs::create_dir_all(data_dir)
            .map_err(|e| sandbox_error(format!("data dir creation failed: {e}")))?;
        let wrapper_path = data_dir.join("lx_bridge_wrapper.js");
        std::fs::write(&wrapper_path, wrapper_script)
            .map_err(|e| sandbox_error(format!("wrapper write failed: {e}")))?;
        let stderr_log = data_dir.join("lx_engine_stderr.log");
        let stderr = std::fs::File::create(&stderr_log)
            .map_err(|e| sandbox_error(format!("engine stderr log creation failed: {e}")))?;
        // An absolute path, because the wrapper `require`s it: a bare or
        // relative name is resolved as a module name and is never found.
        let user_source = user_source
            .map(std::path::absolute)
            .transpose()
            .map_err(|e| sandbox_error(format!("user source path failed: {e}")))?;
        let mut command = Command::new(node_path);
        command
            .arg("--permission")
            // The entry point loads on its own; under `--permission` every
            // other read is denied unless allowed here, so the user source is
            // allowed and nothing else is.
            .args(
                user_source
                    .iter()
                    .map(|source| format!("--allow-fs-read={}", source.display())),
            )
            .arg(&wrapper_path)
            // The wrapper's one argument, which is how it finds the user source.
            .args(user_source.iter())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(stderr));
        // No env inheritance: the child gets nothing from the parent, so the
        // user source cannot arrive through the environment.
        command.env_clear();
        let mut child = command
            .spawn()
            .map_err(|e| sandbox_error(format!("engine spawn failed: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| sandbox_error("engine stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| sandbox_error("engine stdout unavailable"))?;
        // The reader thread owns stdout: a blocking `read_line` on the engine
        // thread could not be given a deadline.
        let (sender, answers) = answer_channel();
        let reader = std::thread::Builder::new()
            .name("lx-js-engine-reader".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                forward_answers(&mut stdout, &sender);
            });
        if let Err(e) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(sandbox_error(format!("engine reader thread failed: {e}")));
        }
        Ok(Self {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Some(stdin)),
            answers: Mutex::new(answers),
            next_id: AtomicU64::new(1),
            timeout: timeout.max(Duration::from_millis(1)),
            stderr_log,
            stopped: Mutex::new(None),
        })
    }
    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }
    fn write_request(&mut self, request: &JsRequest) -> Result<()> {
        let mut line = serde_json::to_string(request)
            .map_err(|e| sandbox_error(format!("request serialize failed: {e}")))?;
        line.push('\n');
        let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let stdin = stdin
            .as_mut()
            .ok_or_else(|| sandbox_error("engine stdin unavailable"))?;
        stdin
            .write_all(line.as_bytes())
            .map_err(|e| sandbox_error(format!("engine write failed: {e}")))
    }
    fn read_response(&mut self, expected_id: u64) -> Result<JsResponse> {
        let received = {
            let answers = self.answers.lock().unwrap_or_else(|e| e.into_inner());
            answers.recv_timeout(self.timeout)
        };
        let answer = match received {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => {
                // A late answer would be read as the next request's, so the
                // engine cannot serve after this.
                self.stop("a request timed out");
                return Err(Error::Timeout);
            }
            Err(RecvTimeoutError::Disconnected) => return Err(self.closed()),
        };
        match answer {
            // The reader queues envelopes only, so a line that fails here
            // answers another request. After one, the next answer cannot be
            // told from a late one, so the engine cannot serve on.
            Answer::Line(line) => match parse_response_line(&line, expected_id) {
                Ok(response) => Ok(response),
                Err(error) => {
                    self.stop("an answer arrived for another request");
                    Err(error)
                }
            },
            Answer::TooLong => {
                self.stop("an answer was longer than the engine reads");
                Err(response_contract_error(format!(
                    "engine answer is longer than the {MAX_ANSWER_BYTES} byte limit"
                )))
            }
        }
    }
    /// The failure for a child whose output ended without an answer. The
    /// child can no longer answer, so it is stopped here.
    fn closed(&mut self) -> Error {
        let status = self.exit_status();
        self.stop("the engine process is gone");
        sandbox_error(closed_message(status, &self.stderr_tail()))
    }
    /// The child's exit status once it has one, or `None` if it is still
    /// running [`EXIT_GRACE`] after closing its output.
    fn exit_status(&mut self) -> Option<ExitStatus> {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let child = child.as_mut()?;
        let deadline = Instant::now() + EXIT_GRACE;
        loop {
            match child.try_wait() {
                Ok(status) => match status {
                    Some(status) => return Some(status),
                    None if Instant::now() >= deadline => return None,
                    None => std::thread::sleep(Duration::from_millis(5)),
                },
                Err(_) => return None,
            }
        }
    }
    /// The last [`STDERR_TAIL_BYTES`] of the child's stderr.
    fn stderr_tail(&self) -> String {
        let Ok(mut file) = std::fs::File::open(&self.stderr_log) else {
            return String::new();
        };
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        if file
            .seek(SeekFrom::Start(size.saturating_sub(STDERR_TAIL_BYTES)))
            .is_err()
        {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        String::from_utf8_lossy(&bytes).trim().to_string()
    }
    /// End the child and make every later call fail at once.
    fn stop(&self, reason: &'static str) {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        // Dropping stdin closes the pipe.
        *self.stdin.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Envelope validation for one response line, kept pure so the two
/// contract-violation sites are unit-testable without a child process:
/// parse the JSON line and enforce the in-order id contract. A violation
/// means the JS side broke its response contract → `InvalidResponse`
/// (design §1.1: "缺字段/不可解析"), with the pre-slice text preserved.
fn parse_response_line(line: &str, expected_id: u64) -> Result<JsResponse> {
    let response: JsResponse = serde_json::from_str(line.trim())
        .map_err(|e| response_contract_error(format!("engine response parse failed: {e}")))?;
    if response.id != expected_id {
        return Err(response_contract_error(format!(
            "engine response id mismatch (expected {expected_id}, got {})",
            response.id
        )));
    }
    Ok(response)
}

impl Drop for NodeJsEngine {
    fn drop(&mut self) {
        self.stop("the engine was dropped");
    }
}

/// The generated wrapper: reads JSON-lines from stdin, dispatches to the
/// user's custom-source handlers, writes JSON-lines to stdout. The user
/// source exposes `musicUrl(songId, quality)`, `lyric(songId)` and
/// `search(keyword, page, limit)` on its exports.
pub const WRAPPER_SCRIPT: &str = r#"// lx-bridge wrapper (generated)
const readline = require("readline");
// The user source is the wrapper's one argument, which is how the engine
// passes it: the child inherits no environment variable, so `LX_USER_SOURCE`
// only matters for a wrapper started by hand.
const userSourcePath = process.env.LX_USER_SOURCE || process.argv[2];
if (!userSourcePath) {
  process.stderr.write("lx-bridge wrapper: no user source. Pass its path as the argument after the wrapper (NodeJsEngine::spawn_with_source does).\n");
  process.exit(2);
}
// stdout carries the protocol and nothing else. A user script's own output
// (console calls, writes to process.stdout) goes to stderr, where the host
// keeps it in the engine's log. A script that reaches stdout another way
// (fs.writeSync(1, ...)) is answered by the host, which drops every line
// that is not a response.
for (const level of ["log", "info", "debug", "trace"]) {
  console[level] = console.error;
}
const protocolWrite = process.stdout.write.bind(process.stdout);
process.stdout.write = (chunk, ...rest) => process.stderr.write(chunk, ...rest);
const userSource = require(userSourcePath);
const rl = readline.createInterface({ input: process.stdin });
// The host closing its end of the pipe is the host going away: a script
// that keeps a timer running must not outlive it as an orphan.
rl.on("close", () => process.exit(0));
rl.on("line", async (line) => {
  let request;
  try {
    request = JSON.parse(line);
  } catch (error) {
    return;
  }
  let response;
  try {
    let result;
    if (request.cmd === "musicUrl") {
      result = { url: await userSource.musicUrl(request.params.songId, request.params.quality) };
    } else if (request.cmd === "lyric") {
      result = { lyric: await userSource.lyric(request.params.songId) };
    } else if (request.cmd === "search") {
      result = await userSource.search(
        request.params.keyword,
        request.params.page,
        request.params.limit
      );
    } else if (request.cmd === "init") {
      result = {};
    } else {
      throw new Error(`unknown cmd: ${request.cmd}`);
    }
    response = { id: request.id, ok: true, result };
  } catch (error) {
    response = { id: request.id, ok: false, error: String(error && error.message || error) };
  }
  protocolWrite(JSON.stringify(response) + "\n");
});
"#;

impl NodeJsEngine {
    /// One round-trip: write the request, read the matching response.
    fn round_trip(&mut self, cmd: &str, params: Value, label: &str) -> Result<Value> {
        if let Some(reason) = *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err(sandbox_error(format!(
                "engine was stopped: {reason}; start a new engine"
            )));
        }
        let id = self.next_id();
        let request = JsRequest {
            id,
            cmd: cmd.to_owned(),
            params,
        };
        self.write_request(&request)?;
        let response = self.read_response(id)?;
        if response.ok {
            Ok(response.result.unwrap_or(Value::Null))
        } else {
            Err(handler_failure(label, response.error))
        }
    }
    pub fn music_url(&mut self, song_id: &str, quality: &str) -> Result<String> {
        let result = self.round_trip(
            "musicUrl",
            json!({"songId": song_id, "quality": quality}),
            "musicUrl",
        )?;
        result["url"]
            .as_str()
            .filter(|url| !url.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| missing_result_error("engine returned no url"))
    }
    pub fn lyric(&mut self, song_id: &str) -> Result<String> {
        let result = self.round_trip("lyric", json!({"songId": song_id}), "lyric")?;
        result["lyric"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| missing_result_error("engine returned no lyric"))
    }
    pub fn search(&mut self, keyword: &str, page: u32, limit: u32) -> Result<Value> {
        self.round_trip(
            "search",
            json!({"keyword": keyword, "page": page, "limit": limit}),
            "search",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCategory;
    use std::io::Cursor;

    #[test]
    fn wrapper_script_handles_all_commands() {
        for cmd in ["init", "musicUrl", "lyric", "search"] {
            assert!(WRAPPER_SCRIPT.contains(&format!("request.cmd === \"{cmd}\"")));
        }
        assert!(WRAPPER_SCRIPT.contains("readline"));
        assert!(WRAPPER_SCRIPT.contains("JSON.stringify"));
        // The user source is the wrapper's argument, and a wrapper started
        // without one says so instead of failing inside `require`.
        assert!(WRAPPER_SCRIPT.contains("process.argv[2]"));
        assert!(WRAPPER_SCRIPT.contains("no user source"));
        // stdout is the protocol. The wrapper sends a user script's console
        // output to stderr by name, so that does not rest on how the global
        // console happens to write, and it sends writes to `process.stdout`
        // the same way while it keeps the original write for its answers.
        // The behaviour is pinned against a real node in `node_tests`; these
        // lines pin that both redirects are the wrapper's own.
        assert!(WRAPPER_SCRIPT.contains("console[level] = console.error;"));
        assert!(WRAPPER_SCRIPT.contains(
            "process.stdout.write = (chunk, ...rest) => process.stderr.write(chunk, ...rest);"
        ));
        assert!(WRAPPER_SCRIPT.contains("protocolWrite(JSON.stringify(response)"));
    }
    /// Hosts share one engine across threads and move it between them: the
    /// reader thread and the channel must not cost `NodeJsEngine` either.
    #[test]
    fn the_engine_stays_send_and_sync() {
        fn assert_send_and_sync<T: Send + Sync>() {}
        assert_send_and_sync::<NodeJsEngine>();
    }

    #[test]
    fn protocol_version_is_bumped_on_breaking_changes() {
        // The envelope contract lives in lx_js.rs; keep the two in sync.
        let lx = crate::lx_js::PROTOCOL_VERSION;
        assert_eq!(lx, 1);
    }

    /// The three typed landings (slice `lx-js-error-mapping`, ask anchors:
    /// JS 沙箱错误→ProviderInternal, 契约缺失→UnsupportedOperation, JS-side
    /// response-contract violations→InvalidResponse). Every legacy
    /// `Error::Provider` site in this module now lands in exactly one of
    /// them: non-retryable (as the legacy catch-all was), attributed to
    /// `lx-js`, with the pre-slice message text preserved byte-identically
    /// in the detail slot.
    #[test]
    fn bridge_errors_classify_per_the_host_contract() {
        let cases: Vec<(Error, ErrorCategory)> = vec![
            // Sandbox / bridge-infrastructure failures (spawn, pipes,
            // stream closed) → ProviderInternal.
            (
                sandbox_error("engine spawn failed: no node"),
                ErrorCategory::ProviderInternal,
            ),
            (
                sandbox_error("engine closed the stream"),
                ErrorCategory::ProviderInternal,
            ),
            (
                sandbox_error("request serialize failed: boom"),
                ErrorCategory::ProviderInternal,
            ),
            // The ok:false handler failure is contract-valid, so the cause
            // stays unstructured and lands in ProviderInternal too.
            (
                handler_failure("musicUrl", Some("vip required".to_owned())),
                ErrorCategory::ProviderInternal,
            ),
            (
                handler_failure("lyric", None),
                ErrorCategory::ProviderInternal,
            ),
            // Response-envelope violations → InvalidResponse.
            (
                response_contract_error("engine response parse failed: x"),
                ErrorCategory::InvalidResponse,
            ),
            (
                response_contract_error("engine response id mismatch (expected 1, got 2)"),
                ErrorCategory::InvalidResponse,
            ),
            // Missing contract-mandated result → UnsupportedOperation.
            (
                missing_result_error("engine returned no url"),
                ErrorCategory::UnsupportedOperation,
            ),
            (
                missing_result_error("engine returned no lyric"),
                ErrorCategory::UnsupportedOperation,
            ),
        ];
        for (error, category) in &cases {
            assert_eq!(error.category(), *category, "{error:?}");
            assert_eq!(error.provider_id(), Some("lx-js"), "{error:?}");
            assert!(
                !error.is_retryable(),
                "legacy catch-all was non-retryable; {error:?}"
            );
            assert!(
                error.detail().is_some(),
                "underlying text must be preserved: {error:?}"
            );
        }
        // Category layer only: the message texts survive byte-identically
        // (slice compatibility clause "消息文本不变").
        assert_eq!(
            handler_failure("musicUrl", Some("vip required".to_owned())).detail(),
            Some("musicUrl: vip required")
        );
        assert_eq!(
            handler_failure("lyric", None).detail(),
            Some("lyric: unknown engine error")
        );
        assert_eq!(
            missing_result_error("engine returned no url").detail(),
            Some("engine returned no url")
        );
    }

    /// The two envelope-violation sites (`read_response` parse + id check)
    /// are driven through the pure validator with real lines: unparseable
    /// payload and an out-of-order id both classify as `InvalidResponse`,
    /// and an in-order response passes through untouched.
    #[test]
    fn envelope_violations_classify_as_invalid_response() {
        let parse = parse_response_line("not json", 1).unwrap_err();
        assert_eq!(parse.category(), ErrorCategory::InvalidResponse);
        assert!(
            parse
                .detail()
                .unwrap()
                .starts_with("engine response parse failed:"),
            "got {parse:?}"
        );

        let line = r#"{"id":2,"ok":true,"result":{}}"#;
        let mismatch = parse_response_line(line, 1).unwrap_err();
        assert_eq!(mismatch.category(), ErrorCategory::InvalidResponse);
        assert_eq!(
            mismatch.detail(),
            Some("engine response id mismatch (expected 1, got 2)")
        );

        let response = parse_response_line(line, 2).expect("in-order response");
        assert_eq!(response.id, 2);
        assert!(response.ok);
    }

    // ---- Answer reading and the text of a dead child, without a child ----

    /// One answer per line, a last line without a newline included, the end
    /// of the output reported as `None`.
    #[test]
    fn answers_are_read_one_line_at_a_time() {
        let mut reader = Cursor::new(b"{\"id\":1}\n{\"id\":2}");
        assert_eq!(
            read_answer(&mut reader),
            Some(Answer::Line("{\"id\":1}\n".to_owned()))
        );
        assert_eq!(
            read_answer(&mut reader),
            Some(Answer::Line("{\"id\":2}".to_owned()))
        );
        assert!(read_answer(&mut reader).is_none());
        let mut empty = Cursor::new(b"");
        assert!(read_answer(&mut empty).is_none());
    }

    /// A line past the limit is cut off and reported, never buffered whole.
    #[test]
    fn an_answer_past_the_limit_is_not_buffered() {
        let mut bytes = vec![b'x'; MAX_ANSWER_BYTES as usize + 8];
        bytes.push(b'\n');
        let mut reader = Cursor::new(bytes);
        assert!(matches!(read_answer(&mut reader), Some(Answer::TooLong)));
    }

    // ---- stdout carries the protocol only, without a child ----

    /// A line is an envelope when it parses as a response. Anything else on
    /// stdout is the user script's own output, whatever its shape.
    #[test]
    fn only_a_response_line_is_an_envelope() {
        assert!(is_envelope(
            r#"{"id":1,"ok":true,"result":{"lyric":"hello"}}"#
        ));
        assert!(is_envelope(
            "  {\"id\": 7, \"ok\": false, \"error\": \"vip required\"}  "
        ));
        assert!(!is_envelope("resolving song-1 320k"));
        assert!(!is_envelope(r#"{"id":1}"#), "no ok field is not a response");
        assert!(!is_envelope(r#"{"ok":true}"#), "no id is not a response");
        assert!(!is_envelope(r#"["resolving","song-1"]"#));
        assert!(!is_envelope("42"));
        assert!(!is_envelope(""));
    }

    /// The queue between the reader thread and the engine holds at most 8
    /// answers, written out here rather than read from the constant, so a
    /// queue that grew would fail this: the ninth send waits until one is
    /// taken.
    #[test]
    fn the_answer_queue_holds_a_bounded_number_of_answers() {
        let (sender, answers) = answer_channel();
        let line = |id: u64| Answer::Line(format!(r#"{{"id":{id},"ok":true}}"#) + "\n");
        for id in 0..8u64 {
            sender
                .try_send(line(id))
                .expect("one of the eight slots is free");
        }
        assert!(
            matches!(sender.try_send(line(8)), Err(mpsc::TrySendError::Full(_))),
            "the ninth answer must wait"
        );
        assert_eq!(answers.try_recv(), Ok(line(0)));
        sender
            .try_send(line(8))
            .expect("a taken answer frees a slot");
    }

    /// The reader queues response envelopes and drops every other line, so a
    /// user script's output never stands between a request and its answer.
    #[test]
    fn the_reader_drops_what_is_not_an_envelope() {
        let (sender, answers) = answer_channel();
        let mut output = Cursor::new(
            b"resolving a\n\
             {\"id\":1,\"ok\":true,\"result\":{\"lyric\":\"x\"}}\n\
             {\"id\":2}\n\
             not json\n",
        );
        assert!(!forward_answers(&mut output, &sender));
        assert_eq!(
            answers.try_recv(),
            Ok(Answer::Line(
                "{\"id\":1,\"ok\":true,\"result\":{\"lyric\":\"x\"}}\n".to_owned()
            ))
        );
        assert!(answers.try_recv().is_err(), "no other line was queued");
    }

    /// A line past the limit is still reported: it is queued and it ends the
    /// reading.
    #[test]
    fn the_reader_reports_a_line_past_the_limit() {
        let (sender, answers) = answer_channel();
        let mut bytes = b"{\"id\":1,\"ok\":true}\n".to_vec();
        bytes.extend(std::iter::repeat_n(b'x', MAX_ANSWER_BYTES as usize + 8));
        bytes.push(b'\n');
        bytes.extend_from_slice(b"{\"id\":3,\"ok\":true}\n");
        assert!(forward_answers(&mut Cursor::new(bytes), &sender));
        assert_eq!(
            answers.try_recv(),
            Ok(Answer::Line("{\"id\":1,\"ok\":true}\n".to_owned()))
        );
        assert_eq!(answers.try_recv(), Ok(Answer::TooLong));
        assert!(answers.try_recv().is_err(), "nothing was read past it");
    }

    #[test]
    fn a_dead_child_is_reported_with_its_exit_status_and_stderr_tail() {
        assert_eq!(closed_message(None, ""), "engine closed the stream");
        assert_eq!(
            closed_message(None, "wrapper: boom\n"),
            "engine closed the stream: wrapper: boom"
        );
    }

    /// `ExitStatus` is built from the platform's raw wait status, so the
    /// status half of the text is pinned where that status is known.
    #[cfg(unix)]
    #[test]
    fn a_dead_child_is_reported_with_its_exit_status() {
        use std::os::unix::process::ExitStatusExt as _;
        let status = ExitStatus::from_raw(7 << 8);
        assert_eq!(
            closed_message(Some(status), "bye"),
            "engine closed the stream (exit status: 7): bye"
        );
    }
}

/// The engine against a real `node`, when there is one on `PATH`. Each test
/// skips where there is not.
#[cfg(test)]
mod node_tests {
    use super::*;
    use crate::ErrorCategory;

    /// `node` on `PATH`, or `None` where there is nothing to drive these tests.
    fn node_path() -> Option<PathBuf> {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .flat_map(|dir| [dir.join("node"), dir.join("node.exe")])
            .find(|candidate| candidate.is_file())
    }

    /// A user source in the shape the shipped wrapper calls.
    const USER_SOURCE: &str = r#"
const fs = require("fs");
const path = require("path");
exports.musicUrl = async (songId, quality) => {
  if (quality === "hang") return new Promise(() => {});
  if (quality === "fail") throw new Error("vip required");
  return "https://cdn.test/" + songId + "-" + quality + ".mp3";
};
exports.lyric = async (songId) => "[00:00.00]hello " + songId;
exports.search = async (keyword, page, limit) => {
  let outside;
  try {
    // A file that exists and is not the user source: the engine's own log
    // next to the wrapper.
    fs.readFileSync(path.join(path.dirname(process.argv[1]), "lx_engine_stderr.log"));
    outside = "read";
  } catch (error) {
    outside = "denied: " + String(error.code || error.message);
  }
  return { keyword, page, limit, env: Object.keys(process.env), outside };
};
"#;

    /// Answers one request with a lyric, prints to stderr, exits with 7.
    const ONE_ANSWER_WRAPPER: &str = r#"
process.stdin.setEncoding("utf8");
let buffered = "";
process.stdin.on("data", (chunk) => {
  buffered += chunk;
  const end = buffered.indexOf("\n");
  if (end < 0) return;
  const request = JSON.parse(buffered.slice(0, end));
  process.stdout.write(JSON.stringify({ id: request.id, ok: true, result: { lyric: "one answer" } }) + "\n");
  process.stderr.write("wrapper: leaving\n");
  process.exit(7);
});
"#;

    /// Logs while it works, the way an LX source gets debugged: through
    /// `console`, and through `process.stdout` itself.
    const CHATTY_SOURCE: &str = r#"
exports.musicUrl = async (songId, quality) => {
  console.log("resolving", songId, quality);
  console.debug("quality", quality);
  console.warn("slow source", songId);
  process.stdout.write("stdout write " + songId + "\n");
  return "https://cdn.test/" + songId + "-" + quality + ".mp3";
};
exports.lyric = async (songId) => {
  console.info("lyric for", songId);
  return "[00:00.00]lyric for " + songId;
};
exports.search = () => ({});
"#;

    /// Reaches stdout around the wrapper, with a write to the descriptor
    /// itself: plain text, then a JSON object that is not a response.
    const DESCRIPTOR_SOURCE: &str = r#"
const fs = require("fs");
exports.musicUrl = async (songId, quality) => {
  fs.writeSync(1, "descriptor write " + songId + "\n");
  return "https://cdn.test/" + songId + "-" + quality + ".mp3";
};
exports.lyric = async (songId) => {
  fs.writeSync(1, JSON.stringify({ lyric: "not a response" }) + "\n");
  return "[00:00.00]lyric for " + songId;
};
exports.search = () => ({});
"#;

    /// Answers every request with an id a hundred ahead of the request.
    const OFF_BY_HUNDRED_WRAPPER: &str = r#"
process.stdin.setEncoding("utf8");
let buffered = "";
process.stdin.on("data", (chunk) => {
  buffered += chunk;
  const end = buffered.indexOf("\n");
  if (end < 0) return;
  const request = JSON.parse(buffered.slice(0, end));
  process.stdout.write(JSON.stringify({ id: request.id + 100, ok: true, result: { lyric: "another request" } }) + "\n");
});
"#;

    /// One temp directory per test: the wrapper and the stderr log of one
    /// engine never meet another test's.
    struct Sandbox {
        dir: PathBuf,
    }
    impl Sandbox {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.subsec_nanos() as u64)
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "musid-dli-lx-{tag}-{}-{}",
                std::process::id(),
                (nanos << 8) ^ COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
        fn path(&self) -> String {
            self.dir.to_string_lossy().into_owned()
        }
        fn write(&self, name: &str, text: &str) -> String {
            let file = self.dir.join(name);
            std::fs::write(&file, text).unwrap();
            file.to_string_lossy().into_owned()
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn engine_on(node: &str, sandbox: &Sandbox, user_source: &str) -> NodeJsEngine {
        NodeJsEngine::spawn_with_source(node, user_source, &sandbox.path()).unwrap()
    }

    #[test]
    fn the_shipped_wrapper_runs_one_user_source_inside_the_sandbox() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("run");
        let user_source = sandbox.write("user_source.js", USER_SOURCE);
        let mut engine = engine_on(&node, &sandbox, &user_source);

        assert_eq!(
            engine.music_url("song", "320k").unwrap(),
            "https://cdn.test/song-320k.mp3"
        );
        assert_eq!(engine.lyric("song").unwrap(), "[00:00.00]hello song");
        let failure = engine.music_url("song", "fail").unwrap_err();
        assert_eq!(failure.category(), ErrorCategory::ProviderInternal);
        assert_eq!(failure.detail(), Some("musicUrl: vip required"));

        let result = engine.search("晴天", 1, 20).unwrap();
        assert_eq!(result["keyword"], "晴天");
        assert_eq!(result["page"], 1);
        // The two sandbox claims, answered by the script itself: it
        // inherited nothing from the parent's environment, and the only
        // file it may read is itself.
        assert_eq!(result["env"], json!([]), "{result}");
        assert!(
            result["outside"]
                .as_str()
                .is_some_and(|outside| outside.starts_with("denied:")),
            "{result}"
        );
    }

    #[test]
    fn a_handler_that_never_answers_times_out_and_stops_the_engine() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("hang");
        let user_source = sandbox.write("user_source.js", USER_SOURCE);
        let mut engine = engine_on(&node, &sandbox, &user_source);
        engine.set_timeout(Duration::from_millis(300));

        // The call runs on its own thread: an engine that never answers must
        // fail this test at a bound it names, not hang it.
        let started = Instant::now();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = engine.music_url("song", "hang").map(|_| ());
            let _ = sent.send((engine, result));
        });
        let (mut engine, result) = received
            .recv_timeout(Duration::from_secs(8))
            .expect("the call did not settle within 8 s");
        let error = result.unwrap_err();
        let waited = started.elapsed();
        assert!(matches!(error, Error::Timeout), "{error:?}");
        assert!(
            waited >= Duration::from_millis(300) && waited < Duration::from_secs(10),
            "waited {waited:?}"
        );

        // The engine cannot serve a later request: this answer would arrive
        // late and be read as that request's.
        let later = engine.lyric("song").unwrap_err();
        assert_eq!(later.category(), ErrorCategory::ProviderInternal);
        assert_eq!(
            later.detail(),
            Some("engine was stopped: a request timed out; start a new engine")
        );
        assert!(
            engine.child.lock().unwrap().is_none(),
            "the child must be gone"
        );
        assert!(engine.stdin.lock().unwrap().is_none());
    }

    #[test]
    fn the_shipped_wrapper_without_a_user_source_says_why_it_exits() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("nosource");
        let mut engine = NodeJsEngine::spawn(&node, WRAPPER_SCRIPT, &sandbox.path()).unwrap();

        let error = engine.music_url("song", "320k").unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ProviderInternal);
        assert_eq!(
            error.detail(),
            Some(
                "engine closed the stream (exit status: 2): lx-bridge wrapper: no user source. Pass its path as the argument after the wrapper (NodeJsEngine::spawn_with_source does)."
            )
        );
    }

    /// The shipped wrapper leaves with the host: once the host's end of the
    /// pipe is closed, the child is gone even though nothing killed it.
    #[cfg(unix)]
    #[test]
    fn the_child_exits_when_the_host_closes_its_end_of_the_pipe() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("pipe");
        let user_source = sandbox.write("user_source.js", USER_SOURCE);
        let mut engine = engine_on(&node, &sandbox, &user_source);
        assert_eq!(engine.lyric("song").unwrap(), "[00:00.00]hello song");
        // `try_wait` is also what reaps the child, so a process that has
        // exited counts as gone.
        let exited = |engine: &mut NodeJsEngine| {
            engine
                .child
                .lock()
                .unwrap()
                .as_mut()
                .is_some_and(|child| child.try_wait().is_ok_and(|status| status.is_some()))
        };
        assert!(!exited(&mut engine));

        *engine.stdin.lock().unwrap() = None;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !exited(&mut engine) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(exited(&mut engine), "the child outlived the closed pipe");
    }

    #[test]
    fn an_engine_that_exits_between_requests_is_reported_with_its_exit_status() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("exits");
        let mut engine = NodeJsEngine::spawn(&node, ONE_ANSWER_WRAPPER, &sandbox.path()).unwrap();

        assert_eq!(engine.lyric("song").unwrap(), "one answer");
        let error = engine.lyric("song").unwrap_err();
        assert_eq!(
            error.detail(),
            Some("engine closed the stream (exit status: 7): wrapper: leaving")
        );
        let later = engine.lyric("song").unwrap_err();
        assert_eq!(
            later.detail(),
            Some("engine was stopped: the engine process is gone; start a new engine")
        );
    }

    /// A user script that logs while it works answers every request in
    /// order: its output goes to stderr, where the host can read it, and
    /// never between a request and its answer.
    #[test]
    fn a_user_script_may_log_while_it_works() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("chatty");
        let user_source = sandbox.write("user_source.js", CHATTY_SOURCE);
        let mut engine = engine_on(&node, &sandbox, &user_source);

        assert_eq!(engine.lyric("a").unwrap(), "[00:00.00]lyric for a");
        assert_eq!(
            engine.music_url("a", "320k").unwrap(),
            "https://cdn.test/a-320k.mp3"
        );
        assert_eq!(
            engine.music_url("b", "128k").unwrap(),
            "https://cdn.test/b-128k.mp3"
        );
        assert_eq!(engine.lyric("b").unwrap(), "[00:00.00]lyric for b");
        let log = std::fs::read_to_string(sandbox.dir.join("lx_engine_stderr.log")).unwrap();
        for line in [
            "resolving a 320k",
            "quality 320k",
            "slow source a",
            "stdout write a",
            "lyric for a",
            "lyric for b",
        ] {
            assert!(
                log.contains(line),
                "{line:?} is missing from the engine log:\n{log}"
            );
        }
    }

    /// A script that writes to the stdout descriptor itself gets past the
    /// wrapper. The engine drops what is not a response, so the answers
    /// still arrive in order.
    #[test]
    fn output_that_reaches_stdout_past_the_wrapper_is_dropped() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("descriptor");
        let user_source = sandbox.write("user_source.js", DESCRIPTOR_SOURCE);
        let mut engine = engine_on(&node, &sandbox, &user_source);

        assert_eq!(
            engine.music_url("a", "320k").unwrap(),
            "https://cdn.test/a-320k.mp3"
        );
        assert_eq!(engine.lyric("a").unwrap(), "[00:00.00]lyric for a");
        assert_eq!(
            engine.music_url("b", "flac").unwrap(),
            "https://cdn.test/b-flac.mp3"
        );
        assert_eq!(engine.lyric("b").unwrap(), "[00:00.00]lyric for b");
    }

    /// An answer to another request ends the engine: the call fails with the
    /// mismatch, and every later call says the engine was stopped, because
    /// the next answer could not be told from a late one.
    #[test]
    fn an_answer_to_another_request_stops_the_engine() {
        let Some(node) = node_path() else {
            eprintln!("skipping: node is not on PATH");
            return;
        };
        let node = node.to_string_lossy().into_owned();
        let sandbox = Sandbox::new("mismatch");
        let mut engine =
            NodeJsEngine::spawn(&node, OFF_BY_HUNDRED_WRAPPER, &sandbox.path()).unwrap();

        let error = engine.lyric("song").unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidResponse);
        assert_eq!(
            error.detail(),
            Some("engine response id mismatch (expected 1, got 101)")
        );
        let later = engine.lyric("song").unwrap_err();
        assert_eq!(
            later.detail(),
            Some("engine was stopped: an answer arrived for another request; start a new engine")
        );
        assert!(
            engine.child.lock().unwrap().is_none(),
            "the child must be gone"
        );
    }
}
