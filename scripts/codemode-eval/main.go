// Command codemode-eval runs paid, real-session comparisons only when explicitly enabled.
package main

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"time"

	client "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
	"github.com/cirocosta/ev/sdk/go/message"
)

type options struct {
	socket, url, report, model, effort string
	trials, maxCalls                   int
	timeout                            time.Duration
	scratch, paid                      bool
}
type result struct {
	Session        string        `json:"session"`
	Task           string        `json:"task"`
	Mode           string        `json:"mode"`
	Trial          int           `json:"trial"`
	WallMS         int64         `json:"wall_ms"`
	Status         string        `json:"status"`
	CleanupErrors  []string      `json:"cleanup_errors,omitempty"`
	Error          string        `json:"error,omitempty"`
	Usage          message.Usage `json:"usage"`
	ModelRequests  int           `json:"model_requests"`
	OuterCalls     int           `json:"outer_calls"`
	NestedCalls    int           `json:"nested_calls"`
	FailedTools    int           `json:"failed_tools"`
	RepairAttempts int           `json:"repair_attempts"`
	CodemodeCalls  int           `json:"codemode_calls"`
	Correct        bool          `json:"correct"`
	Compliant      bool          `json:"compliant"`
	Clean          bool          `json:"clean"`
	Answer         string        `json:"answer"`
	Expected       any           `json:"expected"`
	Events         []event.Event `json:"events"`
}
type report struct {
	Version int       `json:"version"`
	Build   string    `json:"build"`
	Model   string    `json:"model"`
	Effort  string    `json:"effort"`
	Started time.Time `json:"started"`
	Results []result  `json:"results"`
}
type task struct {
	name string
	rows int
}

var (
	tasks       = []task{{"small-filter", 24}, {"medium-aggregate", 240}, {"large-aggregate", 1200}}
	errFinished = errors.New("turn complete")
)

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func parse() (options, error) {
	var o options
	flag.StringVar(&o.socket, "socket", "", "explicit scratch server Unix socket")
	flag.StringVar(
		&o.url,
		"url",
		"",
		"explicit scratch server URL (same host/shared filesystem required)",
	)
	flag.StringVar(&o.report, "report", "", "new scratch JSON report path; must not exist")
	flag.StringVar(&o.model, "model", "", "explicit Codex model")
	flag.StringVar(&o.effort, "effort", "", "explicit reasoning effort")
	flag.IntVar(&o.trials, "trials", 2, "repetitions per task and arm (2..5)")
	flag.IntVar(
		&o.maxCalls,
		"max-calls",
		24,
		"observed model requests plus outer/nested calls per session (1..100)",
	)
	flag.DurationVar(&o.timeout, "timeout", 3*time.Minute, "per-session timeout (up to 10m)")
	flag.BoolVar(
		&o.scratch,
		"scratch-server",
		false,
		"attest endpoint is a disposable server, not a personal server",
	)
	flag.BoolVar(&o.paid, "allow-paid", false, "explicitly authorize real provider calls")
	flag.Parse()
	if (o.socket == "") == (o.url == "") || o.report == "" || o.model == "" || o.effort == "" ||
		!o.scratch ||
		!o.paid {
		return o, errors.New(
			"require exactly one of -socket/-url, -report, -model, -effort, -scratch-server and -allow-paid; use -help",
		)
	}
	if o.trials < 2 || o.trials > 5 || o.maxCalls < 1 || o.maxCalls > 100 || o.timeout <= 0 ||
		o.timeout > 10*time.Minute {
		return o, errors.New("invalid trials, call budget, or timeout")
	}
	return o, nil
}

