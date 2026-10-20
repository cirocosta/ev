package transcription

import (
	"context"
	"encoding/binary"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// liveAuth uses ev's credential loading and refresh rules, not a separate login.
type liveAuth struct{ source *llm.CodexCredentials }

func (a liveAuth) Credentials(ctx context.Context, force bool) (Credentials, error) {
	token, account, err := a.source.Get(ctx, force)
	return Credentials{Token: token, AccountID: account}, err
}

// TestLiveSubscription sends generated speech, never microphone input. Enable
// explicitly with EV_DICTATION_LIVE_TEST=1; it uses the same login as ev's llm.
func TestLiveSubscription(t *testing.T) {
	if os.Getenv("EV_DICTATION_LIVE_TEST") != "1" {
		t.Skip("set EV_DICTATION_LIVE_TEST=1 to contact the subscription backend")
	}
	if runtime.GOOS != "darwin" {
		t.Skip("generated speech fixture requires macOS say and afconvert")
	}
	home, err := os.UserHomeDir()
	if err != nil {
		t.Fatal("cannot locate credential home")
	}
	config := os.Getenv("EV_HOME")
	if config == "" {
		config = filepath.Join(home, ".ev")
	}
	codex := os.Getenv("CODEX_HOME")
	if codex == "" {
		codex = filepath.Join(home, ".codex")
	}
	auth := liveAuth{llm.NewCodexCredentials(config, codex)}
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	if _, err := auth.Credentials(ctx, false); err != nil {
		t.Fatal("subscription credentials unavailable; run codex login")
	}
	pcm := generatedSpeech(ctx, t)
	audio := make(chan Audio, len(pcm)/48000+1)
	for len(pcm) > 0 {
		n := min(48000, len(pcm))
		audio <- Audio{PCM: pcm[:n], SampleRate: 24000}
		pcm = pcm[n:]
	}
	close(audio)
	previews := 0
	final, err := (&Client{Auth: auth}).Stream(ctx, audio, func(text string) {
		previews++
		t.Logf("backend preview %d: %q", previews, text)
	})
	if err != nil {
		t.Fatalf("subscription stream: %v", err)
	}
	t.Logf("backend confirmed final: %q", final)
	if previews == 0 || !strings.Contains(strings.ToLower(final), "silver") {
		t.Fatal("missing generated speech preview or confirmed final")
	}
}

func generatedSpeech(ctx context.Context, t *testing.T) []byte {
	t.Helper()
	dir := t.TempDir()
	aiff, wav := filepath.Join(dir, "speech.aiff"), filepath.Join(dir, "speech.wav")
	if err := exec.CommandContext(
		ctx,
		"say",
		"-v",
		"Samantha",
		"-r",
		"155",
		"-o",
		aiff,
		"The silver bicycle is beside the garden gate. Please bring the blue notebook tomorrow.",
	).Run(); err != nil {
		t.Fatal("say failed:", err)
	}
	if err := exec.CommandContext(ctx, "afconvert", "-f", "WAVE", "-d", "LEI16@24000", "-c", "1", aiff, wav).
		Run(); err != nil {
		t.Fatal("afconvert failed:", err)
	}
	data, err := os.ReadFile(wav)
	if err != nil {
		t.Fatal(err)
	}
	pcm, err := wavePCM(data)
	if err != nil {
		t.Fatal(err)
	}
	// trailing silence gives server VAD an explicit utterance boundary.
	return append(pcm, make([]byte, 48000)...)
}

func wavePCM(data []byte) ([]byte, error) {
	if len(data) < 12 || string(data[:4]) != "RIFF" || string(data[8:12]) != "WAVE" {
		return nil, errors.New("invalid generated WAVE")
	}
	for offset := 12; offset+8 <= len(data); {
		size := int(binary.LittleEndian.Uint32(data[offset+4 : offset+8]))
		start := offset + 8
		if size > len(data)-start {
			break
		}
		if string(data[offset:offset+4]) == "data" {
			return data[start : start+size], nil
		}
		offset = start + size + size%2
	}
	return nil, errors.New("generated WAVE lacks PCM data")
}
