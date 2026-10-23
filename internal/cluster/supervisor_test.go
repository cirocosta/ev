//go:build linux && amd64

package cluster

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/microvm"
)

type supervisorFixture struct {
	journal *machineJournal
	effects supervisorEffects
	root    string
	launch  atomic.Int32
}

func newSupervisorFixture(t *testing.T) *supervisorFixture {
	t.Helper()
	root, err := os.MkdirTemp("/tmp", "ev-supervisor-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(root) })
	f := &supervisorFixture{root: root}
	for _, name := range []string{"root", "data", "kernel"} {
		if err := os.WriteFile(
			filepath.Join(root, name),
			[]byte("prepared test image"),
			0o600,
		); err != nil {
			t.Fatal(err)
		}
	}
	binary, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script := "#!/bin/sh\nexec '" + strings.ReplaceAll(binary, "'", "'\\''") +
		"' -test.run=^TestSupervisorVMMHelper$ -- \"$@\"\n"
	if err := os.WriteFile(filepath.Join(root, "vmm"), []byte(script), 0o700); err != nil {
		t.Fatal(err)
	}
	create := machineCreation()
	create.Create.RootDisk, create.Create.DataDisk = filepath.Join(
		root,
		"root",
	), filepath.Join(
		root,
		"data",
	)
	f.journal, err = createMachineJournal(filepath.Join(root, "machine.jsonl"), create)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = f.journal.Close() })
	storage := machinePrepared()
	storage.Storage.Root, storage.Storage.Data = fixtureFile(
		t,
		create.Create.RootDisk,
	), fixtureFile(
		t,
		create.Create.DataDisk,
	)
	if err := f.journal.Append(storage); err != nil {
		t.Fatal(err)
	}
	f.effects.prepare = func(_ context.Context, state event.MachineState, operation string) (event.MachineStart, error) {
		generation := state.Start.Run.Generation + 1
		id := event.MachineRuntimeID(state.Create.ID, generation)
		return event.MachineStart{
			Run:       event.MachineRun{Generation: generation, ID: id},
			Operation: operation,
			Directory: filepath.Join(root, id),
			Config:    strings.Repeat("e", 64),
		}, nil
	}
	f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
		f.launch.Add(1)
		return microvm.Start(ctx, microvm.Config{
			ID:         state.Start.Run.ID,
			Executable: filepath.Join(root, "vmm"),
			Kernel:     filepath.Join(root, "kernel"),
			RootDisk:   state.Create.RootDisk,
			DataDisk:   state.Create.DataDisk,
			RuntimeDir: state.Start.Directory,
			CPUs:       state.Create.CPUs,
			MemoryMiB:  state.Create.MemoryMiB,
		})
	}
	f.effects.verifyStopped = func(_ context.Context, state event.MachineState) error {
		for _, path := range []string{state.Create.RootDisk, state.Create.DataDisk} {
			file, err := os.OpenFile(path, os.O_RDWR|syscall.O_NOFOLLOW, 0)
			if err != nil {
				return err
			}
			err = syscall.Flock(int(file.Fd()), syscall.LOCK_EX|syscall.LOCK_NB)
			if err = errors.Join(err, file.Close()); err != nil {
				return err
			}
		}
		return nil
	}
	return f
}

func fixtureFile(t *testing.T, path string) event.MachineFile {
	t.Helper()
	info, err := os.Stat(path)
	if err != nil {
		t.Fatal(err)
	}
	stat := info.Sys().(*syscall.Stat_t)
	return event.MachineFile{Device: uint64(stat.Dev), Inode: stat.Ino, Size: info.Size()}
}

func (f *supervisorFixture) supervise(t *testing.T) *machineSupervisor {
	t.Helper()
	s, err := newMachineSupervisor(context.Background(), f.journal, f.effects)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer cancel()
		_ = s.Close(ctx)
	})
	return s
}

