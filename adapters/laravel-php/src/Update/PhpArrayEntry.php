<?php

declare(strict_types=1);

namespace Astrolab\Update;

/** One `'key' => value` of a {@see PhpArray}, as byte offsets into the file. */
final class PhpArrayEntry
{
    public function __construct(
        public readonly int $key,
        public readonly int $value,
        public readonly int $valueEnd,
        public readonly bool $comma,
        public readonly ?int $end,
        public readonly ?PhpArray $child,
    ) {}
}
