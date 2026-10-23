package server

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/workerbundle"
)

const sshDiscoverScript = `set -eu
s=$1
b=$(command -v ev || true)
if [ -z "$s" ]; then
 s=${EV_STATE:-"$HOME/.local/state/ev"}/ev.sock
 if [ ! -e "$s" ] && [ ! -L "$s" ]; then
  for candidate in "$HOME"/.local/share/ev/ssh/bin/*/ev; do
   if [ -f "$candidate" ] && [ -x "$candidate" ]; then
    b=$candidate; s="$HOME/.local/share/ev/ssh/state/ev.sock"; break
   fi
  done
 fi
fi
kind=absent
if [ -L "$s" ]; then kind=symlink
elif [ -S "$s" ]; then kind=socket
elif [ -e "$s" ]; then kind=other
fi
printf 'EVSSH2\n%s\n%s\n%s\n%s\n%s\n' "$s" "$b" "$(uname -s)" "$(uname -m)" "$kind"
`

func shellQuote(s string) string { return "'" + strings.ReplaceAll(s, "'", "'\"'\"'") + "'" }
func onboardingCommand(ctx context.Context, r sshRequest, script string, args ...string) *exec.Cmd {
	// reuse the hardened master options, without starting or sharing a master.
	options := masterArgs(SSHWorker{Host: r.Host, Config: r.Config}, "none")
	options = options[6 : len(options)-1]
	options = append([]string{"-T"}, options...)
	options = append(
		[]string{
			"-o",
			"ControlMaster=no",
			"-o",
			"ControlPath=none",
			"-o",
			"RemoteCommand=none",
			"-o",
			"RequestTTY=no",
		},
		options...)
	command := "sh -c " + shellQuote(script) + " sh"
	for _, arg := range args {
		command += " " + shellQuote(arg)
	}
	options = append(options, r.Host, command)
	return sshCommand(ctx, options...)
}

func runSSHScript(
	ctx context.Context,
	r sshRequest,
	script string,
	input io.Reader,
	args ...string,
) (string, error) {
	cmd := onboardingCommand(ctx, r, script, args...)
	cmd.Stdin = input
	out := &limitedCapture{limit: 8193}
	stderr := &limitedCapture{limit: 4096}
	cmd.Stdout = out
	cmd.Stderr = stderr
	err := cmd.Run()
	if cmd.Process != nil {
		_ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL)
	}
	if err != nil {
		return "", fmt.Errorf(
			"SSH failed; verify authentication and host keys with ssh outside Ev: %s",
			strings.TrimSpace(stderr.String()),
		)
	}
	if out.Len() > 8192 {
		return "", errors.New("SSH output exceeded the discovery limit")
	}
	return out.String(), nil
}

type sshDiscovery struct{ socket, binary, os, arch, endpoint string }

func discoverSSH(ctx context.Context, r sshRequest) (sshDiscovery, error) {
	out, err := runSSHScript(ctx, r, sshDiscoverScript, nil, r.Socket)
	if err != nil {
		return sshDiscovery{}, err
	}
	p := strings.Split(strings.TrimSuffix(out, "\n"), "\n")
	if len(p) != 6 || p[0] != "EVSSH2" {
		return sshDiscovery{}, errors.New("unexpected SSH discovery output; remove shell banners")
	}
	d := sshDiscovery{p[1], p[2], strings.ToLower(p[3]), p[4], p[5]}
	if d.os == "darwin" {
		d.os = "darwin"
	}
	switch d.arch {
	case "x86_64":
		d.arch = "amd64"
	case "aarch64", "arm64":
		d.arch = "arm64"
	}
	if err := validateSSHWorker(
		SSHWorker{Name: "onboarding", Host: r.Host, Config: r.Config, Socket: d.socket},
	); err != nil {
		return d, err
	}
	if d.binary != "" {
		if err := sshPath(d.binary, false); err != nil {
			return d, errors.New("remote ev executable is not an absolute literal path")
		}
	}
	return d, nil
}

