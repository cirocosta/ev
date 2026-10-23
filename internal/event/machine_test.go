package event

import (
	"encoding/json"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func machineCreation() MachineCreate {
	return MachineCreate{
		Operation: strings.Repeat(
			"c",
			32,
		),
		ID:        strings.Repeat("a", 32),
		StoreID:   strings.Repeat("b", 32),
		Name:      "worker-1",
		Image:     strings.Repeat("d", 64),
		RootDisk:  "/owned/root",
		DataDisk:  "/owned/data",
		CPUs:      2,
		MemoryMiB: 512,
		Build:     "test-build",
		API:       1,
	}
}

func machineStartFor(s MachineState) MachineStart {
	generation := s.Start.Run.Generation + 1
	id := MachineRuntimeID(s.Create.ID, generation)
	return MachineStart{
		Run: MachineRun{Generation: generation, ID: id}, Operation: strings.Repeat("e", 32),
		Directory: filepath.Join("/owned/run", id), Config: strings.Repeat("f", 64),
	}
}

func machineStartedFor(s MachineState) MachineStarted {
	p := MachineProcess{
		PID: 10, BootID: "00000000-0000-0000-0000-000000000001", StartTicks: 100,
		Executable: MachineFile{Device: 1, Inode: 3, Size: 10},
	}
	vmm := p
	vmm.PID, vmm.StartTicks, vmm.Executable.Inode = 11, 200, 4
	return MachineStarted{Run: s.Start.Run, Operation: s.Start.Operation, Supervisor: p, VMM: vmm}
}

func machineReadyFor(s MachineState) MachineReady {
	return MachineReady{
		Run:       s.Start.Run,
		Operation: s.Start.Operation,
		Machine:   s.Create.ID,
		Store:     s.Create.StoreID,
		Build:     s.Create.Build,
		API:       s.Create.API,
	}
}

func machineEventFor(s MachineState, e MachineEvent) MachineEvent {
	e.Seq, e.Time = s.Seq+1, time.Date(2026, 10, 22, 0, 0, 0, 0, time.UTC)
	return e
}

func applyMachineTest(t *testing.T, s *MachineState, e MachineEvent) {
	t.Helper()
	next, err := ApplyMachine(*s, machineEventFor(*s, e))
	if err != nil {
		t.Fatal(err)
	}
	*s = next
}

func rejectMachineTest(t *testing.T, s MachineState, e MachineEvent) {
	t.Helper()
	next, err := ApplyMachine(s, machineEventFor(s, e))
	if err == nil || next != s {
		t.Fatalf("invalid transition changed authority: error=%v\nstate=%+v", err, next)
	}
}

func preparedMachine(t *testing.T) MachineState {
	t.Helper()
	var s MachineState
	c := machineCreation()
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineCreate, Create: &c})
	storage := MachineStorage{
		Machine:   c.ID,
		Operation: c.Operation,
		Root: MachineFile{
			Device: 1,
			Inode:  1,
			Size:   4096,
		},
		Data: MachineFile{Device: 1, Inode: 2, Size: 4096},
	}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
	return s
}

func TestMachineRejectsPathsThatJSONCannotPreserve(t *testing.T) {
	for _, disk := range []string{"root", "data"} {
		t.Run(disk, func(t *testing.T) {
			c := machineCreation()
			if disk == "root" {
				c.RootDisk = "/owned/\xffroot"
			} else {
				c.DataDisk = "/owned/\xffdata"
			}
			rejectMachineTest(t, MachineState{}, MachineEvent{Type: TypeMachineCreate, Create: &c})
		})
	}
	s := preparedMachine(t)
	start := machineStartFor(s)
	start.Directory = filepath.Join("/owned/\xffruntime", start.Run.ID)
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStart, Start: &start})
}

