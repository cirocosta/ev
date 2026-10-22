package server

import (
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/session"
)

// listingAge is the longest a listing is reused. Within it, a listing
// changes only with the versions in its key and the times it gave; logs
// and results that other programs write show up after it.
const listingAge = time.Minute

// listingKey names what a listing was made of: the sessions as of a
// version of the manager, and the results as of a version of the store.
type listingKey struct {
	sessions, results uint64
	audits            bool
}

// listingKey reads the versions before the listing is made, so that a
// change during the making leaves the listing with an older key.
func (h *handler) listingKey() listingKey {
	key := listingKey{sessions: h.config.Sessions.ListVersion(), audits: h.currentAudits()}
	if h.config.Results != nil {
		key.results = h.config.Results.Version()
	}
	return key
}

// listing keeps the last answer of GET /v1/sessions, which clients poll
// and mostly find unchanged.
type listing struct {
	mu     sync.Mutex
	key    listingKey
	answer tagged
	// due is when the answer may change with time alone.
	due time.Time
	ok  bool
}

// get returns the answer for key as of now, making it with list unless
// the last answer was made for key and is not due.
func (l *listing) get(
	key listingKey,
	now time.Time,
	list func(time.Time) ([]session.Info, time.Time, error),
) (tagged, error) {
	l.mu.Lock()
	if l.ok && l.key == key && now.Before(l.due) {
		answer := l.answer
		l.mu.Unlock()
		return answer, nil
	}
	l.mu.Unlock()
	infos, due, err := list(now)
	if err != nil {
		return tagged{}, err
	}
	answer, err := newTagged(infos)
	if err != nil {
		return tagged{}, err
	}
	l.mu.Lock()
	l.key, l.answer, l.due, l.ok = key, answer, earliest(due, now.Add(listingAge)), true
	l.mu.Unlock()
	return answer, nil
}
