<?php

declare(strict_types=1);

namespace Astrolab\Commands;

final class PruneCommand extends MaintenanceCommand
{
    protected $signature = 'astrolab:prune';

    protected $description = 'Delete data past the configured retention (storage.retention_days_*).';

    protected function op(): string
    {
        return 'prune';
    }
}
