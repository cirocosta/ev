package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"time"
)

type targetInfo struct {
	TargetID string `json:"targetId"`
	Type     string `json:"type"`
	Title    string `json:"title"`
	URL      string `json:"url"`
}

func (r *runtime) syncTabs(ctx context.Context) error {
	var result struct {
		Targets []targetInfo `json:"targetInfos"`
	}
	if err := r.call(ctx, nil, "Target.getTargets", nil, &result); err != nil {
		return err
	}
	live := make(map[string]bool)
	for _, info := range result.Targets {
		if info.Type != "page" || r.closing[info.TargetID] {
			continue
		}
		live[info.TargetID] = true
		if err := r.refreshTarget(info); err != nil {
			return err
		}
	}
	r.pruneTabs(live, result.Targets)
	return nil
}

func (r *runtime) refreshTarget(info targetInfo) error {
	p := r.targetPage(info.TargetID)
	if p == nil {
		if len(r.tabs) >= 32 {
			return errors.New("browser has too many tabs; close unused tabs before continuing")
		}
		p = r.addPage(info.TargetID)
	}
	p.title = info.Title
	p.events.mu.Lock()
	p.events.address = info.URL
	p.events.mu.Unlock()
	return nil
}

func (r *runtime) pruneTabs(live map[string]bool, targets []targetInfo) {
	for _, p := range r.tabs {
		if !live[p.targetID] {
			r.forget(p)
		}
	}
	r.tabs = slices.DeleteFunc(r.tabs, func(p *page) bool { return !live[p.targetID] })
	for id := range r.closing {
		if !slices.ContainsFunc(
			targets,
			func(t targetInfo) bool { return t.TargetID == id },
		) {
			delete(r.closing, id)
		}
	}
}

func (r *runtime) addPage(target string) *page {
	r.nextTab++
	p := &page{
		id:       fmt.Sprintf("tab%d", r.nextTab),
		targetID: target,
		refs:     make(map[string]nodeRef),
		events:   newPageEvents(),
	}
	r.tabs = append(r.tabs, p)
	return p
}

func (r *runtime) targetPage(target string) *page {
	for _, p := range r.tabs {
		if p.targetID == target {
			return p
		}
	}
	return nil
}

func (r *runtime) pageByID(id string) *page {
	for _, p := range r.tabs {
		if p.id == id {
			return p
		}
	}
	return nil
}

func (r *runtime) forget(p *page) {
	r.eventMu.Lock()
	delete(r.sessions, p.sessionID)
	r.eventMu.Unlock()
	clear(p.refs)
	if r.active == p {
		r.active = nil
	}
}

func (r *runtime) attach(ctx context.Context, p *page) error {
	if p.sessionID == "" {
		if err := r.attachPage(ctx, p); err != nil {
			return err
		}
	}
	r.active = p
	return nil
}

func (r *runtime) attachPage(ctx context.Context, p *page) error {
	var attached struct {
		SessionID string `json:"sessionId"`
	}
	if err := r.call(
		ctx,
		nil,
		"Target.attachToTarget",
		map[string]any{"targetId": p.targetID, "flatten": true},
		&attached,
	); err != nil {
		return err
	}
	p.sessionID = attached.SessionID
	r.eventMu.Lock()
	r.sessions[p.sessionID] = p.events
	r.eventMu.Unlock()
	if err := r.enablePage(ctx, p); err != nil {
		return r.rollbackAttachment(p, err)
	}
	if err := r.setViewport(ctx, p); err != nil {
		return r.rollbackAttachment(p, err)
	}
	return nil
}

func (r *runtime) rollbackAttachment(p *page, setupErr error) error {
	session := p.sessionID
	// remove routing before detaching so late events cannot reach the retry.
	r.forget(p)
	p.sessionID = ""
	p.events = newPageEvents()

	// setup may have been canceled; cleanup still needs a bounded chance to run.
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if err := r.call(
		ctx,
		nil,
		"Target.detachFromTarget",
		map[string]any{"sessionId": session},
		nil,
	); err != nil {
		cleanupErr := fmt.Errorf("detach partially configured browser tab: %w", err)
		r.cdp.fail(cleanupErr)
		return errors.Join(setupErr, transportError{cleanupErr})
	}
	return setupErr
}

