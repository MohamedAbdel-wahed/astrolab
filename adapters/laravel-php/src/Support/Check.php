<?php

declare(strict_types=1);

namespace Astrolab\Support;

/** One doctor result. WARN never fails the run; FAIL does. */
final class Check
{
    public const PASS = 'PASS';

    public const WARN = 'WARN';

    public const FAIL = 'FAIL';

    public function __construct(
        public readonly string $status,
        public readonly string $name,
        public readonly string $message = '',
    ) {}
}
