package audio

import (
	"os"
	"path/filepath"
	"testing"
)

func TestCaptureFilePlaysTheWAVThenSilence(t *testing.T) {
	pcm := make([]byte, frameBytes+4)
	for i := range pcm {
		pcm[i] = byte(i%250 + 1)
	}
	path := filepath.Join(t.TempDir(), "in.wav")
	if err := os.WriteFile(path, append(wavHeader(len(pcm)), pcm...), 0o600); err != nil {
		t.Fatal(err)
	}
	c, err := OpenCaptureFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var got []byte
	for p := range c.Captured() {
		got = append(got, p.Data[:p.Size]...)
		if len(got) >= 3*frameBytes {
			break
		}
	}
	if err := c.Stop(); err != nil {
		t.Fatal(err)
	}
	for range c.Captured() {
	}
	if string(got[:len(pcm)]) != string(pcm) {
		t.Fatal("capture did not play the file first")
	}
	for _, b := range got[len(pcm) : 2*frameBytes] {
		if b != 0 {
			t.Fatal("capture did not pad the last frame with silence")
		}
	}
	if _, err := OpenCaptureFile(filepath.Join(t.TempDir(), "missing.wav")); err == nil {
		t.Fatal("opened a missing file")
	}
}
