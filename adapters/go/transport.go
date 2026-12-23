package astrolab

import (
	"context"
	"time"
)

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

// maintenanceTimeout bounds compact, aggregate and prune where none is configured. They rewrite
// stored data, so the timeout of a query would cut them off.
const maintenanceTimeout = time.Hour

func maintenance(op string) bool { return op == "compact" || op == "aggregate" || op == "prune" }

// A contextSender is a Transport that can stop waiting when a context ends. Those of this package
// are.
type contextSender interface {
	SendContext(ctx context.Context, op string, payload map[string]any) (*Response, error)
}

// sendContext sends through transport, which stops waiting with ctx if it can.
func sendContext(ctx context.Context, transport Transport, op string, payload map[string]any) (*Response, error) {
	if sender, ok := transport.(contextSender); ok {
		return sender.SendContext(ctx, op, payload)
	}
	return transport.Send(op, payload)
}

// stopped is the failure of a request whose context ended. errors.Is finds the context's error.
func stopped(ctx context.Context, delivered bool) error {
	return &UnavailableError{
		Message:                     "stopped waiting for the Astrolab engine.",
		RequestMayHaveBeenDelivered: delivered,
		Err:                         ctx.Err(),
	}
}

// A Transport carries one request to the engine and returns its result.
type Transport interface {
	Send(op string, payload map[string]any) (*Response, error)
}
