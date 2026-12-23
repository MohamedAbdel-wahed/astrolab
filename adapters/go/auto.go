package astrolab

import (
	"context"
	"errors"
)

// A Logger is the minimal logging surface this package needs; *log.Logger satisfies it.
type Logger interface {
	Printf(format string, v ...any)
}

// AutoTransport implements `engine.mode = "auto"`: the daemon if it is reachable, otherwise the
// CLI, and "never silently neither".
//
// A fallback is REPORTED, not hidden — it lands in Response.FallbackReason and is logged.
type AutoTransport struct {
	// Socket is tried first.
	Socket Transport
	// CLI answers when the socket cannot.
	CLI Transport
	// Log, when set, records every fallback.
	Log Logger
}

// Send tries the daemon, then the CLI.
func (t *AutoTransport) Send(op string, payload map[string]any) (*Response, error) {
	return t.SendContext(context.Background(), op, payload)
}

// SendContext is Send, but stops waiting when ctx ends, and then tries nothing else.
func (t *AutoTransport) SendContext(ctx context.Context, op string, payload map[string]any) (*Response, error) {
	response, err := sendContext(ctx, t.Socket, op, payload)
	if err == nil {
		return response, nil
	}

	var unavailable *UnavailableError
	if !errors.As(err, &unavailable) || ctx.Err() != nil {
		// A real engine answer — a limit, a timeout, a bad spec — is the answer. Retrying it
		// over the CLI would only ask the same question again and double the work.
		return nil, err
	}

	// A non-idempotent op is only retried when the socket failed BEFORE any byte was written.
	// After that the daemon may already have applied it, and a retry would duplicate events.
	if !idempotent(op) && unavailable.RequestMayHaveBeenDelivered {
		return nil, unavailable
	}

	if t.Log != nil {
		t.Log.Printf("astrolab: daemon unavailable, falling back to the CLI (op=%s): %s", op, unavailable.Message)
	}

	cliResponse, cliErr := sendContext(ctx, t.CLI, op, payload)
	if cliErr != nil {
		var cliUnavailable *UnavailableError
		if errors.As(cliErr, &cliUnavailable) {
			return nil, &UnavailableError{
				Message: "no Astrolab transport is available. Daemon: " + unavailable.Message +
					" CLI: " + cliUnavailable.Message,
				// The CLI may have applied the request even though the daemon never saw it.
				RequestMayHaveBeenDelivered: cliUnavailable.RequestMayHaveBeenDelivered,
				Err:                         cliErr,
			}
		}
		return nil, cliErr
	}

	cliResponse.FallbackReason = unavailable.Message
	return cliResponse, nil
}
