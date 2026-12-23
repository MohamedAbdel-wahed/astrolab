<?php

declare(strict_types=1);

use Astrolab\Tests\Support\ShippedConfigTestCase;
use Illuminate\Console\Scheduling\Schedule;

/** The schedule includes aggregate, which the engine does not implement: nothing is scheduled unasked. */
uses(ShippedConfigTestCase::class);

function astrolabSchedule(): array
{
    return array_values(array_filter(
        array_map(static fn ($event): string => (string) $event->command, app(Schedule::class)->events()),
        static fn (string $command): bool => str_contains($command, 'astrolab:'),
    ));
}

it('ships with the schedule off', function () {
    expect(config('astrolab.schedule.enabled'))->toBeFalse()
        ->and(astrolabSchedule())->toBe([]);
});

it('stays off when a published schedule block does not say', function () {
    // The package's block is replaced, not merged, so only the provider's fallback applies.
    config(['astrolab.schedule' => []]);
    (new \Astrolab\AstrolabServiceProvider(app()))->boot();

    expect(astrolabSchedule())->toBe([]);
});
