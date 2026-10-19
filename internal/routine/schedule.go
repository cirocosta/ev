package routine

import (
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"
)

// Schedule says when a user routine runs: a cron expression of five
// fields (minute, hour, day of month, month, day of week) in the
// server's time zone, or an interval.
type Schedule struct {
	Cron  string `json:"cron,omitzero"`
	Every string `json:"every,omitzero"`
}

// minEvery bounds how often an interval routine may run.
const minEvery = 5 * time.Minute

// field is one parsed cron field: the values it allows.
type field struct {
	set []bool
	any bool
}

type cron struct {
	minute, hour, dom, month, dow field
}

var fieldRanges = [5][2]int{{0, 59}, {0, 23}, {1, 31}, {1, 12}, {0, 6}}

var weekdays = []string{"sun", "mon", "tue", "wed", "thu", "fri", "sat"}

var months = []string{
	"jan",
	"feb",
	"mar",
	"apr",
	"may",
	"jun",
	"jul",
	"aug",
	"sep",
	"oct",
	"nov",
	"dec",
}

// Check reports whether the schedule is valid.
func (s Schedule) Check() error {
	_, err := s.parse()
	return err
}

type parsed struct {
	cron  *cron
	every time.Duration
}

func (s Schedule) parse() (parsed, error) {
	switch {
	case s.Cron != "" && s.Every != "":
		return parsed{}, errors.New("a schedule is a cron expression or an interval, not both")
	case s.Every != "":
		d, err := time.ParseDuration(s.Every)
		if err != nil {
			return parsed{}, fmt.Errorf("every must be a duration such as 30m or 6h: %w", err)
		}
		if d < minEvery {
			return parsed{}, fmt.Errorf("a routine runs at most every %s", minEvery)
		}
		return parsed{every: d}, nil
	case s.Cron != "":
		c, err := parseCron(s.Cron)
		return parsed{cron: c}, err
	}
	return parsed{}, errors.New("a schedule needs a cron expression or an interval")
}

func parseCron(text string) (*cron, error) {
	parts := strings.Fields(text)
	if len(parts) != 5 {
		return nil, fmt.Errorf("cron %q needs five fields: minute hour day month weekday", text)
	}
	var fields [5]field
	for i, part := range parts {
		names := []string(nil)
		switch i {
		case 3:
			names = months
		case 4:
			names = weekdays
		}
		f, err := parseField(part, fieldRanges[i], names, i == 3)
		if err != nil {
			return nil, fmt.Errorf("cron %q: %w", text, err)
		}
		fields[i] = f
	}
	return &cron{fields[0], fields[1], fields[2], fields[3], fields[4]}, nil
}

func parseField(text string, bounds [2]int, names []string, fromOne bool) (field, error) {
	lo, hi := bounds[0], bounds[1]
	f := field{set: make([]bool, hi+1), any: text == "*"}
	for item := range strings.SplitSeq(text, ",") {
		step := 1
		if base, s, ok := strings.Cut(item, "/"); ok {
			n, err := strconv.Atoi(s)
			if err != nil || n <= 0 {
				return field{}, fmt.Errorf("bad step %q", item)
			}
			item, step = base, n
		}
		from, to := lo, hi
		if item != "*" {
			a, b, isRange := strings.Cut(item, "-")
			var err error
			if from, err = value(a, names, fromOne); err != nil {
				return field{}, err
			}
			to = from
			if isRange {
				if to, err = value(b, names, fromOne); err != nil {
					return field{}, err
				}
			} else if step > 1 {
				to = hi
			}
		}
		// 7 also names Sunday.
		if names != nil && !fromOne && to == 7 {
			f.set[0] = true
			from, to = min(from, 6), 6
			if from == 6 && to == 6 && item == "7" {
				continue
			}
		}
		if from < lo || to > hi || from > to {
			return field{}, fmt.Errorf("%q is out of range %d-%d", item, lo, hi)
		}
		for v := from; v <= to; v += step {
			f.set[v] = true
		}
	}
	return f, nil
}

func value(text string, names []string, fromOne bool) (int, error) {
	if i := slices.Index(names, strings.ToLower(text)); i >= 0 {
		if fromOne {
			return i + 1, nil
		}
		return i, nil
	}
	n, err := strconv.Atoi(text)
	if err != nil {
		return 0, fmt.Errorf("bad value %q", text)
	}
	return n, nil
}

// Next is the first time after `after` that the schedule runs; for an
// interval, `after` is the last run, or the routine's creation.
func (s Schedule) Next(after time.Time) (time.Time, error) {
	p, err := s.parse()
	if err != nil {
		return time.Time{}, err
	}
	if p.cron == nil {
		return after.Add(p.every), nil
	}
	return p.cron.next(after)
}

