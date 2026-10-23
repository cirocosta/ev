package cluster

import (
	"bytes"
	"encoding/json"
	"errors"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/fsutil"
)

func machineCreation() event.MachineEvent {
	return event.MachineEvent{Type: event.TypeMachineCreate, Create: &event.MachineCreate{
		ID: strings.Repeat("a", 32), StoreID: strings.Repeat("b", 32),
		Operation: strings.Repeat("c", 32), Name: "worker-1", Image: strings.Repeat("d", 64),
		RootDisk: "/owned/root", DataDisk: "/owned/data", CPUs: 2, MemoryMiB: 256,
		Build: "test", API: 7,
	}}
}

func machinePrepared() event.MachineEvent {
	c := machineCreation().Create
	return event.MachineEvent{Type: event.TypeMachineStorage, Storage: &event.MachineStorage{
		Machine: c.ID, Operation: c.Operation,
		Root: event.MachineFile{Device: 1, Inode: 2, Size: 4096},
		Data: event.MachineFile{Device: 1, Inode: 3, Size: 8192},
	}}
}

func machineFailure() event.MachineEvent {
	return event.MachineEvent{Type: event.TypeMachineFailure, Failure: &event.MachineFailure{
		Operation: machineCreation().Create.Operation, Message: "prepare failed; retry",
	}}
}

func newTestJournal(t *testing.T) (*machineJournal, string) {
	t.Helper()
	path := filepath.Join(t.TempDir(), "machine.jsonl")
	j, err := createMachineJournal(path, machineCreation())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = j.Close() })
	return j, path
}

func TestMachineJournalRoundtrip(t *testing.T) {
	j, path := newTestJournal(t)
	if err := j.Append(machinePrepared()); err != nil {
		t.Fatal(err)
	}
	want := j.State()
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	j, err := openMachineJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	if j.State() != want {
		t.Fatalf("recovered state = %+v, want %+v", j.State(), want)
	}
	if err := j.Append(machineFailure()); err != nil {
		t.Fatal(err)
	}
	if state, err := readMachineState(path); err != nil || state != j.State() {
		t.Fatalf("read state = %+v, %v", state, err)
	}
}

func TestMachineJournalLockAcrossProcesses(t *testing.T) {
	j, path := newTestJournal(t)
	run := func(want string) {
		t.Helper()
		cmd := exec.Command(os.Args[0], "-test.run=^TestMachineJournalLockHelper$")
		cmd.Env = append(
			os.Environ(),
			"EV_MACHINE_JOURNAL_TEST="+path,
			"EV_MACHINE_LOCK_WANT="+want,
		)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("lock helper: %s: %v", out, err)
		}
	}
	run("locked")
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	run("unlocked")
}

func TestMachineJournalLockHelper(t *testing.T) {
	path := os.Getenv("EV_MACHINE_JOURNAL_TEST")
	if path == "" {
		return
	}
	j, err := openMachineJournal(path)
	if os.Getenv("EV_MACHINE_LOCK_WANT") == "locked" {
		if !errors.Is(err, fsutil.ErrLocked) {
			t.Fatalf("expected contention, got %v", err)
		}
		return
	}
	if err != nil {
		t.Fatal(err)
	}
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
}

func TestMachineJournalStatusDoesNotRepairOrLock(t *testing.T) {
	j, path := newTestJournal(t)
	want := j.State()
	if err := j.Close(); err != nil {
		t.Fatal(err)
	}
	appendBytes(t, path, []byte(`{"seq":2,"type":"machine.`))
	before, _ := os.ReadFile(path)
	if state, err := readMachineState(path); err != nil || state != want {
		t.Fatalf("status: %+v %v", state, err)
	}
	after, _ := os.ReadFile(path)
	if !bytes.Equal(before, after) {
		t.Fatal("status repaired the torn tail")
	}
	recovered, err := openMachineJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = recovered.Close() }()
	if state, err := readMachineState(path); err != nil || state != want {
		t.Fatalf("status with active writer: %+v %v", state, err)
	}
	after, _ = os.ReadFile(path)
	if bytes.Contains(after, []byte(`"seq":2`)) || recovered.State() != want {
		t.Fatal("recovery did not remove only the incomplete tail")
	}
	missing := filepath.Join(t.TempDir(), "missing")
	if _, err := readMachineState(missing); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("missing status: %v", err)
	}
	if _, err := os.Stat(missing); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("status created a journal")
	}
}

