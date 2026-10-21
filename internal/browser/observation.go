package browser

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"image/png"
	"strconv"
	"strings"
	"unicode/utf8"
)

type axValue struct {
	Value json.RawMessage `json:"value"`
}

func (v axValue) text() string { var s string; _ = json.Unmarshal(v.Value, &s); return s }

type axNode struct {
	ID       string   `json:"nodeId"`
	Ignored  bool     `json:"ignored"`
	Role     axValue  `json:"role"`
	Name     axValue  `json:"name"`
	Value    axValue  `json:"value"`
	Backend  int64    `json:"backendDOMNodeId"`
	Children []string `json:"childIds"`
}
type observationDOMNode struct {
	Backend         int64                `json:"backendNodeId"`
	Children        []observationDOMNode `json:"children"`
	ShadowRoots     []observationDOMNode `json:"shadowRoots"`
	ContentDocument *observationDOMNode  `json:"contentDocument"`
}

func (r *runtime) snapshot(
	ctx context.Context,
	p *page,
	selector string,
	interactive bool,
) (string, error) {
	document, url := p.document(), p.url()
	scope, err := r.observationScope(ctx, p, selector)
	if err != nil {
		return "", err
	}
	var tree struct {
		Nodes []axNode `json:"nodes"`
	}
	if err = r.call(ctx, p, "Accessibility.getFullAXTree", nil, &tree); err != nil {
		return "", err
	}
	text, refs, next := renderAX(tree.Nodes, scope, interactive, url, p.refs, document, *r.nextRef)
	if p.document() != document || p.url() != url {
		return "", errors.New("page navigated during snapshot; request a fresh snapshot")
	}
	p.refs = refs
	*r.nextRef = next
	return text, nil
}

func (r *runtime) observationScope(
	ctx context.Context,
	p *page,
	selector string,
) (map[int64]bool, error) {
	if selector == "" {
		return nil, nil
	}
	defer r.release(p)
	object, err := r.resolve(ctx, p, selector)
	if err != nil {
		return nil, err
	}
	var result struct {
		Node observationDOMNode `json:"node"`
	}
	err = r.call(
		ctx,
		p,
		"DOM.describeNode",
		map[string]any{"objectId": object, "depth": -1, "pierce": true},
		&result,
	)
	if err != nil {
		return nil, err
	}
	ids := make(map[int64]bool)
	collectObservationDOM(result.Node, ids)
	return ids, nil
}

func collectObservationDOM(n observationDOMNode, ids map[int64]bool) {
	if n.Backend != 0 {
		ids[n.Backend] = true
	}
	for _, child := range n.Children {
		collectObservationDOM(child, ids)
	}
	for _, child := range n.ShadowRoots {
		collectObservationDOM(child, ids)
	}
	if n.ContentDocument != nil {
		collectObservationDOM(*n.ContentDocument, ids)
	}
}

func interactiveRole(role string) bool {
	switch role {
	case "button",
		"link",
		"textbox",
		"searchbox",
		"checkbox",
		"radio",
		"combobox",
		"listbox",
		"option",
		"slider",
		"spinbutton",
		"switch",
		"menuitem",
		"menuitemcheckbox",
		"menuitemradio",
		"tab",
		"treeitem":
		return true
	}
	return false
}

func axLine(n axNode, ref string) string {
	line := "- " + n.Role.text()
	if name := n.Name.text(); name != "" {
		line += " " + strconv.Quote(name)
	}
	if value := n.Value.text(); value != "" {
		line += " value=" + strconv.Quote(value)
	}
	if ref != "" {
		line += " [ref=" + ref + "]"
	}
	return line + "\n"
}

func renderAX(
	nodes []axNode,
	scope map[int64]bool,
	interactive bool,
	url string,
	old map[string]nodeRef,
	document, next uint64,
) (string, map[string]nodeRef, uint64) {
	refs, stable := observationRefs(old, document)
	var out strings.Builder
	out.WriteString(observationBound("Page: "+url+"\n", maxObservation-90))
	for _, n := range nodes {
		if !printAX(n, scope, interactive) {
			continue
		}
		ref := stable[n.Backend]
		ref = observationRef(n.Backend, ref, next)
		if n.Backend != 0 && ref == "" {
			break
		}
		line := axLine(n, ref)
		if out.Len()+len(line) > maxObservation-90 {
			out.WriteString("[observation truncated; scope the next snapshot/read with selector]\n")
			break
		}
		out.WriteString(line)
		next = recordObservationRef(n.Backend, ref, document, next, stable, refs)
	}
	return out.String(), refs, next
}

