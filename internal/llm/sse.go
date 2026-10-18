package llm

import (
	"bufio"
	"bytes"
	"errors"
	"io"
	"strings"
)

const (
	maxEventBytes  = 8 << 20
	maxStreamBytes = 64 << 20
	maxEvents      = 100000
)

func readSSE(reader io.Reader, consume func([]byte) (bool, error)) error {
	bounded := io.LimitedReader{R: reader, N: maxStreamBytes + 1}
	scanner := bufio.NewScanner(&bounded)
	scanner.Buffer(make([]byte, 64<<10), maxEventBytes)
	scanner.Split(splitSSELines())
	stream := sseReader{scanner: scanner}
	for {
		data, err := stream.next()
		if bounded.N == 0 {
			return errors.New("provider stream exceeds byte limit")
		}
		if errors.Is(err, io.EOF) {
			return io.ErrUnexpectedEOF
		}
		if err != nil {
			return err
		}
		done, err := consume(data)
		if err != nil || done {
			return err
		}
	}
}

func splitSSELines() bufio.SplitFunc {
	var skipLF bool
	return func(data []byte, atEOF bool) (advance int, token []byte, err error) {
		start := 0
		if skipLF && len(data) > 0 && data[0] == '\n' {
			start = 1
		}
		skipLF = false
		if i := bytes.IndexAny(data[start:], "\r\n"); i >= 0 {
			end := start + i
			// dispatch on CR without waiting for a possible LF in a later read
			skipLF = data[end] == '\r'
			return end + 1, data[start:end], nil
		}
		if atEOF && len(data) > start {
			return len(data), data[start:], nil
		}
		return start, nil, nil
	}
}

type sseReader struct {
	scanner *bufio.Scanner
	data    strings.Builder
	events  int
	started bool
}

func (s *sseReader) next() ([]byte, error) {
	for s.scanner.Scan() {
		line := s.scanner.Text()
		if !s.started {
			s.started = true
			line = strings.TrimPrefix(line, "\ufeff")
		}
		if line == "" && s.data.Len() != 0 {
			return s.event()
		}
		if err := appendSSEData(&s.data, line); err != nil {
			return nil, err
		}
	}
	if err := s.scanner.Err(); err != nil {
		return nil, err
	}
	if s.data.Len() != 0 {
		return s.event()
	}
	return nil, io.EOF
}

func (s *sseReader) event() ([]byte, error) {
	s.events++
	if s.events > maxEvents {
		return nil, errors.New("provider stream exceeds event limit")
	}
	data := []byte(strings.TrimSuffix(s.data.String(), "\n"))
	s.data.Reset()
	return data, nil
}

func appendSSEData(data *strings.Builder, line string) error {
	value, found := strings.CutPrefix(line, "data:")
	if !found {
		return nil
	}
	value = strings.TrimPrefix(value, " ")
	if data.Len()+len(value)+1 > maxEventBytes {
		return errors.New("provider event exceeds byte limit")
	}
	data.WriteString(value)
	data.WriteByte('\n')
	return nil
}
