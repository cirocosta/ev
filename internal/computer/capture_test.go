package computer

import (
	"bytes"
	"encoding/binary"
	"hash/crc32"
	"testing"
)

func pngChunk(kind string, data []byte) []byte {
	out := make([]byte, 12+len(data))
	binary.BigEndian.PutUint32(out, uint32(len(data)))
	copy(out[4:], kind)
	copy(out[8:], data)
	binary.BigEndian.PutUint32(out[8+len(data):], crc32.ChecksumIEEE(out[4:8+len(data)]))
	return out
}

func TestCaptureRemovesMetadata(t *testing.T) {
	raw := fixturePNG(10, 10)
	private := []byte("Comment\x00private-window-title-and-path")
	chunk := pngChunk("tEXt", private)
	raw = append(append(append([]byte(nil), raw[:len(raw)-12]...), chunk...), raw[len(raw)-12:]...)
	clean, w, h, err := cleanPNG(raw)
	if err != nil || w != 10 || h != 10 {
		t.Fatalf("clean PNG %dx%d: %v", w, h, err)
	}
	if bytes.Contains(clean, private) || bytes.Contains(clean, []byte("tEXt")) {
		t.Fatal("capture metadata retained")
	}
}

func TestCaptureRejectsDimensionsBeforeDecode(t *testing.T) {
	raw := fixturePNG(1, 1)
	for _, size := range [][2]uint32{{8193, 1}, {8192, 8192}, {0, 10}} {
		t.Run("oversize", func(t *testing.T) {
			data := append([]byte(nil), raw...)
			binary.BigEndian.PutUint32(data[16:20], size[0])
			binary.BigEndian.PutUint32(data[20:24], size[1])
			binary.BigEndian.PutUint32(data[29:33], crc32.ChecksumIEEE(data[12:29]))
			if _, _, _, err := cleanPNG(data); err == nil {
				t.Fatal("unbounded PNG accepted")
			}
		})
	}
}
