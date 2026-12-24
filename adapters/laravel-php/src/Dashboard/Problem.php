<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

/** One thing on the Health page: what is wrong, why it matters, and what to do. */
final class Problem
{
    /** @param  list<array{string, ?string}>  $steps  What to do, and the line to run or to write. */
    public function __construct(
        public readonly string $status,
        public readonly string $key,
        public readonly string $title,
        public readonly string $why,
        public readonly array $steps,
    ) {}
}