func (c *cron) next(after time.Time) (time.Time, error) {
	t := after.Truncate(time.Minute).Add(time.Minute)
	// four years cover every day of month and weekday combination.
	limit := t.AddDate(4, 0, 0)
	for t.Before(limit) {
		switch {
		case !c.month.set[int(t.Month())]:
			t = time.Date(t.Year(), t.Month()+1, 1, 0, 0, 0, 0, t.Location())
		case !c.day(t):
			t = time.Date(t.Year(), t.Month(), t.Day()+1, 0, 0, 0, 0, t.Location())
		case !c.hour.set[t.Hour()]:
			t = time.Date(t.Year(), t.Month(), t.Day(), t.Hour()+1, 0, 0, 0, t.Location())
		case !c.minute.set[t.Minute()]:
			t = t.Add(time.Minute)
		default:
			return t, nil
		}
	}
	return time.Time{}, errors.New("the schedule never runs")
}

// day applies cron's rule: when both day fields are restricted, either
// may match.
func (c *cron) day(t time.Time) bool {
	dom, dow := c.dom.set[t.Day()], c.dow.set[int(t.Weekday())]
	switch {
	case c.dom.any && c.dow.any:
		return true
	case c.dom.any:
		return dow
	case c.dow.any:
		return dom
	}
	return dom || dow
}

// Describe says when the schedule runs in words, such as "every weekday
// at 9:00"; a cron it cannot word plainly reads as its expression.
func (s Schedule) Describe() string {
	p, err := s.parse()
	if err != nil {
		return ""
	}
	if p.cron == nil {
		return "every " + words(p.every)
	}
	if text, ok := describe(strings.Fields(s.Cron)); ok {
		return text
	}
	return "on cron " + s.Cron
}

func words(d time.Duration) string {
	switch {
	case d%(24*time.Hour) == 0:
		return plural(int(d/(24*time.Hour)), "day")
	case d%time.Hour == 0:
		return plural(int(d/time.Hour), "hour")
	}
	return plural(int(d/time.Minute), "minute")
}

func plural(n int, unit string) string {
	if n == 1 {
		return unit
	}
	return fmt.Sprintf("%d %ss", n, unit)
}

// describe words the common shapes: a time on every day, on weekdays,
// on some weekdays, or on a day of the month, and hourly steps.
func describe(f []string) (string, bool) {
	minute, hour, dom, month, dow := f[0], f[1], f[2], f[3], f[4]
	if month != "*" {
		return "", false
	}
	if step, ok := strings.CutPrefix(hour, "*/"); ok && dom == "*" && dow == "*" {
		if m, err := strconv.Atoi(minute); err == nil {
			return fmt.Sprintf("every %s hours at :%02d", step, m), true
		}
	}
	if hour == "*" && dom == "*" && dow == "*" {
		if m, err := strconv.Atoi(minute); err == nil {
			return fmt.Sprintf("every hour at :%02d", m), true
		}
		if step, ok := strings.CutPrefix(minute, "*/"); ok {
			return "every " + step + " minutes", true
		}
	}
	m, errM := strconv.Atoi(minute)
	h, errH := strconv.Atoi(hour)
	if errM != nil || errH != nil {
		return "", false
	}
	at := fmt.Sprintf("at %d:%02d", h, m)
	switch {
	case dom == "*" && dow == "*":
		return "every day " + at, true
	case dom == "*" && (dow == "1-5" || strings.EqualFold(dow, "mon-fri")):
		return "every weekday " + at, true
	case dom == "*" && (dow == "0,6" || dow == "6,0" || strings.EqualFold(dow, "sat,sun")):
		return "every weekend day " + at, true
	case dom == "*":
		if days, ok := dayNames(dow); ok {
			return "every " + days + " " + at, true
		}
	case dow == "*":
		if d, err := strconv.Atoi(dom); err == nil {
			return fmt.Sprintf("on day %d of every month %s", d, at), true
		}
	}
	return "", false
}

var dayWords = []string{
	"Sunday",
	"Monday",
	"Tuesday",
	"Wednesday",
	"Thursday",
	"Friday",
	"Saturday",
}

func dayNames(dow string) (string, bool) {
	var names []string
	for part := range strings.SplitSeq(dow, ",") {
		n, err := value(part, weekdays, false)
		if err != nil || n < 0 || n > 7 {
			return "", false
		}
		names = append(names, dayWords[n%7])
	}
	switch len(names) {
	case 1:
		return names[0], true
	case 2:
		return names[0] + " and " + names[1], true
	}
	return strings.Join(names[:len(names)-1], ", ") + ", and " + names[len(names)-1], true
}
