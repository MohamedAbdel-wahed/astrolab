<?php

namespace App\Console\Commands;

use DateTimeImmutable;
use DateTimeZone;

/** The `--days`, `--until` and `--seed` options both generators take. */
trait DemoOptions
{
    /** @return ?array{DateTimeImmutable, int, int} until, days, seed; null after printing why */
    private function demoOptions(): ?array
    {
        $utc = new DateTimeZone('UTC');
        $days = filter_var($this->option('days'), FILTER_VALIDATE_INT, ['options' => ['min_range' => 1, 'max_range' => 365]]);
        $seed = filter_var($this->option('seed'), FILTER_VALIDATE_INT);
        $text = $this->option('until') ?? (new DateTimeImmutable('now', $utc))->format('Y-m-d');
        $until = DateTimeImmutable::createFromFormat('!Y-m-d', $text, $utc);

        if ($days === false || $seed === false || $until === false || $until->format('Y-m-d') !== $text) {
            $this->components->error('--days must be 1 to 365, --seed an integer and --until a date like 2026-12-01.');

            return null;
        }

        return [$until, $days, $seed];
    }
}
