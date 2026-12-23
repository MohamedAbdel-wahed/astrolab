<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Exceptions\AstrolabException;
use Astrolab\Support\Settings;
use Illuminate\Support\Str;

final class PruneCommand extends MaintenanceCommand
{
    protected $signature = 'astrolab:prune {--dry-run : Report what would be deleted and delete nothing}';

    protected $description = 'Delete data past the configured retention (storage.retention_days_*).';

    protected function op(): string
    {
        return 'prune';
    }

    protected function payload(): array
    {
        // The retention goes with every run, dry or not: a daemon or an astrolab.toml older than
        // config/astrolab.php must not decide what is deleted.
        return ['dry_run' => (bool) $this->option('dry-run')]
            + $this->laravel->make(Settings::class)->retentionDays();
    }

    protected function explain(AstrolabException $e): ?string
    {
        // The rest of this request is fixed by the adapter, so this is the engine's refusal of the
        // retention (or a daemon too old to know it, which a restart also cures).
        return $e->errorCode() !== 'invalid_request' ? null
            : "Nothing was deleted [invalid_request]: the engine's retention differs from config/astrolab.php. "
                .'Run php artisan astrolab:install --engine-config, and restart the daemon if one runs.';
    }

    protected function report(array $result): void
    {
        $dryRun = (bool) $this->option('dry-run');
        if ($dryRun) {
            $this->line('Dry run: nothing was deleted.');
        }

        // Not the engine's prune report: show what came back rather than a row of zeros.
        if (! isset($result['raw_deleted'], $result['parts_deleted'], $result['bytes_freed'])) {
            parent::report($result);

            return;
        }

        $raw = (int) $result['raw_deleted'];
        $parts = (int) $result['parts_deleted'];
        $days = (int) ($result['days_expired'] ?? 0);

        $this->line($raw === 0 && $parts === 0 && $days === 0
            ? 'Nothing to prune.'
            : sprintf(
                '%s %d raw %s and %d Parquet %s (%d %s).',
                $dryRun ? 'Would delete' : 'Deleted',
                $raw, Str::plural('file', $raw),
                $parts, Str::plural('part', $parts),
                (int) $result['bytes_freed'], Str::plural('byte', (int) $result['bytes_freed']),
            ));

        foreach ([
            'days_expired' => 'Days past Parquet retention, removed entirely',
            'raw_kept' => 'Raw files kept because they are not fully compacted, changed, or busy',
        ] as $key => $label) {
            if (($count = (int) ($result[$key] ?? 0)) > 0) {
                $this->line(sprintf('%s: %d.', $label, $count));
            }
        }
    }
}
