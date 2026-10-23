package server

import (
	"bufio"
	"bytes"
	"errors"
	"os"
	"strconv"
	"strings"
)

// readMachine reads /proc; a file it cannot read leaves its facts zero.
func readMachine() machine {
	var m machine
	if b, err := os.ReadFile("/proc/loadavg"); err == nil {
		m.load1, _ = parseLoadavg(b)
	}
	if b, err := os.ReadFile("/proc/meminfo"); err == nil {
		m.memTotal, m.memAvailable = parseMeminfo(b)
	}
	if b, err := os.ReadFile("/proc/uptime"); err == nil {
		m.uptime, _ = parseUptime(b)
	}
	return m
}

// parseUptime returns the whole seconds of /proc/uptime.
func parseUptime(b []byte) (int64, error) {
	for field := range strings.FieldsSeq(string(b)) {
		seconds, err := strconv.ParseFloat(field, 64)
		if err != nil {
			return 0, err
		}
		return int64(seconds), nil
	}
	return 0, errors.New("empty uptime")
}

// parseLoadavg returns the 1-minute load of /proc/loadavg.
func parseLoadavg(b []byte) (float64, error) {
	for field := range strings.FieldsSeq(string(b)) {
		return strconv.ParseFloat(field, 64)
	}
	return 0, errors.New("empty loadavg")
}

// parseMeminfo returns MemTotal and MemAvailable of /proc/meminfo in
// bytes.
func parseMeminfo(b []byte) (total, available uint64) {
	scanner := bufio.NewScanner(bytes.NewReader(b))
	for scanner.Scan() {
		name, value, ok := bytes.Cut(scanner.Bytes(), []byte(":"))
		if !ok {
			continue
		}
		switch string(name) {
		case "MemTotal":
			total = kilobytes(string(value))
		case "MemAvailable":
			available = kilobytes(string(value))
		}
	}
	return total, available
}

// kilobytes converts a meminfo value such as "  32768 kB" to bytes.
func kilobytes(value string) uint64 {
	n, err := strconv.ParseUint(
		strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(value), "kB")),
		10,
		64,
	)
	if err != nil {
		return 0
	}
	return n * 1024
}
