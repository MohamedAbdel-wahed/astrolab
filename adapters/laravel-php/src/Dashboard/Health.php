<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Check;
use Astrolab\Support\Doctor;
use Astrolab\Support\Settings;
use Illuminate\Console\Scheduling\Schedule;

/** The checks of `astrolab:doctor`, the ones that need attention first. */
final class Health
{
    public function __construct(
        private readonly Settings $settings,
        private readonly ReportRegistry $reports,
        private readonly Schedule $schedule,
    ) {}

    /** @return array{FAIL: list<Check>, WARN: list<Check>, PASS: list<Check>} */
    public function groups(): array
    {
        $groups = [Check::FAIL => [], Check::WARN => [], Check::PASS => []];
        foreach ((new Doctor($this->settings, $this->reports, $this->schedule, public_path()))->run() as $check) {
            foreach ($check->name === 'engine doctor' ? self::split($check) : [$check] as $one) {
                $groups[$one->status][] = $one;
            }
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
