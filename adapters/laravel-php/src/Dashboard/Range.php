<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Query;

/** The time ranges the dashboard offers. */
final class Range
{
    public const OPTIONS = ['24h' => 'Last 24 hours', '7d' => 'Last 7 days', '30d' => 'Last 30 days', '90d' => 'Last 90 days'];

    private function __construct(public readonly string $key) {}

    /** Anything that is not one of the options is the default: a range is not worth an error page. */
    public static function from(mixed $key): self
    {
        return new self(is_string($key) && isset(self::OPTIONS[$key]) ? $key : '7d');
    }

    public function label(): string
    {
        return self::OPTIONS[$this->key];
    }

    public function applyTo(Query $query): Query
    {
        return $this->key === '24h' ? $query->lastHours(24) : $query->lastDays((int) $this->key);
    }

    /** `hour` or `day`: the step that gives a readable number of columns. */
    public function bucket(): string
    {
        return $this->key === '24h' ? 'hour' : 'day';
    }
}
