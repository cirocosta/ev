package llm

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"io"
)

const maxEventBytes = 8 << 20

// errStreamRead marks transport reads, not invalid provider events.
var errStreamRead = errors.New("read provider stream")

// readSSE passes the data of each server-sent event to consume until it
// reports done. codex only uses data fields, so other fields are ignored.
// a stream that ends before consume is done is truncated.
// consume borrows data until it returns.
func readSSE(reader io.Reader, consume func([]byte) (bool, error)) error {
	scanner := bufio.NewScanner(reader)
	scanner.Buffer(make([]byte, 64<<10), maxEventBytes)
	var data []byte
	for scanner.Scan() {
		line := scanner.Bytes()
		if len(line) != 0 || len(data) == 0 {
			data = appendData(data, line)
			continue
		}
		if len(data) > maxEventBytes {
			return errors.New("provider event exceeds byte limit")
		}
		done, err := consume(data[1:])
		if err != nil || done {
			return err
		}
		data = data[:0]
	}
	return streamEnd(scanner.Err())
}

func streamEnd(err error) error {
	if err == nil {
		return io.ErrUnexpectedEOF
	}
	if errors.Is(err, bufio.ErrTooLong) {
		return err
	}
	return fmt.Errorf("%w: %w", errStreamRead, err)
}

// appendData adds the value of a data line, prefixed by a newline that
// readSSE strips from the start of the event.
func appendData(data, line []byte) []byte {
	value, found := bytes.CutPrefix(line, []byte("data:"))
	if !found || len(data) > maxEventBytes {
		return data
	}
	data = append(data, '\n')
	return append(data, bytes.TrimPrefix(value, []byte(" "))...)
}
