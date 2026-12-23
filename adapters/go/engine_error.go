package astrolab

import (
	"bytes"
	"encoding/json"
	"fmt"
)

// The engine's closed error codes. A caller switches on one of these; nothing in this package
// ever parses a message.
const (
	CodeSourceUnknown              = "source_unknown"
	CodePathRefused                = "path_refused"
	CodeLimitExceeded              = "limit_exceeded"
	CodeTimeout                    = "timeout"
	CodeTooBusy                    = "too_busy"
	CodeResultTooLarge             = "result_too_large"
	CodeMoneyMustBeMinorUnits      = "money_must_be_minor_units"
	CodeArithmeticOverflow         = "arithmetic_overflow"
	CodeFieldNotAllowed            = "field_not_allowed"
	CodeEngineUnavailable          = "engine_unavailable"
	CodeSecurityNotConfigured      = "security_not_configured"
	CodeProtocolVersionUnsupported = "protocol_version_unsupported"
	CodeAnalysisUnsupported        = "analysis_unsupported"
	CodeNumericFieldRequired       = "numeric_field_required"
	CodeFirstSeenUnavailable       = "first_seen_unavailable"
	CodeIOError                    = "io_error"
	CodeCompactionLocked           = "compaction_locked"
	CodeInvalidRequest             = "invalid_request"
	CodeUsageError                 = "usage_error"
	CodeManifestCorrupt            = "manifest_corrupt"
	CodeInternalError              = "internal_error"
)

// An EngineError is a failure the engine reported, with its code and details carried through
// unchanged. Details never contain a path or a filename: the engine omits those by construction
// (decision A22), so this type cannot leak one either.
type EngineError struct {
	// Code is the engine's closed error code.
	Code string
	// Message is the engine's own message.
	Message string
	// Details is the error's `details` object, verbatim. Its numbers are json.Number.
	Details map[string]any
}

func (e *EngineError) Error() string {
	if e.Message == "" {
		return e.Code
	}
	return fmt.Sprintf("%s: %s", e.Code, e.Message)
}

// Is lets errors.Is match on the code alone: errors.Is(err, &EngineError{Code: CodeTooBusy}).
func (e *EngineError) Is(target error) bool {
	other, ok := target.(*EngineError)
	return ok && other.Code == e.Code && other.Message == ""
}

func engineError(raw map[string]any) error {
	e := &EngineError{Details: map[string]any{}}
	if code, ok := raw["code"].(string); ok {
		e.Code = code
	} else {
		return &ProtocolError{Message: "the engine reported an error without a code."}
	}
	if message, ok := raw["message"].(string); ok {
		e.Message = message
	}
	if details, ok := raw["details"].(map[string]any); ok {
		e.Details = details
	}
	return e
}

// An UnavailableError means no answer was obtained from this transport.
type UnavailableError struct {
	// Message says what went wrong.
	Message string
	// RequestMayHaveBeenDelivered is true when bytes were already written when the failure
	// happened. A non-idempotent op must NOT then be retried over another transport: the daemon
	// may have applied it, and a retry would duplicate events.
	RequestMayHaveBeenDelivered bool
	// Err is the underlying cause, if any.
	Err error
}

func (e *UnavailableError) Error() string { return e.Message }

func (e *UnavailableError) Unwrap() error { return e.Err }

// A ProtocolError means the bytes on the wire were not a response this version understands.
type ProtocolError struct {
	// Message says what was wrong with the response.
	Message string
}

func (e *ProtocolError) Error() string { return e.Message }

// A RequestTooLargeError means the request exceeded the 256 KiB frame cap, and was not sent.
type RequestTooLargeError struct {
	// Size is the encoded request size in bytes.
	Size int
	// Cap is the frame cap in bytes.
	Cap int
}

func (e *RequestTooLargeError) Error() string {
	return fmt.Sprintf("the request is %d bytes; the frame cap is %d (256 KiB). Narrow the spec or split the batch.", e.Size, e.Cap)
}

// A ResultTooLargeError means the engine announced a response larger than the configured cap. The
// body is never read: that is the point of announcing the length first.
type ResultTooLargeError struct {
	// Announced is the length the engine said it would send.
	Announced int
	// Cap is the configured ceiling.
	Cap int
}

func (e *ResultTooLargeError) Error() string {
	return fmt.Sprintf("the engine announced a %d byte response; the configured cap is %d.", e.Announced, e.Cap)
}

func encodeJSON(v any) ([]byte, error) {
	var buf bytes.Buffer
	encoder := json.NewEncoder(&buf)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(v); err != nil {
		return nil, err
	}
	return bytes.TrimRight(buf.Bytes(), "\n"), nil
}
