package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/testrun"
)

const (
	defaultYield = 10 * time.Second
	maxYield     = 30 * time.Second
)

type shellArgs struct {
	Action  string `json:"action"`
	Command string `json:"command"`
	Cwd     string `json:"cwd"`
	ID      string `json:"id"`
	YieldMS *int   `json:"yield_ms"`
	Force   bool   `json:"force"`
}

// shellResponse adds advisory tool feedback without changing process observations.
type shellResponse struct {
	shell.Observation
	SuggestedYieldMS int64 `json:"suggested_yield_ms,omitempty"`
}

func shellTool(dir string, shells *shell.Manager) Tool {
	return Tool{
		ReadKey: shellReadKey,
		Spec: spec("shell",
			fmt.Sprintf("Run a bash command as a background process. action=run starts "+
				"command and waits up to yield_ms (default %d, max %d) for it to finish; "+
				"a command still running keeps going and returns its id. action=poll "+
				"waits again for id and returns only new output. action=stop ends id "+
				"and its process group. action=list shows processes. Prefer short "+
				"commands; poll long ones at growing intervals.",
				defaultYield.Milliseconds(), maxYield.Milliseconds()),
			fmt.Sprintf(`{"action":{"type":"string","enum":["run","poll","stop","list"]},`+
				`"command":{"type":"string"},"cwd":{"type":"string"},"id":{"type":"string"},`+
				`"yield_ms":{"type":"integer","minimum":0,"maximum":%d},`+
				`"force":{"type":"boolean"}}`, maxYield.Milliseconds()),
			"action"),
		Effect: func(args json.RawMessage) string {
			var a shellArgs
			_ = json.Unmarshal(args, &a)
			switch a.Action {
			case "run":
				return "run " + a.Command + " in " + Resolve(dir, a.Cwd)
			case "stop":
				return "stop " + a.ID
			default:
				return ""
			}
		},
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var a shellArgs
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			text, facts, err := runShell(ctx, shells, Resolve(dir, a.Cwd), a)
			return Result{Text: text, Facts: facts}, err
		},
	}
}

func shellReadKey(args json.RawMessage) string {
	var a shellArgs
	if decode(args, &a) != nil {
		return ""
	}
	switch a.Action {
	case "list":
		return IndependentRead
	case "poll":
		if a.ID != "" {
			return "shell/" + a.ID
		}
	}
	return ""
}

func runShell(
	ctx context.Context,
	shells *shell.Manager,
	dir string,
	a shellArgs,
) (string, *event.Facts, error) {
	if a.YieldMS != nil && *a.YieldMS < 0 {
		return "", nil, errors.New("yield_ms must be at least 0; use 0 to return immediately")
	}
	yield := defaultYield
	if a.YieldMS != nil {
		yield = min(time.Duration(*a.YieldMS)*time.Millisecond, maxYield)
	}
	var (
		observation shell.Observation
		err         error
	)
	switch a.Action {
	case "run":
		if a.Command == "" {
			return "", nil, errors.New("run needs a command")
		}
		observation, err = shells.Run(ctx, a.Command, dir, yield)
	case "poll":
		observation, err = shells.Poll(ctx, a.ID, yield)
	case "stop":
		observation, err = shells.Stop(ctx, a.ID, a.Force)
	case "list":
		text, err := marshal(shells.List())
		return text, nil, err
	default:
		return "", nil, fmt.Errorf("unknown action %q", a.Action)
	}
	if err != nil {
		return "", nil, err
	}
	return marshalShellObservation(observation, a, yield)
}

func marshalShellObservation(
	observation shell.Observation,
	a shellArgs,
	yield time.Duration,
) (string, *event.Facts, error) {
	response := shellResponse{Observation: observation}
	if a.Action == "poll" && observation.Running && observation.Output == "" {
		response.SuggestedYieldMS = max(defaultYield, min(maxYield, yield*2)).Milliseconds()
	}
	text, err := marshal(response)
	facts := shellFacts(observation, len(text) > maxOutput)
	if a.Action == "run" && !observation.Running && !observation.Truncated {
		facts.Tests = testrun.Parse(a.Command, observation.Output)
	}
	return text, facts, err
}

// shellFacts describe an observation; capped reports that the result is
// longer than the model will see.
func shellFacts(o shell.Observation, capped bool) *event.Facts {
	lines := strings.Count(o.Output, "\n")
	if o.Output != "" && !strings.HasSuffix(o.Output, "\n") {
		lines++
	}
	return &event.Facts{Shell: &event.ShellFacts{
		ID:          o.ID,
		ExitCode:    o.ExitCode,
		DurationMS:  o.Elapsed.Milliseconds(),
		Background:  o.Running,
		OutputBytes: len(o.Output),
		OutputLines: lines,
		Truncated:   o.Truncated || capped,
	}}
}

func marshal(v any) (string, error) {
	data, err := json.Marshal(v)
	return string(data), err
}