func appendBytes(t *testing.T, path string, data []byte) {
	t.Helper()
	f, err := os.OpenFile(path, os.O_WRONLY|os.O_APPEND, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, err = f.Write(data)
	if err = errors.Join(err, f.Close()); err != nil {
		t.Fatal(err)
	}
}

func TestMachineJournalRejectsCompleteCorruptionWithoutRepair(t *testing.T) {
	for _, tail := range []string{
		"{broken}\n",
		"\n",
		"{} {}\n",
		`{"seq":2,"time":"2026-01-01T00:00:00Z","type":"unknown"}` + "\n",
		`{"seq":2,"time":"2026-01-01T00:00:00Z","type":"machine.failure","extra":1}` + "\n",
		`{"seq":2,"seq":2,"time":"2026-01-01T00:00:00Z","type":"machine.failure","failure":{"operation":"cccccccccccccccccccccccccccccccc","message":"failed"}}` + "\n",
		`{"seq":1,"SEQ":2,"time":"2026-01-01T00:00:00Z","type":"machine.failure","failure":{"operation":"cccccccccccccccccccccccccccccccc","message":"failed"}}` + "\n",
		`{"seq":2,"time":"2026-01-01T00:00:00Z","type":"machine.failure","failure":{"operation":"other","OPERATION":"cccccccccccccccccccccccccccccccc","message":"failed"}}` + "\n",
		`{"seq":2,"time":"2026-01-01T00:00:00Z","type":"machine.failure","failure":{"operation":"cccccccccccccccccccccccccccccccc","message":"failed","extra":1}}` + "\n",
	} {
		t.Run(strings.TrimSpace(tail), func(t *testing.T) {
			j, path := newTestJournal(t)
			_ = j.Close()
			appendBytes(t, path, []byte(tail+"torn"))
			before, _ := os.ReadFile(path)
			if recovered, err := openMachineJournal(path); err == nil {
				_ = recovered.Close()
				t.Fatal("accepted complete corrupt record")
			}
			if _, err := readMachineState(path); err == nil {
				t.Fatal("status accepted corrupt record")
			}
			after, _ := os.ReadFile(path)
			if !bytes.Equal(before, after) {
				t.Fatal("failed replay changed the journal")
			}
		})
	}
}

type faultMachineFile struct {
	machineJournalFile
	write func([]byte) (int, error)
	sync  func() error
}

func (f faultMachineFile) Write(data []byte) (int, error) {
	if f.write != nil {
		return f.write(data)
	}
	return f.machineJournalFile.Write(data)
}

func (f faultMachineFile) Sync() error {
	if f.sync != nil {
		return f.sync()
	}
	return f.machineJournalFile.Sync()
}

func TestMachineJournalUncertainPersistencePoisonsWriter(t *testing.T) {
	fault := errors.New("injected disk error")
	for _, kind := range []string{"short", "write", "sync", "directory"} {
		t.Run(kind, func(t *testing.T) {
			j, path := newTestJournal(t)
			want := j.State()
			file := j.file
			writes := 0
			wrapper := faultMachineFile{
				machineJournalFile: file,
				write: func(data []byte) (int, error) {
					writes++
					if kind == "short" || kind == "write" {
						n, _ := file.Write(data[:len(data)/2])
						if kind == "write" {
							return n, fault
						}
						return n, nil
					}
					return file.Write(data)
				},
			}
			if kind == "sync" {
				wrapper.sync = func() error { return fault }
			}
			if kind == "directory" {
				j.syncDir = func() error { return fault }
			}
			j.file = wrapper
			first := j.Append(machinePrepared())
			if first == nil || (kind == "short" && !errors.Is(first, io.ErrShortWrite)) {
				t.Fatalf("expected persistence failure, got %v", first)
			}
			if j.State() != want {
				t.Fatal("published state after uncertain persistence")
			}
			if second := j.Append(machinePrepared()); second != first || writes != 1 {
				t.Fatalf("poisoned writer retried: %v, writes %d", second, writes)
			}
			if err := j.Close(); err == nil {
				t.Fatal("close lost the uncertain outcome")
			}
			recovered, err := openMachineJournal(path)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = recovered.Close() }()
			seq := uint64(2)
			if kind == "short" || kind == "write" {
				seq = 1
			}
			if recovered.State().Seq != seq {
				t.Fatalf("recovery sequence = %d, want %d", recovered.State().Seq, seq)
			}
		})
	}
}

