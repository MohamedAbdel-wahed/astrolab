<?php

declare(strict_types=1);

namespace Astrolab\Events;

use Astrolab\ExportResult;

/** Dispatched when a queued export completes, so an app can notify whoever asked for it. */
final class ExportFinished
{
    public function __construct(public readonly ExportResult $result) {}
}
