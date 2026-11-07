//! Real terminal checks use only Python's standard library and a loopback provider.
#![cfg(unix)]

use std::process::Command;

use ev_client::{Client, Endpoint};

struct ServerGuard(Client);
impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

fn terminal_case(no_color: bool, compact: bool, detach: &str) {
    let root = tempfile::Builder::new()
        .prefix("ev-pty-")
        .tempdir()
        .unwrap();
    let _server = ServerGuard(Client::new(
        Endpoint::Socket(root.path().join("state/ev.sock")),
        "pty-test-cleanup",
    ));
    let output = Command::new("python3")
        .args(["-c", PTY_TEST, env!("CARGO_BIN_EXE_ev")])
        .arg(root.path())
        .arg(if no_color { "plain" } else { "color" })
        .arg(if compact { "compact" } else { "expanded" })
        .arg(detach)
        .output()
        .expect("terminal integration tests require python3");
    assert!(
        output.status.success(),
        "PTY test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn compact_terminal_no_color_keeps_input_separate_and_cleans_up() {
    terminal_case(true, true, "ctrl-d");
}

#[test]
fn compact_terminal_defaults_to_color_and_sanitizes_provider_output() {
    terminal_case(false, true, "ctrl-d");
}

#[test]
fn expanded_terminal_retains_tool_payloads() {
    terminal_case(true, false, "ctrl-d");
}

#[test]
fn observing_quit_restores_terminal_without_taking_control() {
    for (no_color, compact) in [(true, true), (false, true), (true, false)] {
        terminal_case(no_color, compact, "/quit");
    }
}

#[test]
fn observing_exit_alias_restores_terminal_without_taking_control() {
    for (no_color, compact) in [(true, true), (false, true), (true, false)] {
        terminal_case(no_color, compact, "/exit");
    }
}

#[test]
fn resume_applies_the_model_and_effort_it_is_given() {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let root = tempfile::Builder::new()
        .prefix("ev-pty-")
        .tempdir()
        .unwrap();
    let root = root.path();
    let home = root.join("home");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&home)
        .unwrap();
    std::io::Write::write_all(
        &mut std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(home.join("settings.json"))
            .unwrap(),
        br#"{"tailscale":false}"#,
    )
    .unwrap();
    let run = |program: &str, args: &[&str]| {
        Command::new(program)
            .args(args)
            .current_dir(root)
            .env("HOME", root)
            .env("EV_STATE", root.join("state"))
            .env("EV_HOME", &home)
            .env("CODEX_HOME", root.join("codex"))
            .env("TERM", "xterm-256color")
            .output()
            .unwrap()
    };
    let ev = env!("CARGO_BIN_EXE_ev");
    // any local command starts the server.
    assert!(run(ev, &["sessions"]).status.success());
    let client = Client::new(Endpoint::Socket(root.join("state/ev.sock")), "pty-test");
    let _server = ServerGuard(client.clone());
    let session = client
        .create(&ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: root.canonicalize().unwrap().to_string_lossy().into_owned(),
            ..ev_client::Create::default()
        })
        .unwrap();
    let output = run("python3", &["-c", RESUME_TEST, ev, &session.id]);
    assert!(
        output.status.success(),
        "PTY test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

const RESUME_TEST: &str = r"
import fcntl, os, pty, select, struct, sys, termios, time

binary, session = sys.argv[1:]
pid, master = pty.fork()
if pid == 0:
    os.execv(binary, [binary, 'resume', '--model', 'other-model', '--effort', 'high', session])
fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 100, 0, 0))
seen = b''
def command(line, expected):
    global seen
    # enter waits for session replay and keeps the draft until then.
    os.write(master, line)
    deadline = time.monotonic() + 15
    while expected not in seen:
        assert time.monotonic() < deadline, (expected, seen)
        os.write(master, b'\r')
        if select.select([master], [], [], 0.2)[0]:
            seen += os.read(master, 65536)
command(b'/model', b'ev: model: other-model')
command(b'/effort', b'ev: effort: high')
os.write(master, b'\x04')
os.waitpid(pid, 0)
";

