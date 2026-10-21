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

type pageEvents struct {
	mu                     sync.Mutex
	frame, loader, address string
	document, within       uint64
	loading                bool
	loaded                 map[string]bool
	notify                 chan struct{}
	console, errors        []string
}

func newPageEvents() *pageEvents {
	return &pageEvents{document: 1, loaded: make(map[string]bool), notify: make(chan struct{}, 1)}
}

func (p *page) document() uint64 {
	p.events.mu.Lock()
	defer p.events.mu.Unlock()
	return p.events.document
}

func (p *page) url() string { p.events.mu.Lock(); defer p.events.mu.Unlock(); return p.events.address }

func (r *runtime) handleEvent(e cdpEvent) {
	switch e.Method {
	case "Target.attachedToTarget", "Target.detachedFromTarget":
		r.guardEvent(e)
		return
	}
	r.eventMu.Lock()
	state := r.sessions[e.SessionID]
	guarded := r.guards[e.SessionID]
	r.eventMu.Unlock()
	if state == nil {
		// a page no tab action has attached yet, such as a popup, still
		// must not block its opener with a dialog.
		if guarded && e.Method == "Page.javascriptDialogOpening" {
			r.queueControl(e)
		}
		return
	}
	state.mu.Lock()
	defer state.mu.Unlock()
	switch e.Method {
	case "Page.frameNavigated":
		state.frameNavigated(e.Params)
	case "Page.navigatedWithinDocument":
		state.withinDocument(e.Params)
	case "Page.lifecycleEvent":
		state.lifecycle(e.Params)
	case "Page.frameStartedLoading":
		state.frameLoading(e.Params, true)
	case "Page.frameStoppedLoading":
		state.frameLoading(e.Params, false)
	case "Runtime.consoleAPICalled":
		state.consoleCalled(e.Params)
	case "Runtime.exceptionThrown":
		state.exceptionThrown(e.Params)
	case "Page.javascriptDialogOpening":
		r.dialogOpened(state, e)
	}
	select {
	case state.notify <- struct{}{}:
	default:
	}
}

func (s *pageEvents) frameNavigated(data json.RawMessage) {
	var v struct {
		Frame struct{ ID, ParentID, LoaderID, URL string } `json:"frame"`
	}
	if json.Unmarshal(data, &v) != nil || v.Frame.ParentID != "" {
		return
	}
	s.frame, s.loader, s.address = v.Frame.ID, v.Frame.LoaderID, v.Frame.URL
	s.document++
	s.loading = !s.loaded[s.loader]
}

func (s *pageEvents) withinDocument(data json.RawMessage) {
	var v struct {
		FrameID string `json:"frameId"`
		URL     string `json:"url"`
	}
	if json.Unmarshal(data, &v) == nil && v.FrameID == s.frame {
		s.address = v.URL
		s.within++
	}
}

func (s *pageEvents) lifecycle(data json.RawMessage) {
	var v struct{ FrameID, LoaderID, Name string }
	if json.Unmarshal(data, &v) != nil || v.FrameID != s.frame || v.Name != "DOMContentLoaded" {
		return
	}
	if len(s.loaded) >= 32 {
		clear(s.loaded)
	}
	s.loaded[v.LoaderID] = true
	if s.loader == v.LoaderID {
		s.loading = false
	}
}

func (s *pageEvents) frameLoading(data json.RawMessage, loading bool) {
	var v struct {
		FrameID string `json:"frameId"`
	}
	if json.Unmarshal(data, &v) == nil && v.FrameID == s.frame {
		s.loading = loading
	}
}

func appendLog(lines []string, text string) []string {
	const limit = 128
	text = truncateLog(text)
	if len(lines) == limit {
		copy(lines, lines[1:])
		lines = lines[:limit-1]
	}
	return append(lines, text)
}

func truncateLog(text string) string {
	if len(text) > 2048 {
		text = string([]rune(strings.ToValidUTF8(text[:2048], ""))) + " [truncated]"
	}
	return text
}

