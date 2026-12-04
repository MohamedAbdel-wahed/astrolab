<?php

declare(strict_types=1);

namespace Astrolab;

/**
 * A named, reusable query. Subclass it in `app/Reports` and implement `query()`:
 *
 *     class DailyRevenue extends Report
 *     {
 *         public function query(Query $q): Query
 *         {
 *             return $q->events('order_paid')->sum('amount')->groupBy('city')->daily();
 *         }
 *     }
 *
 * It is resolved by kebab-case class basename: `DailyRevenue` -> `daily-revenue`. The time window
 * is NOT part of the report; the caller chooses it: `Astrolab::report('daily-revenue')->lastDays(30)`.
 */
abstract class Report
{
    abstract public function query(Query $q): Query;

    /**
     * `DailyRevenue` -> `daily-revenue`; `HTTPErrors` -> `http-errors`; `Q4Revenue` -> `q4-revenue`.
     * Accepts a fully qualified class name.
     */
    public static function nameFor(string $class): string
    {
        $basename = str_contains($class, '\\') ? substr($class, (int) strrpos($class, '\\') + 1) : $class;

        $kebab = preg_replace('/(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])/', '-', $basename) ?? $basename;

        return strtolower(str_replace('_', '-', $kebab));
    }
}
