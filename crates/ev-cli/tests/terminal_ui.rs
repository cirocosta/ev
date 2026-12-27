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

/// Runs a Python `script` on this test's ev, a private root, and `args`.
fn pty_script(script: &str, args: &[&str]) {
    let root = tempfile::Builder::new()
        .prefix("ev-pty-")
        .tempdir()
        .unwrap();
    let _server = ServerGuard(Client::new(
        Endpoint::Socket(root.path().join("state/ev.sock")),
        "pty-test-cleanup",
    ));
    let output = Command::new("python3")
        .args([
            "-c",
            &format!("{HELPERS}{script}"),
            env!("CARGO_BIN_EXE_ev"),
        ])
        .arg(root.path())
        .args(args)
        .output()
        .expect("terminal integration tests require python3");
    assert!(
        output.status.success(),
        "PTY test failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.stdout.is_empty() {
        eprint!("{}", String::from_utf8_lossy(&output.stdout));
    }
}

#[test]
fn transcript_styles_only_terminal_stdout_and_keeps_plain_and_json_exact() {
    client_notice_case("transcript");
}

#[test]
fn session_listings_fit_the_terminal_and_leave_tsv_alone() {
    client_notice_case("sessions");
}

#[test]
fn terminal_keys_during_markdown_replay_reach_the_first_live_draft() {
    pty_script(
        include_str!("approval_pty.py"),
        &[
            &ev_protocol::API.to_string(),
            "replay",
            include_str!("fixtures/replay.md"),
        ],
    );
}

#[test]
fn an_approval_retry_keeps_its_choice_and_the_newer_draft() {
    for scenario in ["refused", "lost-settled", "lost-next"] {
        pty_script(
            include_str!("approval_pty.py"),
            &[&ev_protocol::API.to_string(), scenario],
        );
    }
}

#[test]
fn switching_sessions_keeps_a_server_upgraded_since_attachment() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "navigation"],
    );
}

#[test]
fn a_current_api_peer_without_guarded_inputs_receives_no_session_writes() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "unsupported"],
    );
}

#[test]
fn passive_resume_observes_an_approval_without_claiming_or_answering() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "observe"],
    );
}

#[test]
fn observing_a_missing_local_server_leaves_the_state_directory_absent() {
    pty_script(
        r"
import pty, socket, subprocess, sys
binary, root = sys.argv[1:]
master, slave = pty.openpty()
state = root+'/state'
env = dict(os.environ, HOME=root, EV_STATE=state, EV_HOME=root+'/home', TERM='xterm-256color')
def observe(*flags):
    result = subprocess.run([binary, 'resume', '--observe', *flags, 'last'],
                            cwd=root, env=env, stdin=slave, stdout=slave, stderr=subprocess.PIPE, timeout=10)
    assert result.returncode == 1, result
    return result.stderr
for flags in ([], ['--remote', 'local']):
    error = observe(*flags)
    assert b'no local server is listening' in error and b'ev serve' in error and b'--remote NAME' in error, error
    assert not os.path.exists(state)
assert b'no local server is listening' not in observe('--remote', 'unknown-machine')
assert not os.path.exists(state)
os.mkdir(state)
with socket.socket(socket.AF_UNIX) as sock:
    sock.bind(state+'/ev.sock')
error = observe()
assert b'no local server is listening' in error, error
assert os.listdir(state) == ['ev.sock']
os.close(master)
os.close(slave)
",
        &[],
    );
}

#[test]
fn static_help_and_quit_work_before_the_first_live_frame() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "loading-help"],
    );
}

#[test]
fn ask_shows_live_wake_progress_only_on_plain_tty_stderr() {
    pty_script(ASK_WAKE, &[&ev_protocol::API.to_string()]);
}

const ASK_WAKE: &str = r"
import http.server, pty, queue, select, socketserver, subprocess, sys, threading, time
binary, root, api = sys.argv[1:]
os.makedirs(root+'/state')
os.makedirs(root+'/home', mode=0o700)
private_json('settings.json', {'tailscale': False})
env = dict(os.environ, HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex')
build = subprocess.check_output([binary, 'version'], env=env, text=True).split()[1]
sid = '0123456789abcdef0123456789abcdef'
path = '/v1/sessions/'+sid
stamp = '2026-11-13T00:00:00Z'
session = {'id': sid, 'cwd': '/', 'status': 'idle', 'updated': stamp, 'incarnation': 'selected'}
submitted = queue.Queue()
release = threading.Event()
start = 'Starting a new pod from the session\'s files'
progress = 'Importing session files'
class Handler(http.server.BaseHTTPRequestHandler):
    def address_string(self):
        return 'local fixture'
    def reply(self, body, mime='application/json'):
        self.send_response(200)
        self.send_header('Content-Type', mime)
        if self.path.startswith('/v1/sessions/') and '/events?' in self.path:
            self.send_header('X-Ev-Lineage', 'fixture-life')
        self.end_headers()
        self.wfile.write(body)
    def frame(self, kind, seq=None, **payload):
        event = dict(type=kind, time=stamp, **payload)
        if seq is not None:
            event['seq'] = seq
        self.wfile.write(json.dumps(event).encode()+b'\n')
    def do_GET(self):
        if self.path.startswith(path+'/events?'):
            self.reply(b'', 'application/x-ndjson')
            self.frame('session', 1, session=session)
            self.frame('live')
            inp = submitted.get(timeout=5)
            self.frame('input', 2, input=inp)
            self.frame('turn.start', 3, turn_start={'id':'t1'})
            self.frame('message', 4, message={'role':'user', 'text':inp['text'], 'input':inp['id']})
            for activity in [start, start, progress, '', progress, '']:
                self.frame('status', status={'activity':activity})
            assert release.wait(10), 'ask never showed progress during wake'
            self.frame('message', 5, message={'role':'assistant', 'text':'fixture answer'})
            self.frame('turn.end', 6, turn_end={'id':'t1', 'status':'done'})
        else:
            info = {'api':int(api), 'build':build, 'capabilities':['session-inputs-v3']}
            body = {'/v1/info':info, path:session, '/v1/sessions':[session]}[self.path]
            self.reply(json.dumps(body).encode())
    def do_POST(self):
        assert self.path == path+'/commands', self.path
        cmd = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        kind = cmd.pop('type')
        assert cmd.pop('expected_incarnation') == session['incarnation']
        if kind == 'input.submit':
            submitted.put(cmd)
            self.reply(json.dumps({'seq':2, 'lineage':'journal', 'input':{'id':cmd['id'], 'seq':2}}).encode())
            return
        else:
            assert kind == 'control.claim', cmd
        self.reply(b'{}')
server = socketserver.ThreadingUnixStreamServer(root+'/state/ev.sock', Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
for tty, as_json in [(True, False), (False, False), (True, True)]:
    release.clear()
    master, slave = pty.openpty()
    args = [binary, 'ask', '--id', sid, 'wake'] + (['--json'] if as_json else [])
    with subprocess.Popen(args, env=env, cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=slave if tty else subprocess.PIPE) as process:
        stderr = b''
        try:
            if tty and not as_json:
                deadline = time.monotonic()+5
                while stderr.count(progress.encode()) < 2 and time.monotonic() < deadline:
                    if select.select([master], [], [], 0.05)[0]:
                        stderr += os.read(master, 4096)
            during_wake = stderr
            release.set()
            stdout, piped = process.communicate(timeout=5)
            if tty:
                while select.select([master], [], [], 0)[0]:
                    stderr += os.read(master, 4096)
            else:
                stderr = piped
            assert process.returncode == 0, (stdout, stderr)
            expected = [f'ev: session {sid}']
            if tty and not as_json:
                assert during_wake.count(progress.encode()) == 2, ('status while wake is pending', during_wake)
                expected.extend(['ev: '+start, 'ev: '+progress, 'ev: '+progress])
            assert stderr.decode().splitlines() == expected, stderr
            if as_json:
                result = json.loads(stdout)
                assert (result['status'], result['answer']) == ('done', 'fixture answer'), result
            else:
                assert stdout == b'fixture answer\n', stdout
        finally:
            release.set()
            if process.poll() is None:
                process.kill()
            os.close(slave)
            os.close(master)
";

fn terminal_case(no_color: bool, compact: bool, detach: &str) {
    let color = if no_color { "plain" } else { "color" };
    let presentation = if compact { "compact" } else { "expanded" };
    pty_script(PTY_TEST, &[color, presentation, detach]);
}

/// What both clients of a server need; `root` is set by each script.
const HELPERS: &str = r"
import http.client, json, os, signal, socket, time
def await_prompt(pid, raw, pump):
    # The client records a prompt after flushing it, and drops an Enter, Tab or
    # Esc read before that. One thread does both, and erases only a composer it
    # has recorded, so an erase from here on means the prompt takes those keys.
    # A resize repaints without a key; repeat it until the client listens.
    start = len(raw)
    deadline = time.monotonic() + 15
    while raw.find(b'\r\x1b[2K', start) < 0:
        assert time.monotonic() < deadline, ('no repaint', bytes(raw[-1200:]))
        os.kill(pid, signal.SIGWINCH)
        pump(0.05)
def private_json(name, value):
    fd = os.open(os.path.join(root, 'home', name), os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as file:
        json.dump(value, file)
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
";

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
    // the Ctrl-D cases already cover color and tool presentation.
    terminal_case(true, true, "/quit");
}

#[test]
fn observing_exit_alias_restores_terminal_without_taking_control() {
    terminal_case(true, true, "/exit");
}

/// Starting ev with a terminal on only some of its streams must fail at
/// once: reading a prompt from the terminal looks like a hang.
#[test]
fn a_partial_terminal_fails_rather_than_waiting_on_it() {
    pty_script(PARTIAL_TERMINAL, &[]);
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
    pty_script(CLIENT_NOTICES, &[case]);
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
fn a_pending_file_approval_shows_the_proposal_live_and_on_resume() {
    client_notice_case("file_approval");
}

#[test]
fn plan_preview_distinguishes_the_presented_revision_from_new_edits() {
    client_notice_case("plan_preview");
}

#[test]
fn a_pending_plan_preview_allows_goal_commands_and_drops_results_from_the_old_session() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "preview"],
    );
}

