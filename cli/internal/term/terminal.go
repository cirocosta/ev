package term

import (
	"os"
	"slices"
	"syscall"
	"time"

	"golang.org/x/term"
)

// escTimeout is how long a lone escape byte waits for the rest of a key
// sequence before it counts as the Esc key.
const escTimeout = 50 * time.Millisecond

// Terminal is a terminal in raw mode with bracketed paste.
type Terminal struct {
	in, out *os.File
	restore func()
	keys    chan Key
}

// Open puts the terminal of in and out in raw mode and starts reading keys.
func Open(in, out *os.File) (*Terminal, error) {
	t := &Terminal{in: in, out: out, keys: make(chan Key, 64)}
	if err := t.raw(); err != nil {
		return nil, err
	}
	raw := make(chan []byte, 64)
	go read(in, raw)
	go t.decode(raw)
	return t, nil
}

// Keys delivers decoded keys until the input ends.
func (t *Terminal) Keys() <-chan Key { return t.keys }

// Size returns the number of columns and rows; 80 and 0 when unknown.
func (t *Terminal) Size() (int, int) {
	width, lines, err := term.GetSize(int(t.out.Fd()))
	if err != nil {
		return 80, 0
	}
	return width, lines
}

// Suspend stops the process like Ctrl-Z does in a shell, with the terminal
// restored meanwhile.
func (t *Terminal) Suspend() {
	t.restore()
	_ = syscall.Kill(0, syscall.SIGTSTP)
	_ = t.raw()
}

// Close restores the terminal.
func (t *Terminal) Close() { t.restore() }

func (t *Terminal) raw() error {
	state, err := term.MakeRaw(int(t.in.Fd()))
	if err != nil {
		return err
	}
	_, _ = t.out.WriteString("\x1b[?2004h")
	t.restore = func() {
		_, _ = t.out.WriteString("\x1b[?2004l")
		_ = term.Restore(int(t.in.Fd()), state)
	}
	return nil
}

func read(in *os.File, raw chan<- []byte) {
	defer close(raw)
	buffer := make([]byte, 4096)
	for {
		n, err := in.Read(buffer)
		if n > 0 {
			raw <- slices.Clone(buffer[:n])
		}
		if err != nil {
			return
		}
	}
}

// decode turns input into keys. A lone escape becomes Esc when no more
// input follows within escTimeout; only input restarts that wait.
func (t *Terminal) decode(raw <-chan []byte) {
	defer close(t.keys)
	var (
		decoder Decoder
		timeout <-chan time.Time
	)
	for {
		var keys []Key
		select {
		case data, ok := <-raw:
			if !ok {
				return
			}
			keys = decoder.Feed(data)
		case <-timeout:
			keys = decoder.Flush()
		}
		for _, k := range keys {
			t.keys <- k
		}
		timeout = nil
		if decoder.Pending() {
			timeout = time.After(escTimeout)
		}
	}
}

// IsTerminal reports whether f is a terminal.
func IsTerminal(f *os.File) bool {
	return f != nil && term.IsTerminal(int(f.Fd()))
}
