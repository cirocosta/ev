# Subscription realtime transport

This package adapts the wire and media mechanisms from Maple
`internal/realtime` at commit
`8df85d31d6c4d16932075fb1537b3b859c6e5b41`.
The subscription AVAS call payload, sideband context messages, voice catalog,
pure Go Opus configuration, RTP reordering, packet loss concealment, and codec
round-trip fixtures derive from that source.

ev took this package from gx (same author), which adapted it from Maple. It
owns its session lifecycle and takes credentials from a `TokenSource`; ev passes
its Codex subscription login (`llm.CodexCredentials`). It does not import Maple's
credential store, room orchestration, diagnostics, or logging framework.

`Connect` uses the subscription `gpt-live-1-codex` WebRTC call endpoint and the
`api.openai.com/v1/live/` sideband. This is not the public Realtime API.
Endpoint overrides are restricted to loopback test servers. HTTP redirects are
not followed. A 401 response permits one forced credential refresh.

The caller owns the returned `Session` and must call `Close(ctx)`.
`Connect` bounds startup to 30 seconds. `Close` initiates cleanup once, attempts
one second of protocol finalization, and waits at most two seconds or the caller's
deadline. If joining times out, cleanup continues; another `Close` can wait again.
A sideband failure ends the session; writes are not replayed or reconnected.

Consume both `Events()` and `AudioEvents()` while the session is active.
Speech-start events use `EventSpeechStarted`, allowing the caller to interrupt
queued playback. `SendAudio` accepts exactly 960 bytes of PCM16 little-endian
mono audio at 24 kHz, representing 20 ms. Output audio uses the same format.
No audio-device ownership belongs to this package.

The offline integration test uses a loopback Pion peer, a Gorilla sideband, and
synthetic PCM. It does not require a microphone or a live subscription call.