#[test]
fn refreshed_goal_state_is_not_required_to_protect_a_goal_draft() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "goal-draft"],
    );
}

#[test]
fn an_observer_cannot_take_control_to_clear_an_unseen_goal() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "goal-observer"],
    );
}

#[test]
fn an_unseen_goal_cannot_be_overwritten_by_a_stale_start() {
    pty_script(
        include_str!("approval_pty.py"),
        &[&ev_protocol::API.to_string(), "goal-start"],
    );
}

#[test]
fn a_clipped_shell_draft_names_the_action_before_enter() {
    client_notice_case("shell_draft");
}

#[test]
fn a_direct_shell_result_is_committed_once_live_and_on_reattach() {
    client_notice_case("human_shell");
}

#[test]
fn recorded_shell_output_keeps_its_gutter_in_a_split_pane() {
    client_notice_case("recorded_output");
}

#[test]
fn a_full_line_of_recorded_output_preserves_the_next_key() {
    client_notice_case("long_output");
}

#[test]
fn only_enter_on_a_draft_takes_control() {
    client_notice_case("control");
}

#[test]
fn the_displayed_question_accepts_each_intentional_answer() {
    client_notice_case("prompt_input");
}

#[test]
fn a_disconnected_question_keeps_local_status_and_detach_available() {
    client_notice_case("question_outage");
}

#[test]
fn status_stays_local_and_labels_a_disconnected_or_replaying_snapshot() {
    client_notice_case("status_freshness");
}

#[test]
fn a_lost_server_is_one_line_per_outage_and_is_left_for_others_to_restart() {
    client_notice_case("outage");
}

#[test]
fn resume_applies_the_model_and_effort_it_is_given() {
    client_notice_case("resume");
}

#[test]
fn model_and_effort_changes_are_acknowledged_and_checked_against_the_catalog() {
    client_notice_case("settings");
}

#[test]
fn streamed_text_does_not_hide_that_this_client_observes() {
    client_notice_case("streaming");
}

#[test]
fn a_closed_stderr_does_not_fail_a_finished_close() {
    client_notice_case("close_stderr");
}

#[test]
fn terminal_completes_the_recorded_skill_and_shows_its_declared_name() {
    client_notice_case("skills");
}

#[test]
fn a_terminal_reporting_no_width_still_shows_the_draft() {
    client_notice_case("zero_columns");
}

const CLIENT_NOTICES: &str = r"
import fcntl, http.server, json, os, pty, re, select, signal
import struct, subprocess, sys, termios, threading, time

binary, root, case = sys.argv[1:]
for name in ('home', 'codex', 'config', 'data', 'state'):
    os.mkdir(os.path.join(root, name), 0o700)

ask_requested, show_question = threading.Event(), threading.Event()
received_replies = []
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
        elif 'PREVIEW-FILE' in text and not any(m.get('role') == 'tool' for m in body['messages']):
            args = {'path':'sample.txt', 'content':'**literal preview**\n  \u202e\x1b[2J'}
            self.stream({'tool_calls':[{'index':0,'id':'change','type':'function','function':{'name':'write_file','arguments':json.dumps(args)}}]}, 'tool_calls')
        elif 'ASK-TWO-PARTS' in text and not any(m.get('role') == 'tool' for m in body['messages']):
            ask_requested.set()
            assert show_question.wait(15)
            args = {'questions':[{'question':'Which directory?','options':[{'title':'src'},{'title':'tests'}]},
                                 {'question':'Which branch?','multiple':True,'options':[{'title':'main'},{'title':'topic'}]}]}
            self.stream({'tool_calls':[{'index':0,'id':'questions','type':'function','function':{'name':'ask','arguments':json.dumps(args)}}]}, 'tool_calls')
        elif 'ASK-TWO-PARTS' in text:
            received_replies.extend(m.get('content', '') for m in body['messages'] if m.get('role') == 'tool')
            self.stream({'content':'fixture-answer'}, 'stop')
        elif 'READ-BACK' in text:
            self.stream({'content':'**Passed** all the tests without retries.'}, 'stop')
        elif 'PLAN-PREVIEW' in text and not any(m.get('role') == 'tool' for m in body['messages']):
            self.stream({'tool_calls':[{'index':0,'id':'present','type':'function','function':{'name':'present_plan','arguments':'{}'}}]}, 'tool_calls')
        elif 'HANG' in text:
            time.sleep(60)
        elif 'PARTIAL' in text:
            chunk = {'choices':[{'index':0,'delta':{'role':'assistant','content':'first line\npartial-text\n\n'},'finish_reason':None}]}
            self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
            self.wfile.flush()
            time.sleep(60)
        else:
            self.stream({'content':'fixture-answer'}, 'stop')
provider = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider)
threading.Thread(target=provider.serve_forever, daemon=True).start()
url = 'http://127.0.0.1:%d/v1' % provider.server_port
private_json('settings.json', {'tailscale':False})
private_json('providers.json', {
    'connections':[{'id':'fixture','name':'Fixture','adapter':'chat','base_url':url,'models':['fixture-model']},
                   {'id':'other','name':'Other','adapter':'chat','base_url':url,'models':['other-model']}],
    'defaults':{'work':{'connection':'fixture','model':'fixture-model'}}})
private_json('provider-fixture-auth.json', {'source':'key','adapter':'chat','destination':url,'key':'fixture-secret'})
private_json('provider-other-auth.json', {'source':'key','adapter':'chat','destination':url,'key':'fixture-secret'})
env = {key: value for key, value in os.environ.items() if not key.startswith(('EV_', 'OPENAI_', 'ANTHROPIC_', 'CODEX_'))}
env.update(HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex',
           XDG_CONFIG_HOME=root+'/config', XDG_DATA_HOME=root+'/data', TERM='xterm-256color', NO_COLOR='1')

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
    if not ready:
        return False
    try:
        chunk = os.read(master, 65536)
    except OSError:
        return False
    raw.extend(chunk)
    return bool(chunk)
def text(start=0):
    return re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', bytes(raw[start:])).decode(errors='replace')
attached = None
def client(*args):
    global attached
    attached = subprocess.Popen([binary, *args], cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
    return attached
def press(keys):
    await_prompt(attached.pid, raw, pump)
    os.write(master, keys)
def session_id(start=0):
    return re.search(r'session:\s+([a-f0-9]+)', text(start)).group(1)
def session(id):
    return request('GET', '/v1/sessions/'+id)
def ended(process, label):
    wait(lambda: process.poll() is not None, label + ' exits')
    assert process.returncode == 0, (label, process.returncode)
    # the parent keeps the slave open for the next client, so drain without waiting for EOF.
    deadline = time.monotonic() + 5
    while pump(0.05):
        assert time.monotonic() < deadline, (label + ' output did not drain', text())

def enter(line, expected):
    # enter waits for session replay and keeps the draft until then.
    mark = len(raw)
    os.write(master, line)
    deadline = time.monotonic() + 15
    while expected not in text(mark):
        assert time.monotonic() < deadline, (expected, text(mark))
        os.write(master, b'\r')
        pump(0.2)

def detach():
    # a running turn: the notice must say it goes on, and how to reach it.
    start = len(raw)
    process = client('HANG')
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'running', 'running')
    id = session_id(start)
    enter(b'/help', 'Commands:')
    assert 'Ctrl-C clears the draft' in text(start) and 'keeps running' in text(start), text(start)
    wait(lambda: '[waiting for fixture-model]' in text(start), 'terminal sees the active turn')
    mark = len(raw)
    os.write(master, b'\x03')
    ended(process, 'ctrl-c')
    assert 'ev: detached. Work keeps running.' in text(mark), text(mark)
    assert 'Esc to interrupt' in text(mark), text(mark)
    assert '\r\n  ev resume %s\r\n' % id in text(mark), (text(mark), bytes(raw[mark:]))
    assert session(id)['status'] == 'running', 'detaching must not stop the turn'
    # an idle session has nothing running to warn of.
    start = len(raw)
    process = client('plain question')
    wait(lambda: 'fixture-answer' in text(start), 'answer')
    id = session_id(start)
    wait(lambda: session(id)['status'] == 'idle', 'idle')
    # a later journal record confirms the terminal has seen the turn end.
    press(b'/plan on\r')
    wait(lambda: 'ev: plan mode on' in text(start), 'terminal sees the completed turn')
    mark = len(raw)
    os.write(master, b'\x04')
    ended(process, 'ctrl-d')
    assert 'ev: detached\r\n  ev resume %s\r\n' % id in text(mark), (text(mark), bytes(raw[mark:]))
    assert 'keeps running' not in text(mark), (text(mark), bytes(raw[mark:]))
    # a closed session cannot be returned to.
    start = len(raw)
    process = client()
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    enter(b'/effort', 'ev: effort:')
    mark = len(raw)
    press(b'/close\r')
    ended(process, 'close')
    assert 'detached' not in text(mark) and 'ev resume' not in text(mark), (text(mark), bytes(raw[mark:]))