/// Starting ev with a terminal on only some of its streams must fail at
/// once: reading a prompt from the terminal looks like a hang.
#[test]
fn a_partial_terminal_fails_rather_than_waiting_on_it() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new("python3")
        .args(["-c", PARTIAL_TERMINAL, env!("CARGO_BIN_EXE_ev")])
        .arg(root.path())
        .output()
        .expect("terminal integration tests require python3");
    assert!(
        output.status.success(),
        "PTY test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

const PARTIAL_TERMINAL: &str = r"
import os, pty, subprocess, sys
binary, root = sys.argv[1:]
master, slave = pty.openpty()
env = dict(os.environ, HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex', TERM='xterm-256color')
for name, stdout, term in (('pipe', subprocess.PIPE, 'xterm-256color'), ('dumb', slave, 'dumb')):
    process = subprocess.Popen([binary], cwd=root, env=dict(env, TERM=term), stdin=slave, stdout=stdout, stderr=subprocess.PIPE)
    try:
        process.wait(timeout=5)
    finally:
        process.kill()
    assert process.returncode == 1, (name, process.returncode)
    message = process.stderr.read().decode()
    assert 'ev ask' in message and 'terminal' in message, (name, message)
assert not os.path.exists(root+'/state'), 'no server is needed to refuse'
";

/// Runs one case of `CLIENT_NOTICES` against a private server and provider.
fn client_notice_case(case: &str) {
    let root = tempfile::Builder::new()
        .prefix("ev-pty-")
        .tempdir()
        .unwrap();
    let _server = ServerGuard(Client::new(
        Endpoint::Socket(root.path().join("state/ev.sock")),
        "pty-test-cleanup",
    ));
    let output = Command::new("python3")
        .args(["-c", CLIENT_NOTICES, env!("CARGO_BIN_EXE_ev")])
        .arg(root.path())
        .arg(case)
        .output()
        .expect("terminal integration tests require python3");
    assert!(
        output.status.success(),
        "PTY test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn detaching_says_what_keeps_running_and_how_to_return() {
    client_notice_case("detach");
}

#[test]
fn an_interrupt_names_the_shells_that_keep_running() {
    client_notice_case("interrupt");
}

#[test]
fn enter_on_an_empty_draft_takes_control_as_the_hint_says() {
    client_notice_case("control");
}

#[test]
fn a_lost_server_is_one_line_per_outage_and_a_crash_is_restarted() {
    client_notice_case("outage");
}

#[test]
fn model_and_effort_changes_are_acknowledged_and_checked_against_the_catalog() {
    client_notice_case("settings");
}

const CLIENT_NOTICES: &str = r"
import fcntl, http.client, http.server, json, os, pty, re, select, signal, socket
import struct, subprocess, sys, termios, threading, time

binary, root, case = sys.argv[1:]
for name in ('home', 'codex', 'config', 'data', 'state'):
    os.mkdir(os.path.join(root, name), 0o700)
def private_json(name, value):
    fd = os.open(os.path.join(root, 'home', name), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as file:
        json.dump(value, file)

class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def stream(self, delta, finish):
        first = {'choices':[{'index':0,'delta':dict(delta, role='assistant'),'finish_reason':None}]}
        last = {'choices':[{'index':0,'delta':{},'finish_reason':finish}]}
        for chunk in (first, last):
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
        self.wfile.write(b'data: [DONE]\n\n')
        self.wfile.flush()
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        text = json.dumps(body['messages'])
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        if 'RUN-SHELL' in text and not any(m.get('role') == 'tool' for m in body['messages']):
            arguments = json.dumps({'command':'sleep 20'})
            self.stream({'tool_calls':[{'index':0,'id':'c1','type':'function','function':{'name':'shell','arguments':arguments}}]}, 'tool_calls')
        elif 'HANG' in text:
            time.sleep(60)
        else:
            self.stream({'content':'fixture-answer'}, 'stop')
provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
threading.Thread(target=provider.serve_forever, daemon=True).start()
url = 'http://127.0.0.1:%d/v1' % provider.server_port
private_json('settings.json', {'tailscale':False})
private_json('providers.json', {
    'connections':[{'id':'fixture','name':'Fixture','adapter':'chat','base_url':url,'models':['fixture-model']}],
    'defaults':{'work':{'connection':'fixture','model':'fixture-model','enabled':True}}})
private_json('provider-fixture-auth.json', {'source':'key','adapter':'chat','destination':url,'key':'fixture-secret'})
env = {key: value for key, value in os.environ.items() if not key.startswith(('EV_', 'OPENAI_', 'ANTHROPIC_', 'CODEX_'))}
env.update(HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex',
           XDG_CONFIG_HOME=root+'/config', XDG_DATA_HOME=root+'/data', TERM='xterm-256color', NO_COLOR='1')

class UnixHTTP(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(5)
        self.sock.connect(root+'/state/ev.sock')
def request(method, path):
    connection = UnixHTTP('localhost')
    try:
        connection.request(method, path, b'', {'X-Ev-Client':'observer-qa', 'Content-Type':'application/json'})
        response = connection.getresponse()
        body = response.read()
        assert response.status == 200, (response.status, body)
        return json.loads(body) if method == 'GET' else None
    finally:
        connection.close()
def serve():
    return subprocess.Popen([binary, 'serve'], cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
def wait(predicate, label, limit=15):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        pump(0.05)
        try:
            if predicate(): return
        except OSError:
            pass
    raise AssertionError(label + '\n' + text())

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 200, 0, 0))
raw = bytearray()
def pump(timeout):
    ready, _, _ = select.select([master], [], [], timeout)
    if ready:
        try: raw.extend(os.read(master, 65536))
        except OSError: pass
def text(start=0):
    return re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', bytes(raw[start:])).decode(errors='replace')
def client(*args):
    return subprocess.Popen([binary, *args], cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
def session_id(start=0):
    return re.search(r'ev session ([a-f0-9]+)', text(start)).group(1)
def session(id):
    return next(s for s in request('GET', '/v1/sessions') if s['id'] == id)
def ended(process, label):
    wait(lambda: process.poll() is not None, label + ' exits')
    assert process.returncode == 0, (label, process.returncode)
    pump(0.1)

def detach():
    # a running turn: the notice must say it goes on, and how to reach it.
    start = len(raw)
    process = client('HANG')
    wait(lambda: 'ev session' in text(start) and session(session_id(start))['status'] == 'running', 'running')
    id = session_id(start)
    os.write(master, b'/help\r')
    wait(lambda: 'Commands:' in text(start), 'help')
    assert 'Ctrl-C clears the draft' in text(start) and 'keeps running' in text(start), text(start)
    os.write(master, b'\x03')
    ended(process, 'ctrl-c')
    assert re.search(r'ev: detached; session %s keeps running; ev resume %s returns' % (id, id), text(start)), text(start)
    assert session(id)['status'] == 'running', 'detaching must not stop the turn'
    # an idle session has nothing running to warn of.
    start = len(raw)
    process = client('plain question')
    wait(lambda: 'fixture-answer' in text(start), 'answer')
    id = session_id(start)
    wait(lambda: session(id)['status'] == 'idle', 'idle')
    os.write(master, b'\x04')
    ended(process, 'ctrl-d')
    assert 'ev: detached; ev resume %s returns' % id in text(start), text(start)
    assert 'keeps running' not in text(start), text(start)
    # a closed session cannot be returned to.
    start = len(raw)
    process = client()
    wait(lambda: 'ev session' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    time.sleep(0.2)
    os.write(master, b'/close\r')
    ended(process, 'close')
    assert 'detached' not in text(start) and 'ev resume' not in text(start), text(start)

def interrupt():
    start = len(raw)
    process = client('RUN-SHELL')
    wait(lambda: 'ev session' in text(start) and session(session_id(start)).get('shells') == 1, 'running shell')
    # the shell call is still waiting: the turn has not moved on.
    assert session(session_id(start))['status'] == 'running'
    os.write(master, b'\x1b')
    wait(lambda: 'turn interrupted' in text(start), 'interrupted')
    wait(lambda: '1 shell still running' in text(start), 'surviving shell named')
    assert session(session_id(start)).get('shells') == 1, 'an interrupt leaves shells running'
    os.write(master, b'/quit\r')
    ended(process, 'quit')

def control():
    start = len(raw)
    process = client('plain question')
    wait(lambda: 'fixture-answer' in text(start), 'answer')
    id = session_id(start)
    wait(lambda: session(id)['status'] == 'idle', 'idle')
    request('POST', '/v1/sessions/'+id+'/claim')
    wait(lambda: 'Enter takes control' in text(start), 'hint to take control')
    wait(lambda: session(id)['controller'] == 'observer-qa', 'claimed')
    mark = len(raw)
    os.write(master, b'\r')
    wait(lambda: session(id)['controller'] != 'observer-qa', 'Enter on an empty draft takes control')
    wait(lambda: 'taking control' in text(mark), 'taking control said')
    assert 'send the draft' not in text(mark), 'there is no draft to send: ' + text(mark)
    os.write(master, b'/quit\r')
    ended(process, 'quit')

def outage():
    start = len(raw)
    process = client()
    wait(lambda: 'ev session' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    id = session_id(start)
    time.sleep(0.2)
    # a crash leaves its socket behind and is restarted, which the client recovers from.
    server.kill()
    server.wait()
    wait(lambda: 'reconnected' in text(start), 'restarted after a crash')
    assert session(id)['status'] == 'idle'
    assert text(start).count('ev: disconnected') == 1, text(start)
    # a server told to stop stays stopped, however long the client retries.
    start = len(raw)
    subprocess.run([binary, 'stop'], cwd=root, env=env, check=True)
    deadline = time.monotonic() + 4
    while time.monotonic() < deadline:
        pump(0.05)
    assert not os.path.exists(root+'/state/ev.sock'), 'a client must not undo ev stop'
    assert text(start).count('ev: disconnected') == 1, text(start)
    assert 'voice' not in text(start), 'voice was never in use: ' + text(start)
    # the next ev command brings it back, and the client with it.
    subprocess.run([binary, 'sessions'], cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
    wait(lambda: 'reconnected' in text(start), 'reconnected after a restart')
    os.write(master, b'/quit\r')
    ended(process, 'quit')

def settings():
    start = len(raw)
    process = client('plain question')
    wait(lambda: 'fixture-answer' in text(start), 'answer')
    wait(lambda: session(session_id(start))['status'] == 'idle', 'idle')
    for line, applied, warning in [('/effort low', 'effort low applies', None),
                                   ('/effort bogus', 'effort bogus applies', 'minimal, low, medium, high'),
                                   ('/model fixture-model', 'model fixture-model applies', None),
                                   ('/model bogus-model', 'model bogus-model applies', 'fixture-model')]:
        mark = len(raw)
        os.write(master, (line + '\r').encode())
        wait(lambda: applied in text(mark), line + ' acknowledged')
        assert ('may fail' in text(mark)) == (warning is not None), text(mark)
        assert warning is None or warning in text(mark), text(mark)
    # a warned value still applies: the catalog does not list all a provider takes.
    mark = len(raw)
    os.write(master, b'/model\r')
    wait(lambda: 'ev: model: bogus-model' in text(mark), 'the model changed')
    os.write(master, b'/quit\r')
    ended(process, 'quit')

server = serve()
try:
    wait(lambda: request('GET', '/v1/info') is not None, 'server')
    globals()[case]()
finally:
    server.kill()
    server.wait()
    os.close(master)
    os.close(slave)
    provider.shutdown()
";

const PTY_TEST: &str = r#"
import codecs, errno, fcntl, http.client, http.server, json, os, pty, re, select, struct
import signal, socket, subprocess, sys, termios, threading, time

binary, root, mode, presentation, detach = sys.argv[1:]
with open(os.path.join(root, "sample.txt"), "w") as file:
    file.write("TOOL-PAYLOAD-MARKER\n")
for name in ('home', 'codex', 'config', 'data'):
    os.mkdir(os.path.join(root, name), 0o700)
def private_json(name, value):
    path = os.path.join(root, 'home', name)
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as file:
        json.dump(value, file)

release = threading.Event()
requested = threading.Event()
errors = []
answer = 'fixture-visible\x1b]0;PTY-INJECTED\x07\x1b[31m unsafe\x1b[0m\rOVERWRITE'
class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass
    def do_POST(self):
        try:
            self.connection.settimeout(5)
            body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            assert self.path == '/v1/chat/completions'
            assert body['model'] == 'fixture-model'
            assert any(m.get('content') == 'test prompt' for m in body['messages'])
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            if not any(m.get('role') == 'tool' for m in body['messages']):
                calls = [
                    {'index':0,'id':'read-direct','type':'function','function':{'name':'read_file','arguments':json.dumps({'path':'sample.txt'})}},
                    {'index':1,'id':'missing-direct','type':'function','function':{'name':'read_file','arguments':json.dumps({'path':'missing.txt'})}},
                    {'index':2,'id':'program','type':'function','function':{'name':'codemode','arguments':json.dumps({'source':'(call "read_file" {"path":"sample.txt"})'})}},
                ]
                chunk = {'choices':[{'index':0,'delta':{'role':'assistant','tool_calls':calls},'finish_reason':None}]}
                self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
                self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}\n\ndata: [DONE]\n\n')
                self.wfile.flush()
                return
            chunk = {'choices':[{'index':0,'delta':{'role':'assistant','content':answer},'finish_reason':None}]}
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
            self.wfile.flush()
            requested.set()
            assert release.wait(15), 'test did not release provider'
            self.wfile.write(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n')
            self.wfile.flush()
        except Exception as error:
            errors.append(repr(error))
            requested.set()
server = http.server.HTTPServer(('127.0.0.1', 0), Provider)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
url = 'http://127.0.0.1:%d/v1' % server.server_port
private_json('settings.json', {'tailscale':False})
private_json('providers.json', {
    'connections':[{'id':'fixture','name':'Fixture','adapter':'chat','base_url':url,'models':['fixture-model']}],
    'defaults':{'work':{'connection':'fixture','model':'fixture-model','enabled':True}}})
private_json('provider-fixture-auth.json', {'source':'key','adapter':'chat','destination':url,'key':'fixture-secret'})
env = dict(os.environ)
for key in list(env):
    if key.startswith(('EV_', 'OPENAI_', 'ANTHROPIC_', 'CODEX_')) or key in ('NO_COLOR', 'CLICOLOR', 'CLICOLOR_FORCE', 'FORCE_COLOR'):
        del env[key]
env.update(HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex',
           XDG_CONFIG_HOME=root+'/config', XDG_DATA_HOME=root+'/data', TERM='xterm-256color')
if mode == 'plain':
    env['NO_COLOR'] = '1'
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 100, 0, 0))
before = termios.tcgetattr(slave)
process = subprocess.Popen([binary, '--compact='+str(presentation == 'compact').lower(), '--provider', 'fixture', '--model', 'fixture-model', 'test prompt'],
    cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
raw = bytearray()
decoder = codecs.getincrementaldecoder('utf-8')(errors='replace')
# A small VT model checks the visible input and cursor, not redraw byte snapshots.
rows = [[]]
x = y = 0
pending = ''
def screen_feed(text):
    global x, y, pending
    pending += text
    while pending:
        if pending.startswith('\x1b['):
            match = re.match(r'\x1b\[([0-9;?]*)([ -/]*[@-~])', pending)
            if not match:
                return
            args, op = match.groups()
            pending = pending[match.end():]
            n = int(args.split(';')[0] or '1') if not args.startswith('?') else 1
            if op == 'A': y = max(0, y-n)
            elif op == 'B': y += n
            elif op == 'C': x += n
            elif op == 'D': x = max(0, x-n)
            elif op == 'G': x = max(0, n-1)
            elif op == 'J':
                assert args in ('', '0'), 'composer must not clear committed scrollback'
                while len(rows) <= y: rows.append([])
                rows[y] = rows[y][:x]
                del rows[y+1:]
            elif op == 'K':
                while len(rows) <= y: rows.append([])
                if args == '2': rows[y] = []
                else: rows[y] = rows[y][:x]
            continue
        char, pending = pending[0], pending[1:]
        if char == '\r': x = 0
        elif char == '\n': y += 1
        elif char == '\b': x = max(0, x-1)
        elif char >= ' ':
            while len(rows) <= y: rows.append([])
            while len(rows[y]) <= x: rows[y].append(' ')
            rows[y][x] = char
            x += 1

def line():
    return ''.join(rows[y]) if y < len(rows) else ''
def wait_for(predicate, label):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if predicate(): return
        ready, _, _ = select.select([master], [], [], 0.05)
        if ready:
            try: data = os.read(master, 65536)
            except OSError as error:
                if error.errno == errno.EIO: break
                raise
            if not data: break
            raw.extend(data)
            screen_feed(decoder.decode(data))
        if process.poll() is not None and not ready: break
    raise AssertionError(label + '\nline=' + repr(line()) + '\nraw=' + repr(bytes(raw)))
try:
    # The initial prompt is submitted only after replay is ready.
    wait_for(lambda: requested.is_set() and 'fixture-visible' in raw.decode(errors='replace'), 'streamed status')
    plain = re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', bytes(raw)).decode(errors='replace')
    assert 'sample.txt' in plain and 'missing.txt' in plain, plain
    assert ('TOOL-PAYLOAD-MARKER' not in plain) == (presentation == 'compact'), plain
    if presentation == 'compact':
        assert re.search(r'! read.*\[failed\]', plain), plain
        assert re.search(r'  · read', plain), 'missing nested code-mode row: ' + plain
        assert 'program' in plain, plain
        assert '(call "read_file"' not in plain, plain
    # Snapshot only committed rows, excluding the live status and composer.
    committed = [''.join(row) for row in rows[:max(0, y-3)]]
    def assert_committed():
        assert [''.join(row) for row in rows[:len(committed)]] == committed, 'committed rows changed'
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 60, 0, 0))
    os.kill(process.pid, signal.SIGWINCH)
    os.write(master, b'draft-marker')
    wait_for(lambda: 'draft-marker' in line(), 'visible draft')
    assert line().strip() == '> draft-marker', repr(line())
    assert x == len(line()), ('cursor must follow input', x, line())
    assert 'fixture-visible' not in line(), 'streaming preview overlaps input'
    assert y >= 3 and 'fixture-visible' in ''.join(rows[y-2]), 'preview must occupy its own row'
    assert not ''.join(rows[y-1]).strip() and not ''.join(rows[y-3]).strip(), 'preview must have blank lines above and below'
    assert_committed()
    release.set()
    wait_for(lambda: b'\x1b[31m unsafe' not in raw and sum('fixture-visible' in ''.join(row) for row in rows) >= 1 and 'draft-marker' in line() and '[fixture-visible' not in ''.join(rows[y-2]), 'completed output preserves draft')
    assert_committed()
    os.write(master, b'\x03')
    wait_for(lambda: line().strip() == '>', 'Ctrl-C clears draft')
    session_id = re.search(rb'ev session ([a-f0-9]+)', raw).group(1).decode()
    class UnixHTTP(http.client.HTTPConnection):
        def connect(self):
            self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            self.sock.settimeout(5)
            self.sock.connect(root+'/state/ev.sock')
    def request(method, path, payload=None):
        connection = UnixHTTP('localhost')
        try:
            connection.request(method, path, b'' if payload is None else json.dumps(payload).encode(), {'X-Ev-Client':'observer-qa', 'Content-Type':'application/json'})
            response = connection.getresponse()
            body = response.read()
            assert response.status == 200, (response.status, body)
            return json.loads(body) if method == 'GET' else None
        finally:
            connection.close()
    def session_info():
        return next(session for session in request('GET', '/v1/sessions') if session['id'] == session_id)
    def controller():
        return session_info()['controller']
    # Deliver real typed memory on the next turn; never simulate it with a prefix.
    request('POST', '/v1/memory/facts', {'level':'machine', 'text':'MEMORY-PTY-HIDDEN use private fixtures', 'pinned':True})
    committed = [''.join(row) for row in rows[:max(0, y-1)]]
    start = len(raw)
    os.write(master, b'second test prompt\r')
    wait_for(lambda: b'> second test prompt' in raw[start:] and session_info()['status'] == 'idle' and line().strip() == '>', 'second committed submission')
    if presentation == 'compact':
        wait_for(lambda: b'memory: 1 recalled' in raw[start:], 'typed compact memory receipt')
        assert b'MEMORY-PTY-HIDDEN' not in raw, 'compact memory body leaked'
    else:
        wait_for(lambda: b'MEMORY-PTY-HIDDEN' in raw[start:], 'expanded memory body')
    assert_committed()
    # The VT model ignores SGR: these byte assertions prove the style contract,
    # not the background's appearance in a real terminal.
    style = b'\x1b[38;2;38;38;38;48;2;248;248;248m'
    for prompt in (b'test prompt', b'second test prompt'):
        if mode == 'color':
            assert raw.count(style + b'> ' + prompt + b'\x1b[0m\r\n') == 1, 'submission not styled exactly once'
        else:
            assert style not in raw
    request('POST', '/v1/sessions/'+session_id+'/claim')
    wait_for(lambda: y >= 2 and 'observing' in ''.join(rows[y-2]), 'observe another controller')
    assert controller() == 'observer-qa'
    for command, marker in [('model', b'ev: model: fixture-model'), ('provider', b'ev: provider: fixture'),
                            ('effort', b'ev: effort: provider default'), ('help', b'Commands:')]:
        start = len(raw)
        os.write(master, ('/' + command + '\r').encode())
        wait_for(lambda: marker in raw[start:] and line().strip() == '>', 'read-only /' + command)
        assert b'usage:' not in raw[start:] and b'taking control' not in raw[start:], bytes(raw[start:])
        assert controller() == 'observer-qa', 'local query took control: /' + command
        assert y >= 2 and 'observing' in ''.join(rows[y-2]), 'local query left observing mode'
    start = len(raw)
    os.write(master, b'ordinary observer prompt\r')
    wait_for(lambda: b'taking control' in raw[start:] and line().strip() == '> ordinary observer prompt', 'ordinary prompt claims and keeps draft')
    wait_for(lambda: controller() != 'observer-qa', 'ordinary prompt takes controller ownership')
    os.write(master, b'\x03')
    wait_for(lambda: line().strip() == '>', 'clear unsent ordinary prompt')
    if detach != 'ctrl-d':
        request('POST', '/v1/sessions/'+session_id+'/claim')
        wait_for(lambda: y >= 2 and 'observing' in ''.join(rows[y-2]), 'observe before '+detach)
        before_exit = session_info()
        assert before_exit['controller'] == 'observer-qa'
    start = len(raw)
    os.write(master, b'\x04' if detach == 'ctrl-d' else (detach+'\r').encode())
    wait_for(lambda: b'\x1b[?2004l' in raw[start:], detach+' restores terminal')
    process.wait(timeout=5)
    assert process.returncode == 0, process.returncode
    restored = termios.tcgetattr(slave)
    expected = before.copy()
    if sys.platform == 'darwin':
        # Darwin sets PENDIN when canonical input resumes after exact tcsetattr.
        restored[3] &= ~termios.PENDIN
        expected[3] &= ~termios.PENDIN
    assert restored == expected, ('raw terminal mode was not restored', mode, presentation, detach, before, restored)
    if detach != 'ctrl-d':
        after_exit = session_info()
        assert after_exit['controller'] == 'observer-qa', detach+' took control'
        for field in ('status', 'turn', 'archive'):
            assert after_exit.get(field) == before_exit.get(field), (detach, field, before_exit.get(field), after_exit.get(field))
        assert b'taking control' not in raw[start:], bytes(raw[start:])
    assert b'\x1b[?2004l' in raw, 'bracketed paste not disabled'
    assert not re.search(rb'\x1b\[\?(?:1049|1047|47)[hl]', raw), 'alternate screen used'
    assert b'\x1b]0;PTY-INJECTED' not in raw, 'provider OSC escaped sanitization'
    assert b'\x1b[31m unsafe' not in raw, 'provider SGR escaped sanitization'
    assert b'\rOVERWRITE' not in raw, 'provider carriage return escaped sanitization'
    sgr = re.findall(rb'\x1b\[[0-9;]*m', raw)
    assert (not sgr) if mode == 'plain' else bool(sgr), ('unexpected color policy', sgr)
    assert not errors, errors
finally:
    release.set()
    if process.poll() is None:
        process.kill()
    process.wait(timeout=5)
    os.close(master)
    os.close(slave)
    server.shutdown()
    server.server_close()
    thread.join(timeout=5)
"#;
