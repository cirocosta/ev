package realtime

import (
	"context"
	"encoding/binary"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// this explicit opt-in opens a subscription call and receives generated audio.
// it never opens a microphone, plays sound, runs tools, or logs credentials.
func TestSubscriptionLive(t *testing.T) {
	if os.Getenv("EV_VOICE_LIVE_TEST") != "1" {
		t.Skip("set EV_VOICE_LIVE_TEST=1 to exercise the subscription endpoint")
	}
	if runtime.GOOS != "darwin" {
		t.Skip("the opt-in spoken fixture requires macOS say and afconvert")
	}
	stimulus := subscriptionSpeech(
		t,
		"Please briefly say that the voice connection works, then wait.",
	)
	home, err := os.UserHomeDir()
	if err != nil {
		t.Fatal(err)
	}
	evHome, codexDir := os.Getenv("EV_HOME"), os.Getenv("CODEX_HOME")
	if evHome == "" {
		evHome = filepath.Join(home, ".ev")
	}
	if codexDir == "" {
		codexDir = filepath.Join(home, ".codex")
	}
	ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
	defer cancel()
	session, err := Connect(
		ctx,
		nil,
		liveTokens{llm.NewCodexCredentials(evHome, codexDir)},
		Config{
			Instructions: "This is a connection test. Briefly confirm that the voice connection works, then wait. Do not delegate tasks.",
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		closeCtx, stop := context.WithTimeout(context.Background(), 5*time.Second)
		defer stop()
		if err := session.Close(closeCtx); err != nil {
			t.Error(err)
		}
	}()
	audio, text := false, false
	ticker := time.NewTicker(20 * time.Millisecond)
	defer ticker.Stop()
	offset := -20 * pcmFrameBytes
	for !audio || !text {
		select {
		case <-ticker.C:
			frame := make([]byte, pcmFrameBytes)
			if offset >= 0 && offset < len(stimulus) {
				copy(frame, stimulus[offset:])
			}
			offset += pcmFrameBytes
			if err := session.SendAudio(ctx, frame); err != nil {
				t.Fatal(err)
			}
		case event, ok := <-session.Events():
			if !ok {
				t.Fatal("subscription control stream closed before text and audio arrived")
			}
			if event.Type == EventError || event.Type == EventTransportClosed {
				t.Fatalf("subscription event %s: %s", event.Type, event.Text)
			}
			text = text || event.Role == RoleAssistant && event.Text != ""
		case event, ok := <-session.AudioEvents():
			if !ok {
				t.Fatal("subscription audio stream closed before text and audio arrived")
			}
			audio = audio || len(event.Audio) == pcmFrameBytes
		case <-ctx.Done():
			t.Fatalf(
				"waiting for subscription output (audio=%v text=%v): %v",
				audio,
				text,
				ctx.Err(),
			)
		}
	}
}

type liveTokens struct{ *llm.CodexCredentials }

func (l liveTokens) Credentials(ctx context.Context, force bool) (Credentials, error) {
	token, account, err := l.Get(ctx, force)
	return Credentials{Token: token, AccountID: account}, err
}

// adapted from Maple's opt-in voiceaudiotest fixture at 8df85d3.
func subscriptionSpeech(t *testing.T, text string) []byte {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	aiff, wav := filepath.Join(t.TempDir(), "speech.aiff"), filepath.Join(t.TempDir(), "speech.wav")
	for _, command := range [][]string{
		{"say", "-o", aiff, text},
		{"afconvert", aiff, "-o", wav, "-f", "WAVE", "-d", "LEI16@24000", "-c", "1"},
	} {
		cmd := exec.CommandContext(ctx, command[0], command[1:]...)
		cmd.WaitDelay = time.Second
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("synthesize spoken test input: %v: %s", err, output)
		}
	}
	data, err := os.ReadFile(wav)
	if err != nil {
		t.Fatal(err)
	}
	if len(data) < 12 || string(data[:4]) != "RIFF" || string(data[8:12]) != "WAVE" {
		t.Fatal("invalid spoken fixture WAV")
	}
	valid := false
	var pcm []byte
	for offset := 12; offset+8 <= len(data); {
		size := int(binary.LittleEndian.Uint32(data[offset+4:]))
		start := offset + 8
		if size > len(data)-start {
			t.Fatal("invalid spoken fixture WAV chunk")
		}
		chunk := data[start : start+size]
		switch string(data[offset : offset+4]) {
		case "fmt ":
			valid = len(chunk) >= 16 && binary.LittleEndian.Uint16(chunk) == 1 &&
				binary.LittleEndian.Uint16(chunk[2:]) == 1 &&
				binary.LittleEndian.Uint32(chunk[4:]) == 24000 &&
				binary.LittleEndian.Uint16(chunk[14:]) == 16
		case "data":
			pcm = chunk
		}
		offset = start + size + size%2
	}
	if !valid || len(pcm) == 0 {
		t.Fatal("spoken fixture is not PCM16 mono at 24 kHz")
	}
	return pcm
}