def tty_command(*args):
    mark = len(raw)
    process = subprocess.Popen([binary, *args], cwd=root, env=env,
                               stdin=subprocess.DEVNULL, stdout=slave, stderr=slave)
    ended(process, args[0])
    return bytes(raw[mark:]).replace(b'\r\n', b'\n')

def pipe(*args):
    return subprocess.check_output([binary, *args], cwd=root, env=env, stdin=subprocess.DEVNULL, timeout=10)

def sessions():
    title = 'Draft the notes for a new release'
    sid = json.loads(pipe('ask', '--json', title))['session'].encode()
    args = ('sessions', '--last', '1')
    plain = pipe(*args)
    assert plain.startswith(b'ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE\tPERMISSIONS\n' + sid + b'\t'), plain
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 80, 0, 0))
    rendered = tty_command(*args)
    assert b'\t' not in rendered and b'\x1b' not in rendered, rendered
    assert len(rendered.splitlines()) == 2 and max(map(len, rendered.decode().splitlines())) < 80, rendered
    assert sid in rendered and title.encode() in rendered and b'idle' in rendered and b'local' in rendered, rendered
    env.pop('NO_COLOR')
    styled = tty_command(*args)
    assert b'\x1b[' in styled and re.sub(rb'\x1b\[[0-9;]*m', b'', styled) == rendered, styled
    assert tty_command(*args, '--plain') == plain
    assert tty_command(*args, '--search', 'none of these') == b'No matching sessions.\n'
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 32, 0, 0))
    narrow = tty_command(*args, '--search', 'RELEASE')
    assert sid in narrow and b'release' in narrow and b'\t' not in narrow, narrow

def transcript():
    prompt = '**READ-BACK**'
    sid = json.loads(pipe('ask', '--json', prompt))['session']
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 23, 0, 0))
    rendered = tty_command('show', sid, '--transcript', '--last', '1')
    assert rendered.startswith(b'> **READ-BACK**\n\n  Passed'), rendered
    assert b'\x1b' not in rendered and max(map(len, rendered.splitlines())) < 23, rendered
    assert b' '.join(rendered.split()) == b'> **READ-BACK** Passed all the tests without retries.', rendered
    env.pop('NO_COLOR')
    styled = tty_command('show', sid, '--transcript')
    assert b'\x1b[1mPassed\x1b[0m' in styled and re.sub(rb'\x1b\[[0-9;]*m', b'', styled) == rendered, styled
    plain = pipe('show', sid, '--transcript')
    assert plain == b'> **READ-BACK**\n**Passed** all the tests without retries.\n', plain
    assert tty_command('show', sid, '--transcript', '--plain') == plain
    for args in [('--transcript', '--json'), ('--answer',), ('--answer', '--json')]:
        assert tty_command('show', sid, *args) == pipe('show', sid, *args), args

def interrupt():
    start = len(raw)
    process = client('RUN-SHELL')
    wait(lambda: 'session:' in text(start) and session(session_id(start)).get('shells') == 1, 'running shell')
    # no row prints until the shell's yield, so the status has to show it.
    wait(lambda: '[run sleep 20' in text(start), 'running shell in the status')
    # the shell call is still waiting: the turn has not moved on.
    assert session(session_id(start))['status'] == 'running'
    press(b'\x1b')
    wait(lambda: 'turn interrupted' in text(start), 'interrupted')
    wait(lambda: '1 shell still running' in text(start), 'surviving shell named')
    assert session(session_id(start)).get('shells') == 1, 'an interrupt leaves shells running'
    press(b'/quit\r')
    ended(process, 'quit')

def file_approval():
    process = client('--permissions', 'ask', 'PREVIEW-FILE')
    def proposal(mark):
        wait(lambda: 'approve [y/N]> ' in text(mark), 'approval')
        shown = text(mark)
        assert shown.count('**literal preview**') == 1, shown
        assert 'sample.txt' in shown and r'│   \u{202e}\u{1b}[2J' in shown, shown
        assert b'\x1b[2J' not in raw[mark:]
    proposal(0)
    sid = session_id()
    os.write(master, b'\x04')
    ended(process, 'detach from approval')
    assert 'Waiting for approval.' in text() and 'Resume and press Esc' not in text(), text()
    mark = len(raw)
    process = client('resume', '--observe', sid)
    wait(lambda: 'requests approval' in text(mark) and 'observing' in text(mark), 'observed approval')
    assert 'literal preview' not in text(mark), text(mark)
    os.write(master, b'\x04')
    ended(process, 'detach observer')
    mark = len(raw)
    process = client('resume', sid)
    proposal(mark)
    press(b'\x1b')
    wait(lambda: 'fixture-answer' in text(mark), 'answer after denial')
    assert 'sample.txt [declined]' in text(mark), text(mark)
    assert 'do not retry' not in text(mark) and '[failed]' not in text(mark), text(mark)
    assert not os.path.exists(os.path.join(root, 'sample.txt'))
    os.write(master, b'\x04')
    ended(process, 'detach after denial')
    mark = len(raw)
    process = client('resume', sid)
    wait(lambda: 'fixture-answer' in text(mark), 'replay after denial')
    assert 'sample.txt [declined]' in text(mark), text(mark)
    assert 'literal preview' not in text(mark) and 'do not retry' not in text(mark), text(mark)
    os.write(master, b'\x04')
    ended(process, 'detach after replay')

def lookup_output(command):
    # a shell result may reach stdout before the old draft has cleared.
    mark = len(raw)
    os.write(master, command.encode())
    wait(lambda: '> ' + command in text(mark), 'visible lookup draft')
    if command.startswith('/output '):
        assert 'Enter show ' + command.split()[1] in text(mark), text(mark)
    press(b'\r')
    return mark

def shell_draft():
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 52, 0, 0))
    process = client()
    wait(lambda: 'session:' in text() and '\r\n> ' in text(), 'live prompt')
    mark = len(raw)
    command = b'/shell printf %s shell-marker # ' + b'long-'*15 + b'tail'
    os.write(master, command)
    wait(lambda: re.search(r'\[shell\][^\n]*\s+« [^\n]*tail', text(mark)), 'visible shell mode')
    assert '│ shell-marker' not in text(mark)
    press(b'\r')
    wait(lambda: '│ shell-marker' in text(mark), 'command output')
    os.write(master, b'\x04')
    ended(process, 'shell detach')
    assert text(mark).count('│ shell-marker') == 1, text(mark)

def recorded_output():
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 40, 0, 0))
    process = client()
    wait(lambda: 'session:' in text() and '\r\n> ' in text(), 'live prompt')
    line = 'abcdefghij' * 7
    with open(os.path.join(root, 'shell-output'), 'w', encoding='utf-8') as f:
        f.write(line + '\noutput-end\n')
    os.write(master, b'/shell cat shell-output # a long command that wraps')
    wait(lambda: '[shell]' in text() and 'wraps' in text(), 'shell draft')
    press(b'\r')
    wait(lambda: '… /output sh1' in text(), 'recorded command hint')
    assert '│ output-end' in text(), text()
    mark = lookup_output('/output')
    wait(lambda: '│ output-end' in text(mark), 'recorded output')
    shown = text(mark).split('Last direct shell output', 1)[1].split('│ output-end', 1)[0]
    rows = shown.splitlines()
    assert all(len(row) < 40 for row in rows), rows
    assert any(row.startswith('  ┊ ') for row in rows), rows
    assert ''.join(row[4:] for row in rows if row.startswith(('  │ ', '  ┊ '))) == line, rows
    mark = len(raw)
    os.write(master, b'/shell printf \'newer\\n\'')
    wait(lambda: '[shell]' in text(mark) and 'newer' in text(mark), 'second shell draft')
    press(b'\r')
    wait(lambda: '│ newer' in text(mark), 'second command output')
    mark = lookup_output('/output sh1')
    wait(lambda: '│ output-end' in text(mark), 'earlier command')
    assert '│ newer' not in text(mark) and 'exit 0' in text(mark), text(mark)
    mark = lookup_output('/output')
    wait(lambda: '│ newer' in text(mark), 'most recent direct command')
    assert 'Command: printf \'newer\\n\'' in text(mark), text(mark)
    with open(os.path.join(root, 'build.log'), 'w', encoding='utf-8') as f:
        f.write('one\ntwo\nthree\nfour\nerror[E0308]: mismatch\n')
    mark = len(raw)
    os.write(master, b'/shell cat build.log | cat')
    wait(lambda: '[shell]' in text(mark) and 'build.log | cat' in text(mark), 'pipeline draft')
    press(b'\r')
    wait(lambda: 'diagnostic  error[E0308]' in text(mark), 'late diagnostic')
    shown = text(mark)
    assert 'exit 0 | check output' in shown and '… /output sh3' in shown, shown
    assert shown.index('│ four') < shown.index('error[E0308]'), shown
    os.write(master, b'\x04')
    ended(process, 'detach')

