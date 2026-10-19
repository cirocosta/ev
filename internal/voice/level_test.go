package voice

import (
	"encoding/binary"
	"math"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

func tone(amplitude int16) []byte {
	pcm := make([]byte, 960)
	for i := 0; i < len(pcm); i += 2 {
		v := amplitude
		if i%4 == 2 {
			v = -amplitude
		}
		binary.LittleEndian.PutUint16(pcm[i:], uint16(v))
	}
	return pcm
}

func TestRMS(t *testing.T) {
	if got := rms(make([]byte, 960)); got != 0 {
		t.Fatalf("silence = %v", got)
	}
	if got := rms(tone(16384)); math.Abs(got-0.5) > 1e-9 {
		t.Fatalf("half-scale square = %v", got)
	}
	if got := rms(tone(math.MinInt16)); got != 1 {
		t.Fatalf("full scale = %v", got)
	}
}

func TestLevelReportsMicAndPlaybackThenSettles(t *testing.T) {
	c, d := newCall(), newDevice()
	levels := make(chan [2]float64, 64)
	launch(t, c, d, Config{Level: func(mic, out float64) { levels <- [2]float64{mic, out} }})
	d.captured <- audio.Chunk{Data: tone(16384)}
	take(t, c.sent)
	c.audio <- realtime.Event{Type: realtime.EventOutputAudio, Audio: tone(8192)}
	take(t, d.played)
	var mic, out float64
	for mic == 0 || out == 0 {
		l := take(t, levels)
		mic, out = max(mic, l[0]), max(out, l[1])
	}
	if math.Abs(mic-0.5) > 1e-9 || math.Abs(out-0.25) > 1e-9 {
		t.Fatalf("levels = %v, %v", mic, out)
	}
	settled := false
	for !settled {
		settled = take(t, levels) == [2]float64{}
	}
	select {
	case l := <-levels:
		t.Fatalf("level %v after silence was reported", l)
	case <-time.After(3 * levelInterval):
	}
}
