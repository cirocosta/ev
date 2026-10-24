package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
)

// maxTask bounds the task text of one subagent call.
const maxTask = 32768

// MaxSubagents is how many consecutive subagent calls run at once.
const MaxSubagents = 20

// SubagentRequest is the input of one subagent tool call.
type SubagentRequest struct {
	Action   string `json:"action"`
	Task     string `json:"task"`
	Machine  string `json:"machine"`
	Cwd      string `json:"cwd"`
	Session  string `json:"session"`
	Provider string `json:"provider"`
	Model    string `json:"model"`
	Effort   string `json:"effort"`
}

// Subagents runs subagent tasks and lists the machines they can run on.
type Subagents interface {
	Run(ctx context.Context, call Call, request SubagentRequest) Result
	Machines(ctx context.Context, call Call) (string, error)
}

// AsyncSubagents runs the children that the subagent tool schedules: it
// starts or finds a child and follows its task, stops it, and lists the
// machines children can run on. Canceling Observe detaches from the
// child; it never stops it.
type AsyncSubagents interface {
	Machines(ctx context.Context, call Call) (string, error)
	Observe(ctx context.Context, call Call, request SubagentRequest) Result
	Stop(ctx context.Context, call Call, request SubagentRequest) Result
}

// failure is a failed result whose text the model sees as is.
type failure string

func (f failure) Error() string { return string(f) }

func subagentTool(subagents Subagents) Tool {
	return Tool{
		Spec: spec(
			SubagentTool,
			fmt.Sprintf("Schedule a task in a child session and return its handle promptly. The "+
				"child starts with no context: make the task self-contained. Omit machine "+
				"to stay on this machine; give a tailnet machine name (see the machines "+
				"tool) for self-contained work there. Several subagent calls in one "+
				"response run in parallel, at most %d. Results are delivered automatically at safe "+
				"turn boundaries; continue independent work instead of repeatedly waiting. "+
				"Optionally pass session, without a task, to wait on an earlier child. "+
				"Use action=models with an optional machine to discover configured provider IDs, "+
				"model suggestions, and reasoning efforts on the executing server. "+
				"For new tasks, provider, model, and effort override that server's defaults, "+
				"independently of the parent. Changing provider without a model selects its default. "+
				"Effort support depends on the provider; Chat Completions providers choose their own.",
				MaxSubagents),
			`{"action":{"type":"string","enum":["stop","models"],"description":"stop an owned child (requires session), or list providers, models, and efforts (optional machine; no task or session)"},"task":{"type":"string","maxLength":`+strconv.Itoa(
				maxTask,
			)+`,"description":"self-contained task for a new child; omit session (not follow-up input)"},`+
				`"machine":{"type":"string","description":"tailnet machine name; omit to stay on this machine"},`+
				`"cwd":{"type":"string","description":"absolute on another machine; default: that server's directory"},`+
				`"provider":{"type":"string","description":"configured provider ID on the executing server; new tasks only"},`+
				`"model":{"type":"string","description":"model for the selected provider; new tasks only"},`+
				`"effort":{"type":"string","enum":["minimal","low","medium","high"],"description":"reasoning effort; new tasks only, provider-dependent"},`+
				`"session":{"type":"string","description":"existing owned child ID to wait on or stop; omit task (does not send input)"}}`,
		),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var request SubagentRequest
			if err := decode(args, &request); err != nil {
				return Result{}, err
			}
			if err := checkRequest(request); err != nil {
				return Result{}, err
			}
			result := subagents.Run(ctx, CallFrom(ctx), request)
			if result.Failed {
				return result, failure(result.Text)
			}
			return result, nil
		},
	}
}

func checkRequest(request SubagentRequest) error {
	if request.Task != "" && request.Session != "" {
		return errors.New(
			"task and session are mutually exclusive; launch: {\"task\":\"...\"}; wait: {\"session\":\"child-id\"}; stop: {\"action\":\"stop\",\"session\":\"child-id\"}; session does not accept follow-up task input",
		)
	}
	if err := checkSelection(request); err != nil {
		return err
	}
	if request.Action == "models" {
		return checkDiscovery(request)
	}
	switch {
	case request.Action != "" && request.Action != "stop":
		return errors.New("unknown action; use stop or models")
	case request.Action == "stop" && (request.Session == "" || request.Task != ""):
		return errors.New("stop requires session without task")
	case request.Task == "" && request.Session == "":
		return errors.New("task is required unless session is given")
	case len(request.Task) > maxTask:
		return fmt.Errorf("task exceeds %d bytes", maxTask)
	}
	return nil
}

func checkDiscovery(r SubagentRequest) error {
	if r.Task != "" || r.Session != "" || r.Cwd != "" {
		return errors.New("models accepts only action and optional machine")
	}
	return nil
}

// checkSelection keeps launch overrides from silently changing meaning on other actions.
func checkSelection(r SubagentRequest) error {
	if r.Provider == "" && r.Model == "" && r.Effort == "" {
		return nil
	}
	if r.Action != "" || r.Task == "" || r.Session != "" {
		return errors.New("provider, model, and effort apply only to new tasks")
	}
	switch r.Effort {
	case "", "minimal", "low", "medium", "high":
		return nil
	default:
		return errors.New("unknown effort; use minimal, low, medium, or high")
	}
}

func machinesTool(subagents Subagents) Tool {
	return Tool{
		ReadKey: independentRead,
		Spec: spec(MachinesTool,
			"List the tailnet machines that can run subagents, with their OS, CPUs, "+
				"load, free memory, running sessions, and directory.",
			`{}`),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			if len(args) > 0 {
				var none struct{}
				if err := decode(args, &none); err != nil {
					return Result{}, err
				}
			}
			text, err := subagents.Machines(ctx, CallFrom(ctx))
			return Result{Text: text}, err
		},
	}
}