def long_output():
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 40, 0, 0))
    process = client()
    wait(lambda: 'session:' in text() and '\r\n> ' in text(), 'live prompt')
    # The envelope counts against a single observation's byte limit.
    # Force a yield so the terminal receives a whole 64 KiB logical line.
    half = 'x' * (32 << 10)
    with open(os.path.join(root, 'long-line'), 'w', encoding='ascii') as f:
        f.write(half)
    os.write(master, b'/shell cat long-line; while [ ! -f ready ]; do sleep .05; done; cat long-line')
    wait(lambda: '[shell]' in text() and 'done; cat long-line' in text(), 'shell draft')
    press(b'\r')
    try:
        wait(lambda: '│ xxxxx' in text(), 'first half')
    finally:
        open(os.path.join(root, 'ready'), 'a').close()
    wait(lambda: text().count('│ xxxxx') == 2 and session(session_id())['status'] == 'idle', 'second half')
    os.write(master, b'/output')
    wait(lambda: '> /output' in text(), 'output draft')
    mark = len(raw)
    await_prompt(process.pid, raw, pump)
    sent = time.perf_counter_ns()
    os.write(master, b'\rk')
    wait(lambda: raw.find(b'> k', mark) != -1, 'queued key')
    echo = time.perf_counter_ns()
    rows = [r for r in text(mark).splitlines() if r.startswith(('  │ ', '  ┊ '))]
    assert ''.join(r[4:] for r in rows) == half * 2, (len(rows), rows[:2], rows[-2:])
    assert all(len(r) < 40 for r in rows)
    print(f'PTY output rows={len(rows)} enter_to_key_ms={(echo-sent)/1e6:.2f}')
    os.write(master, b'\x03\x04')
    ended(process, 'detach')

def human_shell():
    global server
    process = client()
    gate = os.path.join(root, 'release-shell')
    try:
        wait(lambda: 'session:' in text() and session(session_id())['status'] == 'idle', 'new session')
        sid = session_id()
        commands = '/v1/sessions/'+sid+'/commands'
        request('POST', commands, {'type':'control.claim'})
        wait(lambda: '[observing]' in text(), 'attached observer')
        with open(os.path.join(root, 'shell-output'), 'w', encoding='utf-8') as f:
            f.write('shell-last\n界\u202eabc\u202c\nthird\nfourth\nomitted-fifth\n')
        command = 'printf \'shell-%s\\n\' first; while [ ! -f release-shell ]; do sleep .05; done; cat shell-output; exit 7'
        request('POST', commands, {'type':'shell.run', 'id':'d'*32, 'command':command})
        wait(lambda: '│ shell-first' in text(), 'initial running result')
        assert '│ shell-last' not in text()
        open(gate, 'a').close()
        wait(lambda: '│ shell-last' in text() and session(sid)['status'] == 'idle', 'final poll')
        server.kill()
        server.wait()
        wait(lambda: 'ev: disconnected' in text(), 'follow lost after the result')
        server = serve()
        wait(lambda: 'ev: reconnected' in text(), 'cursor reconnect')
        request('POST', commands, {'type':'planning.set', 'enabled':True})
        wait(lambda: 'ev: plan mode on' in text(), 'post-reconnect journal marker')
        for fresh in (False, True):
            start = len(raw) if fresh else 0
            if fresh:
                process = client('resume', sid)
                wait(lambda: '… /output sh1' in text(start), 'fresh replay of final poll')
                # the hint is printed before the live prompt accepts Enter.
                wait(lambda: '[planning]\r\n\r\n> ' in text(start), 'live prompt after replay')
            shown = text(start)
            for marker in ('│ shell-first', '│ shell-last', '│ 界\\u{202e}abc\\u{202c}', '[exit 7 | sh1]', '… /output sh1'):
                assert shown.count(marker) == 1, (marker, shown)
            assert 'omitted-fifth' not in shown and 'ev: discarded' not in shown, shown
            lookup = lookup_output('/output sh1')
            wait(lambda: '│ omitted-fifth' in text(lookup), 'lookup after reconnect')
            os.write(master, b'\x04')
            ended(process, 'detach')
            output = text(lookup)
            assert 'Shell output sh1 — exit 7' in output, output
            for marker in ('│ shell-first', '│ shell-last', '│ omitted-fifth'):
                assert output.count(marker) == 1, (marker, output)
    finally:
        open(gate, 'a').close()
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=5)

def control():
    # a stray Enter must leave a running turn with the client driving it.
    start = len(raw)
    process = client('HANG')
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'running', 'running')
    id = session_id(start)
    request('POST', '/v1/sessions/'+id+'/commands', {'type':'control.claim'})
    wait(lambda: 'takes control' in text(start) and re.search(r'\[observing[^\]]*\]\s*> ', text(start)), 'observer prompt after the control notice')
    mark = len(raw)
    press(b'\r/help\r')
    wait(lambda: 'Commands:' in text(mark), 'help after a bare Enter')
    assert session(id)['controller'] == 'observer-qa', 'a bare Enter took control'
    assert 'taking control' not in text(mark), text(mark)
    press(b'/status extra\r')
    wait(lambda: 'usage: /status; draft kept' in text(mark), 'malformed status keeps the draft')
    press(b'\x17\x7f\r')
    wait(lambda: 'Reported tokens (ended turns)' in text(mark), 'corrected status while observing')
    assert 'Session  ' + id in text(mark), text(mark)
    info = session(id)
    assert info['controller'] == 'observer-qa' and info['status'] == 'running', info
    mark = len(raw)
    press(b'mine\r')
    wait(lambda: session(id)['controller'] != 'observer-qa', 'Enter on a draft takes control')
    wait(lambda: 'send the draft' in text(mark), 'taking control said')
    # the server can commit the claim before the client paints its new controller.
    wait(lambda: '[waiting for fixture-model]  Enter steer  ·  Tab queue  ·  Esc interrupt\r\n\r\n> mine' in text(mark),
         'editable draft shown under the claimed controller')
    # a second edit can paint only after the first frame published its input destination.
    mark = len(raw)
    os.write(master, b'!')
    wait(lambda: '> mine!' in text(mark), 'claimed controller accepted an edit')
    press(b'\x03/quit\r')
    ended(process, 'quit')

def prompt_input():
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 16, 36, 0, 0))
    process = client('ASK-TWO-PARTS')
    wait(lambda: ask_requested.is_set() and 'session:' in text(), 'turn waiting to ask')
    os.write(master, b'2')
    wait(lambda: '> 2' in text(), 'ordinary draft')
    mark = len(raw)
    show_question.set()
    wait(lambda: 'Which directory?' in text(mark) and '?> 2' in text(mark), 'first displayed question kept the draft')
    assert '[question 1/2]  blank skips' in text(mark), text(mark)
    assert '\r\n    1. src\r\n    2. tests\r\n' in text(mark), text(mark)
    assert text(mark).count('=TEXT sends literal text.') == 1, text(mark)
    # The reader can see the flushed prompt just before ev publishes its
    # input token. Wait for Ctrl-A to move the cursor on the same prompt.
    os.write(master, b'\x01')
    wait(lambda: b'?> 2\x1b[1D' in raw[mark:], 'first question accepts edits')
    mark = len(raw)
    # Hold the second question's output while the reader takes both action keys.
    # Use another open file description so nonblocking writes do not affect ev.
    writer = os.open(os.ttyname(slave), os.O_WRONLY | os.O_NONBLOCK | os.O_NOCTTY)
    termios.tcflow(slave, termios.TCOOFF)
    try:
        filled = 0
        while filled < 1 << 20:
            try:
                filled += os.write(writer, bytes(1024))
            except BlockingIOError:
                break
        else:
            raise AssertionError('PTY output did not apply backpressure')
        def unread():
            return struct.unpack('I', fcntl.ioctl(slave, termios.FIONREAD, bytes(4)))[0]
        def deliver(keys):
            # Stop only this fixture client until the keys are in its input queue.
            os.kill(process.pid, signal.SIGSTOP)
            os.waitpid(process.pid, os.WUNTRACED)
            try:
                os.write(master, keys)
                deadline = time.monotonic() + 5
                while unread() < len(keys):
                    assert time.monotonic() < deadline, 'fixture input was not queued'
                    time.sleep(.001)
            finally:
                os.kill(process.pid, signal.SIGCONT)
            deadline = time.monotonic() + 5
            while unread():
                assert time.monotonic() < deadline, 'reader did not drain held input'
                time.sleep(.001)
        deliver(b'\r\t')
        # An independent read of Ctrl-B requires having taken the preceding Tab.
        deliver(b'\x02')
    finally:
        termios.tcflow(slave, termios.TCOON)
        os.close(writer)
    wait(lambda: 'Which branch?' in text(mark) and '?> ' in text(mark), 'second displayed question')
    assert '[question 2/2]  blank skips' in text(mark), text(mark)
    assert text(mark).count('=TEXT sends literal text.') == 1, text(mark)
    os.write(master, b'=2')
    wait(lambda: '?> =2' in text(mark), 'literal answer in the second prompt')
    press(b'\r')
    wait(lambda: 'fixture-answer' in text(mark) and received_replies, 'finished answers')
    assert len(received_replies) == 1 and 'tests' in str(received_replies[0]), received_replies
    with open(root+'/state/sessions/'+session_id()+'.jsonl') as journal:
        answers = [e['answer']['answers'] for e in map(json.loads, journal) if e['type'] == 'answer']
    assert answers == [[{'options':[1]}, {'text':'2'}]], answers
    sid = session_id()
    press(b'/quit\r')
    ended(process, 'quit after answering')
    saved = tty_command('show', sid, '--transcript')
    assert b'? answered  Which directory?\n  ? answered  Which branch?' in saved, saved
    assert b'tests' not in saved and b' ask' not in saved, saved

