package server

import (
	"runtime"

	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/sdk/go/api"
)

// Host describes the machine of a server, so that a client can choose
// where to start work. It is cheap to build: no logs, no commands.
type Host = api.Host

// Counts counts the loaded sessions of a server by status.
type Counts = api.Counts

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
