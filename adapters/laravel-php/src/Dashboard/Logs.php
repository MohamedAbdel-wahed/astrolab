<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Entries;
use Astrolab\EntryQuery;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Query;
use Astrolab\Support\Settings;
use Carbon\CarbonImmutable;
use Closure;

/** What the log pages ask of a configured log source, by what its parser reads. */
final class Logs
{
    private const PAGE = 50;

    /** The colour of each level in the chart, the most severe first. Other spellings share one. */
    public const LEVEL_SLOTS = [
        'emergency' => 'severe', 'panic' => 'severe', 'fatal' => 'severe', 'alert' => 'severe', 'critical' => 'severe',
        'error' => 'error', 'err' => 'error',
        'warning' => 'warning', 'warn' => 'warning',
        'notice' => 'notice', 'info' => 'info', 'debug' => 'debug', 'trace' => 'debug',
    ];

    /** The same for an access log, by the first digit of its status. */
    public const STATUS_SLOTS = ['5xx' => 'error', '4xx' => 'warning', '3xx' => 'notice', '2xx' => 'info', '1xx' => 'debug'];

    /** Lines of Laravel's log shown beside a failed request, from each source. */
    private const RELATED = 5;

    private const PROBLEMS = ['warning', 'error', 'critical', 'alert', 'emergency'];

    private const MOST_GROUPS = 100;

    private const CARDS = 6;

    private const AROUND = 7;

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

    /** The names the package gives its own sources say little to a reader; others keep theirs. */
    public function label(string $source): string
    {
        return ['app_log' => 'Laravel log', 'nginx' => 'Nginx requests', 'nginx_error' => 'Nginx errors', 'nginx_errors' => 'Nginx errors'][$source] ?? Format::label($source);
    }

    /** The files of a source, as the configuration names them. */
    public function files(string $source): string
    {
        $file = static fn (mixed $part): string => is_string($part) ? $part : '';

        return rtrim($file($this->settings->get('sources.'.$source.'.base_dir')), '/').'/'.$file($this->settings->get('sources.'.$source.'.glob'));
    }

    /** nginx's access log: requests with a status, not entries with a level. */
    public function nginx(string $source): bool
    {
        return str_starts_with((string) $this->settings->get('sources.'.$source.'.parser'), 'nginx') && ! $this->nginxErrors($source);
    }

    private function nginxErrors(string $source): bool
    {
        return $this->settings->get('sources.'.$source.'.parser') === 'nginx_error';
    }

    /** Whether a question may name a time: a `queryable` list can leave the time out. */
    private function timed(string $source): bool
    {
        return $this->shows($source, $this->nginx($source) ? 'time_local' : 'ts');
    }

    private function shows(string $source, string $field): bool
    {
        $queryable = (array) $this->settings->get('sources.'.$source.'.queryable', []);

        return $queryable === [] || in_array($field, $queryable, true);
    }

    /** The chart over the whole range: of the filters only time applies, and a column sets it. */
    public function chart(string $source, LogFilter $filter): Panel
    {
        return Panel::of(function () use ($source, $filter): array {
            $logs = $this->client->astrolab->logs($source);
            $nginx = $this->nginx($source);
            if ($nginx && ! $this->shows($source, 'status')) {
                return $this->linked($this->present($logs->count('requests')->bucket($filter->range->bucket()), $filter->range), $source, $filter);
            }
            $data = $this->present(
                $logs->count($nginx ? 'requests' : 'entries')->groupBy($nginx ? 'status' : 'level')->bucket($filter->range->bucket()),
                $filter->range,
                $nginx ? self::STATUS_SLOTS : self::LEVEL_SLOTS,
            );

            return $this->linked($nginx ? $this->byClass($data) : $data, $source, $filter);
        });
    }

    /**
     * The choices above the list, each with its number in the whole range, read from the chart.
     *
     * @return list<array{name: string, slot: string, count: ?string, on: bool}>
     */
    public function choices(string $source, LogFilter $filter, Panel $chart): array
    {
        $counts = [];
        foreach ($chart->data['charts'][0]['data']['series'] ?? [] as $series) {
            $counts[strtolower($series['name'])] = array_sum($series['values']);
        }
        $nginx = $this->nginx($source);
        $slots = $nginx ? self::STATUS_SLOTS : self::LEVEL_SLOTS;
        $chosen = $nginx ? array_filter([$filter->status]) : $filter->levels;
        // What the log has, what is chosen, and the usual ones, so that the row does not jump about.
        $usual = $nginx ? array_reverse(LogFilter::STATUSES) : ['error', 'warning', 'info', 'debug'];
        if ($nginx && ! $this->shows($source, 'status')) {
            return [];
        }
        $names = array_unique([...array_map('strval', array_keys($counts)), ...$chosen, ...$usual]);
        if ($nginx) {
            $names = array_intersect($names, LogFilter::STATUSES);
        }
        $rank = array_flip(array_keys($slots));
        usort($names, static fn (string $a, string $b): int => ($rank[$a] ?? count($rank)) <=> ($rank[$b] ?? count($rank)));

        return array_map(static fn (string $name): array => [
            'name' => $name,
            'slot' => $slots[$name] ?? 'other',
            'count' => $chart->status === 'error' ? null : Format::number((int) ($counts[$name] ?? 0)),
            'on' => in_array($name, $chosen, true),
        ], $names);
    }