func awaitSupervisor(
	t *testing.T,
	s *machineSupervisor,
	predicate func(supervisorStatus) bool,
) supervisorStatus {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	for {
		status, err := s.Status(ctx)
		if err != nil {
			t.Fatal(err)
		}
		if predicate(status) {
			return status
		}
		select {
		case <-ctx.Done():
			t.Fatalf("supervisor did not reach expected state: %+v", status)
		case <-time.After(time.Millisecond):
		}
	}
}

func TestSupervisorVMMHelper(t *testing.T) {
	var path, id string
	for i, arg := range os.Args {
		if arg == "--api-sock" && i+1 < len(os.Args) {
			path = os.Args[i+1]
		}
		if arg == "--id" && i+1 < len(os.Args) {
			id = os.Args[i+1]
		}
	}
	if path == "" {
		return
	}
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet && r.URL.Path == "/" {
			_, _ = fmt.Fprintf(
				w,
				`{"id":%q,"state":"Not started","vmm_version":%q,"app_name":"Firecracker"}`,
				id,
				microvm.Version,
			)
			return
		}
		w.WriteHeader(http.StatusNoContent)
	})
	server := &http.Server{Handler: handler, ReadHeaderTimeout: time.Second}
	if err := server.Serve(listener); err != nil {
		t.Fatal(err)
	}
}

func TestSupervisorRetainsRuntimeAndSupportsLaterGeneration(t *testing.T) {
	f := newSupervisorFixture(t)
	s := f.supervise(t)
	for generation := uint64(0); generation < 2; generation++ {
		operation := event.NewID()
		if _, err := s.Start(t.Context(), operation, generation); err != nil {
			t.Fatal(err)
		}
		state := awaitSupervisor(t, s, func(status supervisorStatus) bool {
			return status.Recorded.Phase == event.MachineRunning
		})
		if !state.Fenced || state.Recorded.Ready.Machine != "" {
			t.Fatal("process boot acceptance was exposed as guest readiness")
		}
		stop := event.MachineStop{Run: state.Recorded.Start.Run, Operation: event.NewID()}
		if _, err := s.Stop(t.Context(), stop); err != nil {
			t.Fatal(err)
		}
		state = awaitSupervisor(t, s, func(status supervisorStatus) bool {
			return status.Recorded.Phase == event.MachineIdle
		})
		if state.Recorded.Stopped.Clean || state.Recorded.Start.Run.Generation != generation+1 {
			t.Fatalf("forced stop: %+v", state)
		}
	}
	if f.launch.Load() != 2 {
		t.Fatalf("launches = %d", f.launch.Load())
	}
}

func TestSupervisorStartWaitsForSyncAndStatusRemainsResponsive(t *testing.T) {
	f := newSupervisorFixture(t)
	entered, release := make(chan struct{}), make(chan struct{})
	var once sync.Once
	file := f.journal.file
	f.journal.file = faultMachineFile{machineJournalFile: file, sync: func() error {
		once.Do(func() { close(entered); <-release })
		return file.Sync()
	}}
	s := f.supervise(t)
	startDone := make(chan error, 1)
	go func() { _, err := s.Start(t.Context(), event.NewID(), 0); startDone <- err }()
	select {
	case <-entered:
	case <-time.After(5 * time.Second):
		t.Fatal("start never reached sync")
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	status, err := s.Status(ctx)
	if err != nil || status.Recorded.Phase != event.MachinePrepared || !status.Pending {
		t.Fatalf("status during sync: %+v %v", status, err)
	}
	if f.launch.Load() != 0 {
		t.Fatal("launched before start intent sync")
	}
	select {
	case err := <-startDone:
		t.Fatalf("acknowledged start before sync: %v", err)
	default:
	}
	close(release)
	if err := <-startDone; err != nil {
		t.Fatal(err)
	}
	awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineRunning },
	)
}

