<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** Two report classes resolve to the same kebab-case name. Never last-one-wins. */
final class ReportNameCollision extends AstrolabException
{
    public function __construct(
        public readonly string $name,
        public readonly string $firstClass,
        public readonly string $secondClass,
    ) {
        parent::__construct(sprintf(
            'Report name "%s" is claimed by both %s and %s. Rename one of the classes.',
            $name,
            $firstClass,
            $secondClass,
        ));
    }
}
