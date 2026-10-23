package computer

import (
	"strings"
	"testing"
)

func TestParseComputerArguments(t *testing.T) {
	good := []string{
		`{"action":"diagnostics"}`, `{"action":"windows"}`, `{"action":"screenshot","window":"w1"}`,
		`{"action":"focus","window":"w1"}`, `{"action":"move","window":"w1","x":0,"y":0}`,
		`{"action":"click","window":"w1","x":10,"y":20,"button":"right","count":2}`,
		`{"action":"drag","window":"w1","x":0,"y":0,"to_x":10,"to_y":20}`,
		`{"action":"scroll","window":"w1","x":10,"y":20,"direction":"down","amount":1}`,
		`{"action":"press","window":"w1","key":"Cmd+Shift+p"}`,
		`{"action":"type","window":"w1","text":"hello\n世界"}`,
		`{"action":"bounds","window":"w1","screen_x":-1200,"screen_y":0,"width":640,"height":480}`,
	}
	for _, s := range good {
		t.Run(s, func(t *testing.T) {
			if _, err := Parse([]byte(s)); err != nil {
				t.Fatal(err)
			}
		})
	}
	bad := []string{
		`null`,
		`[]`,
		`{}`,
		`{"action":"launch"}`,
		`{"action":"windows","window":"w1"}`,
		`{"action":"windows","other":true}`,
		`{"action":"windows","action2":"click"}`,
		`{"action":"screenshot","window":null}`,
		`{"action":"focus"}`,
		`{"action":"focus","window":""}`,
		`{"action":"click","window":"w1","x":0}`,
		`{"action":"click","window":"w1","x":null,"y":0}`,
		`{"action":"click","window":"w1","x":-1,"y":0}`,
		`{"action":"click","window":"w1","x":1e10,"y":0}`,
		`{"action":"click","window":"w1","x":0,"y":0,"count":3}`,
		`{"action":"click","window":"w1","x":0,"y":0,"count":0}`,
		`{"action":"click","window":"w1","x":0,"y":0,"button":"middle"}`,
		`{"action":"drag","window":"w1","x":0,"y":0,"to_x":1}`,
		`{"action":"scroll","window":"w1","x":0,"y":0,"direction":"diagonal"}`,
		`{"action":"scroll","window":"w1","x":0,"y":0,"direction":"down","amount":0}`,
		`{"action":"scroll","window":"w1","x":0,"y":0,"direction":"down","amount":2001}`,
		`{"action":"press","window":"w1","key":"Cmd+Cmd+p"}`,
		`{"action":"press","window":"w1","key":"Cmd+unknown"}`,
		`{"action":"type","window":"w1","text":""}`,
		`{"action":"type","window":"w1","text":"\u0000"}`,
		`{"action":"bounds","window":"w1","screen_x":0,"screen_y":0,"width":99,"height":480}`,
		`{"action":"diagnostics"} {"action":"windows"}`,
	}
	for _, s := range bad {
		t.Run("reject "+s, func(t *testing.T) {
			if _, err := Parse([]byte(s)); err == nil {
				t.Fatal("accepted invalid request")
			}
		})
	}
	if _, err := Parse(
		[]byte(`{"action":"type","window":"w1","text":"` + strings.Repeat("a", 4097) + `"}`),
	); err == nil {
		t.Fatal("unbounded type")
	}
}

func TestKeyChordAndUnicodeSequences(t *testing.T) {
	events, err := keyInputs("Cmd+Shift+p")
	if err != nil {
		t.Fatal(err)
	}
	if len(events) != 6 || events[0].key != 55 || events[1].key != 56 || events[2].key != 35 ||
		events[5].flags != 0 {
		t.Fatalf("chord: %+v", events)
	}
	for _, s := range []string{"", "Cmd", "Cmd++p", "Meta+p", "Control+Control+a"} {
		if _, err := keyInputs(s); err == nil {
			t.Fatalf("accepted %q", s)
		}
	}
	text := strings.Repeat("世", 19) + "🙂" + strings.Repeat("a", 30)
	events = textInputs(text)
	var restored string
	for i, e := range events {
		if i%2 == 0 {
			restored += e.text
		}
		if len([]rune(e.text)) > 20 {
			t.Fatal("unbounded unicode chunk")
		}
	}
	if restored != text {
		t.Fatalf("Unicode changed: %q", restored)
	}
}
