package voice

import (
	"strings"
	"testing"
)

func BenchmarkMaintVoicePrompt(b *testing.B) {
	for _, text := range []struct{ name, value string }{
		{"short", "read the file"},
		{"long", strings.Repeat("read the file ", 10000)},
		{"escaped", strings.Repeat("<日本語&>", 10000)},
	} {
		b.Run(text.name, func(b *testing.B) {
			tr := transcript{entries: []entry{{role: "user", text: tailBytes(text.value, 8192)}}}
			b.ReportAllocs()
			for b.Loop() {
				if len(tr.prompt(text.value)) > 9000 {
					b.Fatal("unbounded prompt")
				}
			}
		})
	}
}