func (s *pageEvents) consoleCalled(data json.RawMessage) {
	var v struct {
		Type string
		Args []struct {
			Value       json.RawMessage
			Description string
			Type        string
		}
	}
	if json.Unmarshal(data, &v) != nil {
		return
	}
	var text strings.Builder
	text.WriteString(v.Type + ": ")
	for _, a := range v.Args {
		value := a.Description
		if len(a.Value) > 0 {
			value = string(a.Value)
			var decoded string
			if json.Unmarshal(a.Value, &decoded) == nil {
				value = decoded
			}
		}
		text.WriteString(truncateLog(value))
		text.WriteByte(' ')
		if text.Len() > 2048 {
			break
		}
	}
	s.console = appendLog(s.console, text.String())
	if v.Type == "error" {
		s.errors = appendLog(s.errors, text.String())
	}
}

func (s *pageEvents) exceptionThrown(data json.RawMessage) {
	var v struct {
		ExceptionDetails struct {
			Text      string
			Exception struct{ Description string }
		}
	}
	if json.Unmarshal(data, &v) != nil {
		return
	}
	text := v.ExceptionDetails.Text + " " + v.ExceptionDetails.Exception.Description
	s.errors = appendLog(s.errors, text)
}

func (r *runtime) dialogOpened(s *pageEvents, e cdpEvent) {
	s.console = appendLog(s.console, "JavaScript dialog handled automatically")
	r.queueControl(e)
}

func (r *runtime) queueControl(e cdpEvent) {
	select {
	case r.control <- e:
	default:
		r.cdp.fail(
			fmt.Errorf(
				"browser control queue full; browser retired instead of leaving a page blocked",
			),
		)
	}
}

// guardEvent tracks every page Chrome auto-attaches, popups included, so
// their dialogs are dismissed before any tab action selects them.
func (r *runtime) guardEvent(e cdpEvent) {
	var v struct {
		SessionID string `json:"sessionId"`
	}
	if json.Unmarshal(e.Params, &v) != nil || v.SessionID == "" {
		return
	}
	r.eventMu.Lock()
	defer r.eventMu.Unlock()
	if e.Method == "Target.detachedFromTarget" {
		delete(r.guards, v.SessionID)
		return
	}
	r.guards[v.SessionID] = true
	r.queueControl(e)
}

func (r *runtime) handleControl() {
	defer close(r.workerDone)
	for {
		select {
		case <-r.stop:
			return
		case e := <-r.control:
			r.runControl(e)
		}
	}
}

// runControl never retires the browser: a late reply is dropped, and a page
// that no longer exists has nothing left to dismiss.
func (r *runtime) runControl(e cdpEvent) {
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if e.Method == "Target.attachedToTarget" {
		var v struct {
			SessionID string `json:"sessionId"`
			Waiting   bool   `json:"waitingForDebugger"`
		}
		_ = json.Unmarshal(e.Params, &v)
		_ = r.cdp.abandonable(ctx, v.SessionID, "Page.enable", nil)
		if v.Waiting {
			_ = r.cdp.abandonable(ctx, v.SessionID, "Runtime.runIfWaitingForDebugger", nil)
		}
		return
	}
	var dialog struct{ Type string }
	_ = json.Unmarshal(e.Params, &dialog)
	// allow requested navigation to leave a page; dismiss all other dialogs.
	_ = r.cdp.abandonable(
		ctx,
		e.SessionID,
		"Page.handleJavaScriptDialog",
		map[string]any{"accept": dialog.Type == "beforeunload"},
	)
}

func (r *runtime) logs(p *page, errorsOnly bool) string {
	p.events.mu.Lock()
	defer p.events.mu.Unlock()
	lines := p.events.console
	if errorsOnly {
		lines = p.events.errors
	}
	if len(lines) == 0 {
		return "No page diagnostics."
	}
	return "Untrusted page output:\n" + strings.Join(lines, "\n")
}

