// Package api defines ev HTTP request and response values.
package api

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
