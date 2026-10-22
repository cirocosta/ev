package llm

import (
	"context"
	"errors"
	"io"
	"math/rand/v2"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"syscall"
	"time"
)

const maxAttempts = 5

// errCredentialsRefreshed permits a counted retry after successful auth repair.
var errCredentialsRefreshed = errors.New("Codex credentials refreshed; retry the request")

// retryBackoff doubles per retry with 10% jitter to spread simultaneous retries.
// tests shorten it.
var retryBackoff = 200 * time.Millisecond

// retryDelay only applies before output. a lost response may duplicate provider
// computation, but cannot replay output or execute a tool twice. the caller
// checks its context: a transport timeout can leave that context live.
func retryDelay(attempt int, err error, refresh bool) (time.Duration, bool) {
	if err == nil || attempt >= maxAttempts || errors.Is(err, context.Canceled) ||
		errors.Is(err, ErrContextLimit) {
		return 0, false
	}
	if refresh {
		return 0, true
	}
	backoff := time.Duration(float64(retryBackoff<<(attempt-1)) * (0.9 + 0.2*rand.Float64()))
	var fault *apiError
	if !errors.As(err, &fault) {
		return backoff, retryTransport(err)
	}
	if fault.status == 0 {
		return backoff, retryStatuslessCode(fault.code)
	}
	if fault.status != http.StatusTooManyRequests && (fault.status < 500 || fault.status > 599) {
		return 0, false
	}
	seconds, parseErr := strconv.Atoi(fault.retryAfter)
	if parseErr != nil || seconds < 0 {
		return backoff, true
	}
	return time.Duration(min(seconds, 10)) * time.Second, true
}

// retryStatuslessCode decides a retry for a stream fault that carries a
// code but no HTTP status. Some providers, OpenRouter included, report
// mid-stream rate limits and upstream failures as a bare numeric code.
// Safe to retry only when no output was observed, which callers check.
func retryStatuslessCode(code string) bool {
	if code == "server_is_overloaded" {
		return true
	}
	n, err := strconv.Atoi(code)
	return err == nil && (n == http.StatusTooManyRequests || n >= 500)
}

func retryTransport(err error) bool {
	// these wrappers implement net.Error even for permanent configuration or
	// certificate errors. classify their causes instead.
	var request *url.Error
	if errors.As(err, &request) {
		err = request.Err
	}
	var op *net.OpError
	if errors.As(err, &op) {
		err = op.Err
	}
	var dns *net.DNSError
	if errors.As(err, &dns) {
		return dns.IsTimeout || dns.IsTemporary
	}
	var network net.Error
	if errors.As(err, &network) && network.Timeout() {
		return true
	}
	for _, transient := range []error{
		io.EOF, io.ErrUnexpectedEOF, errStreamRead,
		syscall.ECONNREFUSED, syscall.ECONNRESET, syscall.ECONNABORTED,
		syscall.EPIPE, syscall.ENETUNREACH, syscall.EHOSTUNREACH, syscall.ETIMEDOUT,
	} {
		if errors.Is(err, transient) {
			return true
		}
	}
	return false
}

func waitRetry(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
	case <-timer.C:
	}
	return ctx.Err()
}

// Transient reports failures safe to retry for a summary-only request.
func Transient(err error) bool {
	if errors.Is(err, errCredentialsRefreshed) ||
		errors.Is(err, context.DeadlineExceeded) || errors.Is(err, io.EOF) ||
		errors.Is(err, io.ErrUnexpectedEOF) || errors.Is(err, errStreamRead) {
		return true
	}
	var fault *apiError
	if errors.As(err, &fault) &&
		(fault.status >= 500 || fault.status == http.StatusRequestTimeout) {
		return true
	}
	var transport net.Error
	if errors.As(err, &transport) {
		return true
	}
	_, retry := retryDelay(1, err, false)
	return retry
}