func TestSupervisorStopWhileStartSyncPendingNeverLaunches(t *testing.T) {
	f := newSupervisorFixture(t)
	entered, release := make(chan struct{}), make(chan struct{})
	var once sync.Once
	file := f.journal.file
	f.journal.file = faultMachineFile{machineJournalFile: file, sync: func() error {
		once.Do(func() { close(entered); <-release })
		return file.Sync()
	}}
	s := f.supervise(t)
	startDone := make(chan error, 1)
	go func() { _, err := s.Start(t.Context(), event.NewID(), 0); startDone <- err }()
	<-entered
	stopDone := make(chan error, 1)
	stop := event.MachineStop{Run: event.MachineRun{
		Generation: 1,
		ID:         event.MachineRuntimeID(machineCreation().Create.ID, 1),
	}, Operation: event.NewID()}
	go func() { _, err := s.Stop(t.Context(), stop); stopDone <- err }()
	// an owner status request observes the queued stop without releasing disk I/O.
	awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return status.StopPending && status.Pending },
	)
	close(release)
	if err := <-startDone; err != nil {
		t.Fatal(err)
	}
	if err := <-stopDone; err != nil {
		t.Fatal(err)
	}
	awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineIdle },
	)
	if f.launch.Load() != 0 {
		t.Fatal("launched a boot already fenced by stop")
	}
}

func TestSupervisorFailedSyncFencesLaunchAndLaterRequests(t *testing.T) {
	f := newSupervisorFixture(t)
	fault := errors.New("injected start sync failure")
	f.journal.file = faultMachineFile{
		machineJournalFile: f.journal.file,
		sync:               func() error { return fault },
	}
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), event.NewID(), 0); !errors.Is(err, fault) {
		t.Fatalf("start failure = %v", err)
	}
	status, err := s.Status(t.Context())
	if err != nil || status.Err == nil || !status.Fenced ||
		status.Recorded.Phase != event.MachinePrepared {
		t.Fatalf("poisoned status: %+v %v", status, err)
	}
	if _, err := s.Start(t.Context(), event.NewID(), 0); err == nil || f.launch.Load() != 0 {
		t.Fatalf("poisoned supervisor accepted launch: %v, launches %d", err, f.launch.Load())
	}
}

func TestSupervisorDisconnectedStartKeepsOwnedOperation(t *testing.T) {
	f := newSupervisorFixture(t)
	entered, release := make(chan struct{}), make(chan struct{})
	prepare := f.effects.prepare
	f.effects.prepare = func(ctx context.Context, state event.MachineState, op string) (event.MachineStart, error) {
		close(entered)
		<-release
		return prepare(ctx, state, op)
	}
	s := f.supervise(t)
	ctx, cancel := context.WithCancel(t.Context())
	finished := make(chan error, 1)
	operation := event.NewID()
	go func() { _, err := s.Start(ctx, operation, 0); finished <- err }()
	<-entered
	cancel()
	if err := <-finished; !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	close(release)
	status := awaitSupervisor(t, s, func(status supervisorStatus) bool {
		return status.Recorded.Phase == event.MachineRunning
	})
	if status.Recorded.Start.Operation != operation || f.launch.Load() != 1 {
		t.Fatalf("disconnected operation lost: %+v", status)
	}
}

func TestSupervisorLateReturnedRuntimeIsTerminatedAfterStop(t *testing.T) {
	f := newSupervisorFixture(t)
	started, release := make(chan *microvm.Runtime, 1), make(chan struct{})
	launch := f.effects.start
	f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
		// model a concrete launch boundary returning a handle after cancellation.
		runtime, err := launch(context.WithoutCancel(ctx), state)
		started <- runtime
		<-release
		return runtime, err
	}
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
		t.Fatal(err)
	}
	runtime := <-started
	if runtime == nil {
		t.Fatal("helper runtime did not launch")
	}
	state, _ := s.Status(t.Context())
	if _, err := s.Stop(t.Context(), event.MachineStop{
		Run: state.Recorded.Start.Run, Operation: event.NewID(),
	}); err != nil {
		t.Fatal(err)
	}
	close(release)
	awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineIdle },
	)
	select {
	case <-runtime.Done():
	default:
		t.Fatal("late returned runtime leaked after stop")
	}
}

