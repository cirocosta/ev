package audio

import (
	"bytes"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestFileDeviceFeedsInputThenSilenceAndRecordsOutput(t *testing.T) {
	dir := t.TempDir()
	input := filepath.Join(dir, "in.wav")
	pcm := bytes.Repeat([]byte{1, 2}, frameBytes) // two frames
	if err := os.WriteFile(input, append(wavHeader(len(pcm)), pcm...), 0o600); err != nil {
		t.Fatal(err)
	}
	output := filepath.Join(dir, "out.wav")
	d, err := OpenWith(Config{Input: input, Output: output})
	if err != nil {
		t.Fatal(err)
	}
	for i, want := range [][]byte{pcm[:frameBytes], pcm[frameBytes:], make([]byte, frameBytes)} {
		select {
		case got := <-d.Captured():
			if !bytes.Equal(got.Data, want) {
				t.Fatalf("frame %d differs", i)
			}
		case <-time.After(2 * time.Second):
			t.Fatal("no captured frame")
		}
	}
	played := frame(9)
	if err := d.Play(played); err != nil {
		t.Fatal(err)
	}
	if err := d.Close(); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(output)
	if err != nil {
		t.Fatal(err)
	}
	got, err := parseWAV(data)
	if err != nil || !bytes.Equal(got, played.Data) {
		t.Fatalf("recorded %d bytes, err %v", len(got), err)
	}
}

func TestFileDeviceRejectsOtherFormats(t *testing.T) {
	header := wavHeader(4)
	header[24] = 0x44 // 44100 Hz
	if _, err := parseWAV(append(header, 0, 0, 0, 0)); err == nil {
		t.Fatal("accepted a 44.1 kHz file")
	}
	if _, err := parseWAV([]byte("not a wav file")); err == nil {
		t.Fatal("accepted garbage")
	}
}

func TestFileDeviceMuteDropsCapture(t *testing.T) {
	d, err := OpenWith(Config{Output: OutputNone})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = d.Close() }()
	d.SetMuted(true)
	time.Sleep(30 * time.Millisecond)
	for len(d.Captured()) > 0 {
		<-d.Captured()
	}
	select {
	case <-d.Captured():
		t.Fatal("muted device captured a frame")
	case <-time.After(100 * time.Millisecond):
	}
	if err := d.Play(frame(1)); err != nil {
		t.Fatal(err)
	}
}
