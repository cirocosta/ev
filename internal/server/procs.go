package server

import (
	"errors"
	"strconv"
	"strings"
	"time"
)

// parseCPUTime reads a cumulative CPU time as ps prints it:
// [[DD-]HH:]MM:SS[.ss], where macOS lets the minutes exceed 59.
func parseCPUTime(s string) (time.Duration, error) {
	var days time.Duration
	if d, rest, ok := strings.Cut(s, "-"); ok {
		n, err := strconv.Atoi(d)
		if err != nil {
			return 0, errors.New("bad days in cpu time " + strconv.Quote(s))
		}
		days, s = time.Duration(n)*24*time.Hour, rest
	}
	parts := strings.Split(s, ":")
	if len(parts) < 2 || len(parts) > 3 {
		return 0, errors.New("bad cpu time " + strconv.Quote(s))
	}
	seconds, err := strconv.ParseFloat(parts[len(parts)-1], 64)
	if err != nil {
		return 0, errors.New("bad seconds in cpu time " + strconv.Quote(s))
	}
	total := days + time.Duration(seconds*float64(time.Second))
	unit := time.Minute
	for i := len(parts) - 2; i >= 0; i-- {
		n, err := strconv.Atoi(parts[i])
		if err != nil {
			return 0, errors.New("bad cpu time " + strconv.Quote(s))
		}
		total += time.Duration(n) * unit
		unit *= 60
	}
	return total, nil
}

// parsePS reads the output of ps -axo pid=,pgid=,rss=,time=, with rss in
// KiB; a line it cannot read is skipped.
func parsePS(b []byte) []proc {
	var procs []proc
	for line := range strings.Lines(string(b)) {
		fields := strings.Fields(line)
		if len(fields) != 4 {
			continue
		}
		pgid, errG := strconv.Atoi(fields[1])
		rss, errR := strconv.ParseUint(fields[2], 10, 64)
		cpu, errC := parseCPUTime(fields[3])
		if errG != nil || errR != nil || errC != nil {
			continue
		}
		procs = append(procs, proc{pgid: pgid, cpu: cpu, rss: rss * 1024})
	}
	return procs
}

// parseProcStat reads /proc/PID/stat: its fields follow the command name
// in parentheses, which may hold spaces and parentheses itself. tick is
// the length of a clock tick and page that of a memory page.
func parseProcStat(b []byte, tick time.Duration, page uint64) (proc, error) {
	s := string(b)
	end := strings.LastIndexByte(s, ')')
	if end < 0 {
		return proc{}, errors.New("no command name in stat")
	}
	// fields from 3, the state, on: pgrp is 5, utime 14, stime 15, rss 24.
	var fields [22]string
	n := 0
	for field := range strings.FieldsSeq(s[end+1:]) {
		fields[n] = field
		n++
		if n == len(fields) {
			break
		}
	}
	if n < len(fields) {
		return proc{}, errors.New("short stat")
	}
	pgid, errG := strconv.Atoi(fields[2])
	utime, errU := strconv.ParseUint(fields[11], 10, 64)
	stime, errS := strconv.ParseUint(fields[12], 10, 64)
	rss, errR := strconv.ParseInt(fields[21], 10, 64)
	if err := errors.Join(errG, errU, errS, errR); err != nil {
		return proc{}, err
	}
	return proc{
		pgid: pgid,
		cpu:  time.Duration(utime+stime) * tick,
		rss:  uint64(max(rss, 0)) * page,
	}, nil
}