func (s *sshOnboarding) work(ctx context.Context, r sshRequest) (sshOperation, error) {
	s.update(r.ID, "running", "checking", "Checking the selected SSH host")
	d, err := discoverSSH(ctx, r)
	if err != nil {
		return sshOperation{}, err
	}
	if err := s.bindDiscovery(r, d); err != nil {
		return sshOperation{}, err
	}
	result := sshOperation{OS: d.os, Arch: d.arch, Phase: "checking"}
	if verifySSHSocket(ctx, r, d.socket) {
		result.State = "ready"
		result.Socket = d.socket
		result.Phase = "verifying"
		return result, nil
	}
	if r.Action == "check" {
		return sshSetupNeeded(d), nil
	}
	if d.endpoint != "absent" {
		return sshSetupNeeded(d), nil
	}
	return s.setup(ctx, r, d)
}

func sshSetupNeeded(d sshDiscovery) sshOperation {
	if d.endpoint != "absent" {
		return sshOperation{
			State:   "failed",
			Phase:   "checking",
			OS:      d.os,
			Arch:    d.arch,
			Message: "An existing endpoint did not answer with a compatible Ev API. Inspect the remote socket path and server version; Ev will not delete or restart it.",
		}
	}
	result := sshOperation{
		OS:      d.os,
		Arch:    d.arch,
		Phase:   "checking",
		State:   "needs_install",
		Message: "Ev is not installed. Confirm installation into a dedicated user-owned location.",
	}
	if d.binary != "" {
		result.State = "needs_start"
		result.Message = "No compatible server answered. Confirm starting Ev without replacing an existing server."
	}
	return result
}

func (s *sshOnboarding) setup(
	ctx context.Context,
	r sshRequest,
	d sshDiscovery,
) (sshOperation, error) {
	result := sshOperation{OS: d.os, Arch: d.arch}
	var err error
	if r.Action == "install" {
		d, err = s.install(ctx, r, d)
		if err != nil {
			return result, err
		}
	}
	if d.binary == "" {
		return result, errors.New("remote executable disappeared; run a new check")
	}
	s.update(r.ID, "running", "starting", "Starting Ev without replacing an existing server")
	_, err = runSSHScript(ctx, r, sshStartScript, nil, d.binary, d.socket, r.Action)
	if err != nil {
		return result, err
	}
	s.update(r.ID, "running", "verifying", "Waiting for the compatible Ev API")
	for ctx.Err() == nil {
		if verifySSHSocket(ctx, r, d.socket) {
			result.State = "ready"
			result.Socket = d.socket
			result.Phase = "verifying"
			return result, nil
		}
		select {
		case <-ctx.Done():
		case <-time.After(300 * time.Millisecond):
		}
	}
	return result, ctx.Err()
}

const sshStartScript = `set -eu
b=$1; s=$2; action=$3
[ ! -e "$s" ] && [ ! -L "$s" ] || { echo 'A socket or file already exists; inspect the remote server before starting.' >&2; exit 1; }
state=$(dirname "$s")
if [ "$action" = install ]; then
 case "$state" in "$HOME/.local/share/ev/ssh/state") ;; *) echo 'Unsafe installation state' >&2; exit 1;; esac
fi
umask 077
mkdir -p "$state"
[ "$s" = "$state/ev.sock" ] || { echo 'Starting requires a socket named ev.sock in its state directory.' >&2; exit 1; }
EV_STATE="$state" nohup "$b" serve --tailscale=false </dev/null >"$state/ssh-start.log" 2>&1 &
`

const sshInstallScript = `set -eu
umask 077
digest=$1; token=$2
case "$digest" in *[!0-9a-f]*|'') exit 1;; esac
case "$token" in *[!0-9a-f]*|'') exit 1;; esac
[ "${#digest}" = 64 ] && [ "${#token}" = 64 ] || exit 1
root="$HOME/.local/share/ev/ssh/bin/$digest"
mkdir -p "$root"
tmp="$root/upload.$token"
# noclobber prevents following or replacing a preexisting upload.
(set -C; : > "$tmp") || exit 1
trap 'rm -f "$tmp"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
cat > "$tmp"
if command -v sha256sum >/dev/null 2>&1; then actual=$(sha256sum "$tmp"); else actual=$(shasum -a 256 "$tmp"); fi
actual=${actual%% *}
[ "$actual" = "$digest" ] || { echo 'Artifact digest mismatch' >&2; exit 1; }
chmod 700 "$tmp"
# linking never overwrites an existing content-addressed executable.
ln "$tmp" "$root/ev" 2>/dev/null || { echo 'Artifact already exists; inspect it before retrying' >&2; exit 1; }
printf 'EVINSTALL1\n%s\n%s\n' "$root/ev" "$HOME/.local/share/ev/ssh/state/ev.sock"
`

