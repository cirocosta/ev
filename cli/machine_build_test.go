package cli

import (
	"strings"
	"testing"

	evapi "github.com/cirocosta/ev/sdk/go/api"
)

func TestMachinesBuild(t *testing.T) {
	var out strings.Builder
	if err := printMachines(
		&out,
		[]evapi.Machine{{Name: "one", Build: "server-build", Diagnostic: "denied"}, {Name: "two"}},
	); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"BUILD", "server-build", "unknown", "denied"} {
		if !strings.Contains(out.String(), want) {
			t.Errorf("missing %s: %s", want, out.String())
		}
	}
}
