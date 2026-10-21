package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"
)

type runtime struct {
	cdp           *cdpConn
	process       *chromeProcess
	dir           string
	tabs          []*page
	closing       map[string]bool
	active        *page
	nextTab       int
	nextRef       *uint64
	width, height int

	eventMu    sync.Mutex
	sessions   map[string]*pageEvents
	guards     map[string]bool
	control    chan cdpEvent
	stop       chan struct{}
	workerDone chan struct{}
	closeOnce  sync.Once
	cleanupErr error
}

type page struct {
	id, targetID, sessionID string
	title                   string
	refs                    map[string]nodeRef
	events                  *pageEvents
}

type nodeRef struct {
	backend  int64
	document uint64
}

func startRuntime(ctx context.Context, dir string, env []string) (*runtime, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	process, err := startChrome(dir, env)
	if err != nil {
		return nil, err
	}
	r := &runtime{
		process: process, dir: process.dir, nextRef: new(uint64), width: 1280, height: 720,
		sessions: make(map[string]*pageEvents), guards: make(map[string]bool),
		control: make(chan cdpEvent, 64),
		stop:    make(chan struct{}), workerDone: make(chan struct{}),
	}
	r.cdp = newCDP(process.input, process.output, r.handleEvent)
	go r.handleControl()
	startup, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()
	if err := r.initialize(startup); err != nil {
		return r.startupFailed(err)
	}
	return r, nil
}

func (r *runtime) initialize(ctx context.Context) error {
	// downloads would land in the user's Downloads folder, outside the profile.
	if err := r.call(
		ctx,
		nil,
		"Browser.setDownloadBehavior",
		map[string]any{"behavior": "deny"},
		nil,
	); err != nil {
		return err
	}
	if err := r.call(ctx, nil, "Target.setAutoAttach", map[string]any{
		"autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
		"filter": []map[string]any{{"type": "page"}},
	}, nil); err != nil {
		return err
	}
	if err := r.syncTabs(ctx); err != nil {
		return err
	}
	if len(r.tabs) == 0 {
		_, err := r.newTab(ctx)
		return err
	}
	return r.attach(ctx, r.tabs[0])
}

func (r *runtime) startupFailed(err error) (*runtime, error) {
	cleanup := r.close()
	// read stderr only after cleanup, which waits for Chrome's last words.
	if r.process != nil {
		err = fmt.Errorf("start Chrome: %w; %s", err, strings.TrimSpace(r.process.diagnostic()))
	}
	if cleanup != nil {
		return r, errors.Join(err, cleanup)
	}
	return nil, err
}

func (r *runtime) close() error {
	r.closeOnce.Do(func() {
		if r.stop != nil {
			close(r.stop)
		}
		if r.cdp != nil {
			_ = r.cdp.close()
		}
		if r.workerDone != nil {
			<-r.workerDone
		}
		if r.process != nil {
			r.cleanupErr = errors.Join(r.cleanupErr, r.process.close())
		}
	})
	return r.cleanupErr
}

func (r *runtime) call(ctx context.Context, p *page, method string, params, out any) error {
	session := ""
	if p != nil {
		session = p.sessionID
	}
	return r.cdp.call(ctx, session, method, params, out)
}

func (r *runtime) execute(ctx context.Context, q Request) (Observation, error) {
	if q.Action == "tabs" {
		text, err := r.listTabs(ctx)
		return Observation{Text: text}, err
	}
	if q.Action == "tab_new" {
		text, err := r.openTab(ctx, q.URL)
		return Observation{Text: text}, err
	}
	if q.Action == "tab_switch" {
		text, err := r.switchTab(ctx, q.Tab)
		return Observation{Text: text}, err
	}
	if q.Action == "tab_close" {
		text, err := r.closeTab(ctx, q.Tab)
		return Observation{Text: text}, err
	}
	if r.active == nil {
		return Observation{}, errors.New("no tab is active; use tabs and tab_switch or tab_new")
	}
	if q.Action == "screenshot" {
		return r.screenshot(ctx, r.active)
	}
	text, err := r.pageAction(ctx, r.active, q)
	return Observation{Text: text}, err
}

func (r *runtime) pageAction(ctx context.Context, p *page, q Request) (string, error) {
	switch q.Action {
	case "open":
		err := r.navigate(ctx, p, q.URL)
		return "Opened " + q.URL, err
	case "snapshot":
		return r.snapshot(ctx, p, q.Selector, q.Interactive)
	case "read":
		return r.read(ctx, p, q.Selector)
	case "console":
		return r.logs(p, false), nil
	case "errors":
		return r.logs(p, true), nil
	case "reload", "back", "forward":
		return r.historyAction(ctx, p, q.Action)
	case "viewport":
		return r.viewport(ctx, q.Width, q.Height)
	default:
		return r.inputAction(ctx, p, q)
	}
}

func (r *runtime) inputAction(ctx context.Context, p *page, q Request) (string, error) {
	text := ""
	if q.Text != nil {
		text = *q.Text
	}
	switch q.Action {
	case "click":
		return r.click(ctx, p, q.Selector)
	case "fill":
		return r.fill(ctx, p, q.Selector, text)
	case "select":
		return r.selectOption(ctx, p, q.Selector, text)
	case "press":
		return r.press(ctx, p, text)
	case "scroll":
		return r.scroll(ctx, p, q)
	case "wait":
		return r.wait(ctx, p, q)
	default:
		return "", fmt.Errorf("unknown browser action %q", q.Action)
	}
}

