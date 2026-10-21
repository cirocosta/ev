package browser

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"image"
	"image/png"
	"strings"
	"testing"
	"unicode/utf8"
)

func observationTestNode(backend int64, role, name string) axNode {
	roleJSON, _ := json.Marshal(role)
	nameJSON, _ := json.Marshal(name)
	return axNode{Backend: backend, Role: axValue{Value: roleJSON}, Name: axValue{Value: nameJSON}}
}

func TestObservationDOMScopeExcludesTransparentWrapperSiblings(t *testing.T) {
	ids := map[int64]bool{}
	collectObservationDOM(
		observationDOMNode{
			Backend:     2,
			Children:    []observationDOMNode{{Backend: 3}},
			ShadowRoots: []observationDOMNode{{Backend: 4}},
		},
		ids,
	)
	nodes := []axNode{
		observationTestNode(1, "RootWebArea", "outside"),
		observationTestNode(3, "button", "inside"),
		observationTestNode(4, "textbox", "shadow"),
		observationTestNode(5, "button", "sibling"),
	}
	text, refs, next := renderAX(nodes, ids, false, "https://example.test", nil, 1, 0)
	if strings.Contains(text, "outside") || strings.Contains(text, "sibling") ||
		!strings.Contains(text, "inside") ||
		!strings.Contains(text, "shadow") {
		t.Fatalf("scope leaked or omitted nodes: %s", text)
	}
	if len(refs) != 2 || next != 2 {
		t.Fatalf("refs=%v next=%d", refs, next)
	}
}

func TestObservationStableRefsAcrossFilteringAndDocuments(t *testing.T) {
	nodes := []axNode{
		observationTestNode(3, "button", "one"),
		observationTestNode(4, "heading", "two"),
	}
	_, refs, next := renderAX(nodes, nil, false, "", nil, 1, 40)
	_, refs, next = renderAX(nodes, nil, true, "", refs, 1, next)
	text, refs, next := renderAX(nodes, nil, false, "", refs, 1, next)
	if next != 42 || !strings.Contains(text, "[ref=e42]") {
		t.Fatalf("refs changed after filtering: %s next=%d", text, next)
	}
	text, refs, next = renderAX(nodes, nil, false, "", refs, 2, next)
	if next != 44 || refs["e41"].backend != 0 || !strings.Contains(text, "[ref=e43]") {
		t.Fatalf("document reused refs: %s %v", text, refs)
	}
}

func TestObservationTruncationAllocatesOnlyPrintedRefs(t *testing.T) {
	nodes := []axNode{
		observationTestNode(1, "button", "ok"),
		observationTestNode(2, "button", strings.Repeat("界", maxObservation)),
	}
	text, refs, next := renderAX(nodes, nil, false, "", nil, 1, 0)
	if len(text) > maxObservation || !utf8.ValidString(text) || len(refs) != 1 || next != 1 {
		t.Fatalf("invalid bounded output: bytes=%d refs=%v next=%d", len(text), refs, next)
	}
	text, _, _ = renderAX(nodes, nil, false, strings.Repeat("界", maxObservation), nil, 1, 0)
	if len(text) > maxObservation || !utf8.ValidString(text) {
		t.Fatalf("unbounded URL: %d", len(text))
	}
}

func TestObservationBoundUTF8(t *testing.T) {
	for _, text := range []string{strings.Repeat("界", 200), "a\xffb", strings.Repeat("x", 600)} {
		got := observationBound(text, 100)
		if len(got) > 100 || !utf8.ValidString(got) {
			t.Fatalf("invalid bounded string: %q", got)
		}
	}
}

func TestObservationRefExhaustionDoesNotWrap(t *testing.T) {
	text, refs, next := renderAX(
		[]axNode{observationTestNode(1, "button", "one")},
		nil,
		false,
		"",
		nil,
		1,
		^uint64(0),
	)
	if len(refs) != 0 || next != ^uint64(0) || strings.Contains(text, "e0") {
		t.Fatalf("wrapped refs: %q %v %d", text, refs, next)
	}
}

func TestObservationPNGValidation(t *testing.T) {
	var buffer bytes.Buffer
	if err := png.Encode(&buffer, image.NewRGBA(image.Rect(0, 0, 2, 3))); err != nil {
		t.Fatal(err)
	}
	encoded := base64.StdEncoding.EncodeToString(buffer.Bytes())
	tests := []struct {
		name, data    string
		width, height int
		valid         bool
	}{
		{"valid", encoded, 2, 3, true},
		{"invalid base64", "!", 2, 3, false},
		{"not PNG", base64.StdEncoding.EncodeToString([]byte("fake PNG")), 2, 3, false},
		{
			"oversize bytes",
			strings.Repeat("A", base64.StdEncoding.EncodedLen(maxImage)+4),
			2,
			3,
			false,
		},
		{"oversize dimensions", encoded, 1, 0, false},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			got, err := decodeObservationPNG(test.data, test.width, test.height)
			if (err == nil) != test.valid {
				t.Fatalf("valid=%v error=%v", test.valid, err)
			}
			if test.valid && !bytes.Equal(got, buffer.Bytes()) {
				t.Fatal("PNG bytes changed")
			}
		})
	}
}

func TestObservationDimensionsBounded(t *testing.T) {
	for _, size := range [][4]int{{0, 1, 1, 1}, {16385, 1, 5000, 1}, {9000, 9000, 9000, 9000}, {5, 1, 1, 1}} {
		if observationDimensions(size[0], size[1], size[2], size[3]) {
			t.Fatalf("accepted dimensions %v", size)
		}
	}
}