func run() error {
	o, err := parse()
	if err != nil {
		return err
	}
	f, err := os.OpenFile(o.report, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0o600)
	if err != nil {
		return err
	}
	defer func() { _ = f.Close() }()
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()
	c, err := connect(o)
	if err != nil {
		return err
	}
	defer c.CloseIdleConnections()
	checkCtx, cancel := context.WithTimeout(ctx, 30*time.Second)
	info, err := c.Check(checkCtx)
	cancel()
	if err != nil {
		return errors.New("scratch server API check failed")
	}
	root, err := os.MkdirTemp("", "ev-codemode-eval-")
	if err != nil {
		return err
	}
	defer func() { _ = os.RemoveAll(root) }()
	// A project boundary prevents ancestor checkout instructions from leaking into trials.
	if err = os.WriteFile(
		filepath.Join(root, "AGENTS.md"),
		[]byte("Disposable evaluation fixture. Follow the task; do not edit files or delegate.\n"),
		0o600,
	); err != nil {
		return err
	}
	rep := report{
		Version: 1,
		Build:   info.Build,
		Model:   o.model,
		Effort:  o.effort,
		Started: time.Now(),
	}
	return runTasks(ctx, c, o, root, f, &rep)
}

type trialCase struct {
	task  task
	trial int
	mode  string
}

func cases(trials int) []trialCase {
	var out []trialCase
	for ti, t := range tasks {
		for trial := 0; trial < trials; trial++ {
			modes := []string{"native", "lisp"}
			if (ti+trial)%2 == 1 {
				modes = []string{"lisp", "native"}
			}
			for _, mode := range modes {
				out = append(out, trialCase{t, trial, mode})
			}
		}
	}
	return out
}

func connect(o options) (*client.Client, error) {
	if o.url != "" {
		return client.Remote(o.url, os.Getenv("EV_EVAL_TOKEN"), "codemode-eval-"+id())
	}
	return client.Socket(o.socket, "codemode-eval-"+id()), nil
}

func runTasks(
	ctx context.Context,
	c *client.Client,
	o options,
	root string,
	f *os.File,
	rep *report,
) error {
	for _, tc := range cases(o.trials) {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		r := evaluate(ctx, c, o, root, tc.task, tc.trial, tc.mode)
		rep.Results = append(rep.Results, r)
		if err := save(f, *rep); err != nil {
			return err
		}
		fmt.Printf(
			"%s trial=%d arm=%s correct=%t compliant=%t wall_ms=%d\n",
			tc.task.name,
			tc.trial+1,
			tc.mode,
			r.Correct,
			r.Compliant,
			r.WallMS,
		)
		if r.Error != "" {
			return errors.New("evaluation stopped after session error; inspect scratch report")
		}
	}
	return nil
}

func save(f *os.File, r report) error {
	b, err := json.MarshalIndent(r, "", "  ")
	if err != nil {
		return err
	}
	if err = f.Truncate(0); err != nil {
		return err
	}
	if _, err = f.Seek(0, 0); err != nil {
		return err
	}
	if _, err = f.Write(append(b, '\n')); err != nil {
		return err
	}
	return f.Sync()
}

func id() string {
	var b [16]byte
	if _, err := rand.Read(b[:]); err != nil {
		panic(err)
	}
	return hex.EncodeToString(b[:])
}

func fixture(dir string, t task) (any, error) {
	rows := make([][]int, t.rows)
	ids := []int{}
	count, total := 0, 0
	for i := range rows {
		// [id, region, active, amount], all integer arithmetic for exact grading.
		rows[i] = []int{i, i % 4, (i / 3) % 2, 100 * (1 + (i/5)%4)}
		if rows[i][1] == 2 && rows[i][2] == 1 && rows[i][3] > 100 {
			ids = append(ids, i)
			count++
			total += rows[i][3]
		}
	}
	data, err := json.Marshal(rows)
	if err != nil {
		return nil, err
	}
	if err = os.WriteFile(filepath.Join(dir, "records.json"), data, 0o600); err != nil {
		return nil, err
	}
	if t.rows == 24 {
		return map[string]any{"ids": ids}, nil
	}
	return map[string]any{"count": count, "sum": total}, nil
}

