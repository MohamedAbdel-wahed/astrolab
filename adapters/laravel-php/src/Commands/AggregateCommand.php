<?php

declare(strict_types=1);

namespace Astrolab\Commands;

final class AggregateCommand extends MaintenanceCommand
{
    protected $signature = 'astrolab:aggregate';

    protected $description = 'Build hourly and daily rollups (scheduled hourly).';

    protected function op(): string
    {
        return 'aggregate';
    }
}