def question_outage():
    process = client('ASK-TWO-PARTS')
    show_question.set()
    wait(lambda: 'answer [blank skips]> ' in text(), 'visible question before outage')
    server.kill()
    server.wait()
    wait(lambda: 'waiting> ' in text() and '[disconnected]' in text(), 'waiting for question reconnect')
    mark = len(raw)
    press(b'unsent reply\r')
    wait(lambda: 'waiting for the session connection' in text(mark) and 'waiting> unsent reply' in text(mark), 'offline reply kept')
    mark = len(raw)
    press(b'\x03/status\r')
    wait(lambda: 'last known status (disconnected)' in text(mark) and 'Reported tokens (ended turns)' in text(mark), 'held question shows local status')
    press(b'\x03/quit\r')
    ended(process, 'local quit with disconnected question')

def status_freshness():
    import contextlib, socketserver
    process = client()
    wait(lambda: 'session:' in text() and session(session_id())['status'] == 'idle', 'new session')
    sid = session_id()
    path = '/v1/sessions/'+sid
    request('POST', path+'/commands', {'type':'control.claim'})
    wait(lambda: '[observing]' in text(), 'observer owns the running client')
    assert session(sid)['controller'] == 'observer-qa'
    # Resume the same journal at its cursor. A different lineage resets
    # history and cannot offer the last known status during replay.
    info = json.dumps(request('GET', '/v1/info')).encode()
    with contextlib.closing(UnixHTTP('localhost')) as stream:
        stream.request('GET', path+'/events?after=0', headers={'X-Ev-Client':'observer-qa'})
        lineage = stream.getresponse().getheader('X-Ev-Lineage')
        assert lineage
    server.kill()
    server.wait()
    wait(lambda: '[disconnected]' in text(), 'lost the follow')
    # Hold the normal follow reconnect before the headers, then before the live
    # frame. Record every request to distinguish it from a /status round trip.
    headers, live, finish = (threading.Event() for _ in range(3))
    requests = []
    class Follow(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass
        def do_GET(self):
            # the voice follower reconnects on its own time.
            if self.path == '/v1/voice/events':
                self.send_error(404)
                return
            requests.append((self.command, self.path))
            if self.command == 'GET' and self.path == '/v1/info':
                self.send_response(200)
                self.send_header('Content-Length', str(len(info)))
                self.end_headers()
                self.wfile.write(info)
                return
            if self.command != 'GET' or not self.path.startswith(path+'/events?after='):
                self.send_error(404)
                return
            if not headers.wait(15):
                return
            self.send_response(200)
            self.send_header('Content-Type', 'application/x-ndjson')
            self.send_header('X-Ev-Lineage', lineage)
            self.end_headers()
            self.wfile.write(json.dumps({'type':'ping'}).encode()+b'\n')
            if live.wait(15):
                frame = {'type':'live', 'time':'2026-11-13T00:00:00Z', 'live':{'text':'caught-up-marker'}}
                self.wfile.write(json.dumps(frame).encode()+b'\n')
                finish.wait(15)
        do_POST = do_GET
    sock = root+'/state/ev.sock'
    if os.path.exists(sock):
        os.unlink(sock)
    with socketserver.ThreadingUnixStreamServer(sock, Follow) as peer:
        threading.Thread(target=peer.serve_forever, daemon=True).start()
        try:
            wait(lambda: len(requests) == 1, 'normal follow reconnect')
            for phase, keys in [('disconnected', b'/status\r'), ('replaying', b'\r')]:
                mark = len(raw)
                if phase == 'replaying':
                    headers.set()
                    wait(lambda: 'ev: reconnected' in text(mark), 'follow headers')
                    wait(lambda: ('GET', '/v1/info') in requests, 'reconnect capability check')
                press(keys)
                label = 'last known status ('+phase+'); draft kept'
                wait(lambda: label in text(mark) and '> /status' in text(mark).partition(label)[2], phase+' kept draft')
                assert 'Session  '+sid in text(mark), text(mark)
            mark = len(raw)
            live.set()
            wait(lambda: '[observing; caught-up-marker]' in text(mark), 'live observer again')
            mark = len(raw)
            press(b'\r')
            wait(lambda: 'Reported tokens (ended turns)' in text(mark), 'current snapshot')
            assert 'last known' not in text(mark), text(mark)
            mark = len(raw)
            press(b'/help close\r')
            wait(lambda: 'Closes this session' in text(mark), 'read help as a live observer')
            press(b'/quit\r')
            ended(process, 'quit after current status cleared the draft')
            assert requests[0][0] == 'GET' and requests[1:] == [('GET', '/v1/info')], requests
        finally:
            headers.set()
            live.set()
            finish.set()
            peer.shutdown()
            if process.poll() is None:
                process.kill()
                process.wait()

def outage():
    start = len(raw)
    process = client()
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    id = session_id(start)
    enter(b'/effort', 'ev: effort:')
    # a crash leaves its socket behind and no client replaces the server.
    server.kill()
    server.wait()
    wait(lambda: 'ev: disconnected' in text(start) and '\r\n  ev resume %s\r\n' % id in text(start),
         'the outage and its standalone resume command')
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        pump(0.05)
    try:
        request('GET', '/v1/info')
    except ConnectionRefusedError:
        pass
    else:
        raise AssertionError('a client replaced the server')
    # any other ev command starts one, and the client reconnects to it.
    subprocess.run([binary, 'sessions'], cwd=root, env=env, check=True, stdout=subprocess.DEVNULL)
    wait(lambda: 'reconnected' in text(start), 'reconnected after a crash')
    assert session(id)['status'] == 'idle'
    assert text(start).count('ev: disconnected') == 1, text(start)
    # the restarted server has no controller, so the next prompt goes straight out.
    mark = len(raw)
    enter(b'after the crash', 'fixture-answer')
    assert 'taking control' not in text(mark), text(mark)
    wait(lambda: session(id)['status'] == 'idle', 'idle after the crash')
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
    # replay ends in a new prompt, which drops an Enter meant for loading.
    wait(lambda: '\r\n> ' in text(start).partition('reconnected')[2], 'live prompt after a restart')
    press(b'/quit\r')
    ended(process, 'quit')

def settings():
    start = len(raw)
    process = client('plain question')
    wait(lambda: 'fixture-answer' in text(start), 'answer')
    wait(lambda: session(session_id(start))['status'] == 'idle', 'idle')
    for line, applied, warning in [('/effort low', 'effort low applies', None),
                                   ('/effort bogus', 'effort bogus applies', None),
                                   ('/model fixture-model', 'model fixture-model applies', None),
                                   ('/model bogus-model', 'model bogus-model applies', 'fixture-model')]:
        mark = len(raw)
        press((line + '\r').encode())
        wait(lambda: applied in text(mark), line + ' acknowledged')
        assert ('may fail' in text(mark)) == (warning is not None), text(mark)
        assert warning is None or warning in text(mark), text(mark)
    # a warned value still applies: the catalog does not list all a provider takes.
    mark = len(raw)
    press(b'/model\r')
    wait(lambda: 'ev: model: bogus-model' in text(mark), 'the model changed')
    enter(b'/bogus', 'unknown command; /help lists commands')
    os.write(master, b'\x03')
    # a malformed command stays editable and names its accepted arguments.
    mark = len(raw)
    press(b'/plan typo\r')
    wait(lambda: 'usage: /plan [on|off|show|implement]; draft kept' in text(mark), 'specific usage')
    press(b'\x17on\r')
    wait(lambda: 'ev: plan mode on' in text(mark), 'correct the same draft')
    enter(b'/plan off', 'ev: plan mode off')
    # a bare /plan toggles, so it has to say which way it went.
    for state in ('on', 'off'):
        enter(b'/plan', 'ev: plan mode ' + state)
    # a pasted pair: the model goes with the provider before it, not the session's so far.
    mark = len(raw)
    press(b'/provider other\r/model other-model\r')
    wait(lambda: 'model other-model applies' in text(mark), 'model after provider acknowledged')
    assert 'may fail' not in text(mark), text(mark)
    press(b'/quit\r')
    ended(process, 'quit')

def resume():
    start = len(raw)
    process = client()
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    id = session_id(start)
    assert 'ev  ·  full-access  ·  model: fixture-model\r\n' in text(start), text(start)
    enter(b'/effort', 'ev: effort:')
    press(b'/quit\r')
    ended(process, 'quit')
    start = len(raw)
    process = client('resume', '--model', 'other-model', '--effort', 'high', id)
    wait(lambda: 'model: other-model#high' in text(start), 'configured model in banner')
    enter(b'/model', 'ev: model: other-model')
    enter(b'/effort', 'ev: effort: high')
    press(b'/quit\r')
    ended(process, 'quit')

def streaming():
    start = len(raw)
    process = client('PARTIAL')
    wait(lambda: '[partial-text]' in text(start), 'streamed text')
    request('POST', '/v1/sessions/'+session_id(start)+'/commands', {'type':'control.claim'})
    wait(lambda: '[observing; partial-text]' in text(start), 'observing over streamed text', 5)
    press(b'/quit\r')
    ended(process, 'quit')

def close_stderr():
    asked = subprocess.run([binary, 'ask', 'plain question'], cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, check=True)
    read, write = os.pipe()
    os.close(read)
    closed = subprocess.run([binary, 'close', asked.stderr.split()[-1]], cwd=root, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=write)
    os.close(write)
    assert closed.returncode == 0, closed.returncode

def skills():
    path = root + '/home/skills/other-folder'
    os.makedirs(path)
    with open(path + '/SKILL.md', 'w') as skill:
        skill.write('---\nname: fixture-note\ndescription: Format a local note\n---\nprivate skill body\n')
    process = client()
    wait(lambda: 'session:' in text() and session(session_id())['status'] == 'idle', 'idle')
    enter(b'/effort', 'ev: effort:')
    enter(b'/skills local note', '$fixture-note  Format a local note')
    assert 'Session skills' in text(), text()
    assert session(session_id())['status'] == 'idle'
    os.write(master, b'Use $fix')
    wait(lambda: 'Right: $fixture-note' in text() and 'Format a local note' in text(), 'skill hint')
    os.write(master, b'\x1b[C')
    wait(lambda: '> Use $fixture-note' in text(), 'completed mention')
    assert 'fixture-answer' not in text()
    press(b'\r')
    wait(lambda: 'fixture-answer' in text(), 'skill reply')
    assert 'skill: fixture-note' in text() and 'other-folder' not in text(), text()
    assert 'private skill body' not in text(), text()
    os.write(master, b'\x04')
    ended(process, 'skill session')

def plan_preview():
    process = client()
    wait(lambda: 'session:' in text() and session(session_id())['status'] == 'idle', 'new session')
    sid = session_id()
    enter(b'/plan on', 'ev: plan mode on')
    directory = os.path.join(root, '.ev.local', 'plans')
    os.makedirs(directory, exist_ok=True)
    path = os.path.join(directory, sid+'.md')
    with open(path, 'w', encoding='utf-8') as file:
        file.write('# Fixture plan\n\n**Check** the file.\n')
    enter(b'PLAN-PREVIEW', 'plan presented: /plan show')
    mark = len(raw)
    enter(b'/plan show', 'Presented plan · /plan implement')
    wait(lambda: 'Check the file.' in text(mark), 'rendered plan')
    assert '**Check**' not in text(mark), text(mark)
    assert text(mark).index('Check the file.') < text(mark).index('Presented plan'), text(mark)
    with open(path, 'a', encoding='utf-8') as file:
        file.write('\nNew saved work.\n')
    mark = len(raw)
    enter(b'/plan show', 'Plan changed since presentation')
    wait(lambda: 'New saved work.' in text(mark), 'new revision')
    assert text(mark).index('New saved work.') < text(mark).index('Plan changed'), text(mark)
    enter(b'/plan implement', 'plan changed; review and present it again')
    assert not session(sid).get('goal'), session(sid)
    os.write(master, b'\x04')
    ended(process, 'plan session')
    mark = len(raw)
    observer = client('resume', '--observe', sid)
    wait(lambda: '[observing; planning]' in text(mark), 'observer')
    enter(b'/plan show', 'Plan changed since presentation')
    with open(path, 'a', encoding='utf-8') as file:
        file.write('Additional plan text.\n' * 1000)
    enter(b'/plan show', 'Plan preview shortened')
    os.write(master, b'\x04')
    ended(observer, 'plan observer')

def zero_columns():
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 0, 0, 0, 0))
    start = len(raw)
    process = client()
    wait(lambda: 'session:' in text(start) and session(session_id(start))['status'] == 'idle', 'new session')
    enter(b'/effort', 'ev: effort:')
    os.write(master, b'typed text')
    wait(lambda: '> typed text' in text(start), 'the draft')
    press(b'\x03/quit\r')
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
import codecs, errno, fcntl, http.server, json, os, pty, re, select, struct
import signal, subprocess, sys, termios, threading, time

