<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Support\Settings;

/** What the log page asks of each configured log source, by what its parser reads. */
final class Logs
{
    public function __construct(
        private readonly DashboardClient $client,
        private readonly Presenter $presenter,
        private readonly Settings $settings,
    ) {}

    /** @return list<string> */
    public function sources(): array
    {
        $sources = (array) $this->settings->get('sources', []);

        return array_values(array_filter(array_map('strval', array_keys($sources)), fn (string $name): bool => $this->settings->sourceKind($name) === 'logs'));
    }

    /** @return array<string, Panel> */
    public function panels(string $source, Range $range): array
    {
        $ask = fn (\Closure $query): Panel => Panel::of(fn (): array => $this->presenter->present($range->applyTo($query($this->client->astrolab->logs($source)))));

        if (str_starts_with((string) $this->settings->get('sources.'.$source.'.parser'), 'nginx')) {
            return [
                'Requests' => $ask(static fn ($logs) => $logs->count('requests')->bucket($range->bucket())),
                'Slowest pages' => $ask(static fn ($logs) => $logs->slowestEndpoints(10)),
                'Requests and errors by page' => $ask(static fn ($logs) => $logs->errorRate()->byEndpoint()->limit(10)),
            ];
        }

        return [
            'Entries by level' => $ask(static fn ($logs) => $logs->count('entries')->groupBy('level')->bucket($range->bucket())),
            'Totals by level' => $ask(static fn ($logs) => $logs->count('entries')->groupBy('level')),
        ];
    }
}