func TestMachineJournalFoldFailureDoesNotAppend(t *testing.T) {
	j, path := newTestJournal(t)
	want := j.State()
	before, _ := os.ReadFile(path)
	if err := j.Append(machineCreation()); err == nil {
		t.Fatal("accepted duplicate creation")
	}
	after, _ := os.ReadFile(path)
	if !bytes.Equal(before, after) || j.State() != want {
		t.Fatal("invalid fold modified journal or state")
	}
	if err := j.Append(machinePrepared()); err != nil {
		t.Fatalf("validation failure poisoned writer: %v", err)
	}
}

func TestMachineJournalRefusesUnsafeFiles(t *testing.T) {
	for _, kind := range []string{"symlink", "directory", "fifo", "public", "oversize", "empty"} {
		t.Run(kind, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "journal")
			switch kind {
			case "symlink":
				if err := os.Symlink("target", path); err != nil {
					t.Fatal(err)
				}
			case "directory":
				if err := os.Mkdir(path, 0o700); err != nil {
					t.Fatal(err)
				}
			case "fifo":
				if err := syscall.Mkfifo(path, 0o600); err != nil {
					t.Fatal(err)
				}
			default:
				if err := os.WriteFile(path, nil, 0o600); err != nil {
					t.Fatal(err)
				}
			}
			if kind == "public" {
				if err := os.Chmod(path, 0o644); err != nil {
					t.Fatal(err)
				}
			}
			if kind == "oversize" {
				if err := os.Truncate(path, maxMachineLogBytes+machineLogHeadroom+1); err != nil {
					t.Fatal(err)
				}
			}
			if j, err := openMachineJournal(path); err == nil {
				_ = j.Close()
				t.Fatal("opened unsafe journal")
			}
			if _, err := readMachineState(path); err == nil {
				t.Fatal("read unsafe journal")
			}
			if j, err := createMachineJournal(path, machineCreation()); err == nil {
				_ = j.Close()
				t.Fatal("exclusive create replaced existing path")
			}
		})
	}
}

func TestMachineJournalEventAndLogBounds(t *testing.T) {
	j, path := newTestJournal(t)
	_ = j.Close()
	var data bytes.Buffer
	for seq := uint64(1); data.Len() < maxMachineLogBytes; seq++ {
		e := machineFailure()
		if seq == 1 {
			e = machineCreation()
		}
		e.Seq, e.Time = seq, time.Now().UTC()
		line, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		data.Write(line)
		data.WriteString(strings.Repeat(" ", maxMachineEventBytes-len(line)-1))
		data.WriteByte('\n')
	}
	if err := os.WriteFile(path, data.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}
	j, err := openMachineJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	if err := j.Append(machinePrepared()); err == nil {
		t.Fatal("ordinary event consumed terminal headroom")
	}
	if err := j.Append(machineFailure()); err != nil {
		t.Fatalf("terminal event could not use headroom: %v", err)
	}

	large := machineCreation()
	large.Create.RootDisk = "/" + strings.Repeat("x", maxMachineEventBytes)
	largePath := filepath.Join(t.TempDir(), "large")
	if other, err := createMachineJournal(largePath, large); err == nil {
		_ = other.Close()
		t.Fatal("accepted oversized creation event")
	}
	if _, err := os.Stat(largePath); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("invalid creation published a journal")
	}
	if _, _, err := foldMachineRecords(
		append(data.Bytes(), append(bytes.Repeat([]byte{' '}, maxMachineEventBytes), '\n')...),
	); err == nil {
		t.Fatal("replay accepted oversized line")
	}
}