binary, root, mode, presentation, detach = sys.argv[1:]
with open(os.path.join(root, "sample.txt"), "w") as file:
    file.write("TOOL-PAYLOAD-MARKER\n")
for name in ('home', 'codex', 'config', 'data'):
    os.mkdir(os.path.join(root, name), 0o700)

release = threading.Event()
requested = threading.Event()
errors = []
answer = '## Results\n\n**Passed** with `cargo test`.\n\n&#27;[2J\nfixture-visible\x1b]0;PTY-INJECTED\x07\x1b[31m unsafe\x1b[0m\rOVERWRITE'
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
    'defaults':{'work':{'connection':'fixture','model':'fixture-model'}}})
private_json('provider-fixture-auth.json', {'source':'key','adapter':'chat','destination':url,'key':'fixture-secret'})
env = dict(os.environ)
for key in list(env):
    if key.startswith(('EV_', 'OPENAI_', 'ANTHROPIC_', 'CODEX_')) or key in ('NO_COLOR', 'CLICOLOR', 'CLICOLOR_FORCE', 'FORCE_COLOR'):
        del env[key]
env.update(HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex',
           XDG_CONFIG_HOME=root+'/config', XDG_DATA_HOME=root+'/data', TERM='xterm-256color')
editor = root + '/fixture editor.py'
with open(editor, 'w') as file:
    file.write('import pathlib, sys, termios\n'
               'assert termios.tcgetattr(0)[3] & termios.ICANON\n'
               'path = pathlib.Path(sys.argv[1])\n'
               'assert path.read_text() == "draft seed"\n'
               'path.write_text("edited first\\nedited second")\n')
