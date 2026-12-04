<?php

declare(strict_types=1);

namespace Astrolab\Support;

use DateTimeImmutable;
use DateTimeInterface;
use DateTimeZone;
use Astrolab\Exceptions\InvalidQuery;

/**
 * Instants on the wire are RFC 3339 with an explicit offset (decision A1).
 *
 * This class FORMATS and VALIDATES an instant the caller already chose. It never converts between
 * zones, rounds to a bucket, or computes "30 days ago": that is the core's job alone (A3, D16).
 */
final class Rfc3339
{
    private const SHAPE = '/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?(Z|[+-]\d{2}:\d{2})$/D';

    /**
     * Render a DateTimeInterface keeping its own offset; `Z` for a zero offset.
     */
    public static function format(DateTimeInterface $at): string
    {
        $out = $at->format('Y-m-d\TH:i:s');
        $micros = (int) $at->format('u');
        if ($micros !== 0) {
            $out .= '.'.rtrim(sprintf('%06d', $micros), '0');
        }

        return $out.($at->getOffset() === 0 ? 'Z' : $at->format('P'));
    }

    /**
     * Accept an RFC 3339 string verbatim (after checking it), or format a DateTimeInterface.
     */
    public static function from(DateTimeInterface|string $at, string $what): string
    {
        if ($at instanceof DateTimeInterface) {
            return self::format($at);
        }

        if (strlen($at) > 40 || preg_match(self::SHAPE, $at) !== 1 || self::parse($at) === null) {
            throw new InvalidQuery(sprintf(
                '%s must be an RFC 3339 instant with an explicit offset, e.g. 2026-11-04T00:00:00Z.',
                $what,
            ), 'spec_invalid');
        }

        return $at;
    }

    public static function parse(string $rfc3339): ?DateTimeImmutable
    {
        // 'u' takes at most six digits; RFC 3339 allows more. Truncate for the validity check only.
        $rfc3339 = preg_replace('/(\.\d{6})\d+/', '$1', $rfc3339) ?? $rfc3339;
        $parsed = DateTimeImmutable::createFromFormat(
            str_contains($rfc3339, '.') ? 'Y-m-d\TH:i:s.uP' : 'Y-m-d\TH:i:sP',
            $rfc3339,
            new DateTimeZone('UTC'),
        );
        $errors = DateTimeImmutable::getLastErrors();

        if ($parsed === false || ($errors !== false && ($errors['warning_count'] > 0 || $errors['error_count'] > 0))) {
            return null;
        }

        return $parsed;
    }

    /** The current instant in UTC with microseconds, e.g. `2026-12-04T09:30:17.123456Z`. */
    public static function now(): string
    {
        $micro = microtime(true);
        $seconds = (int) $micro;

        return gmdate('Y-m-d\TH:i:s', $seconds).sprintf('.%06dZ', (int) (($micro - $seconds) * 1_000_000));
    }
}