func prompt(t task, mode string) string {
	p := `Analyze records.json in the current directory. It contains JSON rows [id,region,active,amount]. Select region=2 AND active=1 AND amount>100. Do not modify files, delegate, contact networks, or ask questions. `
	if t.rows == 24 {
		p += `Return exactly {"ids":[matching IDs in input order]}. `
	} else {
		p += `Return exactly {"count":integer matching count,"sum":integer sum of matching amounts}. `
	}
	p += `Your final answer must be one JSON object, no prose. Use the advertised tools. `
	if mode == "native" {
		return p + `Do NOT call codemode. Use native tools directly, choosing the most efficient correct approach (shell/Python permitted).`
	}
	p += `Use codemode with its source string and tiny Lisp syntax for filtering and any requested aggregation, not Python/shell computation. Native tools remain available, but dataset acquisition must happen via call inside codemode. An efficient acquisition is (call "shell" (object "action" "run" "command" "cat records.json" "yield_ms" 10000)). Its envelope has text, failed, and data; shell text is a JSON process observation, NOT the dataset: parse it with json, get its "output", then json that string to get rows. You may use envelope.data for the observation if present. Do not use read_file numbered text as raw JSON. Lisp supports let name value body..., if bool yes no, do, map var array expr, filter var array pred, list/object/get/len, + - * / = < > not and/or, json string, and call(name,args object). Use only advertised syntax; no def, reduce, loop, or Python processing. `
	if t.rows != 24 {
		p += `Amounts are exclusively 100,200,300,400. Compute sum as (+ (+ (* 200 count200) (* 300 count300)) (* 400 count400)), where each count is len of a filtered selected array. This requires no reduce or mutation. `
	}
	return p + `Return only the compact computed answer from codemode, not all rows.`
}

func evaluate(
	parent context.Context,
	c *client.Client,
	o options,
	root string,
	t task,
	trial int,
	mode string,
) (r result) {
	r = result{Session: id(), Task: t.name, Mode: mode, Trial: trial + 1}
	dir := filepath.Join(root, r.Session)
	if err := os.Mkdir(dir, 0o700); err != nil {
		r.Error = err.Error()
		return
	}
	expected, err := fixture(dir, t)
	r.Expected = expected
	if err != nil {
		r.Error = err.Error()
		return
	}
	ctx, cancel := context.WithTimeout(parent, o.timeout)
	defer cancel()
	turn := ""
	defer func() { cleanupSession(c, &r, turn) }()
	_, err = c.Create(
		ctx,
		api.CreateRequest{
			ID:          r.Session,
			Cwd:         dir,
			Provider:    "codex",
			Model:       o.model,
			Effort:      o.effort,
			Permissions: event.FullAccess,
		},
	)
	if err != nil {
		r.Error = "create failed"
		return
	}
	if err = c.Claim(ctx, r.Session); err != nil {
		r.Error = "claim failed"
		return
	}
	started := time.Now()
	if err = c.Submit(
		ctx,
		r.Session,
		event.Input{ID: id(), Mode: event.Queue, Text: prompt(t, mode)},
	); err != nil {
		r.Error = "submit failed or ambiguous"
		return
	}
	err = followTurn(ctx, c, o, &r, &turn, started)
	if !errors.Is(err, errFinished) {
		r.Error = "turn incomplete: timeout, cancellation, stream failure, or call budget"
		r.WallMS = time.Since(started).Milliseconds()
		return
	}
	if r.Status != event.Done {
		r.Error = "turn ended without done status"
	}
	grade(&r, expected, mode)
	return
}

func grade(r *result, expected any, mode string) {
	r.Correct = equalJSON(r.Answer, expected)
	r.Compliant = r.CodemodeCalls == 0 && r.OuterCalls > 0
	if mode == "lisp" {
		r.Compliant = r.CodemodeCalls > 0 && r.NestedCalls > 0 && compliantLisp(r.Events)
	}
	r.Clean = r.Correct && r.Compliant && r.Status == event.Done
}

func observe(r *result, m *event.Message, pending *bool) {
	if m.Call != nil {
		r.ModelRequests += 1 + m.Call.Retries
		r.Usage.Add(m.Call.Usage)
	}
	observeCalls(r, m, pending)
	if m.Role == message.Tool && m.Failed {
		r.FailedTools++
		*pending = true
	}
	if m.Role == message.Assistant && m.ParentCall == "" && len(m.ToolCalls) == 0 && m.Text != "" {
		r.Answer = m.Text
	}
}

func observeCalls(r *result, m *event.Message, pending *bool) {
	for _, call := range m.ToolCalls {
		if m.ParentCall != "" {
			r.NestedCalls++
		} else {
			r.OuterCalls++
		}
		if call.Name == "codemode" {
			r.CodemodeCalls++
		}
		if *pending {
			r.RepairAttempts++
			*pending = false
		}
	}
}

