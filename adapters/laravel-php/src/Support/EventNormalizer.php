<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\InvalidFieldName;
use Astrolab\Exceptions\InvalidMoney;
use Astrolab\Exceptions\InvalidSpec;
use DateTimeInterface;

/**
 * Turns `track($name, $props)` into the core's `IncomingEvent` shape, and applies the checks that
 * are cheap, local and contractual. Shared by the real client and the fake, so the fake cannot
 * accept a call the real one would refuse.
 *
 * It deliberately does NOT redact, truncate, allowlist or size-limit anything: those are core
 * responsibilities (Principle I), and a second PHP implementation would be the first place a bug
 * leaks PII. The batch is sent as-is and the core decides.
 */
final class EventNormalizer
{
    /** Identity columns live beside `properties` in the core's IncomingEvent, not inside it. */
    private const IDENTITY = ['user_id', 'session_id', 'anon_id'];

    /** Reserved column names a property may never take (semantics sections 8 and 15). */
    private const REJECTED = ['event', 'ingest_seq', 'writer_id'];

    /**
     * @param  array<string, mixed>  $properties
     * @param  list<string>  $moneyFields  Declared money fields; each must be an integer.
     * @return array<string, mixed> `{event, ts, [user_id|session_id|anon_id], properties}`
     */
    public static function normalize(string $name, array $properties, array $moneyFields = [], ?string $now = null): array
    {
        if (! Name::isValid($name)) {
            throw new InvalidFieldName(sprintf('Invalid event name "%s": names must match ^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$.', self::printable($name)), 'spec_invalid');
        }

        $event = ['event' => $name, 'ts' => $now ?? Rfc3339::now()];

        foreach ($properties as $key => $value) {
            $key = (string) $key;

            if (in_array($key, self::REJECTED, true)) {
                throw new InvalidSpec(sprintf('"%s" is a reserved column and cannot be a property (it would shadow the real field).', $key), 'spec_invalid', ['reason' => 'reserved_column_collision']);
            }

            if ($key === 'ts') {
                if (! is_string($value) && ! $value instanceof DateTimeInterface) {
                    throw new InvalidSpec('"ts" must be an RFC 3339 string or a DateTimeInterface.', 'spec_invalid');
                }
                $event['ts'] = Rfc3339::from($value, 'The "ts" property');

                continue;
            }

            if (in_array($key, self::IDENTITY, true)) {
                if ($value !== null && ! is_string($value) && ! is_int($value)) {
                    throw new InvalidSpec(sprintf('"%s" must be a string or integer.', $key), 'spec_invalid');
                }
                $event[$key] = $value === null ? null : (string) $value;

                continue;
            }

            $event['properties'][$key] = $value instanceof DateTimeInterface ? Rfc3339::format($value) : $value;
        }

        foreach ($moneyFields as $field) {
            if (array_key_exists($field, $event['properties'] ?? []) && $event['properties'][$field] !== null && (! is_int($event['properties'][$field]))) {
                throw new InvalidMoney(sprintf(
                    '"%s" is a declared money field and must be an integer count of minor units (450.75 is 45075). '
                    .'Floats and numeric strings are never rounded or coerced.',
                    $field,
                ), 'money_must_be_minor_units', ['field' => $field]);
            }
        }

        $event['properties'] ??= [];

        return $event;
    }

    private static function printable(string $value): string
    {
        return mb_check_encoding($value, 'UTF-8') ? mb_substr($value, 0, 40, 'UTF-8') : '(invalid UTF-8)';
    }
}