env['VISUAL'] = '"' + sys.executable + '" "' + editor + '"'
if mode == 'plain':
    env['NO_COLOR'] = '1'
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 100, 0, 0))
before = termios.tcgetattr(slave)
# Split prompt words stay valid when both streams are a terminal.
process = subprocess.Popen([binary, '--compact='+str(presentation == 'compact').lower(), '--provider', 'fixture', '--model', 'fixture-model', 'test', 'prompt'],
    cwd=root, env=env, stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
raw = bytearray()
decoder = codecs.getincrementaldecoder('utf-8')(errors='replace')
# A small VT model checks the visible input and cursor, not redraw byte snapshots.
rows = [[]]
x = y = 0
viewport_top = 0
cleared_frames = []
pending = ''
saved_cursor = None
def screen_feed(text):
    global x, y, pending, saved_cursor
    pending += text
    while pending:
        if pending == '\x1b': return
        if pending.startswith(('\x1b7', '\x1b8')):
            if pending[1] == '7': saved_cursor = (x, y)
            else: x, y = saved_cursor
            pending = pending[2:]
            continue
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
                # tmux preserves the screen in history when ED starts at its origin.
                if y == viewport_top and x == 0:
                    cleared_frames.extend(''.join(row) for row in rows[y:])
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
def pump(timeout):
    # None means the terminal closed.
    if not select.select([master], [], [], timeout)[0]: return False
    try: data = os.read(master, 65536)
    except OSError as error:
        if error.errno == errno.EIO: return None
        raise
    if not data: return None
    raw.extend(data)
    screen_feed(decoder.decode(data))
    return True
def press(keys):
    await_prompt(process.pid, raw, pump)
    os.write(master, keys)
def wait_for(predicate, label):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if predicate(): return
        received = pump(0.05)
        if received is None or process.poll() is not None and not received: break
    raise AssertionError(label + '\nline=' + repr(line()) + '\nraw=' + repr(bytes(raw)))
try:
    # The initial prompt is submitted only after replay is ready.
    wait_for(lambda: requested.is_set() and y >= 2 and x == 2 and line() == '> '
             and 'fixture-visible' in ''.join(rows[y-2])
             and ''.join(rows[y-2]).endswith('OVERWRITE]'), 'complete streamed status and prompt')
    plain = re.sub(rb'\x1b\[[0-9;?]*[A-Za-z]', b'', bytes(raw)).decode(errors='replace')
    assert 'sample.txt' in plain and 'missing.txt' in plain, plain
    assert ('TOOL-PAYLOAD-MARKER' not in plain) == (presentation == 'compact'), plain
    if presentation == 'compact':
        assert re.search(r'! read.*\[failed\]', plain), plain
        assert re.search(r'  · read', plain), 'missing nested code-mode row: ' + plain
        assert 'program' in plain, plain
        assert '(call "read_file"' not in plain, plain
    # Snapshot only committed rows, excluding the live status and composer.
    # The terminal reflows its existing rows when the pane narrows. The
    # fixture has only ASCII cells in the live preview and prompt here.
    def reflow(row, width):
        return [row[i:i+width] for i in range(0, len(row), width)] or [[]]
    committed = [''.join(part) for row in rows[:max(0, y-3)] for part in reflow(row, 60)]
    y = sum(len(reflow(row, 60)) for row in rows[:y]) + x // 60
    x %= 60
    rows = [part for row in rows for part in reflow(row, 60)]
    def assert_committed():
        actual = [''.join(row) for row in rows[:len(committed)]]
        assert actual == committed, ('committed rows changed', committed, actual)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 60, 0, 0))
    os.kill(process.pid, signal.SIGWINCH)
    os.write(master, b'draft-marker')
    wait_for(lambda: 'draft-marker' in line(), 'visible draft')
    assert line().strip() == '> draft-marker', repr(line())
    assert x == len(line()), ('cursor must follow input', x, line())
    assert 'fixture-visible' not in line(), 'streaming preview overlaps input'
    assert y >= 3 and ''.join(rows[y-2]).endswith('OVERWRITE]'), 'the newest stream text must occupy its own row'
    assert len(rows[y-2]) < 60 and 'fixture-visible' not in ''.join(rows[y-2]), 'the preview must fit the resized pane'
    assert not ''.join(rows[y-1]).strip() and not ''.join(rows[y-3]).strip(), 'preview must have blank lines above and below'
    assert_committed()
    # A four-row split puts the live region at the viewport origin.
    viewport_top = y - 3
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 4, 60, 0, 0))
    os.write(master, b'x')
    wait_for(lambda: line().strip() == '> draft-markerx', 'edit in a short pane')
    assert not any('draft-marker' in row for row in cleared_frames), 'a repaint copied the draft to scrollback'
    os.write(master, b'\x7f')
    wait_for(lambda: line().strip() == '> draft-marker', 'restore draft')
    viewport_top = 0
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 32, 60, 0, 0))
    release.set()
    # The message can paint before turn.end. Wait for the idle draft with
    # the last committed line above it before taking a scrollback snapshot.
    wait_for(lambda: 'draft-marker' in line() and ''.join(rows[y-2]).endswith('OVERWRITE'),
             'completed output preserves draft')
    visible = [''.join(row) for row in rows]
    assert sum('Passed with cargo test.' in row for row in visible) == 1, visible
    assert b'\x1b[2J' not in raw and any(r'\u{1b}[2J' in row for row in visible)
    if mode == 'color':
        assert b'\x1b[1mPassed\x1b[0m' in raw
    assert_committed()
    os.write(master, b'\x03')
    wait_for(lambda: line().strip() == '>', 'Ctrl-C clears draft')
    if (mode, presentation, detach) == ('plain', 'compact', 'ctrl-d'):
        os.write(master, b'\x1b[200~first\nkeep old\nlast\x1b[201~')
        # Ctrl-A, Left and Ctrl-U clear the middle line for its replacement.
        os.write(master, b'\x01\x1b[D\x15keep new')
        wait_for(lambda: line() == '  keep new' and ''.join(rows[y-1]) == '> first'
                 and y+1 < len(rows) and ''.join(rows[y+1]) == '  last', 'edit the middle of a paste')
        assert 'line 2/3' in ''.join(rows[y-3]), rows[y-3]
        os.write(master, b'\x15')
        wait_for(lambda: line() == '  ' and ''.join(rows[y-1]) == '> first', 'cut the middle line')
        os.write(master, b'\x19!')
        wait_for(lambda: line() == '  keep new!' and ''.join(rows[y+1]) == '  last', 'insert the cut at the caret')
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear edited paste')
        os.write(master, '\x1b[200~a👩💻z\x1b[201~'.encode())
        os.write(master, b'\x1b[D\x1b[D')
        os.write(master, '\u200d'.encode())
        wait_for(lambda: line().strip() == '> a👩‍💻z', 'joined emoji in composer')
        os.write(master, b'\x1b[D\x1b[C\x1b[D\x1b[3~')
        wait_for(lambda: line().strip() == '> az', 'delete whole joined emoji')
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear edited draft')
        os.write(master, b'draft seed')
        wait_for(lambda: line() == '> draft seed', 'draft for external editor')
        press(b'\x07\r')
        wait_for(lambda: line() == '  edited second' and ''.join(rows[y-1]) == '> edited first',
                 'Ctrl-G returns an unsent multiline draft')
        press(b'!')
        wait_for(lambda: line() == '  edited second!', 'fresh keys reach the restored draft')
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear external draft')
    session_id = re.search(rb'session: ([a-f0-9]+)', raw).group(1).decode()
    def session_info():
        return request('GET', '/v1/sessions/'+session_id)
    def controller():
        return session_info()['controller']
    committed = [''.join(row) for row in rows[:max(0, y-1)]]
    if (mode, presentation, detach) == ('plain', 'compact', 'ctrl-d'):
        os.write(master, b'/mo')
        wait_for(lambda: line().strip() == '> /mo' and '/model [ID]' in ''.join(rows[y-2]), 'inline command usage')
        assert 'Right' in ''.join(rows[y-2])
        os.write(master, b'\x1b[C\x1b[C')
        wait_for(lambda: line().strip() == '> /model', 'Right fills only the command name')
        assert 'Right' not in ''.join(rows[y-2])
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear command prefix')
        assert '/model [ID]' not in '\n'.join(''.join(row) for row in rows[len(committed):])
        assert_committed()
    start = len(raw)
    press(b'second test prompt\r')
    marker = b'\x1b[1;36m>\x1b[0m ' if mode == 'color' else b'> '
    wait_for(lambda: marker + b'second test prompt\r\n' in raw[start:] and session_info()['status'] == 'idle' and line().strip() == '>', 'second committed submission')
    assert_committed()
    # the VT model ignores SGR. check that only the marker gets a style.
    for prompt in (b'test prompt', b'second test prompt'):
        assert raw.count(marker + prompt + b'\r\n') == 1, 'submission not printed exactly once'
    request('POST', '/v1/sessions/'+session_id+'/commands', {'type':'control.claim'})
    wait_for(lambda: y >= 2 and 'observing' in ''.join(rows[y-2]), 'observe another controller')
    assert controller() == 'observer-qa'
    if (mode, presentation, detach) == ('plain', 'compact', 'ctrl-d'):
        committed = [''.join(row) for row in rows[:max(0, y-3)]]
        os.write(master, b'draft\x1b[D\x12second')
        wait_for(lambda: line().strip() == 'find> second' and 'second test prompt' in ''.join(rows[y-2]), 'find prior input')
        assert_committed()
        os.write(master, b'\x03!')
        wait_for(lambda: line().strip() == '> draf!t', 'cancel restores the cursor')
        press(b'\x12second\r')
        wait_for(lambda: line().strip() == '> second test prompt', 'Enter selects without sending')
        assert controller() == 'observer-qa', 'selecting history took control'
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear selected input')
        name = 'picker-café\n\x1b[2J\u202e.rs'
        with open(os.path.join(root, name), 'w'):
            pass
        # The directory listing supplies the spelling on this filesystem.
        name = next(n for n in os.listdir(root) if n.startswith('picker-caf'))
        spelling = name.replace('\n', r'\n').replace('\x1b', r'\u{1b}').replace('\u202e', r'\u{202e}')
        start = len(raw)
        press(b'left  right\x01' + b'\x1b[C' * 5 + b'\x14')
        wait_for(lambda: line().strip() == 'file>', 'file query at a middle caret')
        press(b'picker-cafx\r')
        wait_for(lambda: 'no matching paths' in line(), 'file query with a typo')
        assert 'Ctrl-T edit query' in ''.join(rows[y-2])
        press(b'\x14')
        wait_for(lambda: line().strip() == 'file> picker-cafx', 'restore the search')
        os.write(master, b'\x7f')
        wait_for(lambda: line().strip() == 'file> picker-caf', 'correct the query')
        assert_committed()
        press(b'\r')
        wait_for(lambda: line().strip() == '1/1> ' + spelling, 'complete printable file choice')
        assert 'Ctrl-T edit' in ''.join(rows[y-2])
        assert_committed()
        press(b'\r')
        wait_for(lambda: line().strip() == '> left ' + spelling + ' right', 'insert only the path')
        os.write(master, b'!')
        wait_for(lambda: line().strip() == '> left ' + spelling + '! right', 'caret after inserted path')
        assert b'\x1b[2J' not in raw[start:] and name.encode() not in raw[start:]
        assert controller() == 'observer-qa'
        assert_committed()
        os.write(master, b'\x03')
        wait_for(lambda: line().strip() == '>', 'clear inserted path')
    for command, marker in [('model', b'ev: model: fixture-model'), ('provider', b'ev: provider: fixture'),
                            ('effort', b'ev: effort: provider default'), ('status', b'Reported tokens (ended turns)'),
                            ('help', b'Commands:'), ('help /close', b'Closes this session'),
                            ('help /exit', b'Detaches this terminal')]:
        start = len(raw)
        press(('/' + command + '\r').encode())
        wait_for(lambda: marker in raw[start:] and line().strip() == '>', 'read-only /' + command)
        assert b'usage:' not in raw[start:] and b'taking control' not in raw[start:], bytes(raw[start:])
        assert controller() == 'observer-qa', 'local query took control: /' + command
        assert y >= 2 and 'observing' in ''.join(rows[y-2]), 'local query left observing mode'
    if (mode, presentation, detach) == ('plain', 'compact', 'ctrl-d'):
        committed = [''.join(row) for row in rows[:max(0, y-3)]]
        start = len(raw)
        press(b'/help closX\r')
        wait_for(lambda: b'unknown help topic' in raw[start:] and line().strip() == '> /help closX', 'keep unrecognized topic for correction')
        assert controller() == 'observer-qa'
        press(b'\x7fe\r')
        wait_for(lambda: b'Closes this session' in raw[start:] and line().strip() == '>', 'correct topic in place')
        assert controller() == 'observer-qa'
        assert_committed()
    start = len(raw)
    # A leading space quotes even an exact local command, including /quit.
    press(b' /quit\r')
    wait_for(lambda: b'taking control' in raw[start:] and line().strip() == '>  /quit', 'escaped /quit claims and keeps literal draft')
    wait_for(lambda: controller() != 'observer-qa', 'literal input takes controller ownership')
    # The terminal hears of the claim after the server records it, and claims
    # again on an Enter read before that.
    wait_for(lambda: y >= 2 and 'observing' not in ''.join(rows[y-2]), 'the prompt stops observing')
    os.write(master, b'\x03')
    wait_for(lambda: line().strip() == '>', 'clear unsent literal prompt')
    if (mode, presentation, detach) == ('plain', 'compact', 'ctrl-d'):
        start = len(raw)
        press(b'\x12second\r again')
        wait_for(lambda: line().strip() == '> second test prompt again', 'edit selected input')
        press(b'\r')
        wait_for(lambda: b'> second test prompt again\r\n' in raw[start:] and session_info()['status'] == 'idle' and line().strip() == '>', 'send edited input deliberately')
    if detach != 'ctrl-d':
        request('POST', '/v1/sessions/'+session_id+'/commands', {'type':'control.claim'})
        wait_for(lambda: y >= 2 and 'observing' in ''.join(rows[y-2]), 'observe before '+detach)
        before_exit = session_info()
        assert before_exit['controller'] == 'observer-qa'
    start = len(raw)
    press(b'\x04' if detach == 'ctrl-d' else (detach+'\r').encode())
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