func TestMachineBootstrapRetainsRequestBeforeStorage(t *testing.T) {
	c := machineCreation()
	creation := machineEventFor(MachineState{}, MachineEvent{Type: TypeMachineCreate, Create: &c})
	var s MachineState
	applyMachineTest(t, &s, creation)
	failure := MachineFailure{
		Operation: c.Operation,
		Message:   "image preparation failed; retry creation",
	}
	failureEvent := machineEventFor(s, MachineEvent{Type: TypeMachineFailure, Failure: &failure})
	applyMachineTest(t, &s, failureEvent)
	data, err := json.Marshal([]MachineEvent{creation, failureEvent})
	if err != nil {
		t.Fatal(err)
	}
	var events []MachineEvent
	if err := json.Unmarshal(data, &events); err != nil {
		t.Fatal(err)
	}
	var recovered MachineState
	for _, e := range events {
		recovered, err = ApplyMachine(recovered, e)
		if err != nil {
			t.Fatal(err)
		}
	}
	if recovered != s || recovered.Create != c || recovered.Phase != MachinePreparing {
		t.Fatal("bootstrap recovery lost the original operation or requested configuration")
	}
	// publishing a fold copies payload values; later caller mutation is harmless.
	c.CPUs, c.Build, failure.Message = 9, "other", "changed"
	if recovered.Create.CPUs != 2 || recovered.Create.Build != "test-build" ||
		recovered.Failure.Message == "changed" {
		t.Fatal("published state aliases event payloads")
	}
	wrong := recovered.Failure
	wrong.Operation = strings.Repeat("9", 32)
	rejectMachineTest(t, recovered, MachineEvent{Type: TypeMachineFailure, Failure: &wrong})
	storage := MachineStorage{
		Machine: recovered.Create.ID, Operation: recovered.Create.Operation,
		Root: MachineFile{Inode: 10, Size: 4096}, Data: MachineFile{Inode: 11, Size: 4096},
	}
	applyMachineTest(t, &recovered, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
	if recovered.Phase != MachinePrepared || recovered.Failure.Message != "" {
		t.Fatal("successful preparation did not finish the original failed operation")
	}
}

func TestMachineStopFencesLateStartAndOldCompletions(t *testing.T) {
	s := preparedMachine(t)
	start := machineStartFor(s)
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStart, Start: &start})
	failure := MachineFailure{
		Run:       start.Run,
		Operation: start.Operation,
		Message:   "readiness timed out; inspect the guest",
	}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineFailure, Failure: &failure})
	replacement := machineStartFor(s)
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStart, Start: &replacement})
	stop := MachineStop{Run: start.Run, Operation: strings.Repeat("9", 32)}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStop, Stop: &stop})
	started := machineStartedFor(s)
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStarted, Started: &started})
	if s.Phase != MachineStopping || s.Started.VMM.PID != 11 {
		t.Fatal("late process identity reopened admission or was lost")
	}
	ready := machineReadyFor(s)
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineReady, Ready: &ready})
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineFailure, Failure: &failure})
	stopped := MachineStopped{Run: start.Run, Operation: stop.Operation}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStopped, Stopped: &stopped})
	if s.Phase != MachineIdle || s.Storage.Data.Inode != 2 {
		t.Fatal("forced stop lost retained storage")
	}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStart, Start: &replacement})
	for _, stale := range []MachineEvent{
		{Type: TypeMachineStarted, Started: &started},
		{Type: TypeMachineReady, Ready: &ready},
		{Type: TypeMachineStopped, Stopped: &stopped},
		{Type: TypeMachineFailure, Failure: &failure},
	} {
		rejectMachineTest(t, s, stale)
	}
}

func TestMachineReadinessRequiresExactGuestAndLiveOperation(t *testing.T) {
	s := preparedMachine(t)
	start := machineStartFor(s)
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStart, Start: &start})
	ready := machineReadyFor(s)
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineReady, Ready: &ready})
	started := machineStartedFor(s)
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStarted, Started: &started})
	for _, change := range []func(*MachineReady){
		func(r *MachineReady) { r.Machine = strings.Repeat("8", 32) },
		func(r *MachineReady) { r.Store = strings.Repeat("8", 32) },
		func(r *MachineReady) { r.Build = "wrong" },
		func(r *MachineReady) { r.API++ },
	} {
		wrong := ready
		change(&wrong)
		rejectMachineTest(t, s, MachineEvent{Type: TypeMachineReady, Ready: &wrong})
	}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineReady, Ready: &ready})
	failure := MachineFailure{
		Run:       start.Run,
		Operation: start.Operation,
		Message:   "guest connection lost; inspect the worker",
	}
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineFailure, Failure: &failure})
	if s.Phase != MachineRunning || s.Ready != (MachineReady{}) || s.Started != started {
		t.Fatal("failed readiness was retained or failure released process ownership")
	}
}

func TestMachineCleanStopRequiresStopIntent(t *testing.T) {
	s := preparedMachine(t)
	start := machineStartFor(s)
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStart, Start: &start})
	stopped := MachineStopped{Run: start.Run, Operation: start.Operation, Clean: true}
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStopped, Stopped: &stopped})
	stopped.Clean = false
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStopped, Stopped: &stopped})
	reuse := machineStartFor(s)
	reuse.Run.ID = start.Run.ID
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStart, Start: &reuse})
}

func TestMachineRejectsAmbiguousAuthority(t *testing.T) {
	c := machineCreation()
	creation := machineEventFor(MachineState{}, MachineEvent{Type: TypeMachineCreate, Create: &c})
	for _, change := range []func(*MachineEvent){
		func(e *MachineEvent) { e.Seq++ },
		func(e *MachineEvent) { e.Time = time.Time{} },
		func(e *MachineEvent) { e.Type = "future.unknown" },
		func(e *MachineEvent) { e.Failure = &MachineFailure{} },
	} {
		wrong := creation
		change(&wrong)
		next, err := ApplyMachine(MachineState{}, wrong)
		if err == nil || next != (MachineState{}) {
			t.Fatalf("ambiguous event changed authority: %+v %v", next, err)
		}
	}
	var s MachineState
	applyMachineTest(t, &s, creation)
	rejectMachineTest(t, s, creation)
	storage := MachineStorage{
		Machine:   c.ID,
		Operation: c.Operation,
		Root: MachineFile{
			Device: 1,
			Inode:  1,
			Size:   4096,
		},
		Data: MachineFile{Device: 1, Inode: 1, Size: 4096},
	}
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
	storage.Data.Inode = 2
	storage.Operation = strings.Repeat("9", 32)
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
	storage.Operation = c.Operation
	applyMachineTest(t, &s, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
	storage.Data.Inode++
	rejectMachineTest(t, s, MachineEvent{Type: TypeMachineStorage, Storage: &storage})
}
