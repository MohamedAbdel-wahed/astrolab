<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Exceptions\ProtocolError;
use JsonException;

/**
 * The only place this package touches the JSON codec, so the settings that matter are set once.
 */
final class Json
{
    /**
     * Encode a spec or frame. Throws InvalidSpec on NaN/INF or malformed UTF-8 rather than emitting
     * `false` or a permissive approximation (semantics section 14).
     *
     * @param  array<mixed>  $value
     */
    public static function encode(array $value): string
    {
        // serialize_precision is a php.ini setting a host may have changed to 17, which would turn
        // 0.95 into 0.94999999999999996. Pin the shortest-roundtrip form for the duration.
        $previous = ini_get('serialize_precision');
        ini_set('serialize_precision', '-1');

        try {
            return json_encode($value, JSON_THROW_ON_ERROR | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE);
        } catch (JsonException $e) {
            throw new InvalidSpec('Value cannot be encoded as JSON: '.$e->getMessage(), 'spec_invalid', [], $e);
        } finally {
            if ($previous !== false) {
                ini_set('serialize_precision', $previous);
            }
        }
    }

    /**
     * Decode an engine response. Integers beyond the platform int stay exact STRINGS
     * (JSON_BIGINT_AS_STRING) instead of silently becoming floats; money itself arrives as a
     * string anyway (semantics section 11).
     *
     * @return array<mixed>
     */
    public static function decode(string $json): array
    {
        try {
            $decoded = json_decode($json, true, 512, JSON_THROW_ON_ERROR | JSON_BIGINT_AS_STRING);
        } catch (JsonException $e) {
            throw new ProtocolError('Engine response is not valid JSON: '.$e->getMessage(), null, [], $e);
        }

        if (! is_array($decoded)) {
            throw new ProtocolError('Engine response is not a JSON object.');
        }

        return $decoded;
    }
}
