package astrolab

// A Response is one answer, and which transport produced it.
type Response struct {
	// Result is the engine's `result` object. Its numbers are json.Number; see [DecodeResult].
	Result map[string]any
	// Transport is "socket" or "cli".
	Transport string
	// FallbackReason is set when the daemon was unreachable and the CLI answered instead. A
	// fallback is REPORTED, never hidden: it changes the latency and the concurrency limits in
	// force, so a caller that cares can see it.
	FallbackReason string
}

// A Transport carries one request to the engine and returns its result.
type Transport interface {
	Send(op string, payload map[string]any) (*Response, error)
}