/// q and Ctrl-C end `ev top` while its timing request gets no answer:
/// the keys must not wait behind the request, whose read waits 30 s.
#[test]
fn top_quits_while_a_reading_is_held() {
    for key in ["q", "ctrl-c"] {
        pty_script(TOP_HELD, &[key, &ev_protocol::API.to_string()]);
    }
}

const TOP_HELD: &str = r"
import fcntl, os, pty, select, socket, struct, subprocess, sys, termios, threading, time
binary, root, key, api = sys.argv[1:]
os.makedirs(root+'/state')
os.makedirs(root+'/home', mode=0o700)
private_json('settings.json', {'tailscale': False})
# the build of this ev, or it would replace the server with its own.
build = subprocess.run([binary, 'version'], capture_output=True, text=True, check=True).stdout.split()[1]
info = json.dumps({'api': int(api), 'build': build}).encode()
listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
listener.bind(root+'/state/ev.sock')
listener.listen(8)
held, kept = threading.Event(), []
def serve():
    readings = 0
    while True:
        connection, _ = listener.accept()
        head = b''
        while b'\r\n\r\n' not in head:
            data = connection.recv(65536)
            if not data: break
            head += data
        if head.startswith(b'GET /v1/server/timing '):
            readings += 1
            if readings > 1:
                # the second reading gets no answer while ev top runs.
                kept.append(connection)
                held.set()
                continue
            body = b'{}'
        else:
            body = info
        connection.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: %d\r\n\r\n%s' % (len(body), body))
        connection.close()
threading.Thread(target=serve, daemon=True).start()
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 30, 100, 0, 0))
before = termios.tcgetattr(slave)
env = dict(os.environ, HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex', TERM='xterm-256color')
process = subprocess.Popen([binary, 'top', '--interval', '0.1'], cwd=root, env=env,
    stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
raw = bytearray()
def drain(seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and process.poll() is None:
        ready, _, _ = select.select([master], [], [], 0.05)
        if ready:
            try: raw.extend(os.read(master, 65536))
            except OSError: break
try:
    deadline = time.monotonic() + 15
    while not held.is_set():
        assert time.monotonic() < deadline and process.poll() is None, ('no held reading', bytes(raw))
        drain(0.05)
    os.write(master, b'q' if key == 'q' else b'\x03')
    assert process.wait(timeout=3) == 0, (key, process.returncode, bytes(raw))
    # the child has exited, but its final writes can still be queued at the master.
    while select.select([master], [], [], 0)[0]:
        raw.extend(os.read(master, 65536))
    assert b'\x1b[?1049l' in raw, ('the alternate screen was left', bytes(raw))
    after = termios.tcgetattr(slave)
    assert after[3] & termios.ICANON and after[3] & termios.ECHO, ('the terminal was restored', after)
finally:
    process.kill()
    process.wait()
";

/// A terminal that stops reading must not make `ev top` keep every
/// reading it takes meanwhile: once the terminal reads again, q ends it
/// after the frames the terminal already holds, not one per reading.
#[test]
fn top_keeps_one_reading_for_a_stalled_terminal() {
    pty_script(TOP_STALLED, &[&ev_protocol::API.to_string()]);
}

const TOP_STALLED: &str = r"
import fcntl, os, pty, select, socket, struct, subprocess, sys, termios, threading, time
binary, root, api = sys.argv[1:]
os.makedirs(root+'/state')
os.makedirs(root+'/home', mode=0o700)
private_json('settings.json', {'tailscale': False})
build = subprocess.run([binary, 'version'], capture_output=True, text=True, check=True).stdout.split()[1]
info = json.dumps({'api': int(api), 'build': build}).encode()
listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
listener.bind(root+'/state/ev.sock')
listener.listen(64)
served, enough = [0], threading.Event()
def reading(n):
    # every session busy in every interval, so each frame fills the screen.
    sessions = [{'id': '%032x' % at, 'turn': {'model_ns': n * 1000}} for at in range(2000)]
    return json.dumps({'sessions': sessions}).encode()
def serve():
    while True:
        connection, _ = listener.accept()
        head = b''
        while b'\r\n\r\n' not in head:
            data = connection.recv(65536)
            if not data: break
            head += data
        if head.startswith(b'GET /v1/server/timing '):
            served[0] += 1
            body = reading(served[0])
            if served[0] >= 300: enough.set()
        else:
            body = info
        try:
            connection.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: %d\r\n\r\n%s' % (len(body), body))
        except OSError:
            pass
        connection.close()
threading.Thread(target=serve, daemon=True).start()
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 60, 200, 0, 0))
env = dict(os.environ, HOME=root, EV_STATE=root+'/state', EV_HOME=root+'/home', CODEX_HOME=root+'/codex', TERM='xterm-256color')
process = subprocess.Popen([binary, 'top', '--interval', '0.01'], cwd=root, env=env,
    stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
try:
    # nothing reads the terminal while the server serves 300 readings,
    # so ev top's writes block once the terminal's buffer is full.
    assert enough.wait(60), ('readings served', served[0])
    assert process.poll() is None
    os.write(master, b'q')
    raw = bytearray()
    deadline = time.monotonic() + 20
    while process.poll() is None and time.monotonic() < deadline:
        ready, _, _ = select.select([master], [], [], 0.05)
        if ready:
            try: raw.extend(os.read(master, 1 << 20))
            except OSError: break
    assert process.poll() == 0, ('exit', process.poll())
    frames = raw.count(b'ev top: ')
    # a 59-row frame is about 4 KiB, so the terminal's buffer holds a few
    # dozen at most; one frame per reading would be about 300.
    assert frames < 60, ('frames drawn after q', frames)
finally:
    process.kill()
    process.wait()
";
