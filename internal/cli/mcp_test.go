package cli

import (
	"testing"
)

func TestMCPCommandShapes(t *testing.T) {
	for _, tc := range []struct {
		args  []string
		o     mcpOptions
		valid bool
	}{
		{[]string{"list"}, mcpOptions{remote: "host"}, true},
		{[]string{"list"}, mcpOptions{connect: true}, true},
		{[]string{"show", "a"}, mcpOptions{connect: true}, false},
		{[]string{"auth", "a"}, mcpOptions{remote: "host"}, false},
		{[]string{"logout", "a"}, mcpOptions{remote: "host"}, false},
		{[]string{"trust", "approve", "a", "fingerprint"}, mcpOptions{}, true},
		{[]string{"trust", "maybe", "a", "fingerprint"}, mcpOptions{}, false},
		{[]string{"remove", "a", "extra"}, mcpOptions{}, false},
	} {
		t.Run(tc.args[0]+"/"+tc.o.remote, func(t *testing.T) {
			err := validateMCPCommand(tc.args, tc.o)
			if (err == nil) != tc.valid {
				t.Fatalf("valid=%v: %v", tc.valid, err)
			}
		})
	}
}

func TestMCPDefinitionPathIsServerSide(t *testing.T) {
	r, err := mcpRequest([]string{"add", "fixture", "relative-definition.json"})
	if err != nil {
		t.Fatal(err)
	}
	if r.File != "relative-definition.json" || r.Server != nil {
		t.Fatalf("path was resolved locally: %+v", r)
	}
}