func (r *runtime) enablePage(ctx context.Context, p *page) error {
	for _, domain := range []string{"Page.enable", "Runtime.enable", "DOM.enable"} {
		if err := r.call(ctx, p, domain, nil, nil); err != nil {
			return err
		}
	}
	if err := r.call(
		ctx,
		p,
		"Page.setLifecycleEventsEnabled",
		map[string]any{"enabled": true},
		nil,
	); err != nil {
		return err
	}
	var tree struct {
		FrameTree struct {
			Frame struct{ ID, LoaderID, URL string }
		}
	}
	if err := r.call(ctx, p, "Page.getFrameTree", nil, &tree); err != nil {
		return err
	}
	p.events.mu.Lock()
	p.events.frame, p.events.loader, p.events.address = tree.FrameTree.Frame.ID, tree.FrameTree.Frame.LoaderID, tree.FrameTree.Frame.URL
	p.events.mu.Unlock()
	return nil
}

func (r *runtime) newTab(ctx context.Context) (*page, error) {
	if len(r.tabs) >= 32 {
		return nil, errors.New("browser has too many tabs; close unused tabs first")
	}
	var created struct {
		TargetID string `json:"targetId"`
	}
	if err := r.call(
		ctx,
		nil,
		"Target.createTarget",
		map[string]any{"url": "about:blank"},
		&created,
	); err != nil {
		return nil, err
	}
	p := r.addPage(created.TargetID)
	if err := r.attach(ctx, p); err != nil {
		return nil, err
	}
	return p, nil
}

func (r *runtime) openTab(ctx context.Context, address string) (string, error) {
	p, err := r.newTab(ctx)
	if err != nil {
		return "", err
	}
	if err := r.navigate(ctx, p, address); err != nil {
		return "", err
	}
	return "Opened " + p.id + " at " + address, nil
}

func (r *runtime) switchTab(ctx context.Context, id string) (string, error) {
	if err := r.syncTabs(ctx); err != nil {
		return "", err
	}
	p := r.pageByID(id)
	if p == nil {
		return "", fmt.Errorf("no tab %q; use tabs to list ids", id)
	}
	if err := r.call(
		ctx,
		nil,
		"Target.activateTarget",
		map[string]any{"targetId": p.targetID},
		nil,
	); err != nil {
		return "", err
	}
	if err := r.attach(ctx, p); err != nil {
		return "", err
	}
	return "Switched to " + p.id + " at " + p.url(), nil
}

func (r *runtime) closeTab(ctx context.Context, id string) (string, error) {
	if err := r.syncTabs(ctx); err != nil {
		return "", err
	}
	p := r.pageByID(id)
	if p == nil {
		return "", fmt.Errorf("no tab %q; use tabs to list ids", id)
	}
	if len(r.tabs) == 1 {
		return "", errors.New("cannot close the last tab; use close to stop the browser")
	}
	var result struct {
		Success bool `json:"success"`
	}
	if err := r.call(
		ctx,
		nil,
		"Target.closeTarget",
		map[string]any{"targetId": p.targetID},
		&result,
	); err != nil {
		return "", err
	}
	if !result.Success {
		return "", errors.New("chrome did not close the tab; use tabs to inspect it")
	}
	if r.closing == nil {
		r.closing = make(map[string]bool)
	}
	r.closing[p.targetID] = true
	r.forget(p)
	r.tabs = slices.DeleteFunc(r.tabs, func(t *page) bool { return t == p })
	if r.active == nil {
		if err := r.attach(ctx, r.tabs[0]); err != nil {
			return "", completedError{err}
		}
	}
	return "Closed " + id, nil
}

func (r *runtime) listTabs(ctx context.Context) (string, error) {
	if err := r.syncTabs(ctx); err != nil {
		return "", err
	}
	type item struct {
		TabID  string `json:"tabId"`
		URL    string `json:"url"`
		Title  string `json:"title"`
		Active bool   `json:"active"`
	}
	tabs := make([]item, 0, len(r.tabs))
	for _, p := range r.tabs {
		tabs = append(tabs, item{p.id, p.url(), p.title, p == r.active})
	}
	data, err := json.Marshal(struct {
		Tabs []item `json:"tabs"`
	}{tabs})
	return string(data), err
}

func (r *runtime) setViewport(ctx context.Context, p *page) error {
	return r.call(
		ctx,
		p,
		"Emulation.setDeviceMetricsOverride",
		map[string]any{
			"width":             r.width,
			"height":            r.height,
			"deviceScaleFactor": 1,
			"mobile":            false,
		},
		nil,
	)
}

func (r *runtime) viewport(ctx context.Context, width, height int) (string, error) {
	r.width, r.height = width, height
	active := r.active
	defer func() { r.active = active }()
	for _, p := range r.tabs {
		if err := r.attach(ctx, p); err != nil {
			return "", err
		}
		if err := r.setViewport(ctx, p); err != nil {
			return "", err
		}
	}
	return fmt.Sprintf("Viewport set to %dx%d", width, height), nil
}
