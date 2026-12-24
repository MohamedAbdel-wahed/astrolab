<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Query;
use Astrolab\Support\Settings;
use Carbon\CarbonImmutable;

/** What the log pages ask of a configured log source, by what its parser reads. */
final class Logs
{
    private const PAGE = 50;

    /** The colour of each level in the chart, the most severe first. Other spellings share one. */
    private const LEVEL_SLOTS = [
        'emergency' => 'severe', 'panic' => 'severe', 'fatal' => 'severe', 'alert' => 'severe', 'critical' => 'severe',
        'error' => 'error', 'err' => 'error',
        'warning' => 'warning', 'warn' => 'warning',
        'notice' => 'notice', 'info' => 'info', 'debug' => 'debug', 'trace' => 'debug',
    ];

    public readonly string $timezone;

    public function __construct(
        private readonly DashboardClient $client,
        private readonly Presenter $presenter,
        private readonly LogPresenter $entries,
        private readonly Settings $settings,
    ) {
        $timezone = $settings->get('dashboard.timezone');
        $this->timezone = is_string($timezone) && $timezone !== '' ? $timezone : (string) config('app.timezone', 'UTC');
    }

    /** @return list<string> */
    public function sources(): array
    {
        $sources = (array) $this->settings->get('sources', []);

        return array_values(array_filter(array_map('strval', array_keys($sources)), fn (string $name): bool => $this->settings->sourceKind($name) === 'logs'));
    }

    public function nginx(string $source): bool
    {
        return str_starts_with((string) $this->settings->get('sources.'.$source.'.parser'), 'nginx');
    }

    /** Whether a question may name a time: a `queryable` list can leave the time out. */
    private function timed(string $source): bool
    {
        $queryable = (array) $this->settings->get('sources.'.$source.'.queryable', []);

        return $queryable === [] || in_array($this->nginx($source) ? 'time_local' : 'ts', $queryable, true);
    }

    /** The chart over the whole range: of the filters only time applies, and a column sets it. */
    public function chart(string $source, LogFilter $filter): Panel
    {
        return Panel::of(function () use ($source, $filter): array {
            $logs = $this->client->astrolab->logs($source);
            $query = $this->nginx($source)
                ? $logs->count('requests')->bucket($filter->range->bucket())
                : $logs->count('entries')->groupBy('level')->bucket($filter->range->bucket());

            return $this->linked($this->present($query, $filter->range, $this->nginx($source) ? [] : self::LEVEL_SLOTS), $source, $filter);
        });
    }

    /** @return ?Panel  Only an access log has pages to rank. */
    public function slowest(string $source, LogFilter $filter): ?Panel
    {
        return $this->nginx($source)
            ? Panel::of(fn (): array => $this->present($this->client->astrolab->logs($source)->slowestEndpoints(10), $filter->range))
            : null;
    }

    /** The list, or the groups of what repeats. */
    public function list(string $source, LogFilter $filter): Panel
    {
        return Panel::of(function () use ($source, $filter): array {
            $timed = $this->timed($source);
            $query = $filter->applyTo($this->client->astrolab->entries($source), $timed)->limit(self::PAGE);
            if ($filter->grouped) {
                return $this->entries->groups($query->groups(), $source, $filter, $this->timezone);
            }

            try {
                return $this->entries->list($query->get(), $source, $filter, $this->timezone);
            } catch (InvalidSpec $e) {
                if ($filter->cursor === null) {
                    throw $e;
                }

                // A cursor from an old or edited address: the newest page instead.
                $first = $filter->withoutCursor();

                return $this->entries->list($first->applyTo($this->client->astrolab->entries($source), $timed)->limit(self::PAGE)->get(), $source, $first, $this->timezone);
            }
        });
    }

    /** One entry. An empty panel: it is no longer in the log. */
    public function entry(string $source, string $id): Panel
    {
        return Panel::of(function () use ($source, $id): array {
            if (strlen($id) > 1024 || ! mb_check_encoding($id, 'UTF-8')) {
                return [];
            }
            try {
                $entry = $this->client->astrolab->entries($source)->find($id);
            } catch (InvalidSpec) {
                return []; // the engine never made this id
            }

            return $entry === null ? [] : $this->entries->entry($entry, $this->nginx($source), $this->timezone);
        });
    }

    /**
     * @param  array<string, string>  $slots
     * @return array<string, mixed>
     */
    private function present(Query $query, Range $range, array $slots = []): array
    {
        return $this->presenter->present($range->applyTo($query->timezone($this->timezone)), $slots);
    }

    /**
     * Makes each column of a chart over time, and each of its rows in the table, a way to that time.
     *
     * @param  array<string, mixed>  $data
     * @return array<string, mixed>
     */
    private function linked(array $data, string $source, LogFilter $filter): array
    {
        if ($data === []) {
            return [];
        }

        $url = function (string $start) use ($source, $filter): string {
            $from = CarbonImmutable::parse($start)->setTimezone($this->timezone);
            $to = $filter->range->bucket() === 'hour' ? $from->addRealHours(1) : $from->addDay();
            $z = static fn (CarbonImmutable $at): string => $at->utc()->format('Y-m-d\TH:i:s\Z');

            return route('astrolab.logs', ['source' => $source, 'from' => $z($from), 'to' => $z($to)] + $filter->params(), false);
        };

        foreach ($data['charts'] ?? [] as $i => $chart) {
            if (! isset($chart['starts'])) {
                continue; // bars, not columns of time
            }
            $data['charts'][$i]['data']['links'] = array_map($url, $chart['starts']);
            $data['charts'][$i]['data']['height'] = 160;
        }
        $data['table']['links'] = array_map(static fn (?string $start): ?string => $start === null ? null : $url($start), $data['table']['starts']);

        return $data;
    }
}
