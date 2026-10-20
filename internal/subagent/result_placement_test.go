package subagent

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestKubernetesResultDoesNotSuggestUnreachableResume(t *testing.T) {
	w := waiter{
		target: &target{machine: "kubernetes/kind-kind/ev-sandbox", remote: true},
		child:  "0123456789abcdef0123456789abcdef",
		view:   view{last: &turnResult{status: event.Done, text: "artifact retained"}},
	}
	text, failed := w.result()
	if failed || strings.Contains(text, "ev resume") || !strings.Contains(text, "ev kube list") {
		t.Fatalf("pod result has an unusable inspection hint: %s", text)
	}
}
