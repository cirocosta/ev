package tool

import (
	"context"
	"encoding/json"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/shell"
)

func TestShellZeroYield(t *testing.T) {
	for _, action := range []string{"run", "poll"} {
		t.Run(action, func(t *testing.T) {
			shells := shell.New(nil)
			defer shells.Close()
			args := `{"action":"run","command":"sleep 30","yield_ms":0}`
			if action == "poll" {
				o, err := shells.Run(context.Background(), "sleep 30", t.TempDir(), 0)
				if err != nil {
					t.Fatal(err)
				}
				data, err := json.Marshal(
					map[string]any{"action": "poll", "id": o.ID, "yield_ms": 0},
				)
				if err != nil {
					t.Fatal(err)
				}
				args = string(data)
			}
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			start := time.Now()
			result, err := shellTool(t.TempDir(), shells).Run(ctx, json.RawMessage(args))
			if err != nil {
				t.Fatal(err)
			}
			if elapsed := time.Since(start); elapsed > 500*time.Millisecond {
				t.Fatalf("zero yield waited %s", elapsed)
			}
			if result.Facts == nil || !result.Facts.Shell.Background {
				t.Fatalf("expected running process, facts = %+v", result.Facts)
			}
		})
	}
}
