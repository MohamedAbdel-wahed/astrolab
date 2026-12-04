<?php

declare(strict_types=1);

namespace Astrolab\Commands;

final class CompactCommand extends MaintenanceCommand
{
    protected $signature = 'astrolab:compact';

    protected $description = 'Compact raw event files into Parquet partitions (idempotent; scheduled daily).';

    protected function op(): string
    {
        return 'compact';
    }
}
