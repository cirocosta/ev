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

func TestShellNegativeYieldDoesNotStartCommand(t *testing.T) {
	shells := shell.New(nil)
	defer shells.Close()
	_, err := shellTool(
		t.TempDir(),
		shells,
	).Run(context.Background(), json.RawMessage(`{"action":"run","command":"printf should-not-run","yield_ms":-1}`))
	if err == nil || err.Error() != "yield_ms must be at least 0; use 0 to return immediately" {
		t.Errorf("negative yield error = %v", err)
	}
	if processes := shells.List(); len(processes) != 0 {
		t.Errorf("invalid arguments started processes: %+v", processes)
	}
}

func TestShellPollSuggestedYield(t *testing.T) {
	for _, tc := range []struct {
		name  string
		yield *int
		want  int
	}{
		{"default", nil, 20000},
		{"zero", shellYield(0), 10000},
		{"short", shellYield(100), 10000},
		{"growing", shellYield(12000), 24000},
		{"maximum", shellYield(30000), 30000},
		{"clamped", shellYield(40000), 30000},
	} {
		t.Run(tc.name, func(t *testing.T) {
			shells := shell.New(nil)
			defer shells.Close()
			o, err := shells.Run(context.Background(), "sleep 30", t.TempDir(), 0)
			if err != nil {
				t.Fatal(err)
			}
			// cancellation must still return an observation without stopping the process.
			ctx, cancel := context.WithCancel(context.Background())
			cancel()
			start := time.Now()
			text, facts, err := runShell(
				ctx,
				shells,
				t.TempDir(),
				shellArgs{Action: "poll", ID: o.ID, YieldMS: tc.yield},
			)
			if err != nil {
				t.Fatal(err)
			}
			if time.Since(start) > time.Second {
				t.Fatal("canceled poll did not return promptly")
			}
			var response struct {
				shell.Observation
				SuggestedYieldMS int `json:"suggested_yield_ms"`
			}
			if err := json.Unmarshal([]byte(text), &response); err != nil {
				t.Fatal(err)
			}
			if response.SuggestedYieldMS != tc.want {
				t.Errorf("suggested yield = %d, want %d", response.SuggestedYieldMS, tc.want)
			}
			var old shell.Observation
			if err := json.Unmarshal([]byte(text), &old); err != nil {
				t.Fatal(err)
			}
			if old.ID != o.ID || !old.Running || old.Output != "" || old.ExitCode != nil ||
				old.Truncated {
				t.Errorf("old-shape observation = %+v", old)
			}
			if facts == nil || facts.Shell.ID != o.ID || !facts.Shell.Background ||
				facts.Shell.OutputBytes != 0 ||
				facts.Shell.ExitCode != nil {
				t.Errorf("facts = %+v", facts)
			}
			if processes := shells.List(); len(processes) != 1 || !processes[0].Running {
				t.Errorf("cancellation stopped process: %+v", processes)
			}
		})
	}
}

func shellYield(n int) *int { return &n }

func TestShellSuggestedYieldOmitted(t *testing.T) {
	for _, action := range []string{"run", "stop", "list", "completed poll", "output poll"} {
		t.Run(action, func(t *testing.T) {
			shells := shell.New(nil)
			defer shells.Close()
			dir := t.TempDir()
			a := shellArgs{Action: action, YieldMS: shellYield(0)}
			switch action {
			case "run":
				a.Command = "sleep 30"
			case "stop":
				o, err := shells.Run(context.Background(), "sleep 30", dir, 0)
				if err != nil {
					t.Fatal(err)
				}
				a.ID = o.ID
			case "completed poll":
				o, err := shells.Run(context.Background(), "exit 7", dir, 0)
				if err != nil {
					t.Fatal(err)
				}
				a.Action, a.ID = "poll", o.ID
			case "output poll":
				o, err := shells.Run(
					context.Background(),
					"printf hello; sleep 30",
					dir,
					0,
				)
				if err != nil {
					t.Fatal(err)
				}
				a.Action, a.ID = "poll", o.ID
			}
			ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
			defer cancel()
			text, facts, err := runShell(ctx, shells, dir, a)
			if err != nil {
				t.Fatal(err)
			}
			if action == "output poll" || action == "completed poll" {
				for {
					var observation shell.Observation
					if err := json.Unmarshal([]byte(text), &observation); err != nil {
						t.Fatal(err)
					}
					if action == "output poll" && observation.Output != "" ||
						action == "completed poll" && !observation.Running {
						break
					}
					if ctx.Err() != nil {
						t.Fatalf("waiting for %s: %v", action, ctx.Err())
					}
					a.YieldMS = shellYield(20)
					text, facts, err = runShell(ctx, shells, dir, a)
					if err != nil {
						t.Fatal(err)
					}
				}
			}
			var decoded any
			if err := json.Unmarshal([]byte(text), &decoded); err != nil {
				t.Fatal(err)
			}
			if fields, ok := decoded.(map[string]any); ok {
				if _, exists := fields["suggested_yield_ms"]; exists {
					t.Errorf("unexpected suggestion: %s", text)
				}
				if action == "output poll" &&
					(fields["output"] != "hello" || fields["running"] != true) {
					t.Errorf("expected running output: %s", text)
				}
				if action == "completed poll" &&
					(fields["running"] != false || fields["exit_code"] != float64(7)) {
					t.Errorf("expected completed observation: %s", text)
				}
			}
			if action == "output poll" &&
				(facts.Shell.OutputBytes != 5 || facts.Shell.OutputLines != 1 || !facts.Shell.Background) {
				t.Errorf("output facts = %+v", facts)
			}
		})
	}
}

func TestShellPollPreservesRequestedWait(t *testing.T) {
	shells := shell.New(nil)
	defer shells.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	dir := t.TempDir()
	o, err := shells.Run(ctx, "sleep 30", dir, 0)
	if err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	text, facts, err := runShell(ctx, shells, dir, shellArgs{
		Action: "poll", ID: o.ID, YieldMS: shellYield(200),
	})
	if err != nil {
		t.Fatal(err)
	}
	if elapsed := time.Since(start); elapsed < 200*time.Millisecond {
		t.Fatalf("poll returned before its requested wait: %s", elapsed)
	}
	if facts == nil || !facts.Shell.Background || facts.Shell.OutputBytes != 0 {
		t.Fatalf("expected empty running process: %s; facts = %+v", text, facts)
	}
}
