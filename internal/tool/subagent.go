package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"

	"github.com/cirocosta/ev/internal/event"
)

// maxTask bounds the task text of one subagent call.
const maxTask = 32768

// MaxSubagents is how many consecutive subagent calls run at once.
const MaxSubagents = 4

// SubagentRequest is the input of one subagent tool call.
type SubagentRequest struct {
	Task    string `json:"task"`
	Machine string `json:"machine"`
	Cwd     string `json:"cwd"`
	Session string `json:"session"`
}

// Subagents runs subagent tasks and lists the machines they can run on.
type Subagents interface {
	Run(ctx context.Context, call Call, request SubagentRequest) Result
	Machines(ctx context.Context, call Call) (string, error)
}

// failure is a failed result whose text the model sees as is.
type failure string

func (f failure) Error() string { return string(f) }

func subagentTool(subagents Subagents) Tool {
	return Tool{
		Spec: spec(SubagentTool,
			fmt.Sprintf("Run a task in a child session and wait for its final answer. The "+
				"child starts with no context: make the task self-contained. Omit machine "+
				"to stay on this machine; give a tailnet machine name (see the machines "+
				"tool) for self-contained work there. Several subagent calls in one "+
				"response run in parallel, at most %d. Pass session, without a task, to "+
				"wait again on an earlier child that was unreachable or timed out.",
				MaxSubagents),
			`{"task":{"type":"string","maxLength":`+strconv.Itoa(maxTask)+`},`+
				`"machine":{"type":"string","description":"tailnet machine name; omit to stay on this machine"},`+
				`"cwd":{"type":"string","description":"absolute on another machine; default: that server's directory"},`+
				`"session":{"type":"string","description":"id of an earlier child of this session to wait on"}}`),
		Run: func(ctx context.Context, args json.RawMessage) (string, *event.Facts, error) {
			var request SubagentRequest
			if err := decode(args, &request); err != nil {
				return "", nil, err
			}
			if err := checkRequest(request); err != nil {
				return "", nil, err
			}
			result := subagents.Run(ctx, CallFrom(ctx), request)
			if result.Failed {
				return "", result.Facts, failure(result.Text)
			}
			return result.Text, result.Facts, nil
		},
	}
}

func checkRequest(request SubagentRequest) error {
	switch {
	case request.Task == "" && request.Session == "":
		return errors.New("task is required unless session is given")
	case len(request.Task) > maxTask:
		return fmt.Errorf("task exceeds %d bytes", maxTask)
	}
	return nil
}

func machinesTool(subagents Subagents) Tool {
	return Tool{
		Spec: spec(MachinesTool,
			"List the tailnet machines that can run subagents, with their OS, CPUs, "+
				"load, free memory, running sessions, and directory.",
			`{}`),
		Run: func(ctx context.Context, args json.RawMessage) (string, *event.Facts, error) {
			if len(args) > 0 {
				var none struct{}
				if err := decode(args, &none); err != nil {
					return "", nil, err
				}
			}
			text, err := subagents.Machines(ctx, CallFrom(ctx))
			return text, nil, err
		},
	}
}
