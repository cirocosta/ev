package event

import (
	"errors"
	"fmt"
	"path/filepath"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"
)

// MachineRuntimeID derives a distinct incarnation for each allocation's start.
// Requiring this in the fold prevents a later generation reusing an old ID.
func MachineRuntimeID(machine string, generation uint64) string {
	return derive(machine + "/runtime/" + strconv.FormatUint(generation, 10))
}

// ApplyMachine validates and folds one complete machine event. Errors leave s
// unchanged. It performs no I/O; callers must sync the event before publishing
// the returned state or acting on its intent.
func ApplyMachine(s MachineState, e MachineEvent) (MachineState, error) {
	if e.Seq == 0 || e.Seq != s.Seq+1 || e.Time.IsZero() {
		return s, errors.New("machine event requires the next sequence and a timestamp")
	}
	if err := e.checkPayload(); err != nil {
		return s, err
	}
	next := s
	if err := next.apply(e); err != nil {
		return s, fmt.Errorf("machine event %d %s: %w", e.Seq, e.Type, err)
	}
	next.Seq, next.Time = e.Seq, e.Time
	return next, nil
}

func (e MachineEvent) checkPayload() error {
	fields := []struct {
		name string
		set  bool
	}{
		{TypeMachineCreate, e.Create != nil},
		{TypeMachineStorage, e.Storage != nil},
		{TypeMachineStart, e.Start != nil},
		{TypeMachineStarted, e.Started != nil},
		{TypeMachineReady, e.Ready != nil},
		{TypeMachineStop, e.Stop != nil},
		{TypeMachineStopped, e.Stopped != nil},
		{TypeMachineFailure, e.Failure != nil},
	}
	count := 0
	for _, field := range fields {
		if !field.set {
			continue
		}
		if e.Type != field.name {
			return errors.New("machine event type does not match its payload")
		}
		count++
	}
	if count != 1 {
		return errors.New("machine event requires exactly one known payload")
	}
	return nil
}

func (s *MachineState) apply(e MachineEvent) error {
	switch e.Type {
	case TypeMachineCreate:
		return s.createMachine(*e.Create)
	case TypeMachineStorage:
		return s.prepareMachine(*e.Storage)
	case TypeMachineStart:
		return s.startMachine(*e.Start)
	case TypeMachineStarted:
		return s.machineStarted(*e.Started)
	case TypeMachineReady:
		return s.machineReady(*e.Ready)
	case TypeMachineStop:
		return s.stopMachine(*e.Stop)
	case TypeMachineStopped:
		return s.machineStopped(*e.Stopped)
	case TypeMachineFailure:
		return s.machineFailure(*e.Failure)
	default:
		return errors.New("unsupported machine event")
	}
}

func (s *MachineState) createMachine(c MachineCreate) error {
	if s.Seq != 0 || !ValidID(c.ID) || !ValidID(c.StoreID) || c.ID == c.StoreID ||
		!ValidID(c.Operation) {
		return errors.New("machine requires one creation with independent machine and store IDs")
	}
	if !machineName(c.Name) || !hexDigest(c.Image, 64) || !machinePath(c.RootDisk) ||
		!machinePath(c.DataDisk) || c.RootDisk == c.DataDisk {
		return errors.New("machine requires a name, pinned image and distinct absolute disk paths")
	}
	if c.CPUs < 1 || c.CPUs > 32 || c.MemoryMiB < 128 || c.MemoryMiB > 65536 ||
		!machineText(c.Build, 128) || c.API == 0 {
		return errors.New(
			"machine requires bounded CPU/memory resources and the expected guest build/API",
		)
	}
	s.Create, s.Phase = c, MachinePreparing
	return nil
}

func (s *MachineState) prepareMachine(p MachineStorage) error {
	if s.Phase != MachinePreparing || p.Machine != s.Create.ID ||
		p.Operation != s.Create.Operation {
		return errors.New("machine storage does not match its pending preparation")
	}
	if !p.Root.valid() || !p.Data.valid() || p.Root.sameInode(p.Data) {
		return errors.New(
			"machine storage requires distinct durable inodes for its pending allocation",
		)
	}
	s.Storage, s.Phase, s.Failure = p, MachinePrepared, MachineFailure{}
	return nil
}

func (s *MachineState) startMachine(start MachineStart) error {
	if s.Phase != MachinePrepared && s.Phase != MachineIdle {
		return errors.New(
			"machine must have prepared storage and no unresolved runtime before start",
		)
	}
	if start.Run.Generation == 0 || start.Run.Generation != s.Start.Run.Generation+1 ||
		start.Run.ID != MachineRuntimeID(s.Create.ID, start.Run.Generation) {
		return errors.New("machine start requires the next generation and its fresh incarnation")
	}
	if !ValidID(start.Operation) || !machinePath(start.Directory) ||
		filepath.Base(start.Directory) != start.Run.ID || !hexDigest(start.Config, 64) {
		return errors.New(
			"machine start requires an operation, incarnation directory and pinned configuration",
		)
	}
	s.Start, s.Phase = start, MachineStarting
	s.Started, s.Ready = MachineStarted{}, MachineReady{}
	s.Stop, s.Stopped, s.Failure = MachineStop{}, MachineStopped{}, MachineFailure{}
	return nil
}