// completedError distinguishes acknowledged input from a failed follow-up read.
type completedError struct{ err error }

func (e completedError) Error() string { return e.err.Error() }
func (e completedError) Unwrap() error { return e.err }

// decodeValue keeps remote exceptions separate from CDP protocol failures.
type jsResult struct {
	Result struct {
		ObjectID string          `json:"objectId"`
		Type     string          `json:"type"`
		Value    json.RawMessage `json:"value"`
	} `json:"result"`
	Exception *struct {
		Text      string `json:"text"`
		Exception struct {
			Description string `json:"description"`
		} `json:"exception"`
	} `json:"exceptionDetails"`
}

func (v jsResult) decode(out any) error {
	if v.Exception != nil {
		return fmt.Errorf(
			"page operation failed: %s %s",
			v.Exception.Text,
			v.Exception.Exception.Description,
		)
	}
	if out == nil {
		return nil
	}
	if len(v.Result.Value) == 0 {
		return errors.New(
			"page operation returned no value; inspect the element and try a new snapshot",
		)
	}
	return json.Unmarshal(v.Result.Value, out)
}

func (r *runtime) callOn(
	ctx context.Context,
	p *page,
	objectID, function string,
	args []any,
	out any,
) error {
	arguments := make([]map[string]any, len(args))
	for i, v := range args {
		arguments[i] = map[string]any{"value": v}
	}
	params := map[string]any{
		"objectId":            objectID,
		"functionDeclaration": function,
		"arguments":           arguments,
		"returnByValue":       true,
		"awaitPromise":        true,
		"objectGroup":         "ev-browser",
	}
	var result jsResult
	if err := r.call(ctx, p, "Runtime.callFunctionOn", params, &result); err != nil {
		return err
	}
	return result.decode(out)
}

func (r *runtime) evaluate(
	ctx context.Context,
	p *page,
	function string,
	args []any,
	out any,
) error {
	var global jsResult
	if err := r.call(
		ctx,
		p,
		"Runtime.evaluate",
		map[string]any{"expression": "globalThis", "objectGroup": "ev-browser"},
		&global,
	); err != nil {
		return err
	}
	if err := global.decode(nil); err != nil {
		return err
	}
	if global.Result.ObjectID == "" {
		return errors.New(
			"page has no execution context; wait for navigation and request a new snapshot",
		)
	}
	return r.callOn(ctx, p, global.Result.ObjectID, function, args, out)
}

func (r *runtime) release(p *page) {
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	_ = r.call(
		ctx,
		p,
		"Runtime.releaseObjectGroup",
		map[string]any{"objectGroup": "ev-browser"},
		nil,
	)
}

func (r *runtime) resolve(ctx context.Context, p *page, selector string) (string, error) {
	doc := p.document()
	backend, err := r.selectorBackend(ctx, p, selector, doc)
	if err != nil {
		return "", err
	}
	var resolved struct {
		Object struct {
			ObjectID string `json:"objectId"`
		} `json:"object"`
	}
	if err := r.call(
		ctx,
		p,
		"DOM.resolveNode",
		map[string]any{"backendNodeId": backend, "objectGroup": "ev-browser"},
		&resolved,
	); err != nil {
		return "", err
	}
	if p.document() != doc || resolved.Object.ObjectID == "" {
		return "", errors.New("document changed; request a new snapshot before acting")
	}
	return resolved.Object.ObjectID, nil
}

func (r *runtime) selectorBackend(
	ctx context.Context,
	p *page,
	selector string,
	doc uint64,
) (int64, error) {
	if len(selector) > 0 && selector[0] == '@' {
		ref, ok := p.refs[selector[1:]]
		if !ok || ref.document != doc {
			return 0, errors.New(
				"unknown or stale snapshot ref; request a new snapshot for this tab",
			)
		}
		return ref.backend, nil
	}
	var root struct {
		Root struct {
			NodeID int64 `json:"nodeId"`
		} `json:"root"`
	}
	if err := r.call(ctx, p, "DOM.getDocument", map[string]any{"depth": 0}, &root); err != nil {
		return 0, err
	}
	var found struct {
		NodeID int64 `json:"nodeId"`
	}
	if err := r.call(
		ctx,
		p,
		"DOM.querySelector",
		map[string]any{"nodeId": root.Root.NodeID, "selector": selector},
		&found,
	); err != nil {
		return 0, err
	}
	if found.NodeID == 0 {
		return 0, fmt.Errorf(
			"no element matches %q; request a snapshot to inspect the page",
			selector,
		)
	}
	var described struct {
		Node struct {
			Backend int64 `json:"backendNodeId"`
		} `json:"node"`
	}
	if err := r.call(
		ctx,
		p,
		"DOM.describeNode",
		map[string]any{"nodeId": found.NodeID},
		&described,
	); err != nil {
		return 0, err
	}
	return described.Node.Backend, nil
}
