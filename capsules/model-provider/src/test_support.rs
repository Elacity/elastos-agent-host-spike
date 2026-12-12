use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

static TEST_ROOT_COUNTER: AtomicU64 = AtomicU64::new(1);
const TEST_ROOT_PREFIX: &str = "model-provider-";
/// Bounds a hang only: every test wait ends on its condition, so load must not trip it.
pub(crate) const FIXTURE_EVENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

thread_local! {
    static TEST_ROOT_REGISTRY: TestRootRegistry = TestRootRegistry::default();
    static TEST_REQUEST_IDS: RefCell<std::collections::BTreeMap<String, String>> = RefCell::default();
}

/// Adapter faults reach a run terminal as a public error without their detail.
/// The detail stays a test-only observation, keyed by run id so one test's
/// refusal cannot stand in for another's.
#[allow(dead_code)]
static ADAPTER_DETAILS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

#[allow(dead_code)]
pub(crate) fn record_adapter_detail(run_id: &str, detail: Option<&str>) {
    let Some(detail) = detail else { return };
    ADAPTER_DETAILS
        .lock()
        .unwrap()
        .push((run_id.to_string(), detail.to_string()));
}

#[allow(dead_code)]
pub(crate) fn adapter_detail_for(run_id: &str) -> Option<String> {
    ADAPTER_DETAILS
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|(id, _)| id == run_id)
        .map(|(_, detail)| detail.clone())
}

/// Each named creation keeps one time and nonce across retries and changed input.
pub(crate) fn fixture_model_request_id(label: &str) -> String {
    if elastos_model_contract::model_request_issued_ms(label).is_some() {
        return label.to_string();
    }
    TEST_REQUEST_IDS.with(|ids| {
        ids.borrow_mut()
            .entry(label.to_string())
            .or_insert_with(|| {
                let issued = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as u64;
                fixture_model_request_id_at(label, issued)
            })
            .clone()
    })
}

pub(crate) fn fixture_model_request_id_at(label: &str, issued_ms: u64) -> String {
    use sha2::Digest as _;
    let nonce = sha2::Sha256::digest(label.as_bytes());
    format!(
        "model-v1:{issued_ms}:fixture-{}-{nonce:x}",
        std::process::id()
    )
}

#[derive(Default)]
struct TestRootRegistry {
    roots: RefCell<Vec<PathBuf>>,
    #[cfg(unix)]
    brokers: RefCell<Vec<std::process::Child>>,
    broker_paths: RefCell<Vec<PathBuf>>,
}

impl Drop for TestRootRegistry {
    fn drop(&mut self) {
        #[cfg(unix)]
        for broker in self.brokers.get_mut().iter_mut() {
            if broker.try_wait().unwrap().is_none() {
                unsafe {
                    libc::kill(broker.id() as i32, libc::SIGTERM);
                }
                broker.wait().unwrap();
            }
        }
        for path in self.broker_paths.get_mut().iter() {
            for path in [
                path.clone(),
                PathBuf::from(format!("{}.engine", path.display())),
            ] {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => panic!("fixture socket cleanup: {error}"),
                }
            }
        }
        let roots = self.roots.get_mut();
        while let Some(root) = roots.pop() {
            if !is_registered_model_provider_root(&root) {
                panic!(
                    "invalid model-provider test root registered for cleanup: {}",
                    root.display()
                );
            }
            match std::fs::remove_dir_all(&root) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => panic!(
                    "failed to remove model-provider test root {}: {err}",
                    root.display()
                ),
            }
        }
    }
}