func compliantLisp(events []event.Event) bool {
	// this checks call structure, not whether Lisp performed the computation.
	for _, e := range events {
		if e.Message != nil && !compliantMessage(e.Message) {
			return false
		}
	}
	return true
}

func compliantMessage(m *event.Message) bool {
	for _, call := range m.ToolCalls {
		if !compliantCall(m.ParentCall, call) {
			return false
		}
	}
	return true
}

func compliantCall(parent string, call message.ToolCall) bool {
	if parent == "" {
		return call.Name == "codemode"
	}
	if call.Name != "shell" {
		return false
	}
	var a struct {
		Command string `json:"command"`
		Action  string `json:"action"`
	}
	return json.Unmarshal(call.Arguments, &a) == nil && a.Action == "run" &&
		strings.TrimSpace(a.Command) == "cat records.json"
}

func cleanupSession(c *client.Client, r *result, turn string) {
	// independent contexts ensure an interrupt timeout cannot prevent Close.
	if turn != "" && r.Status == "" {
		ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		if err := c.Interrupt(ctx, r.Session, turn); err != nil {
			r.CleanupErrors = append(r.CleanupErrors, "interrupt failed")
		}
		cancel()
	}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	if err := c.Close(ctx, r.Session); err != nil {
		r.CleanupErrors = append(r.CleanupErrors, "close failed")
	}
	if len(r.CleanupErrors) > 0 {
		r.Error = "session cleanup failed"
		r.Clean = false
	}
}

func followTurn(
	ctx context.Context,
	c *client.Client,
	o options,
	r *result,
	turn *string,
	started time.Time,
) error {
	pendingRepair := false
	return c.Follow(ctx, client.FollowOptions{Session: r.Session}, func(e event.Event) error {
		return collect(r, &pendingRepair, turn, started, o.maxCalls, e)
	})
}

func collect(
	r *result,
	pending *bool,
	turn *string,
	started time.Time,
	budget int,
	e event.Event,
) error {
	if e.Seq == 0 {
		return nil
	}
	r.Events = append(r.Events, e)
	if e.TurnStart != nil {
		*turn = e.TurnStart.ID
	}
	if e.Message != nil {
		observe(r, e.Message, pending)
	}
	if e.TurnEnd != nil {
		r.WallMS = time.Since(started).Milliseconds()
		r.Status = e.TurnEnd.Status
		return errFinished
	}
	if r.ModelRequests+r.OuterCalls+r.NestedCalls >= budget {
		return errors.New("observed call budget reached")
	}
	return nil
}

func equalJSON(answer string, want any) bool {
	s := strings.TrimSpace(answer)
	if strings.HasPrefix(s, "```") {
		start := strings.IndexByte(s, '\n')
		if start < 0 {
			return false
		}
		s = strings.TrimSpace(s[start+1:])
		if !strings.HasSuffix(s, "```") {
			return false
		}
		s = strings.TrimSpace(strings.TrimSuffix(s, "```"))
	}
	got, ok := exactObject(s)
	if !ok {
		return false
	}
	a, err := json.Marshal(got)
	if err != nil {
		return false
	}
	b, _ := json.Marshal(want)
	return string(a) == string(b)
}

func exactObject(s string) (map[string]any, bool) {
	d := json.NewDecoder(strings.NewReader(s))
	d.UseNumber()
	token, err := d.Token()
	if err != nil || token != json.Delim('{') {
		return nil, false
	}
	out := map[string]any{}
	for d.More() {
		if !decodeEntry(d, out) {
			return nil, false
		}
	}
	if _, err := d.Token(); err != nil {
		return nil, false
	}
	var extra any
	return out, d.Decode(&extra) == io.EOF
}

func decodeEntry(d *json.Decoder, out map[string]any) bool {
	key, err := d.Token()
	if err != nil {
		return false
	}
	k, ok := key.(string)
	if !ok {
		return false
	}
	if _, exists := out[k]; exists {
		return false
	}
	var value any
	if d.Decode(&value) != nil {
		return false
	}
	out[k] = value
	return true
}
