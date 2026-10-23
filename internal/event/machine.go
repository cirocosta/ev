package event

import "time"

// Machine events belong to a machine journal, never to a session log. They
// record host lifecycle authority without mirroring guest sessions or files.
const (
	TypeMachineCreate  = "machine.create"
	TypeMachineStorage = "machine.storage"
	TypeMachineStart   = "machine.start"
	TypeMachineStarted = "machine.started"
	TypeMachineReady   = "machine.ready"
	TypeMachineStop    = "machine.stop"
	TypeMachineStopped = "machine.stopped"
	TypeMachineFailure = "machine.failure"
)

// MachineEvent has exactly one payload matching Type. Seq starts at one.
type MachineEvent struct {
	Seq     uint64          `json:"seq"`
	Time    time.Time       `json:"time"`
	Type    string          `json:"type"`
	Create  *MachineCreate  `json:"create,omitzero"`
	Storage *MachineStorage `json:"storage,omitzero"`
	Start   *MachineStart   `json:"start,omitzero"`
	Started *MachineStarted `json:"started,omitzero"`
	Ready   *MachineReady   `json:"ready,omitzero"`
	Stop    *MachineStop    `json:"stop,omitzero"`
	Stopped *MachineStopped `json:"stopped,omitzero"`
	Failure *MachineFailure `json:"failure,omitzero"`
}

// MachineCreate requests preparation and initial boot before any disk or
// process effects. The operation and configuration survive a bootstrap crash.
// Image is the SHA-256 identity of the complete image recipe, not a mutable tag.
type MachineCreate struct {
	Operation string `json:"operation"`
	ID        string `json:"id"`
	StoreID   string `json:"store_id"`
	Name      string `json:"name"`
	Image     string `json:"image"`
	RootDisk  string `json:"root_disk"`
	DataDisk  string `json:"data_disk"`
	CPUs      int    `json:"cpus"`
	MemoryMiB int    `json:"memory_mib"`
	Build     string `json:"build"`
	API       uint32 `json:"api"`
}

// MachineFile identifies a prepared inode. It is evidence to recheck before
// use, not permission to open or delete an arbitrary path from a journal.
type MachineFile struct {
	Device uint64 `json:"device"`
	Inode  uint64 `json:"inode"`
	Size   int64  `json:"size"`
}

// MachineStorage records durable preparation. Ready storage is never replaced
// merely because later verification cannot find it.
type MachineStorage struct {
	Machine   string      `json:"machine"`
	Operation string      `json:"operation"`
	Root      MachineFile `json:"root"`
	Data      MachineFile `json:"data"`
}

// MachineRun fences completions from older incarnations. Generation starts at
// one and increases on each start; ID must equal MachineRuntimeID.
type MachineRun struct {
	Generation uint64 `json:"generation"`
	ID         string `json:"id"`
}

// MachineStart is durable before process launch. Config is the SHA-256 of the
// prepared runtime configuration; Directory names its exact private endpoints.
type MachineStart struct {
	Run       MachineRun `json:"run"`
	Operation string     `json:"operation"`
	Directory string     `json:"directory"`
	Config    string     `json:"config"`
}

// MachineProcess identifies an observed process within one host boot. Recovery
// must recheck all identity fields and use a pidfd before acting on that PID.
type MachineProcess struct {
	PID        int         `json:"pid"`
	BootID     string      `json:"boot_id"`
	StartTicks uint64      `json:"start_ticks"`
	Executable MachineFile `json:"executable"`
}

// MachineStarted records process identity, not guest readiness.
type MachineStarted struct {
	Run        MachineRun     `json:"run"`
	Operation  string         `json:"operation"`
	Supervisor MachineProcess `json:"supervisor"`
	VMM        MachineProcess `json:"vmm"`
}

// MachineReady records a verified local guest handshake. It makes no assertion
// about current liveness after replay, or about tailnet enrollment.
type MachineReady struct {
	Run       MachineRun `json:"run"`
	Operation string     `json:"operation"`
	Machine   string     `json:"machine"`
	Store     string     `json:"store"`
	Build     string     `json:"build"`
	API       uint32     `json:"api"`
}

// MachineStop fences new admission before asking the guest or VMM to stop.
type MachineStop struct {
	Run       MachineRun `json:"run"`
	Operation string     `json:"operation"`
}

// MachineStopped acknowledges verified writer termination. Clean additionally
// requires a requested stop and guest flush/shutdown acknowledgement.
type MachineStopped struct {
	Run       MachineRun `json:"run"`
	Operation string     `json:"operation"`
	Clean     bool       `json:"clean"`
}

// MachineFailure contains a bounded safe diagnostic, never raw subprocess
// output or enrollment input. Failure does not release any resource.
type MachineFailure struct {
	Run       MachineRun `json:"run"`
	Operation string     `json:"operation"`
	Message   string     `json:"message"`
}

// Recorded machine phases. They describe the journal, not observed liveness.
const (
	MachinePreparing  = "preparing"
	MachinePrepared   = "prepared"
	MachineStarting   = "starting"
	MachineRunning    = "running"
	MachineLocalReady = "local-ready"
	MachineStopping   = "stopping"
	MachineIdle       = "stopped"
)

// MachineState is derived only by ApplyMachine. All fields are values, so a
// prospective fold can be validated without aliasing the published state.
type MachineState struct {
	Seq     uint64
	Time    time.Time
	Phase   string
	Create  MachineCreate
	Storage MachineStorage
	Start   MachineStart
	Started MachineStarted
	Ready   MachineReady
	Stop    MachineStop
	Stopped MachineStopped
	Failure MachineFailure
}
