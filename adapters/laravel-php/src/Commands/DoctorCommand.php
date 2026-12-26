<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Check;
use Astrolab\Support\Doctor;
use Astrolab\Support\Settings;
use Illuminate\Console\Command;
use Illuminate\Console\Scheduling\Schedule;

final class DoctorCommand extends Command
{
    protected $signature = 'astrolab:doctor';

    protected $description = 'Check the engine, storage, socket, sources, limits, reports and schedule. Exits non-zero on any FAIL.';

    public function handle(Settings $settings, ReportRegistry $reports, Schedule $schedule): int
    {
        $failed = 0;

        foreach ((new Doctor($settings, $reports, $schedule, public_path(), dailyLogs: Doctor::dailyLogs((array) config('logging'))))->run() as $check) {
            $line = sprintf('%s: %s', $check->name, $check->message);

            match ($check->status) {
                Check::PASS => $this->components->info($line),
                Check::WARN => $this->components->warn($line),
                default => $this->components->error($line),
            };

            $failed += $check->status === Check::FAIL ? 1 : 0;
        }

        $failed === 0
            ? $this->components->info('doctor: no failures.')
            : $this->components->error(sprintf('doctor: %d failure(s).', $failed));

        return $failed === 0 ? self::SUCCESS : self::FAILURE;
    }
}
