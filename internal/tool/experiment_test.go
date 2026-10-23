package tool

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

func TestExperimentRejectsInvalidInputBeforeStartingProcess(t *testing.T) {
	shells := shell.New(nil)
	defer shells.Close()
	set := New(t.TempDir(), shells, nil)
	const valid = `{"hypothesis":"The file is absent.","expected":"The check exits 1.","command":"test -f missing"}`
	for _, args := range []string{
		"null", "{}", valid + "{}", strings.Repeat(" ", 64<<10) + valid,
		strings.Replace(valid, `"hypothesis":"The file is absent."`, `"hypothesis":" "`, 1),
		strings.Replace(valid, `"expected":"The check exits 1."`, `"expected":" "`, 1),
		strings.Replace(valid, `"command":"test -f missing"`, `"command":" "`, 1),
		strings.Replace(valid, `"hypothesis":"The file is absent."`, `"hypothesis":"`+strings.Repeat("a", 2001)+`"`, 1),
		strings.Replace(valid, `"expected":"The check exits 1."`, `"expected":"`+strings.Repeat("a", 2001)+`"`, 1),
		strings.Replace(valid, `"command":"test -f missing"`, `"command":"`+strings.Repeat("a", 16385)+`"`, 1),
		strings.Replace(valid, `"command":`, `"yield_ms":-1,"command":`, 1),
		strings.Replace(valid, `"command":`, `"yield_ms":30001,"command":`, 1),
		strings.Replace(valid, `"command":`, `"extra":true,"command":`, 1),
	} {
		result := set.Run(t.Context(), llm.ToolCall{Name: ExperimentTool, Arguments: []byte(args)})
		if !result.Failed {
			t.Fatalf("accepted invalid experiment: %s", args)
		}
	}
	if processes := shells.List(); len(processes) != 0 {
		t.Fatalf("invalid input started processes: %+v", processes)
	}
}

func TestExperimentReturnsObservationWithoutJudgingHypothesis(t *testing.T) {
	dir := t.TempDir()
	sub := filepath.Join(dir, "sub")
	if err := os.Mkdir(sub, 0o700); err != nil {
		t.Fatal(err)
	}
	shells := shell.New([]string{"EV_EXPERIMENT_VALUE=session-value"})
	defer shells.Close()
	set := New(dir, shells, nil)
	args := `{"hypothesis":"The command observes the session value and exits 7.","expected":"session-value, the selected directory, and exit 7.","command":"printf '%s\\n' \"$EV_EXPERIMENT_VALUE\"; pwd; exit 7","cwd":"sub"}`
	result := set.Run(t.Context(), llm.ToolCall{Name: ExperimentTool, Arguments: []byte(args)})
	if result.Failed {
		t.Fatal(result.Text)
	}
	var observation shell.Observation
	if err := json.Unmarshal([]byte(result.Text), &observation); err != nil {
		t.Fatal(err)
	}
	if observation.Running || observation.ExitCode == nil || *observation.ExitCode != 7 ||
		observation.Output != "session-value\n"+sub+"\n" {
		t.Fatalf("observation=%+v", observation)
	}
	if result.Facts == nil || result.Facts.Shell == nil || *result.Facts.Shell.ExitCode != 7 {
		t.Fatalf("facts=%+v", result.Facts)
	}
	for _, inferred := range []string{"supported", "contradicted", "inconclusive"} {
		if strings.Contains(result.Text, inferred) {
			t.Fatalf("invented hypothesis verdict: %s", result.Text)
		}
	}
}

func TestExperimentUsesExistingShellProcessControls(t *testing.T) {
	shells := shell.New(os.Environ())
	defer shells.Close()
	dir := t.TempDir()
	set := New(dir, shells, nil)
	args := `{"hypothesis":"The process remains alive until stopped.","expected":"A running process ID, then an exit after stopping it.","command":"sleep 30","yield_ms":0}`
	call := llm.ToolCall{Name: ExperimentTool, Arguments: []byte(args)}
	if set.ReadKey(call) != "" {
		t.Fatal("experiment execution became a parallel read")
	}
	if got := set.Effect(call); got != "run sleep 30 in "+dir {
		t.Fatalf("effect=%q", got)
	}
	result := set.Run(t.Context(), call)
	if result.Failed {
		t.Fatal(result.Text)
	}
	var started shell.Observation
	if err := json.Unmarshal([]byte(result.Text), &started); err != nil {
		t.Fatal(err)
	}
	if started.ID == "" || !started.Running || started.ExitCode != nil {
		t.Fatalf("started=%+v", started)
	}
	data, _ := json.Marshal(shellArgs{Action: "poll", ID: started.ID, YieldMS: new(0)})
	polled := set.Run(t.Context(), llm.ToolCall{Name: "shell", Arguments: data})
	if polled.Failed {
		t.Fatal(polled.Text)
	}
	var poll shell.Observation
	if err := json.Unmarshal([]byte(polled.Text), &poll); err != nil {
		t.Fatal(err)
	}
	if poll.ID != started.ID || !poll.Running {
		t.Fatalf("poll=%+v", poll)
	}
	data, _ = json.Marshal(shellArgs{Action: "stop", ID: started.ID, Force: true})
	if stopped := set.Run(
		t.Context(),
		llm.ToolCall{Name: "shell", Arguments: data},
	); stopped.Failed {
		t.Fatal(stopped.Text)
	}
}