pub(crate) fn temp_root_path(prefix: &str, label: &str) -> PathBuf {
    assert!(
        prefix.starts_with(TEST_ROOT_PREFIX),
        "model-provider test root prefix must start with {TEST_ROOT_PREFIX}"
    );
    let root = std::env::temp_dir().join(format!(
        "{prefix}-{label}-{}-{}",
        std::process::id(),
        TEST_ROOT_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    assert!(
        is_registered_model_provider_root(&root),
        "model-provider test root must remain under temp_dir with {TEST_ROOT_PREFIX} prefix: {}",
        root.display()
    );
    TEST_ROOT_REGISTRY.with(|registry| {
        registry.roots.borrow_mut().push(root.clone());
    });
    root
}

#[cfg(unix)]
pub(crate) fn sha256_file(path: &Path) -> String {
    use sha2::Digest as _;

    let mut file = std::fs::File::open(path).unwrap();
    let mut hasher = sha2::Sha256::new();
    let mut buffer = [0u8; 128 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer).unwrap();
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// GGUF metadata with llama geometry and no tensors.
pub(crate) fn fake_gguf(
    layers: u32,
    embedding: u32,
    heads: u32,
    kv_heads: u32,
    feed_forward: u32,
    vocabulary: u64,
) -> Vec<u8> {
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let numbers = [
        ("llama.block_count", layers),
        ("llama.embedding_length", embedding),
        ("llama.attention.head_count", heads),
        ("llama.attention.head_count_kv", kv_heads),
        ("llama.feed_forward_length", feed_forward),
    ];
    let mut out = b"GGUF".to_vec();
    out.extend(3_u32.to_le_bytes());
    out.extend(0_u64.to_le_bytes());
    out.extend((numbers.len() as u64 + 2).to_le_bytes());
    string(&mut out, "general.architecture");
    out.extend(8_u32.to_le_bytes());
    string(&mut out, "llama");
    for (key, value) in numbers {
        string(&mut out, key);
        out.extend(4_u32.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    string(&mut out, "tokenizer.ggml.tokens");
    out.extend(9_u32.to_le_bytes());
    out.extend(8_u32.to_le_bytes());
    out.extend(vocabulary.to_le_bytes());
    for _ in 0..vocabulary {
        string(&mut out, "t");
    }
    out
}

#[cfg(unix)]
pub(crate) fn write_fake_llama_server(root: &Path, mode: &str) -> (PathBuf, PathBuf, PathBuf) {
    let engine = root.join("bin/fake-llama-server");
    let model = root.join("models/fake.gguf");
    let events = root.join("models/fake.events");
    std::fs::create_dir_all(engine.parent().unwrap()).unwrap();
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    // Write the script from a child process. A writer fd opened here could be
    // copied into another test thread's concurrent fork and make exec of this
    // script fail with ETXTBSY until that child execs.
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(&engine)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut writer.stdin.take().unwrap(),
        br#"#!/usr/bin/python3
import signal
import sys

def arg(name):
    return sys.argv[sys.argv.index(name) + 1]

def sidecar(model, suffix):
    return model.rsplit('.', 1)[0] + suffix

# The run deadline can fire during start-up. Install the SIGTERM handler
# before the heavy imports so a slow start still records what the engine did.
events = sidecar(arg('-m'), '.events')
with open(sidecar(arg('-m'), '.mode'), encoding='utf-8') as stream:
    mode = stream.read().strip()

def record(value):
    with open(events, 'a', encoding='utf-8') as stream:
        stream.write(value + '\n')

def terminate(_signum, _frame):
    record('term')
    raise SystemExit(0)

term_ignored = False

def ignore_termination(_signum, _frame):
    global term_ignored
    term_ignored = True
    record('term_ignored')

if mode in ('ignore_term', 'timeout_ignore_term', 'stream_then_stall_ignore_term'):
    signal.signal(signal.SIGTERM, ignore_termination)
else:
    signal.signal(signal.SIGTERM, terminate)

import errno
import http.server
import socket
import socketserver
import json
import os
import pathlib
import subprocess
import threading
import time

model_path = pathlib.Path(arg('-m'))
socket_path = arg('--host')
alias = arg('--alias')
unresponsive = model_path.with_suffix('.unresponsive')
wrong_alias = model_path.with_suffix('.wrong-alias')
release = model_path.with_suffix('.release')

if mode == 'mutable_readiness':
    unresponsive.unlink(missing_ok=True)
    wrong_alias.unlink(missing_ok=True)

record('start:' + str(os.getpid()))
record('parent:' + str(os.getppid()))
if mode == 'loader_failure':
    record('loader_failure')
    print('libgomp.so.1: missing loader dependency', file=sys.stderr)
    raise SystemExit(127)
if mode in ('healthy_with_subtree', 'stream_then_stall_with_subtree'):
    subtree = subprocess.Popen([
        sys.executable,
        '-c',
        'import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(3600)',
    ])
    record('subtree:' + str(subtree.pid))
if mode in ('timeout', 'timeout_ignore_term'):
    # Never healthy. An ignored termination lasts until the test releases it.
    while not (term_ignored and release.exists()):
        time.sleep(0.025)
    raise SystemExit(0)

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, _format, *_args):
        pass

    def do_GET(self):
        if self.path == '/health':
            body = {'status': 'ok'}
        elif self.path == '/v1/models':
            if mode == 'slow_health':
                time.sleep(0.225)
            if unresponsive.exists():
                record('unresponsive')
                threading.Event().wait()
            model_id = 'wrong-model' if wrong_alias.exists() else alias
            body = {'object': 'list', 'data': [{'id': model_id, 'object': 'model'}]}
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        self.wfile.write(json.dumps(body).encode('utf-8'))

    def do_POST(self):
        if self.path not in ('/v1/chat/completions', '/v1/chat/completions/input_tokens'):
            self.send_error(404)
            return
        length = int(self.headers.get('Content-Length', '0'))
        body = json.loads(self.rfile.read(length))
        prompt = body['messages'][0]['content']
        if body.get('model') != alias or body.get('chat_template_kwargs') != {'enable_thinking': False}:
            self.send_error(400)
            return
        if self.path == '/v1/chat/completions/input_tokens':
            # A fixture tokenizer charges UTF-8 content and per-message template
            # markers. The pinned engine's endpoint owns exact production counts.
            count = sum(len(message['content'].encode('utf-8')) + 8 for message in body['messages'])
            if mode == 'zero_count':
                count = 0
            record('count:' + str(count))
            response = {'object': 'response.input_tokens', 'input_tokens': count}
            if mode == 'incomplete_count':
                del response['input_tokens']
            if mode == 'stalled_count':
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', '100')
                self.end_headers()
                self.wfile.write(b'{')
                self.wfile.flush()
                record('count_body_started')
                while True:
                    try:
                        self.wfile.write(b' ')
                        self.wfile.flush()
                    except (BrokenPipeError, ConnectionResetError):
                        record('count_disconnected')
                        return
                    time.sleep(0.025)
            data = json.dumps(response).encode('utf-8')
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        active = model_path.with_suffix('.active')
        if mode == 'active_after_disconnect' and prompt == 'stall':
            active.touch()
        record('request:' + prompt)
        event_socket = model_path.with_suffix('.signal')
        if event_socket.exists():
            with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as event:
                event.connect(event_socket.read_text())
                event.sendall(('request:' + prompt).encode('utf-8'))
        record('max_tokens:' + str(body.get('max_tokens')))
        if mode == 'crash_once' and prompt == 'crash':
            marker = model_path.with_suffix('.crashed')
            if not marker.exists():
                marker.write_text('crashed', encoding='utf-8')
                os._exit(17)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        if prompt == 'stall':
            if mode in ('stream_then_stall', 'stream_then_stall_with_subtree', 'stream_then_stall_ignore_term'):
                payload = json.dumps({'choices': [{'delta': {'content': 'first reply'}}]})
                self.wfile.write(('data: ' + payload + '\n\n').encode('utf-8'))
                self.wfile.flush()
                record('stream_delta')
            while True:
                try:
                    self.wfile.write(b': keepalive\n\n')
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError):
                    if mode == 'active_after_disconnect':
                        record('disconnected:stall')
                        while not release.exists():
                            time.sleep(0.025)
                        active.unlink()
                        record('work_stopped:stall')
                    record('cancelled')
                    return
                time.sleep(0.025)
        payload = json.dumps({'choices': [{'delta': {'content': 'reply:' + prompt}}]})
        self.wfile.write(('data: ' + payload + '\n\ndata: [DONE]\n\n').encode('utf-8'))
        self.wfile.flush()

class UnixServer(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
server = UnixServer(socket_path, Handler)
server.serve_forever()
"#,
    )
    .unwrap();
    assert!(writer.wait().unwrap().success());
    // SmolLM2-135M geometry, so memory admission sees a real profile.
    std::fs::write(&model, fake_gguf(30, 576, 9, 3, 1536, 1)).unwrap();
    std::fs::write(model.with_extension("mode"), mode.as_bytes()).unwrap();
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&model, std::fs::Permissions::from_mode(0o600)).unwrap();
    (engine, model, events)
}

#[cfg(unix)]
pub(crate) fn start_fake_runtime(engine: &Path, model: &Path) {
    start_fake_runtime_socket(engine, model, &fixture_socket_path(model));
}

#[cfg(unix)]
pub(crate) fn start_fake_runtime_socket(engine: &Path, model: &Path, socket: &Path) {
    if std::os::unix::net::UnixStream::connect(socket).is_ok() {
        return;
    }
    let root = engine.parent().unwrap().parent().unwrap();
    let broker_script = root.join("fixture-broker.py");
    std::fs::write(&broker_script, include_str!("fixture_engine_broker.py")).unwrap();
    TEST_ROOT_REGISTRY.with(|registry| {
        registry
            .broker_paths
            .borrow_mut()
            .push(socket.to_path_buf())
    });
    let broker = std::process::Command::new("/usr/bin/python3")
        .arg(broker_script)
        .arg(engine)
        .arg(model)
        .arg(socket)
        .spawn()
        .unwrap();
    TEST_ROOT_REGISTRY.with(|registry| registry.brokers.borrow_mut().push(broker));
    let deadline = std::time::Instant::now() + FIXTURE_EVENT_TIMEOUT;
    while std::os::unix::net::UnixStream::connect(socket).is_err() {
        TEST_ROOT_REGISTRY.with(|registry| {
            let mut brokers = registry.brokers.borrow_mut();
            assert!(
                brokers.last_mut().unwrap().try_wait().unwrap().is_none(),
                "fixture Runtime broker exited before listening"
            );
        });
        assert!(
            std::time::Instant::now() < deadline,
            "fixture Runtime broker failed to listen"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(unix)]
pub(crate) fn fixture_socket_path(model: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let pin = format!("{:x}", Sha256::digest(model.as_os_str().as_encoded_bytes()));
    PathBuf::from(format!(
        "/tmp/mp-{}-{}.sock",
        std::process::id(),
        &pin[..16]
    ))
}

fn is_registered_model_provider_root(path: &Path) -> bool {
    let temp_dir = std::env::temp_dir();
    let Ok(relative) = path.strip_prefix(&temp_dir) else {
        return false;
    };
    if relative.components().count() != 1 {
        return false;
    }
    relative
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.starts_with(TEST_ROOT_PREFIX))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::temp_root_path;
    use std::thread;

    #[test]
    fn registered_test_root_is_removed_when_thread_exits() {
        let root = thread::spawn(|| {
            let root = temp_root_path("model-provider-cleanup", "thread-exit");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("marker.txt"), b"marker").unwrap();
            root
        })
        .join()
        .unwrap();

        assert!(
            !root.exists(),
            "registered model-provider test root must be removed after thread exit: {}",
            root.display()
        );
    }
}
