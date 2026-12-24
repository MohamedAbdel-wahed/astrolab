<?php

declare(strict_types=1);

namespace Astrolab\Client;

use Astrolab\Exceptions\ProtocolError;
use Astrolab\Exceptions\RequestTooLarge;
use Astrolab\Support\ErrorMapper;
use Astrolab\Support\Json;

/**
 * The daemon wire protocol (`docs/architecture.md`): `u32` big-endian length, then that many bytes
 * of UTF-8 JSON. Pure functions; no I/O, so the framing is unit-testable on its own.
 */
final class Protocol
{
    public const VERSION = 1;

    /** Request frames are capped at 256 KiB; the daemon closes the connection on a longer one. */
    public const MAX_REQUEST_BYTES = 262_144;

    public const OPS = ['query', 'export', 'ingest', 'compact', 'aggregate', 'prune', 'ping', 'version', 'entries'];

    /** Ops that may rightly run for minutes: the client waits `engine.maintenance_timeout_ms`. */
    public const MAINTENANCE = ['compact', 'aggregate', 'prune'];

    /** Ops that are safe to repeat: a retry over another transport cannot double-apply them. */
    public const IDEMPOTENT = ['query', 'ping', 'version', 'entries'];

    public static function newId(): string
    {
        return bin2hex(random_bytes(12));
    }

    /**
     * The JSON body of a request (no length prefix).
     *
     * @param  array<mixed>  $payload
     */
    public static function encodeRequest(string $op, array $payload, string $id): string
    {
        if (! in_array($op, self::OPS, true)) {
            throw new ProtocolError(sprintf('Unknown op "%s".', $op));
        }

        $body = Json::encode(['protocol_version' => self::VERSION, 'id' => $id, 'op' => $op, 'payload' => $payload === [] ? new \stdClass : $payload]);
        if (strlen($body) > self::MAX_REQUEST_BYTES) {
            throw new RequestTooLarge(sprintf(
                'Request is %d bytes; the frame cap is %d (256 KiB). Narrow the spec or split the batch.',
                strlen($body),
                self::MAX_REQUEST_BYTES,
            ));
        }

        return $body;
    }

    /** Length prefix + body, ready to write to the socket. */
    public static function frame(string $body): string
    {
        return pack('N', strlen($body)).$body;
    }

    /**
     * Interpret a decoded response envelope. Returns the `result` object, or throws the exception
     * mapped from `error.code`.
     *
     * @param  array<mixed>  $envelope
     * @return array<mixed>
     */
    public static function parseEnvelope(array $envelope, string $expectedId): array
    {
        if (isset($envelope['id']) && $envelope['id'] !== $expectedId) {
            throw new ProtocolError('Response id does not match the request id.');
        }

        if (($envelope['ok'] ?? null) === false || (! array_key_exists('ok', $envelope) && isset($envelope['error']))) {
            $error = $envelope['error'] ?? null;
            if (! is_array($error)) {
                throw new ProtocolError('Engine reported a failure without an error object.');
            }

            throw ErrorMapper::fromErrorObject($error);
        }

        if (($envelope['ok'] ?? null) !== true || ! isset($envelope['result']) || ! is_array($envelope['result'])) {
            throw new ProtocolError('Engine response is neither a success nor a failure envelope.');
        }

        return $envelope['result'];
    }
}
