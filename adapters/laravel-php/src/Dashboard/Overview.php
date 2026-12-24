<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Query;
use Astrolab\Support\Settings;
use Carbon\CarbonImmutable;

/** What the first page asks: how much happened, what, when, and the newest of it. */
final class Overview
{
    private const NEWEST = 10;

    private readonly string $timezone;

    public function __construct(
        private readonly DashboardClient $client,
        private readonly Presenter $presenter,
        Settings $settings,
    ) {
        $timezone = $settings->get('dashboard.timezone');
        $this->timezone = is_string($timezone) && $timezone !== '' ? $timezone : (string) config('app.timezone', 'UTC');
    }

    /** @return array<string, mixed> */
    public function build(Range $range, ?string $event): array
    {
        return [
            'timezone' => $this->timezone,
            'totals' => Panel::of(fn (): array => $this->totals($range, $event)),
            'activity' => Panel::of(fn (): array => $this->presenter->present(
                $range->applyTo($this->events($event)->count('events')->bucket($range->bucket())),
            )),
            'common' => Panel::of(fn (): array => $this->common($range, $event)),
            'newest' => Panel::of(fn (): array => $this->newest($range, $event)),
        ];
    }

    private function events(?string $event): Query
    {
        return $this->client->astrolab->events(...($event === null ? [] : [$event]))->timezone($this->timezone);
    }

    /** @return array<string, mixed> */
    private function totals(Range $range, ?string $event): array
    {
        $row = $range->applyTo($this->events($event)->count('events')->countDistinct('user_id', 'users'))->get()->rows->first();

        return (int) ($row['events'] ?? 0) === 0 ? [] : [
            'events' => Format::number((int) $row['events']),
            'users' => Format::number((int) ($row['users'] ?? 0)),
        ];
    }

    /** @return array<string, mixed> */
    private function common(Range $range, ?string $event): array
    {
        $rows = $range->applyTo(
            $this->events($event)->count('events')->max('ts', 'last')->groupBy('event')->orderBy('events', 'desc')->orderBy('event')->limit(10),
        )->get()->rows;

        return $rows->isEmpty() ? [] : ['bars' => Presenter::widths($rows->map(fn (array $row): array => [
            'name' => (string) $row['event'],
            'value' => (int) $row['events'],
            'text' => Format::number((int) $row['events']),
            'last' => $this->ago((string) $row['last']),
        ])->all())];
    }

    /**
     * A `last` window ends at the last whole minute; this one ends now, so an event shows at once.
     * The shortest window that fills the list is used: a long one over a busy store is slow.
     *
     * @return array<string, mixed>
     */
    private function newest(Range $range, ?string $event): array
    {
        $now = CarbonImmutable::now('UTC');
        $rows = null;
        foreach ([$now->subMinutes(10), $now->subDay(), $now->subDays($range->key === '24h' ? 1 : (int) $range->key)] as $from) {
            try {
                $rows = $this->events($event)->count('n')->groupBy('ts')->groupBy('event')->orderBy('ts', 'desc')->orderBy('event')->limit(self::NEWEST)
                    ->between($from, $now->addSecond())->get()->rows;
            } catch (\Astrolab\Exceptions\LimitExceeded|\Astrolab\Exceptions\QueryTimeout $e) {
                // Too many events in the longer window: the shorter one's answer is the newest anyway.
                if ($rows === null || $rows->isEmpty()) {
                    throw $e;
                }
                break;
            }
            if ($rows->sum('n') >= self::NEWEST) {
                break;
            }
        }

        return $rows === null || $rows->isEmpty() ? [] : ['events' => $rows->map(fn (array $row): array => [
            'event' => (string) $row['event'],
            'count' => (int) $row['n'],
            'ago' => $this->ago((string) $row['ts']),
            'at' => Format::time((string) $row['ts'], $this->timezone),
        ])->all()];
    }

    private function ago(string $instant): string
    {
        return CarbonImmutable::parse($instant)->locale('en')->diffForHumans();
    }
}