func observationRefs(
	old map[string]nodeRef,
	document uint64,
) (map[string]nodeRef, map[int64]string) {
	refs := make(map[string]nodeRef)
	stable := make(map[int64]string)
	for key, value := range old {
		if value.document == document {
			stable[value.backend] = key
			refs[key] = value
		}
	}
	return refs, stable
}

func observationRef(backend int64, ref string, next uint64) string {
	if backend == 0 || ref != "" {
		return ref
	}
	if next == ^uint64(0) {
		return ""
	}
	return "e" + strconv.FormatUint(next+1, 10)
}

func recordObservationRef(
	backend int64,
	ref string,
	document, next uint64,
	stable map[int64]string,
	refs map[string]nodeRef,
) uint64 {
	if backend == 0 {
		return next
	}
	if stable[backend] == "" {
		next++
		stable[backend] = ref
	}
	refs[ref] = nodeRef{backend: backend, document: document}
	return next
}

func printAX(n axNode, scope map[int64]bool, interactive bool) bool {
	if n.Ignored || n.Role.text() == "" {
		return false
	}
	if scope != nil && !scope[n.Backend] {
		return false
	}
	return !interactive || interactiveRole(n.Role.text())
}

func observationBound(text string, limit int) string {
	text = strings.ToValidUTF8(text, "\uFFFD")
	if len(text) <= limit {
		return text
	}
	end := limit
	for end > 0 && !utf8.RuneStart(text[end]) {
		end--
	}
	return text[:end]
}

const (
	readObservationJS     = `function(limit) { if (!this.isConnected) throw new Error('element is detached; take a new snapshot'); return String(this.innerText ?? this.textContent ?? '').slice(0, limit); }`
	readPageObservationJS = `function(limit) { return String(document.body?.innerText ?? document.documentElement?.textContent ?? '').slice(0, limit); }`
)

func (r *runtime) read(ctx context.Context, p *page, selector string) (string, error) {
	document := p.document()
	var text string
	var err error
	defer r.release(p)
	if selector == "" {
		err = r.evaluate(ctx, p, readPageObservationJS, []any{maxObservation}, &text)
	} else {
		var object string
		object, err = r.resolve(ctx, p, selector)
		if err == nil {
			err = r.callOn(ctx, p, object, readObservationJS, []any{maxObservation}, &text)
		}
	}
	if err != nil {
		return "", err
	}
	if p.document() != document {
		return "", errors.New("page navigated during read; request a fresh read")
	}
	return observationBound(text, maxObservation), nil
}

func (r *runtime) screenshot(ctx context.Context, p *page) (Observation, error) {
	var result struct {
		Data string `json:"data"`
	}
	err := r.call(
		ctx,
		p,
		"Page.captureScreenshot",
		map[string]any{"format": "png", "captureBeyondViewport": false},
		&result,
	)
	if err != nil {
		return Observation{}, err
	}
	data, err := decodeObservationPNG(result.Data, r.width, r.height)
	if err != nil {
		return Observation{}, err
	}
	return Observation{
		Text:  "Browser viewport screenshot (untrusted page content).",
		Image: data,
	}, nil
}

func decodeObservationPNG(encoded string, width, height int) ([]byte, error) {
	if len(encoded) > base64.StdEncoding.EncodedLen(maxImage) {
		return nil, errors.New("browser screenshot exceeds 8 MiB; use a smaller viewport")
	}
	data, err := base64.StdEncoding.DecodeString(encoded)
	if err != nil {
		return nil, fmt.Errorf("decode browser screenshot: %w", err)
	}
	if len(data) > maxImage {
		return nil, errors.New("browser screenshot exceeds 8 MiB; use a smaller viewport")
	}
	config, err := png.DecodeConfig(bytes.NewReader(data))
	if err != nil {
		return nil, fmt.Errorf("invalid PNG screenshot: %w", err)
	}
	if !observationDimensions(config.Width, config.Height, width, height) {
		return nil, errors.New(
			"browser screenshot dimensions exceed the bounded viewport; use a smaller viewport",
		)
	}
	return data, nil
}

func observationDimensions(w, h, width, height int) bool {
	// allow device scale factors up to four, but never unbounded allocations.
	return w > 0 && h > 0 && width > 0 && height > 0 && int64(w) <= int64(width)*4 &&
		int64(h) <= int64(height)*4 &&
		w <= 16384 &&
		h <= 16384 &&
		int64(w)*int64(h) <= 64<<20
}