func TestSupervisorFailedLaunchAndVerificationStillClose(t *testing.T) {
	f := newSupervisorFixture(t)
	verification := errors.New("writer termination could not be verified")
	f.effects.start = func(context.Context, event.MachineState) (*microvm.Runtime, error) {
		return nil, errors.New("injected launch failure")
	}
	f.effects.verifyStopped = func(context.Context, event.MachineState) error { return verification }
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
		t.Fatal(err)
	}
	state := awaitSupervisor(t, s, func(status supervisorStatus) bool { return status.Err != nil })
	if state.Recorded.Phase != event.MachineStarting || !state.Fenced {
		t.Fatalf("unverified termination changed authority: %+v", state)
	}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if err := s.Close(ctx); !errors.Is(err, verification) {
		t.Fatalf("close should release writer and report uncertainty, got %v", err)
	}
	select {
	case <-s.done:
	default:
		t.Fatal("failed effect left an owner goroutine running")
	}
}

func TestSupervisorVerifiedTerminationRecordsAbnormalExitAndCleanup(t *testing.T) {
	for _, kind := range []string{"exit", "cleanup"} {
		t.Run(kind, func(t *testing.T) {
			f := newSupervisorFixture(t)
			launched := make(chan *microvm.Runtime, 1)
			start := f.effects.start
			f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
				runtime, err := start(ctx, state)
				launched <- runtime
				return runtime, err
			}
			s := f.supervise(t)
			if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
				t.Fatal(err)
			}
			runtime := <-launched
			state := awaitSupervisor(t, s, func(status supervisorStatus) bool {
				return status.Recorded.Phase == event.MachineRunning
			})
			if kind == "exit" {
				if err := syscall.Kill(runtime.PID(), syscall.SIGKILL); err != nil {
					t.Fatal(err)
				}
			} else {
				if err := os.WriteFile(
					filepath.Join(runtime.Directory(), "foreign"),
					[]byte("retain"),
					0o600,
				); err != nil {
					t.Fatal(err)
				}
				if _, err := s.Stop(t.Context(), event.MachineStop{
					Run: state.Recorded.Start.Run, Operation: event.NewID(),
				}); err != nil {
					t.Fatal(err)
				}
			}
			state = awaitSupervisor(t, s, func(status supervisorStatus) bool {
				return status.Recorded.Phase == event.MachineIdle
			})
			if state.Err != nil || state.Recorded.Failure.Message == "" ||
				state.Recorded.Stopped.Clean {
				t.Fatalf(
					"verified exit should retain diagnostic and record unclean stopped: %+v",
					state,
				)
			}
			if kind == "cleanup" {
				if _, err := os.Stat(filepath.Join(runtime.Directory(), "foreign")); err != nil {
					t.Fatal("cleanup deleted a foreign file")
				}
			}
		})
	}
}

func TestSupervisorWrongPreparedOperationFailsClosedWithoutHanging(t *testing.T) {
	f := newSupervisorFixture(t)
	prepare := f.effects.prepare
	f.effects.prepare = func(ctx context.Context, state event.MachineState, _ string) (event.MachineStart, error) {
		return prepare(ctx, state, event.NewID())
	}
	s := f.supervise(t)
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if _, err := s.Start(
		ctx,
		event.NewID(),
		0,
	); err == nil ||
		errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("invalid prepared operation did not fail closed promptly: %v", err)
	}
	if f.launch.Load() != 0 {
		t.Fatal("launched wrong prepared operation")
	}
	if err := s.Close(ctx); err == nil || errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("failed supervisor did not close promptly: %v", err)
	}
}