const sshUploadCleanupScript = `set -eu
digest=$1; token=$2
case "$digest" in *[!0-9a-f]*|'') exit 1;; esac
case "$token" in *[!0-9a-f]*|'') exit 1;; esac
[ "${#digest}" = 64 ] && [ "${#token}" = 64 ] || exit 1
rm -f "$HOME/.local/share/ev/ssh/bin/$digest/upload.$token"
`

func uploadSSH(ctx context.Context, r sshRequest, input io.Reader, digest string) (string, error) {
	// use a fixed-size hexadecimal token in both scripts.
	var nonce [32]byte
	if _, err := rand.Read(nonce[:]); err != nil {
		return "", err
	}
	token := fmt.Sprintf("%x", nonce)
	out, err := runSSHScript(ctx, r, sshInstallScript, input, digest, token)
	if err == nil {
		return out, nil
	}
	// sshd may abandon the remote shell without running its traps. Reap cleanup
	// before releasing the operation, even when its original context is cancelled.
	cleanup, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	if _, cleanupErr := runSSHScript(
		cleanup,
		r,
		sshUploadCleanupScript,
		nil,
		digest,
		token,
	); cleanupErr != nil {
		return "", fmt.Errorf("%w; temporary upload cleanup failed: %v", err, cleanupErr)
	}
	return "", err
}

func (s *sshOnboarding) install(
	ctx context.Context,
	r sshRequest,
	d sshDiscovery,
) (sshDiscovery, error) {
	if d.binary != "" {
		return d, errors.New("remote ev appeared since the check; run a new check before setup")
	}
	if r.Socket != "" {
		return d, errors.New(
			"new installations use a dedicated socket; clear the socket override and check again",
		)
	}
	artifact, err := workerbundle.Open(s.bundleID, d.os, d.arch)
	if err != nil {
		return d, err
	}
	f, err := os.Open(artifact.Path)
	if err != nil {
		return d, err
	}
	defer func() { _ = f.Close() }()
	s.update(r.ID, "running", "installing", "Transferring the verified local worker bundle")
	out, err := uploadSSH(ctx, r, f, artifact.SHA256)
	if err != nil {
		return d, err
	}
	p := strings.Split(strings.TrimSuffix(out, "\n"), "\n")
	if len(p) != 3 || p[0] != "EVINSTALL1" {
		return d, errors.New("unexpected installation output; remote outcome is uncertain")
	}
	d.binary = p[1]
	d.socket = p[2]
	if err := sshPath(d.binary, false); err != nil {
		return d, err
	}
	return d, validateSSHWorker(
		SSHWorker{Name: "onboarding", Host: r.Host, Config: r.Config, Socket: d.socket},
	)
}

func verifySSHSocket(ctx context.Context, r sshRequest, socket string) bool {
	dir, err := os.MkdirTemp("/tmp", "ev-onboard-")
	if err != nil {
		return false
	}
	defer func() { _ = os.RemoveAll(dir) }()
	child, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	w := SSHWorker{Host: r.Host, Config: r.Config, Socket: socket}
	control := filepath.Join(dir, "c")
	path := filepath.Join(dir, "s")
	cmd := sshCommand(child, masterArgs(w, control)...)
	cmd.Stderr = &limitedCapture{limit: 4096}
	if cmd.Start() != nil {
		return false
	}
	defer func() { cancel(); _ = cmd.Wait(); _ = syscall.Kill(-cmd.Process.Pid, syscall.SIGKILL) }()
	transport := &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var dial net.Dialer
			return dial.DialContext(ctx, "unix", path)
		},
	}
	defer transport.CloseIdleConnections()
	client := &http.Client{
		Transport:     transport,
		Timeout:       probeTimeout,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	for child.Err() == nil {
		if forwardSSH(child, control, path, w) && sshProbe(child, client, path) != nil {
			return true
		}
		select {
		case <-child.Done():
		case <-time.After(100 * time.Millisecond):
		}
	}
	return false
}
