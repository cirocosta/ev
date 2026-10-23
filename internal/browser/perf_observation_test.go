package browser

import (
	"fmt"
	"testing"
)

func BenchmarkRenderAX(b *testing.B) {
	for _, count := range []int{4, 256} {
		for _, interactive := range []bool{false, true} {
			b.Run(fmt.Sprintf("%d/interactive=%t", count, interactive), func(b *testing.B) {
				nodes := make([]axNode, count)
				for i := range nodes {
					role := "button"
					if i%2 == 0 {
						role = "StaticText"
					}
					nodes[i] = observationTestNode(int64(i+1), role, "Example text")
					nodes[i].Ignored = i%5 == 0
				}
				b.ReportAllocs()
				for b.Loop() {
					text, refs, _ := renderAX(nodes, interactive, "https://example.test", nil, 1, 0)
					if text == "" || len(refs) == 0 {
						b.Fatal("empty observation")
					}
				}
			})
		}
	}
}