func (r *runtime) awaitPage(ctx context.Context, p *page, condition func(*pageEvents) bool) error {
	for {
		p.events.mu.Lock()
		ok := condition(p.events)
		p.events.mu.Unlock()
		if ok {
			return nil
		}
		if err := r.cdp.err(); err != nil {
			return err
		}
		select {
		case <-ctx.Done():
			return pageTimeout(ctx)
		case <-p.events.notify:
		case <-time.After(100 * time.Millisecond):
		}
	}
}

// pageTimeout keeps a slow page local: no request was in flight, so the
// browser is still in a known state.
func pageTimeout(ctx context.Context) error {
	if errors.Is(ctx.Err(), context.DeadlineExceeded) {
		return conditionTimeoutError{
			fmt.Errorf("page is still loading; request a snapshot before acting: %w", ctx.Err()),
		}
	}
	return ctx.Err()
}

func (r *runtime) navigate(ctx context.Context, p *page, address string) error {
	var result struct {
		LoaderID   string `json:"loaderId"`
		ErrorText  string `json:"errorText"`
		IsDownload bool   `json:"isDownload"`
	}
	if err := r.call(ctx, p, "Page.navigate", map[string]any{"url": address}, &result); err != nil {
		return err
	}
	if result.ErrorText != "" {
		return fmt.Errorf("navigation failed: %s", result.ErrorText)
	}
	if result.IsDownload {
		return fmt.Errorf(
			"navigation started a download instead of a page; inspect the destination",
		)
	}
	if result.LoaderID == "" {
		return nil
	}
	return r.awaitPage(ctx, p, func(s *pageEvents) bool { return s.loaded[result.LoaderID] })
}

func (r *runtime) ready(ctx context.Context, p *page) error {
	return r.awaitPage(ctx, p, func(s *pageEvents) bool { return !s.loading })
}

// hidden pages, such as an opener behind its popup, draw no frames.
const settleJS = `async function(){
  const frame = () => new Promise(done => { requestAnimationFrame(done); setTimeout(done, 100); });
  if (document.visibilityState !== 'visible') return true;
  await frame(); await frame(); return true;
}`

func (r *runtime) settle(ctx context.Context, p *page) error {
	// native dispatch acknowledges before handlers finish; rendering barriers
	// let their form submission or navigation start before observing the page.
	defer r.release(p)
	err := r.evaluate(
		ctx,
		p,
		settleJS,
		nil,
		nil,
	)
	if err != nil && (ctx.Err() != nil || r.cdp.err() != nil) {
		return err
	}
	return r.ready(ctx, p)
}

func (r *runtime) historyAction(ctx context.Context, p *page, action string) (string, error) {
	p.events.mu.Lock()
	document, within := p.events.document, p.events.within
	p.events.mu.Unlock()
	if action == "reload" {
		if err := r.call(ctx, p, "Page.reload", nil, nil); err != nil {
			return "", err
		}
	} else if err := r.moveHistory(ctx, p, action); err != nil {
		return "", err
	}
	err := r.awaitPage(
		ctx,
		p,
		func(s *pageEvents) bool { return s.within > within || (s.document > document && !s.loading) },
	)
	if err != nil {
		return "", completedError{err}
	}
	return "Navigated to " + p.url(), nil
}

func (r *runtime) moveHistory(ctx context.Context, p *page, action string) error {
	var history struct {
		CurrentIndex int `json:"currentIndex"`
		Entries      []struct {
			ID int `json:"id"`
		} `json:"entries"`
	}
	if err := r.call(ctx, p, "Page.getNavigationHistory", nil, &history); err != nil {
		return err
	}
	index := history.CurrentIndex + 1
	if action == "back" {
		index = history.CurrentIndex - 1
	}
	if index < 0 || index >= len(history.Entries) {
		return fmt.Errorf("no page in that direction; inspect this tab's history")
	}
	return r.call(
		ctx,
		p,
		"Page.navigateToHistoryEntry",
		map[string]any{"entryId": history.Entries[index].ID},
		nil,
	)
}
