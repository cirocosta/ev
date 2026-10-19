package voice

import (
	"math"
	"sync/atomic"
	"time"
)

// levelInterval spaces level reports: at most 20 a second.
const levelInterval = 50 * time.Millisecond

// silenceFloor is the loudness below which a level counts as silence,
// about -60 dBFS: the service streams faint noise between replies.
const silenceFloor = 1e-3

// level keeps the loudest frame since the last report, as float64 bits.
type level struct{ bits atomic.Uint64 }

// observe records the RMS of a PCM16 little-endian frame when it is the
// loudest since the last take.
func (l *level) observe(pcm []byte) {
	v := rms(pcm)
	for {
		old := l.bits.Load()
		if math.Float64frombits(old) >= v || l.bits.CompareAndSwap(old, math.Float64bits(v)) {
			return
		}
	}
}

// take returns the loudest level since the last take and resets it.
func (l *level) take() float64 { return math.Float64frombits(l.bits.Swap(0)) }

// rms returns the loudness of a PCM16 little-endian frame from 0 to 1.
func rms(pcm []byte) float64 {
	n := len(pcm) / 2
	if n == 0 {
		return 0
	}
	var sum float64
	for i := range n {
		v := float64(int16(uint16(pcm[2*i])|uint16(pcm[2*i+1])<<8)) / 32768
		sum += v * v
	}
	return min(math.Sqrt(sum/float64(n)), 1)
}

func quiet0(v float64) float64 {
	if v < silenceFloor {
		return 0
	}
	return v
}

// meter reports levels while sound plays or was just heard; silence is
// reported once, so that a meter can settle.
func (s *Session) meter() error {
	if s.cfg.Level == nil {
		return nil
	}
	ticker := time.NewTicker(levelInterval)
	defer ticker.Stop()
	quiet := true
	for {
		select {
		case <-s.ctx.Done():
			return nil
		case <-ticker.C:
		}
		mic, out := quiet0(s.mic.take()), quiet0(s.out.take())
		if mic == 0 && out == 0 && quiet {
			continue
		}
		quiet = mic == 0 && out == 0
		s.cfg.Level(mic, out)
	}
}
