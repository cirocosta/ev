package realtime

import (
	"math"
	"testing"
)

func TestPureGoOpusRoundTrip(t *testing.T) {
	encoder, err := newAudioEncoder()
	if err != nil {
		t.Fatal(err)
	}
	decoder, err := newAudioDecoder()
	if err != nil {
		t.Fatal(err)
	}

	pcm := make([]int16, pcmFrameSamples)
	packet := make([]byte, maxOpusPacketBytes)
	out := make([]int16, maxOpusFrameSamples)
	var energy float64
	for frame := range 50 {
		for i := range pcm {
			phase := 2 * math.Pi * 440 * float64(frame*pcmFrameSamples+i) / 24000
			pcm[i] = int16(8000 * math.Sin(phase))
		}
		n, err := encoder.Encode(pcm, pcmFrameSamples, packet)
		if err != nil || n <= 0 {
			t.Fatalf("frame %d: encode=%d,%v", frame, n, err)
		}
		var got int
		switch frame % 10 {
		case 3:
			got, err = decoder.Decode(nil, out[:pcmFrameSamples], pcmFrameSamples, false)
		case 4:
			got, err = decoder.Decode(packet[:n], out[:pcmFrameSamples], pcmFrameSamples, true)
		default:
			got, err = decoder.Decode(packet[:n], out, len(out), false)
		}
		if err != nil || got != pcmFrameSamples {
			t.Fatalf("frame %d: decode=%d,%v", frame, got, err)
		}
		if frame >= 40 {
			for _, s := range out[:got] {
				energy += float64(s) * float64(s)
			}
		}
	}
	if rms := math.Sqrt(energy / (10 * pcmFrameSamples)); rms < 1000 {
		t.Fatalf("decoded rms=%.1f, want speech-level signal", rms)
	}
	if n, err := decoder.Decode(nil, make([]int16, 240), 240, false); err != nil || n != 240 {
		t.Fatalf("10ms PLC=%d,%v", n, err)
	}
}

func TestPureGoOpusRejectsInvalidUse(t *testing.T) {
	encoder, err := newAudioEncoder()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := encoder.Encode(make([]int16, 479), pcmFrameSamples, make([]byte, 10)); err == nil {
		t.Fatal("short frame encoded")
	}
	decoder, err := newAudioDecoder()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := decoder.Decode(nil, make([]int16, 59), 59, false); err == nil {
		t.Fatal("short output decoded")
	}
}