    /**
     * One series for each class of status: 502 and 504 are both 5xx.
     *
     * @param  array<string, mixed>  $data
     * @return array<string, mixed>
     */
    private function byClass(array $data): array
    {
        foreach ($data['charts'] ?? [] as $i => $chart) {
            $classes = [];
            foreach ($chart['data']['series'] ?? [] as $series) {
                $class = preg_match('/^[1-5]\d\d$/D', $series['name']) === 1 ? $series['name'][0].'xx' : 'other';
                foreach ($series['values'] as $n => $value) {
                    $classes[$class][$n] = ($classes[$class][$n] ?? 0) + (int) $value;
                }
            }
            krsort($classes);
            $data['charts'][$i]['data']['series'] = array_map(static fn (string $class, array $values): array => [
                'name' => $class,
                'values' => $values,
                'texts' => array_map(Format::number(...), $values),
                'slot' => self::STATUS_SLOTS[$class] ?? 'other',
            ], array_keys($classes), array_values($classes));
            $data['charts'][$i]['shown'] = $data['charts'][$i]['total'] = count($classes);
        }

        return $data;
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
     * Why a request failed: nginx's own error lines about it, and what the application logged while
     * it ran. The logs share no id, so nginx's go by time, address and path, the application's by
     * time alone.
     *
     * @param  array<string, mixed>  $entry  What LogPresenter made of the request.
     * @return ?array{nginx: ?Panel, own: ?Panel}  Null: it did not fail.
     */
    public function reasons(array $entry): ?array
    {
        $moment = $entry['moment'] ?? null;
        if ($moment === null) {
            return null;
        }
        $during = fn (string $source): EntryQuery => $this->client->astrolab->entries($source)->since($moment['from'])->until($moment['to'])->limit(self::RELATED);
        // Without both, it would be a guess at another visitor's request.
        $errors = $moment['ip'] === '' || $moment['path'] === '' ? [] : array_filter($this->sources(), fn (string $source): bool => $this->nginxErrors($source)
            && $this->timed($source) && $this->shows($source, 'ip') && $this->shows($source, 'path'));

        return [
            'nginx' => $this->found($errors, static fn (string $source): EntryQuery => $during($source)->ip($moment['ip'])->path($moment['path'])),
            'own' => $this->found(array_filter($this->own(), fn (string $source): bool => ! $this->nginxErrors($source)), static fn (string $source): EntryQuery => $during($source)->levels(...self::PROBLEMS)),
        ];
    }

    /**
     * @param  array<string>  $sources
     * @param  Closure(string): EntryQuery  $ask
     */
    private function found(array $sources, Closure $ask): ?Panel
    {
        return $sources === [] ? null : Panel::of(function () use ($sources, $ask): array {
            $rows = [];
            foreach ($sources as $source) {
                array_push($rows, ...$this->entries->related($ask($source)->get(), $source, $this->timezone));
            }

            return $rows === [] ? [] : ['entries' => $rows];
        });
    }

    /**
     * What goes wrong, each thing once, the worst and most frequent first. Null: there is no log of
     * the application to read.
     */
    public function problems(Range $range): ?Panel
    {
        $sources = $this->settings->logsEnabled() ? $this->own() : [];
        if ($sources === []) {
            return null;
        }

        return Panel::of(function () use ($range, $sources): array {
            $now = CarbonImmutable::now('UTC');
            $from = $range->key === '24h' ? $now->subHours(24) : $now->subDays((int) $range->key);
            $ask = fn (string $source, CarbonImmutable $since): Entries => $this->client->astrolab->entries($source)
                ->since($since)->levels(...self::PROBLEMS)->limit(self::MOST_GROUPS)->groups();

            $cards = [];
            $short = null;
            foreach ($sources as $source) {
                $answer = $ask($source, $from);
                if (! $answer->complete) {
                    $short = $answer->reached;
                }
                // A group is known by its latest entry, so one seen today has the same id in both.
                $today = $range->key === '24h' ? [] : $ask($source, $now->subHours(24))->groups->pluck('count', 'id')->all();
                foreach ($answer->groups as $group) {
                    $cards[] = $this->entries->problem($group, $source, $range, $this->timezone, $today[$group['id'] ?? ''] ?? null) + ['label' => $this->label($source), 'source' => $source];
                }
            }
            $rank = ['severe' => 0, 'error' => 1];
            usort($cards, static fn (array $a, array $b): int => [$rank[$a['slot']] ?? 2, $b['number']] <=> [$rank[$b['slot']] ?? 2, $a['number']]);
            $errors = count(array_filter($cards, static fn (array $card): bool => isset($rank[$card['slot']])));

            // Where in the code: only the entry itself says that.
            $shown = array_map(function (array $card): array {
                $entry = $card['id'] === '' ? null : $this->client->astrolab->entries($card['source'])->find($card['id']);

                return $card + ['where' => $entry === null ? '' : $this->entries->where($entry)];
            }, array_slice($cards, 0, self::CARDS));

            return [
                'errors' => $errors,
                'warnings' => count($cards) - $errors,
                'cards' => $shown,
                'rest' => count($cards) - count($shown),
                'reached' => $short === null ? null : Format::time($short, $this->timezone, 'j M, H:i'),
                'all' => route('astrolab.logs', ['source' => $sources[0], 'range' => $range->key, 'level' => self::PROBLEMS, 'view' => 'groups'], false),
            ];
        });
    }

    /**
     * What every log says from ten minutes before an entry to half a minute after it, in order.
     *
     * @param  ?string  $at  The time of the entry.
     */
    public function around(?string $at, string $source, string $id): ?Panel
    {
        if ($at === null) {
            return null;
        }

        return Panel::of(function () use ($at, $source, $id): array {
            $moment = CarbonImmutable::parse($at)->utc()->startOfSecond();
            $z = static fn (CarbonImmutable $time): string => $time->format('Y-m-d\TH:i:s\Z');
            $before = $after = [];
            foreach (array_slice(array_filter($this->sources(), $this->timed(...)), 0, 4) as $name) {
                $ask = fn (): EntryQuery => $this->client->astrolab->entries($name);
                $past = $ask()->since($z($moment->subMinutes(10)))->until($z($moment->addSecond()))->limit(self::AROUND)->get();
                $next = $ask()->since($z($moment->addSecond()))->until($z($moment->addSeconds(30)))->limit(50)->get();
                foreach ([[&$before, $past], [&$after, $next]] as [&$list, $answer]) {
                    foreach ($this->entries->related($answer, $name, $this->timezone) as $n => $row) {
                        // The engine answers newest first; of one second, the later comes first.
                        $list[] = $row + ['label' => $this->label($name), 'here' => $name === $source && $row['id'] === $id, 'order' => [$row['at'], -$n]];
                    }
                }
                unset($list);
            }
            $sort = static fn (array $a, array $b): int => $a['order'] <=> $b['order'];
            usort($before, $sort);
            usort($after, $sort);
            $here = array_values(array_filter($before, static fn (array $row): bool => $row['here']));
            $before = array_values(array_filter($before, static fn (array $row): bool => ! $row['here']));
            $rows = [...array_slice($before, -self::AROUND), ...$here, ...array_slice($after, 0, 3)];

            return count($rows) <= count($here) ? [] : ['rows' => $rows];
        });
    }

    /**
     * The days of the chart as buttons, with what went wrong on each. Empty when they are too many.
     *
     * @return list<array{day: string, date: string, problems: int, total: string, url: string, on: bool}>
     */
    public function days(Panel $chart, LogFilter $filter): array
    {
        $one = $chart->data['charts'][0] ?? null;
        if ($one === null || $filter->range->key !== '7d' || ! isset($one['data']['links'], $one['data']['series'][0]['slot'])) {
            return [];
        }

        $days = [];
        foreach ($one['starts'] as $i => $start) {
            $total = $problems = 0;
            foreach ($one['data']['series'] as $series) {
                $total += (int) $series['values'][$i];
                $problems += in_array($series['slot'], ['severe', 'error'], true) ? (int) $series['values'][$i] : 0;
            }
            $days[] = [
                'day' => Format::time($start, $this->timezone, 'D'),
                'date' => Format::time($start, $this->timezone, 'j M'),
                'problems' => $problems,
                'total' => Format::number($total),
                'url' => $one['data']['links'][$i],
                'on' => $filter->from === $start,
            ];
        }

        return $days;
    }

    /** @return list<string>  The logs of things that went wrong, not of requests, that can be asked about a time. */
    private function own(): array
    {
        return array_slice(array_values(array_filter($this->sources(), fn (string $source): bool => ! $this->nginx($source) && $this->timed($source))), 0, 3);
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
            $data['charts'][$i]['data']['height'] = 132;
            if (isset($chart['data']['series'][0]['slot'])) {
                $data['charts'][$i]['data']['type'] = 'stacked';
                $data['charts'][$i]['data']['legend'] = false; // the choices above it show the colours
            }
        }
        $data['table']['links'] = array_map(static fn (?string $start): ?string => $start === null ? null : $url($start), $data['table']['starts']);

        return $data;
    }
}
