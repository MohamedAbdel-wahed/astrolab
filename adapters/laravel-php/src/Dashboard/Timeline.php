<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\EffectiveWindow;
use Carbon\CarbonImmutable;

/**
 * The time axis of a chart. The engine returns only the buckets that have rows; a chart that left
 * the others out would draw a quiet week as if it had not happened.
 */
final class Timeline
{
    private const MAX_POINTS = 750;

    /**
     * Every bucket of the window, in order. The rows' own buckets if the window cannot be filled in.
     *
     * @param  list<string>  $present  The buckets that have rows.
     * @return list<CarbonImmutable>
     */
    public static function buckets(array $present, string $bucket, string $timezone, ?EffectiveWindow $window): array
    {
        $rows = array_map(static fn (string $at): CarbonImmutable => CarbonImmutable::parse($at)->setTimezone($timezone), array_values(array_unique($present)));
        usort($rows, static fn (CarbonImmutable $a, CarbonImmutable $b): int => $a <=> $b);
        if ($rows === [] || $window === null) {
            return $rows;
        }

        $from = CarbonImmutable::parse($window->from);
        $to = CarbonImmutable::parse($window->to);
        $points = [$rows[0]];
        // The first bucket can begin before the window does.
        for ($n = 1; $points[0] > $from; $n++) {
            array_unshift($points, self::step($rows[0], $bucket, -$n));
            if (count($points) > self::MAX_POINTS) {
                return $rows;
            }
        }
        for ($n = 1; ($next = self::step($rows[0], $bucket, $n)) < $to; $n++) {
            $points[] = $next;
            if (count($points) > self::MAX_POINTS) {
                return $rows;
            }
        }

        // Every row must have its place. If one does not, the rows are right and this is wrong.
        $known = array_flip(array_map(static fn (CarbonImmutable $at): int => $at->getTimestamp(), $points));
        foreach ($rows as $row) {
            if (! isset($known[$row->getTimestamp()])) {
                return $rows;
            }
        }

        return $points;
    }

    public static function label(CarbonImmutable $at, string $bucket): string
    {
        return $at->format(match ($bucket) {
            'minute', 'five_minutes', 'fifteen_minutes', 'hour' => 'H:i',
            'month', 'quarter' => 'M Y',
            'year' => 'Y',
            default => 'j M',
        });
    }

    public static function longLabel(CarbonImmutable $at, string $bucket): string
    {
        return $at->format(match ($bucket) {
            'minute', 'five_minutes', 'fifteen_minutes', 'hour' => 'D j M, H:i',
            'month', 'quarter' => 'F Y',
            'year' => 'Y',
            default => 'D j M Y',
        });
    }

    private static function step(CarbonImmutable $at, string $bucket, int $n): CarbonImmutable
    {
        return match ($bucket) {
            // Real time, so an hour that a clock change skips or repeats is neither lost nor doubled.
            'minute' => $at->addRealMinutes($n),
            'five_minutes' => $at->addRealMinutes(5 * $n),
            'fifteen_minutes' => $at->addRealMinutes(15 * $n),
            'hour' => $at->addRealHours($n),
            'week' => $at->addDays(7 * $n),
            'month' => $at->addMonthsNoOverflow($n),
            'quarter' => $at->addMonthsNoOverflow(3 * $n),
            'year' => $at->addYearsNoOverflow($n),
            default => $at->addDays($n),
        };
    }
}