func (s *MachineState) machineStarted(started MachineStarted) error {
	if (s.Phase != MachineStarting && s.Phase != MachineStopping) ||
		s.Started.VMM.PID != 0 || started.Run != s.Start.Run || started.Operation != s.Start.Operation {
		return errors.New("machine process identity does not match an unresolved start")
	}
	if !started.Supervisor.valid() || !started.VMM.valid() ||
		started.Supervisor.BootID != started.VMM.BootID || started.Supervisor.PID == started.VMM.PID {
		return errors.New(
			"machine requires distinct supervisor and VMM identities from the same host boot",
		)
	}
	s.Started = started
	// a late start completion cannot undo a stop or reopen admission.
	if s.Phase == MachineStarting {
		s.Phase, s.Failure = MachineRunning, MachineFailure{}
	}
	return nil
}

func (s *MachineState) machineReady(ready MachineReady) error {
	if s.Phase != MachineRunning || ready.Run != s.Start.Run ||
		ready.Operation != s.Start.Operation {
		return errors.New("machine readiness requires the current started incarnation")
	}
	if ready.Machine != s.Create.ID || ready.Store != s.Create.StoreID ||
		ready.Build != s.Create.Build || ready.API != s.Create.API {
		return errors.New(
			"guest readiness requires matching machine/store identity and a verified build/API",
		)
	}
	s.Ready, s.Phase, s.Failure = ready, MachineLocalReady, MachineFailure{}
	return nil
}

func (s *MachineState) stopMachine(stop MachineStop) error {
	if !s.runtimeUnresolved() || s.Phase == MachineStopping || stop.Run != s.Start.Run ||
		!ValidID(stop.Operation) || stop.Operation == s.Start.Operation {
		return errors.New("machine stop requires a fresh operation for its unresolved incarnation")
	}
	s.Stop, s.Phase, s.Failure = stop, MachineStopping, MachineFailure{}
	s.Ready = MachineReady{}
	return nil
}

func (s *MachineState) machineStopped(stopped MachineStopped) error {
	if !s.runtimeUnresolved() || stopped.Run != s.Start.Run || stopped.Operation != s.operation() ||
		(stopped.Clean && s.Phase != MachineStopping) {
		return errors.New(
			"machine termination must match its operation; only requested shutdown can be clean",
		)
	}
	s.Stopped, s.Phase = stopped, MachineIdle
	s.Ready = MachineReady{}
	return nil
}

func (s *MachineState) machineFailure(failure MachineFailure) error {
	if s.Phase == "" || s.Phase == MachineIdle || failure.Run != s.Start.Run ||
		failure.Operation != s.operation() || !machineText(failure.Message, 1024) {
		return errors.New(
			"machine failure requires its current operation and a bounded safe diagnostic",
		)
	}
	s.Failure = failure
	if s.Phase == MachineLocalReady {
		s.Phase, s.Ready = MachineRunning, MachineReady{}
	}
	return nil
}

func (s MachineState) operation() string {
	if s.Start.Run.Generation == 0 {
		return s.Create.Operation
	}
	if s.Phase == MachineStopping {
		return s.Stop.Operation
	}
	return s.Start.Operation
}

func (s MachineState) runtimeUnresolved() bool {
	return s.Phase == MachineStarting || s.Phase == MachineRunning ||
		s.Phase == MachineLocalReady || s.Phase == MachineStopping
}

func (f MachineFile) valid() bool { return f.Inode != 0 && f.Size > 0 }

func (f MachineFile) sameInode(other MachineFile) bool {
	return f.Device == other.Device && f.Inode == other.Inode
}

func (p MachineProcess) valid() bool {
	return p.PID > 0 && p.StartTicks != 0 && p.Executable.valid() &&
		len(p.BootID) == 36 && p.BootID[8] == '-' && p.BootID[13] == '-' &&
		p.BootID[18] == '-' && p.BootID[23] == '-' && hexDigest(strings.ReplaceAll(p.BootID, "-", ""), 32)
}

func machinePath(path string) bool {
	// JSON replaces invalid UTF-8; replay must preserve the exact owned path.
	return utf8.ValidString(path) && filepath.IsAbs(path) && filepath.Clean(path) == path &&
		!strings.ContainsRune(path, 0)
}

func machineName(name string) bool {
	if len(name) == 0 || len(name) > 63 || name[0] == '-' {
		return false
	}
	for _, c := range name {
		if (c < 'a' || c > 'z') && (c < '0' || c > '9') && c != '-' {
			return false
		}
	}
	return true
}

func machineText(text string, maxBytes int) bool {
	return len(text) > 0 && len(text) <= maxBytes && utf8.ValidString(text) &&
		strings.IndexFunc(text, unicode.IsControl) < 0
}
