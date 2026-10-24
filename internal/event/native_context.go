package event

import portable "github.com/cirocosta/ev/sdk/go/event"

type (
	// ContextMessage describes a public source in a native request.
	ContextMessage = portable.ContextMessage
	// NativeContext is request metadata in a canonical prompt capture.
	NativeContext = portable.NativeContext
)
