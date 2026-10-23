//go:build !darwin

package computer

import (
	"context"
	"strings"
	"testing"
)

func TestComputerUnsupportedPlatform(t *testing.T) {
	var c Computer
	for _, action := range []string{"diagnostics", "windows", "screenshot", "focus", "press"} {
		t.Run(action, func(t *testing.T) {
			_, err := c.Run(context.Background(), Request{Action: action, Window: "w1", Key: "Tab"})
			if err == nil || !strings.Contains(err.Error(), "only on macOS") {
				t.Fatalf("unsupported backend: %v", err)
			}
		})
	}
}
