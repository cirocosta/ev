package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/shell"
)

// ExperimentTool names the tool that tests a stated hypothesis.
const ExperimentTool = "experiment"

type experimentArgs struct {
	Hypothesis string `json:"hypothesis"`
	Expected   string `json:"expected"`
	Command    string `json:"command"`
	Cwd        string `json:"cwd"`
	YieldMS    *int   `json:"yield_ms"`
}

func experimentTool(dir string, shells *shell.Manager) Tool {
	return Tool{
		Spec: spec(
			ExperimentTool,
			"Test one hypothesis with a bash command. State a falsifiable hypothesis and the concrete observation you expect before running it. "+
				"The call records that prediction and returns actual command output and exit status; compare the evidence with expected and explain whether it supports, contradicts, or cannot resolve the hypothesis. "+
				"An exit code alone does not decide the hypothesis. This uses the same permissions, directory, environment, and process lifetime as shell. "+
				"yield_ms only limits how long to wait for an observation (default 10000, max 30000); a running command continues in the background. "+
				"Use shell action=poll or stop with the returned id. A stopped turn does not stop the process. Keep experiments narrow and inspect incomplete or truncated output before concluding.",
			`{"hypothesis":{"type":"string","minLength":1,"maxLength":2000,"description":"A specific claim this experiment could disprove"},`+
				`"expected":{"type":"string","minLength":1,"maxLength":2000,"description":"The observable result predicted by the hypothesis"},`+
				`"command":{"type":"string","minLength":1,"description":"Bash command that tests the prediction, at most 16384 UTF-8 bytes"},`+
				`"cwd":{"type":"string","description":"Directory relative to the session directory, or an absolute path"},`+
				`"yield_ms":{"type":"integer","minimum":0,"maximum":30000}}`,
			"hypothesis",
			"expected",
			"command",
		),
		Effect: func(args json.RawMessage) string {
			var a experimentArgs
			_ = json.Unmarshal(args, &a)
			return "run " + a.Command + " in " + Resolve(dir, a.Cwd)
		},
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var a experimentArgs
			if err := decodeExperiment(args, &a); err != nil {
				return Result{}, err
			}
			text, facts, err := runShell(
				ctx,
				shells,
				Resolve(dir, a.Cwd),
				shellArgs{Action: "run", Command: a.Command, YieldMS: a.YieldMS},
			)
			return Result{Text: text, Facts: facts}, err
		},
	}
}

func decodeExperiment(args json.RawMessage, a *experimentArgs) error {
	if len(args) > 64<<10 || !json.Valid(args) {
		return errors.New("experiment needs one JSON object of at most 64 KiB")
	}
	if err := decode(args, a); err != nil {
		return err
	}
	if err := experimentPrediction(a.Hypothesis, a.Expected); err != nil {
		return err
	}
	if strings.TrimSpace(a.Command) == "" || len(a.Command) > 16<<10 {
		return errors.New("command must contain 1 to 16384 UTF-8 bytes")
	}
	if a.YieldMS != nil && (*a.YieldMS < 0 || *a.YieldMS > 30000) {
		return errors.New(
			"yield_ms must be between 0 and 30000; it limits observation time, not process lifetime",
		)
	}
	return nil
}

func experimentPrediction(hypothesis, expected string) error {
	for _, field := range []struct{ name, text string }{{"hypothesis", hypothesis}, {"expected", expected}} {
		if strings.TrimSpace(field.text) == "" {
			return fmt.Errorf("%s is required", field.name)
		}
		if err := checkText(field.name, field.text, 2000); err != nil {
			return err
		}
	}
	return nil
}
