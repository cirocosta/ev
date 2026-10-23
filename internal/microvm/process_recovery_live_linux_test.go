//go:build linux && amd64

package microvm

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func TestLiveVerifiedOrphanRecovery(t *testing.T) {
	c := liveConfig(t)
	path := filepath.Join(filepath.Dir(c.DataDisk), "recovery-config.json")
	writeRecoveryRecord(t, path, c)
	cmd := exec.Command(
		os.Args[0],
		"-test.v",
		"-test.run=^TestVerifiedOrphanRecoveryHelper$",
		"--",
		path,
	)
	out, err := runProcessGroup(t, cmd, 30*time.Second)
	if err != nil {
		t.Fatalf("verified orphan recovery: %s: %v", out, err)
	}
	t.Log(string(out))
}

func TestVerifiedOrphanRecoveryHelper(t *testing.T) {
	if len(flag.Args()) != 1 {
		t.Skip("subprocess only")
	}
	if err := unix.Prctl(unix.PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0); err != nil {
		t.Fatal(err)
	}
	c := readLiveConfig(t, flag.Args()[0])
	cmd := exec.Command(
		os.Args[0],
		"-test.run=^TestPreparedRecoverySupervisorHelper$",
		"--",
		flag.Args()[0],
	)
	out, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	cmd.Stderr = os.Stderr
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = cmd.Process.Kill(); _ = cmd.Wait() })
	scan := bufio.NewScanner(out)
	if !scan.Scan() {
		t.Fatalf("supervisor readiness missing: %v", scan.Err())
	}
	parts := strings.Fields(scan.Text())
	if len(parts) != 3 || parts[0] != "EV_MICROVM_PROCESS" || parts[2] != c.RuntimeDir {
		t.Fatalf("unexpected supervisor readiness: %q", scan.Text())
	}
	pid, err := strconv.Atoi(parts[1])
	if err != nil {
		t.Fatal(err)
	}
	child, err := os.FindProcess(pid)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
		_ = child.Kill()
		_, _ = child.Wait()
		_ = removeEndpoints(c.RuntimeDir)
	})
	record := recordLiveRecovery(t, c, pid)
	path := filepath.Join(filepath.Dir(c.DataDisk), "recovery-evidence.json")
	writeRecoveryRecord(t, path, record)
	if err := cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	_ = cmd.Wait()
	// recover only the pre-death record, without replacing it with newly
	// observed process or backing identities after the supervisor is gone.
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &record); err != nil {
		t.Fatal(err)
	}
	awaitOrphanWrite(t, c)
	assertRecoveryDiskBusy(t, c.DataDisk)
	wrong := record.Process
	wrong.StartTicks++
	if err := TerminateOrphan(t.Context(), wrong, record.Runtime); err == nil {
		t.Fatal("incorrect recorded identity authorized termination")
	}
	observed, err := ObserveProcess(pid)
	if err != nil || observed != record.Process {
		t.Fatalf("identity refusal harmed the live VMM: %+v %v", observed, err)
	}
	api := newAPI(filepath.Join(c.RuntimeDir, "api"))
	defer api.client.CloseIdleConnections()
	info, err := api.info(t.Context())
	if err != nil || info.ID != c.ID || info.State != "Running" || info.Version != Version {
		t.Fatalf("identity refusal harmed the live guest: %+v %v", info, err)
	}
	awaitOrphanWrite(t, c)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	if err := TerminateOrphan(ctx, record.Process, record.Runtime); err != nil {
		t.Fatal(err)
	}
	if _, err := child.Wait(); err != nil {
		t.Fatal(err)
	}
	awaitDiskReleased(t, c.DataDisk)
	t.Log(
		"recorded live VMM identity before supervisor death; wrong identity refused; guest kept writing; verified pidfd termination freed disk",
	)
}

type liveRecoveryRecord struct {
	Process ProcessIdentity
	Runtime RuntimeEvidence
}

func recordLiveRecovery(t *testing.T, c Config, pid int) liveRecoveryRecord {
	t.Helper()
	identity, err := ObserveProcess(pid)
	if err != nil {
		t.Fatal(err)
	}
	executable, err := inspectFile(c.Executable)
	if err != nil || identity.Executable != executable {
		t.Fatalf("VMM executable does not match verified asset: %+v %v", executable, err)
	}
	root, err := inspectFile(c.RootDisk)
	if err != nil {
		t.Fatal(err)
	}
	data, err := inspectFile(c.DataDisk)
	if err != nil {
		t.Fatal(err)
	}
	return liveRecoveryRecord{
		Process: identity,
		Runtime: RuntimeEvidence{ID: c.ID, Directory: c.RuntimeDir, Root: root, Data: data},
	}
}

func writeRecoveryRecord(t *testing.T, path string, record any) {
	t.Helper()
	data, err := json.Marshal(record)
	if err != nil {
		t.Fatal(err)
	}
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_CREATE|os.O_EXCL, 0o600)
	if err != nil {
		t.Fatal(err)
	}
	_, writeErr := file.Write(data)
	if err := errors.Join(writeErr, file.Sync(), file.Close()); err != nil {
		t.Fatal(err)
	}
}

func assertRecoveryDiskBusy(t *testing.T, path string) {
	t.Helper()
	file, err := openRegular(path, true)
	if file != nil {
		_ = file.Close()
	}
	if !errors.Is(err, ErrDiskBusy) {
		t.Fatalf("orphan lost its inherited disk lock: %v", err)
	}
}

func TestPreparedRecoverySupervisorHelper(t *testing.T) {
	if len(flag.Args()) != 1 {
		t.Skip("subprocess only")
	}
	c := readLiveConfig(t, flag.Args()[0])
	log, err := os.OpenFile(
		filepath.Join(filepath.Dir(c.DataDisk), "serial.log"),
		os.O_WRONLY|os.O_APPEND,
		0,
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = log.Close() }()
	c.Log = log
	r, err := StartPrepared(t.Context(), c, preparedConfig(t, c))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = r.Close() })
	awaitGuest(t, c, r, 1)
	fmt.Printf("EV_MICROVM_PROCESS %d %s\n", r.PID(), r.Directory())
	<-r.Done()
}
