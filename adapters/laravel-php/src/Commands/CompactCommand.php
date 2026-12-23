<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Illuminate\Support\Str;

final class CompactCommand extends MaintenanceCommand
{
    protected $signature = 'astrolab:compact';

    protected $description = 'Compact raw event files into Parquet partitions (idempotent; scheduled daily).';

    protected function op(): string
    {
        return 'compact';
    }

    protected function report(array $result): void
    {
        // Not the engine's compaction report: show what came back rather than a row of zeros.
        if (! isset($result['raw_files'], $result['parts_written'], $result['rows'])) {
            parent::report($result);

            return;
        }

        $files = (int) $result['raw_files'];
        $parts = (int) $result['parts_written'];
        $rows = (int) $result['rows'];

        $this->line($files === 0 && $parts === 0
            ? 'Nothing to compact.'
            : sprintf(
                'Compacted %d raw %s into %d %s (%d %s).',
                $files, Str::plural('file', $files), $parts, Str::plural('part', $parts), $rows, Str::plural('row', $rows),
            ));

        foreach ([
            'skipped_lines' => 'Skipped lines that were not events',
            'orphans_removed' => 'Leftover files removed',
            'restarted_files' => 'Raw files that had been rotated or truncated, read again from the start',
        ] as $key => $label) {
            if (($count = (int) ($result[$key] ?? 0)) > 0) {
                $this->line(sprintf('%s: %d.', $label, $count));
            }
        }
    }
}