func TestSupervisorStopDoesNotKillBeforeIntentSync(t *testing.T) {
	f := newSupervisorFixture(t)
	launched := make(chan *microvm.Runtime, 1)
	start := f.effects.start
	f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
		runtime, err := start(ctx, state)
		launched <- runtime
		return runtime, err
	}
	entered, release := make(chan struct{}), make(chan struct{})
	file := f.journal.file
	stopWrite := false
	f.journal.file = faultMachineFile{
		machineJournalFile: file,
		write: func(data []byte) (int, error) {
			stopWrite = bytes.Contains(data, []byte(`"type":"machine.stop"`))
			return file.Write(data)
		}, sync: func() error {
			if stopWrite {
				close(entered)
				<-release
			}
			return file.Sync()
		},
	}
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
		t.Fatal(err)
	}
	runtime := <-launched
	state := awaitSupervisor(t, s, func(status supervisorStatus) bool {
		return status.Recorded.Phase == event.MachineRunning
	})
	finished := make(chan error, 1)
	go func() {
		_, err := s.Stop(
			t.Context(),
			event.MachineStop{Run: state.Recorded.Start.Run, Operation: event.NewID()},
		)
		finished <- err
	}()
	<-entered
	status, err := s.Status(t.Context())
	if err != nil || !status.Fenced || !status.StopPending ||
		status.Recorded.Phase != event.MachineRunning {
		t.Fatalf("stop-sync status: %+v %v", status, err)
	}
	select {
	case <-runtime.Done():
		t.Fatal("stop killed its child before durable intent")
	default:
	}
	close(release)
	if err := <-finished; err != nil {
		t.Fatal(err)
	}
	awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineIdle },
	)
}

func TestSupervisorStaleRuntimeResultIsFencedAndReaped(t *testing.T) {
	f := newSupervisorFixture(t)
	state := f.journal.State()
	start, err := f.effects.prepare(t.Context(), state, event.NewID())
	if err != nil {
		t.Fatal(err)
	}
	state.Start = start
	runtime, err := f.effects.start(t.Context(), state)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = runtime.Close() })
	entered, release := make(chan struct{}), make(chan struct{})
	prepare := f.effects.prepare
	f.effects.prepare = func(ctx context.Context, state event.MachineState, operation string) (event.MachineStart, error) {
		close(entered)
		<-release
		return prepare(ctx, state, operation)
	}
	s := f.supervise(t)
	finished := make(chan error, 1)
	go func() { _, err := s.Start(t.Context(), event.NewID(), 0); finished <- err }()
	<-entered
	s.results <- supervisorEffectResult{kind: "launch", token: 0, run: start.Run, runtime: runtime}
	if err := <-finished; err == nil {
		t.Fatal("stale completion did not fence current operation")
	}
	close(release)
	select {
	case <-runtime.Done():
	case <-time.After(5 * time.Second):
		t.Fatal("stale returned runtime was leaked")
	}
	status := awaitSupervisor(t, s, func(status supervisorStatus) bool {
		return status.Err != nil && !status.Pending
	})
	if !status.Fenced || status.Recorded.Phase != event.MachinePrepared {
		t.Fatalf("stale completion changed authority: %+v", status)
	}
}

func TestSupervisorMalformedRetryDoesNotSucceed(t *testing.T) {
	f := newSupervisorFixture(t)
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), "", ^uint64(0)); err == nil {
		t.Fatal("empty operation and wrapped generation looked like a recorded retry")
	}
	status, err := s.Status(t.Context())
	if err != nil || status.Recorded.Phase != event.MachinePrepared || status.Pending ||
		f.launch.Load() != 0 {
		t.Fatalf("malformed retry changed lifecycle: %+v %v", status, err)
	}
}

