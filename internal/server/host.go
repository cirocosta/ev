package server

import (
	"runtime"

	"github.com/cirocosta/ev/internal/session"
)

// Host describes the machine of a server, so that a client can choose
// where to start work. It is cheap to build: no logs, no commands.
type Host struct {
	OS       string  `json:"os"`
	Arch     string  `json:"arch"`
	CPUs     int     `json:"cpus"`
	Load1    float64 `json:"load1"`
	MemTotal uint64  `json:"mem_total,omitzero"`
	// MemAvailable is the memory that can be used without swapping: on
	// macOS an estimate from the kernel's memory pressure level.
	MemAvailable uint64 `json:"mem_available,omitzero"`
	// Uptime is the seconds since the machine booted.
	Uptime   int64  `json:"uptime,omitzero"`
	Sessions Counts `json:"sessions"`
	Shells   int    `json:"shells"`
	Dir      string `json:"dir"`
	// Checkouts are the git work trees in Dir and two levels under it.
	Checkouts []Checkout `json:"checkouts,omitzero"`
}

// Counts counts the loaded sessions of a server by status.
type Counts struct {
	Running int `json:"running"`
	// Approval counts the sessions that wait for their reader: on an
	// approval or a question.
	Approval int `json:"approval"`
	Idle     int `json:"idle"`
}

// machine is what the operating system reports; a fact it cannot read
// stays zero.
type machine struct {
	load1        float64
	memTotal     uint64
	memAvailable uint64
	uptime       int64
}

// newHost builds the host facts from the operating system's report and
// the loaded sessions; closed sessions do not count.
func newHost(dir string, m machine, infos []session.Info) *Host {
	host := &Host{
		OS:           runtime.GOOS,
		Arch:         runtime.GOARCH,
		CPUs:         runtime.NumCPU(),
		Load1:        m.load1,
		MemTotal:     m.memTotal,
		MemAvailable: m.memAvailable,
		Uptime:       m.uptime,
		Dir:          dir,
	}
	for _, info := range infos {
		switch info.Status {
		case session.StatusRunning:
			host.Sessions.Running++
		case session.StatusApproval, session.StatusQuestion:
			host.Sessions.Approval++
		case session.StatusIdle:
			host.Sessions.Idle++
		default:
			continue
		}
		host.Shells += info.Shells
	}
	return host
}
