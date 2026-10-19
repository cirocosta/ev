package realtime

import (
	"fmt"

	"github.com/cirocosta/opus"
)

// the session serializes encoding; each receive worker owns its decoder.
// these narrow seams allow packet and cancellation tests without wrapping codec state.
type audioEncoder interface {
	Encode([]int16, int, []byte) (int, error)
}

type audioDecoder interface {
	Decode([]byte, []int16, int, bool) (int, error)
}

var (
	_ audioEncoder = (*opus.Encoder)(nil)
	_ audioDecoder = (*opus.Decoder)(nil)
)

func newAudioEncoder() (audioEncoder, error) {
	e, err := opus.NewEncoder(24000, 1, opus.ApplicationVoIP)
	if err != nil {
		return nil, fmt.Errorf("initialize pure Go opus encoder: %w", err)
	}
	if err := e.SetInbandFEC(1); err != nil {
		return nil, fmt.Errorf("enable opus inband FEC: %w", err)
	}
	if err := e.SetPacketLossPerc(5); err != nil {
		return nil, fmt.Errorf("set opus packet loss: %w", err)
	}
	return e, nil
}

func newAudioDecoder() (audioDecoder, error) {
	d, err := opus.NewDecoder(24000, 1)
	if err != nil {
		return nil, fmt.Errorf("initialize pure Go opus decoder: %w", err)
	}
	return d, nil
}