func TestMachineJournalConcurrentCreationPublishesOneLockedIntent(t *testing.T) {
	path := filepath.Join(t.TempDir(), "machine.jsonl")
	results := make(chan *machineJournal, 8)
	var wg sync.WaitGroup
	for range cap(results) {
		wg.Go(func() {
			j, _ := createMachineJournal(path, machineCreation())
			results <- j
		})
	}
	wg.Wait()
	close(results)
	winners := 0
	for j := range results {
		if j != nil {
			winners++
			t.Cleanup(func() { _ = j.Close() })
		}
	}
	if winners != 1 {
		t.Fatalf("creation winners = %d", winners)
	}
	if _, err := openMachineJournal(path); !errors.Is(err, fsutil.ErrLocked) {
		t.Fatalf("published intent lost its writer lock: %v", err)
	}
	if state, err := readMachineState(
		path,
	); err != nil ||
		state.Create.ID != machineCreation().Create.ID {
		t.Fatalf("published intent is unreadable: %+v %v", state, err)
	}
	entries, err := os.ReadDir(filepath.Dir(path))
	if err != nil || len(entries) != 1 {
		t.Fatalf("creation left staging files: %v, %v", entries, err)
	}
}

func TestMachineJournalFailuresCannotExhaustShutdownReserve(t *testing.T) {
	path := filepath.Join(t.TempDir(), "machine.jsonl")
	start := event.MachineStart{
		Run: event.MachineRun{
			Generation: 1,
			ID:         event.MachineRuntimeID(machineCreation().Create.ID, 1),
		},
		Operation: machineCreation().Create.Operation,
		Config:    strings.Repeat("e", 64),
	}
	start.Directory = "/run/ev/" + start.Run.ID
	initial := []event.MachineEvent{
		machineCreation(), machinePrepared(), {Type: event.TypeMachineStart, Start: &start},
	}
	var data bytes.Buffer
	limit := machineAppendLimit(event.TypeMachineFailure)
	for seq := uint64(1); int64(data.Len()) < limit; seq++ {
		e := machineFailure()
		e.Failure.Run = start.Run
		if seq <= uint64(len(initial)) {
			e = initial[seq-1]
		}
		e.Seq, e.Time = seq, time.Now().UTC()
		line, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		data.Write(line)
		data.WriteString(strings.Repeat(" ", maxMachineEventBytes-len(line)-1))
		data.WriteByte('\n')
	}
	if err := os.WriteFile(path, data.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}
	j, err := openMachineJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = j.Close() }()
	failure := machineFailure()
	failure.Failure.Run = start.Run
	if err := j.Append(failure); err == nil {
		t.Fatal("failure consumed reserved shutdown space")
	}
	operation := strings.Repeat("f", 32)
	if err := j.Append(event.MachineEvent{Type: event.TypeMachineStop, Stop: &event.MachineStop{
		Run: start.Run, Operation: operation,
	}}); err != nil {
		t.Fatal(err)
	}
	if err := j.Append(
		event.MachineEvent{Type: event.TypeMachineStopped, Stopped: &event.MachineStopped{
			Run: start.Run, Operation: operation, Clean: true,
		}},
	); err != nil {
		t.Fatal(err)
	}
	if j.State().Phase != event.MachineIdle {
		t.Fatalf("shutdown could not complete: %+v", j.State())
	}
}
