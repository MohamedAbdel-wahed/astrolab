package astrolab

import (
	"bytes"
	"crypto/rand"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
)

// The daemon wire protocol (docs/architecture.md): a u32 big-endian length, then that many bytes
// of UTF-8 JSON. The functions here are pure, so the framing is testable without a socket.
const (
	// ProtocolVersion is the only version this package speaks. There is no negotiation by
	// guessing: a daemon that does not know it answers protocol_version_unsupported.
	ProtocolVersion = 1
	// MaxRequestBytes caps a request frame at 256 KiB. The daemon closes the connection on a
	// longer one, so an oversized request is refused here before the socket is touched.
	MaxRequestBytes = 262144
	// DefaultMaxResponseBytes caps what a client will read into memory.
	DefaultMaxResponseBytes = 8388608
)

// Ops is the closed set of operations. A string that is not one of these never reaches the wire.
var Ops = []string{"query", "export", "ingest", "compact", "aggregate", "prune", "ping", "version", "entries"}

// IdempotentOps are the operations a retry cannot double-apply.
var IdempotentOps = []string{"query", "ping", "version", "entries"}

func knownOp(op string) bool {
	for _, candidate := range Ops {
		if candidate == op {
			return true
		}
	}
	return false
}

func idempotent(op string) bool {
	for _, candidate := range IdempotentOps {
		if candidate == op {
			return true
		}
	}
	return false
}

// newID returns a request id. It is echoed by the daemon and checked on the way back, so a reply
// from a previous, timed-out request cannot be read as the answer to this one.
func newID() (string, error) {
	buf := make([]byte, 12)
	if _, err := rand.Read(buf); err != nil {
		return "", &ProtocolError{Message: "no randomness available for a request id: " + err.Error()}
	}
	return hex.EncodeToString(buf), nil
}

// EncodeRequest returns the JSON body of a request, without the length prefix.
func EncodeRequest(op string, payload map[string]any, id string) ([]byte, error) {
	if !knownOp(op) {
		return nil, &ProtocolError{Message: fmt.Sprintf("unknown op %s.", show(op))}
	}
	if payload == nil {
		payload = map[string]any{}
	}
	body, err := marshal(map[string]any{
		"protocol_version": ProtocolVersion,
		"id":               id,
		"op":               op,
		"payload":          payload,
	})
	if err != nil {
		return nil, err
	}
	if len(body) > MaxRequestBytes {
		return nil, &RequestTooLargeError{Size: len(body), Cap: MaxRequestBytes}
	}
	return body, nil
}

// Frame prefixes a body with its u32 big-endian length.
func Frame(body []byte) []byte {
	out := make([]byte, 4+len(body))
	binary.BigEndian.PutUint32(out[:4], uint32(len(body)))
	copy(out[4:], body)
	return out
}

// ParseEnvelope interprets a response envelope and returns its `result`, or the error the engine
// reported. An id that does not match the request is a protocol error, never a result.
func ParseEnvelope(body []byte, expectedID string) (map[string]any, error) {
	var envelope map[string]any
	if err := decodeJSON(body, &envelope); err != nil {
		return nil, &ProtocolError{Message: "the engine sent a response that is not JSON: " + err.Error()}
	}

	if id, ok := envelope["id"].(string); ok && id != expectedID {
		return nil, &ProtocolError{Message: "response id does not match the request id."}
	}

	ok, hasOK := envelope["ok"].(bool)
	_, hasError := envelope["error"]
	if (hasOK && !ok) || (!hasOK && hasError) {
		raw, isObject := envelope["error"].(map[string]any)
		if !isObject {
			return nil, &ProtocolError{Message: "the engine reported a failure without an error object."}
		}
		return nil, engineError(raw)
	}

	if !hasOK || !ok {
		return nil, &ProtocolError{Message: "the engine response is neither a success nor a failure envelope."}
	}
	result, isObject := envelope["result"].(map[string]any)
	if !isObject {
		return nil, &ProtocolError{Message: "the engine response has no result object."}
	}
	return result, nil
}

// decodeJSON is json.Unmarshal with numbers kept as json.Number: decoding into float64 silently
// corrupts an integer above 2^53 (semantics §11). Like Unmarshal, it refuses anything but
// whitespace after the document.
func decodeJSON(data []byte, v any) error {
	decoder := json.NewDecoder(bytes.NewReader(data))
	decoder.UseNumber()
	if err := decoder.Decode(v); err != nil {
		return err
	}
	if _, err := decoder.Token(); !errors.Is(err, io.EOF) {
		return errors.New("unexpected content after the JSON document")
	}
	return nil
}

// marshal encodes without HTML escaping, so a value travels as the bytes the caller wrote.
func marshal(v any) ([]byte, error) {
	out, err := encodeJSON(v)
	if err != nil {
		return nil, &ProtocolError{Message: "cannot encode the request as JSON: " + err.Error()}
	}
	return out, nil
}
