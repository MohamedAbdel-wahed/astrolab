<?php

declare(strict_types=1);

namespace Astrolab;

/**
 * The range the engine actually scanned (`meta.effective_window`). For a relative window it is the
 * ONLY place the answered instants appear, because the spec carried none.
 */
final class EffectiveWindow
{
    public function __construct(
        public readonly string $from,
        public readonly string $to,
    ) {}
}
