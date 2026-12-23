package astrolab

import (
	"context"
	"encoding/binary"
	"io"
	"net"
	"time"
)

// SocketTransport talks to `astrolab daemon` over a Unix domain socket, one connection per
// request.
type SocketTransport struct {
	// Path is the socket path. The daemon creates it 0600, with the mode set before bind().
	Path string
	// ConnectTimeout bounds the connect only, so an absent daemon is detected in milliseconds.
	ConnectTimeout time.Duration
	// ReadTimeout bounds waiting for the answer.
	ReadTimeout time.Duration
	// MaintenanceTimeout bounds it for compact, aggregate and prune. Zero means one hour.
	MaintenanceTimeout time.Duration
	// MaxResponseBytes caps what is read into memory. Zero means DefaultMaxResponseBytes.
	MaxResponseBytes int
}

// NewSocketTransport returns a transport with the documented defaults.
func NewSocketTransport(path string) *SocketTransport {
	return &SocketTransport{
		Path:               path,
		ConnectTimeout:     250 * time.Millisecond,
		ReadTimeout:        6 * time.Second,
		MaintenanceTimeout: maintenanceTimeout,
		MaxResponseBytes:   DefaultMaxResponseBytes,
	}
}

// Send encodes the request, writes one frame and reads one frame back.
func (t *SocketTransport) Send(op string, payload map[string]any) (*Response, error) {
	return t.SendContext(context.Background(), op, payload)
}

// SendContext is Send, but stops waiting when ctx ends. The daemon is not told: what it has
// started, a compaction in particular, goes on.
func (t *SocketTransport) SendContext(ctx context.Context, op string, payload map[string]any) (*Response, error) {
	// Encode FIRST: an oversized request is refused before the socket is touched at all.
	id, err := newID()
	if err != nil {
		return nil, err
	}
	body, err := EncodeRequest(op, payload, id)
	if err != nil {
		return nil, err
	}
	frame := Frame(body)

	// sun_path is 108 bytes on Linux and 104 on macOS. Say so, rather than failing obscurely.
	if len(t.Path) > 103 {
		return nil, &UnavailableError{Message: "the socket path is longer than the OS limit for Unix sockets; shorten engine.socket."}
	}

	connectTimeout := t.ConnectTimeout
	if connectTimeout <= 0 {
		connectTimeout = 250 * time.Millisecond
	}
	dialer := net.Dialer{Timeout: connectTimeout}
	conn, err := dialer.DialContext(ctx, "unix", t.Path)
	if err != nil {
		if ctx.Err() != nil {
			return nil, stopped(ctx, false)
		}
		return nil, &UnavailableError{Message: "cannot connect to the Astrolab daemon socket.", Err: err}
	}
	defer conn.Close()

	readTimeout := t.ReadTimeout
	if readTimeout <= 0 {
		readTimeout = 6 * time.Second
	}
	if maintenance(op) {
		if readTimeout = t.MaintenanceTimeout; readTimeout <= 0 {
			readTimeout = maintenanceTimeout
		}
	}
	if err := conn.SetDeadline(time.Now().Add(readTimeout)); err != nil {
		return nil, &UnavailableError{Message: "cannot set a deadline on the daemon connection.", Err: err}
	}

	// A deadline in the past ends a write or a read that is waiting. It is registered after the
	// deadline above, which would otherwise replace it.
	defer context.AfterFunc(ctx, func() { _ = conn.SetDeadline(time.Unix(1, 0)) })()

	written, err := conn.Write(frame)
	if err != nil {
		if ctx.Err() != nil {
			return nil, stopped(ctx, written > 0)
		}
		return nil, &UnavailableError{
			Message:                     "lost the daemon connection while sending the request.",
			RequestMayHaveBeenDelivered: written > 0,
			Err:                         err,
		}
	}

	header := make([]byte, 4)
	if _, err := io.ReadFull(conn, header); err != nil {
		return nil, readFailure(ctx, err)
	}
	length := int(binary.BigEndian.Uint32(header))

	limit := t.MaxResponseBytes
	if limit <= 0 {
		limit = DefaultMaxResponseBytes
	}
	if length > limit {
		// The body is never read: announcing the length first exists so a bug- or
		// attacker-sized response cannot be pulled into memory before anyone checks it.
		return nil, &ResultTooLargeError{Announced: length, Cap: limit}
	}
	if length == 0 {
		return nil, &ProtocolError{Message: "the daemon sent an empty frame."}
	}

	responseBody := make([]byte, length)
	if _, err := io.ReadFull(conn, responseBody); err != nil {
		return nil, readFailure(ctx, err)
	}

	result, err := ParseEnvelope(responseBody, id)
	if err != nil {
		return nil, err
	}
	return &Response{Result: result, Transport: "socket"}, nil
}

// readFailure is a failure after the request was sent.
func readFailure(ctx context.Context, err error) error {
	if ctx.Err() != nil {
		return stopped(ctx, true)
	}
	message := "the Astrolab daemon closed the connection before a full response arrived."
	if netErr, ok := err.(net.Error); ok && netErr.Timeout() {
		message = "the Astrolab daemon did not answer within the read timeout."
	}
	return &UnavailableError{Message: message, RequestMayHaveBeenDelivered: true, Err: err}
}
