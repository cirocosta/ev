package cli

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/server"
)

// TestMachinesPrintsHostFacts prints the facts discovery found, with
// dashes for a machine without ev.
func TestMachinesPrintsHostFacts(t *testing.T) {
	machines := []server.Machine{
		{
			Name: "mac", OS: "macOS", Online: true, Self: true,
			Host: &server.Host{CPUs: 8, Load1: 2.345, MemTotal: 16 << 30},
		},
		{Name: "phone", OS: "iOS", Online: true},
		{Name: "tokyo", OS: "linux", Online: false},
		{
			Name: "xps", OS: "linux", Online: true, URL: "http://100.0.0.2:7448",
			Host: &server.Host{
				CPUs: 16, Load1: 0.44, MemTotal: 32 << 30, MemAvailable: 27 << 29,
				Sessions: server.Counts{Running: 2, Idle: 1},
			},
		},
	}
	var out strings.Builder
	if err := printMachines(&out, machines); err != nil {
		t.Fatal(err)
	}
	want := `MACHINE  OS     CPUS  LOAD  FREE   RUNNING  EV       BUILD
mac      macOS  8     2.3   -      0        yes      unknown
phone    iOS    -     -     -      -        -        unknown
tokyo    linux  -     -     -      -        offline  unknown
xps      linux  16    0.4   13.5G  2        yes      unknown
`
	if out.String() != want {
		t.Fatalf("output:\n%s\nwant:\n%s", out.String(), want)
	}
}
