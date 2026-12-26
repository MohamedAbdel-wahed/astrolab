<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Check;
use Astrolab\Support\Doctor;
use Astrolab\Support\Settings;
use Illuminate\Console\Scheduling\Schedule;

/** What `astrolab:doctor` finds that somebody can do something about. */
final class Health
{
    public function __construct(
        private readonly Settings $settings,
        private readonly ReportRegistry $reports,
        private readonly Schedule $schedule,
    ) {}

    /** @return array{FAIL: list<Problem>, WARN: list<Problem>} */
    public function groups(): array
    {
        $checks = [];
        foreach ((new Doctor($this->settings, $this->reports, $this->schedule, public_path(), dailyLogs: Doctor::dailyLogs((array) config('logging'))))->run() as $check) {
            array_push($checks, ...($check->name === 'engine doctor' ? self::split($check) : [$check]));
        }

        $groups = [Check::FAIL => [], Check::WARN => []];
        foreach ((new Advice($this->settings))->on($checks) as $problem) {
            $groups[$problem->status][] = $problem;
        }

        return $groups;
    }

    /**
     * The engine's own checks are one text of `[PASS] 1  what` lines.
     *
     * @return list<Check>
     */
    private static function split(Check $check): array
    {
        $checks = [];
        foreach (explode("\n", $check->message) as $line) {
            if (preg_match('/^\[(PASS|WARN|FAIL)\]\s+\S+\s+(.+)$/', trim($line), $found) === 1) {
                $checks[] = new Check($found[1], 'engine', $found[2]);
            }
        }

        return $checks === [] ? [$check] : $checks;
    }
}