func TestSupervisorFailedStartedSyncRetainsRuntimeUntilExplicitClose(t *testing.T) {
	f := newSupervisorFixture(t)
	launched := make(chan *microvm.Runtime, 1)
	start := f.effects.start
	f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
		runtime, err := start(ctx, state)
		launched <- runtime
		return runtime, err
	}
	file := f.journal.file
	failStarted := false
	fault := errors.New("injected process identity sync failure")
	f.journal.file = faultMachineFile{
		machineJournalFile: file,
		write: func(data []byte) (int, error) {
			failStarted = bytes.Contains(data, []byte(`"type":"machine.started"`))
			return file.Write(data)
		}, sync: func() error {
			if failStarted {
				return fault
			}
			return file.Sync()
		},
	}
	s := f.supervise(t)
	if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
		t.Fatal(err)
	}
	runtime := <-launched
	status := awaitSupervisor(
		t,
		s,
		func(status supervisorStatus) bool { return errors.Is(status.Err, fault) },
	)
	if !status.Fenced || status.Recorded.Phase != event.MachineStarting {
		t.Fatalf("uncertain process publication: %+v", status)
	}
	select {
	case <-runtime.Done():
		t.Fatal("journal uncertainty implicitly terminated the owned runtime")
	default:
	}
	if err := s.Close(t.Context()); !errors.Is(err, fault) {
		t.Fatalf("emergency close must report uncertain authority: %v", err)
	}
	select {
	case <-runtime.Done():
	default:
		t.Fatal("explicit emergency close leaked its runtime")
	}
	state, err := readMachineState(filepath.Join(f.root, "machine.jsonl"))
	if err != nil || state.Phase == event.MachineIdle {
		t.Fatalf("uncertain emergency teardown claimed durable stopped: %+v %v", state, err)
	}
}

func TestSupervisorOptionalFailureCapacityAndSyncUncertainty(t *testing.T) {
	for _, kind := range []string{"capacity", "sync"} {
		t.Run(kind, func(t *testing.T) {
			f := newSupervisorFixture(t)
			launched := make(chan *microvm.Runtime, 1)
			start := f.effects.start
			f.effects.start = func(ctx context.Context, state event.MachineState) (*microvm.Runtime, error) {
				runtime, err := start(ctx, state)
				launched <- runtime
				return runtime, err
			}
			file := f.journal.file
			var writeKind string
			var writeSize int64
			fault := errors.New("injected diagnostic sync failure")
			f.journal.file = faultMachineFile{
				machineJournalFile: file,
				write: func(data []byte) (int, error) {
					var e event.MachineEvent
					if err := json.Unmarshal(data, &e); err != nil {
						return 0, err
					}
					writeKind, writeSize = e.Type, int64(len(data))
					return file.Write(data)
				}, sync: func() error {
					if kind == "capacity" && writeKind == event.TypeMachineStarted {
						// inject exhausted diagnostic accounting in the sole writer;
						// the journal's physical bounds are exercised separately.
						f.journal.size = machineAppendLimit(event.TypeMachineFailure) - writeSize
					}
					if kind == "sync" && writeKind == event.TypeMachineFailure {
						return fault
					}
					return file.Sync()
				},
			}
			s := f.supervise(t)
			if _, err := s.Start(t.Context(), event.NewID(), 0); err != nil {
				t.Fatal(err)
			}
			runtime := <-launched
			awaitSupervisor(
				t,
				s,
				func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineRunning },
			)
			if err := syscall.Kill(runtime.PID(), syscall.SIGKILL); err != nil {
				t.Fatal(err)
			}
			status := awaitSupervisor(t, s, func(status supervisorStatus) bool {
				return status.Recorded.Phase == event.MachineIdle || status.Err != nil
			})
			if kind == "capacity" {
				status = awaitSupervisor(
					t,
					s,
					func(status supervisorStatus) bool { return status.Recorded.Phase == event.MachineIdle },
				)
				if !errors.Is(status.Err, errMachineLogFull) || status.Recorded.Stopped.Clean {
					t.Fatalf("capacity blocked reserved stopped event: %+v", status)
				}
			} else if !errors.Is(status.Err, fault) || status.Recorded.Phase == event.MachineIdle || !status.Fenced {
				t.Fatalf("uncertain diagnostic sync claimed stopped: %+v", status)
			}
		})
	}
}
