package routine

import (
	"bufio"
	"encoding/json"
	"os"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// maxLog bounds diagnostic reads; companion observation uses exact source batches.
const maxLog = 8 << 20

// sessionLog is a session's log file, as its directory lists it.
type sessionLog struct {
	id      string
	size    int64
	changed time.Time
}

// recentLogs lists the session logs in dir that changed within since of
// now.
func recentLogs(dir string, now time.Time, since time.Duration) ([]sessionLog, error) {
	entries, err := os.ReadDir(dir)
	if err != nil {
		return nil, err
	}
	var logs []sessionLog
	for _, entry := range entries {
		id, ok := strings.CutSuffix(entry.Name(), ".jsonl")
		if !ok || !event.ValidID(id) {
			continue
		}
		info, err := entry.Info()
		if err != nil || now.Sub(info.ModTime()) > since {
			continue
		}
		logs = append(logs, sessionLog{id: id, size: info.Size(), changed: info.ModTime()})
	}
	return logs, nil
}

// readLog reads the events of a log, from its last maxLog bytes when it
// is longer; a partial first line is skipped.
func readLog(path string) ([]event.Event, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	stat, err := file.Stat()
	if err != nil {
		return nil, err
	}
	skipFirst := false
	if stat.Size() > maxLog {
		if _, err := file.Seek(stat.Size()-maxLog, 0); err != nil {
			return nil, err
		}
		skipFirst = true
	}
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxLog)
	var events []event.Event
	for scanner.Scan() {
		if skipFirst {
			skipFirst = false
			continue
		}
		var e event.Event
		if json.Unmarshal(scanner.Bytes(), &e) == nil {
			events = append(events, e)
		}
	}
	return events, scanner.Err()
}

// clip shortens text to about n bytes on one line.
func clip(text string, n int) string {
	text = strings.Join(strings.Fields(text), " ")
	if len(text) <= n {
		return text
	}
	return clipBytes(text, n) + "..."
}
