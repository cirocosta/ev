package api

// API identifies the HTTP protocol version and its common headers and errors.
const (
	API               = 7
	HeaderClient      = "X-Ev-Client"
	CodeConflict      = "conflict"
	CodeInvalid       = "invalid"
	CodeNotFound      = "not_found"
	CodeNotController = "not_controller"
	CodeClosed        = "closed"
	CodeCursor        = "cursor"
	CodeUnauthorized  = "unauthorized"
	CodeForbidden     = "forbidden"
	CodeUnavailable   = "unavailable"
)
