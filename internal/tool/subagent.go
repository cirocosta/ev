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
const MaxSubagents = 10

// SubagentRequest is the input of one subagent tool call.
type SubagentRequest struct {
	// Recover reconnects a recorded launch without replacing lost storage.
	Recover bool   `json:"-"`
	Action  string `json:"action"`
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
				"to stay on this machine; give a configured placement target (see the machines "+
				"tool), including Kubernetes, for self-contained work in its own filesystem. Several subagent calls in one "+
				"response run in parallel, at most %d. Pass session, without a task, to "+
				"wait again on an earlier child that was unreachable or timed out.",
				MaxSubagents),
			`{"action":{"type":"string","enum":["stop"],"description":"stop an owned child; requires session"},"task":{"type":"string","maxLength":`+strconv.Itoa(
				maxTask,
			)+`},`+
				`"machine":{"type":"string","description":"configured placement target from machines; omit to stay on this machine"},`+
				`"cwd":{"type":"string","description":"absolute path in the target filesystem; default: target workspace"},`+
				`"session":{"type":"string","description":"id of an earlier child of this session to wait on"}}`,
		),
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
	case request.Action != "" && request.Action != "stop":
		return errors.New("unknown action; use stop")
	case request.Action == "stop" && (request.Session == "" || request.Task != ""):
		return errors.New("stop requires session without task")
	case request.Task == "" && request.Session == "":
		return errors.New("task is required unless session is given")
	case len(request.Task) > maxTask:
		return fmt.Errorf("task exceeds %d bytes", maxTask)
	}
	return nil
}

func machinesTool(subagents Subagents) Tool {
	return Tool{
		Spec: spec(
			MachinesTool,
			"List configured subagent placement targets, including Kubernetes workers with isolated filesystems, and tailnet machines with their OS, CPUs, "+
				"load, free memory, running sessions, and directory.",
			`{}`,
		),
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
