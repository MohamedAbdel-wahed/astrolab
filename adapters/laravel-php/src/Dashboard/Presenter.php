<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Meta;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Support\Settings;

/**
 * Turns the answer to any query into what a page draws: charts chosen by the shape of the query,
 * and always a table with every number. It does no arithmetic on results beyond placing them.
 */
final class Presenter
{
    private const MAX_TABLE_ROWS = 500;

    private const MAX_SERIES = 5;

    private const MAX_BARS = 12;

    /** Functions whose missing bucket means zero. For the others it means there is no value. */
    private const ZERO_WHEN_MISSING = ['count', 'sum', 'count_distinct'];

    /** What the engine calls its own columns, in the reader's words. */
    private const LABELS = [
        'funnel' => ['identities' => 'People', 'conversion_from_start' => 'Of the start', 'conversion_from_previous' => 'Of the step before'],
        'retention' => ['cohort' => 'Started', 'offset' => 'Day', 'cohort_size' => 'People', 'returned' => 'Came back', 'rate' => 'Share', 'censored' => 'Still open'],
        'threshold' => ['window_start' => 'From', 'window_end' => 'To', 'breached' => 'Over the limit'],
        'aggregate' => ['bucket' => 'Time'],
    ];

    public function __construct(private readonly Settings $settings) {}

    /**
     * @param  array<string, string>  $slots  For series that have a colour of their own: lower-case
     *                                        name => colour slot, in the order to list them. A name
     *                                        that is not there is `other`, listed last.
     * @return array<string, mixed>
     */
    public function present(Query $query, array $slots = []): array
    {
        $spec = $query->toSpec();
        $result = $query->get();
        if ($result->rows->isEmpty()) {
            return [];
        }

        $timezone = (string) ($spec['time']['timezone'] ?? 'UTC');
        $rows = $result->rows->values()->all();
        $columns = $this->columns($result->meta, $spec);
        $bucket = $spec['time']['bucket'] ?? null;

        $view = match ($spec['query']['kind']) {
            'funnel' => $this->funnel($rows, $columns),
            'retention' => $this->retention($rows, $timezone),
            'aggregate' => is_string($bucket) && $bucket !== 'none' && isset($columns['bucket'])
                ? ['charts' => $this->overTime($result, $columns, $bucket, $timezone, $slots)]
                : $this->summary($rows, $columns),
            default => [],
        };

        return $view + [
            'table' => $this->table($rows, $columns, is_string($bucket) ? $bucket : null, $timezone),
            'notes' => $this->notes($result, count($rows), $spec['source']['kind'] === 'logs'),
            'timezone' => $timezone,
        ];
    }

    /**
     * @param  array<string, mixed>  $spec
     * @return array<string, array{name: string, label: string, type: string, role: 'time'|'measure'|'dimension', currency: ?string, scale: ?int, fn: ?string}>
     */
    private function columns(Meta $meta, array $spec): array
    {
        $measures = [];
        foreach ([...($spec['query']['select'] ?? []), ...(isset($spec['query']['measure']) ? [$spec['query']['measure']] : [])] as $measure) {
            $measures[(string) ($measure['as'] ?? '')] = $measure;
        }
        $grouped = array_map(static fn (array $by): string => (string) ($by['as'] ?? $by['field']), $spec['query']['group_by'] ?? []);

        $columns = [];
        foreach ($meta->columns as $column) {
            $measure = $measures[$column->name] ?? null;
            // The average or a quantile of money comes back as a number of minor units.
            $money = $column->isMoney()
                ? ['currency' => $column->currency, 'scale' => $column->scale]
                : ($measure !== null && in_array($measure['fn'], ['avg', 'quantile', 'min', 'max', 'sum'], true) ? $this->declaredMoney($spec, (string) ($measure['field'] ?? '')) : null);

            $columns[$column->name] = [
                'name' => $column->name,
                'label' => self::LABELS[$spec['query']['kind']][$column->name] ?? Format::label($column->name),
                'type' => $column->type,
                'role' => match (true) {
                    $column->type === 'timestamp' => 'time',
                    in_array($column->name, $grouped, true) => 'dimension',
                    in_array($column->type, ['i64', 'f64', 'money'], true) => 'measure',
                    default => 'dimension',
                },
                'currency' => $money['currency'] ?? null,
                'scale' => $money['scale'] ?? null,
                'fn' => $measure['fn'] ?? null,
            ];
        }

        // Time first, then what the rows are about, then the numbers.
        uasort($columns, static fn (array $a, array $b): int => array_search($a['role'], ['time', 'dimension', 'measure'], true) <=> array_search($b['role'], ['time', 'dimension', 'measure'], true));

        return $columns;
    }

    /**
     * @param  array<string, mixed>  $spec
     * @return ?array{currency: string, scale: int}
     */
    private function declaredMoney(array $spec, string $field): ?array
    {
        if (($spec['source']['kind'] ?? null) !== 'events') {
            return null;
        }
        $declared = ((array) $this->settings->get('sources.'.($spec['source']['name'] ?? 'events').'.money', []))[$field] ?? null;

        return is_array($declared) && isset($declared['currency'], $declared['scale'])
            ? ['currency' => (string) $declared['currency'], 'scale' => (int) $declared['scale']]
            : null;
    }

    /**
     * One chart for each measure: two measures never share an axis.
     *
     * @param  array<string, array<string, mixed>>  $columns
     * @param  array<string, string>  $slots
     * @return list<array<string, mixed>>
     */
    private function overTime(Result $result, array $columns, string $bucket, string $timezone, array $slots): array
    {
        $rows = $result->rows->all();
        $points = Timeline::buckets(array_column($rows, 'bucket'), $bucket, $timezone, $result->meta->effectiveWindow);
        $dimensions = array_filter($columns, static fn (array $column): bool => $column['role'] === 'dimension');

        $groups = [];
        foreach ($rows as $row) {
            $name = implode(' / ', array_map(fn (array $column): string => $this->text($row[$column['name']] ?? null, $column, $bucket, $timezone), $dimensions));
            $groups[$name][strtotime((string) $row['bucket'])] = $row;
        }

        $charts = [];
        foreach ($columns as $column) {
            if ($column['role'] !== 'measure') {
                continue;
            }
            $additive = in_array($column['fn'], self::ZERO_WHEN_MISSING, true);
            $series = [];
            foreach ($groups as $name => $byTime) {
                $values = [];
                $texts = [];
                foreach ($points as $at) {
                    $row = $byTime[$at->getTimestamp()] ?? null;
                    // A sum over rows without the field is null, and stays "none" rather than zero.
                    $value = $row === null ? ($additive ? 0 : null) : ($row[$column['name']] ?? null);
                    $values[] = $value === null ? null : $this->plotted($value, $column);
                    $texts[] = $value === null ? 'none' : $this->text($value, $column, $bucket, $timezone);
                }
                $series[] = ['name' => $dimensions === [] ? $column['label'] : (string) $name, 'values' => $values, 'texts' => $texts];
            }
            usort($series, static fn (array $a, array $b): int => array_sum($b['values']) <=> array_sum($a['values']));
            // Series with colours of their own keep one order, and none is left out: the rare one
            // is often the one that matters.
            $most = self::MAX_SERIES;
            if ($slots !== []) {
                $rank = array_flip(array_keys($slots));
                usort($series, static fn (array $a, array $b): int => ($rank[strtolower($a['name'])] ?? count($rank)) <=> ($rank[strtolower($b['name'])] ?? count($rank)));
                $series = array_map(static fn (array $one): array => $one + ['slot' => $slots[strtolower($one['name'])] ?? 'other'], $series);
                $most = count($series);
            }

            $charts[] = [
                'starts' => array_map(static fn ($at): string => $at->utc()->format('Y-m-d\TH:i:s\Z'), $points),
                'title' => $column['label'].($column['currency'] !== null ? ' ('.$column['currency'].')' : ''),
                'shown' => min(count($series), $most),
                'total' => count($series),
                'data' => [
                    'type' => count($series) === 1 && $additive ? 'columns' : 'lines',
                    'x' => array_map(static fn ($at): string => Timeline::label($at, $bucket), $points),
                    'when' => array_map(static fn ($at): string => Timeline::longLabel($at, $bucket), $points),
                    'series' => array_slice($series, 0, $most),
                ],
            ];
        }

        return $charts;
    }

    /**
     * No time: one row is a set of figures, more rows are bars.
     *
     * @param  list<array<string, mixed>>  $rows
     * @param  array<string, array<string, mixed>>  $columns
     * @return array<string, mixed>
     */
    private function summary(array $rows, array $columns): array
    {
        $measures = array_filter($columns, static fn (array $column): bool => $column['role'] === 'measure');
        $dimensions = array_diff_key($columns, $measures);
        if ($dimensions === []) {
            return ['figures' => array_map(fn (array $column): array => [
                'label' => $column['label'],
                'value' => $this->text($rows[0][$column['name']] ?? null, $column),
            ], array_values($measures))];
        }

        $charts = [];
        foreach ($measures as $column) {
            $bars = [];
            foreach ($rows as $row) {
                $value = $row[$column['name']] ?? null;
                if (is_int($value) || is_float($value)) {
                    $bars[] = ['name' => implode(' / ', array_map(fn (array $by): string => $this->text($row[$by['name']] ?? null, $by), $dimensions)), 'value' => $value, 'text' => $this->text($value, $column)];
                }
            }
            usort($bars, static fn (array $a, array $b): int => $b['value'] <=> $a['value']);
            // Bars start at zero, so a negative value has no bar to draw; the table has it.
            if ($bars !== [] && end($bars)['value'] >= 0) {
                $charts[] = ['title' => $column['label'], 'shown' => min(count($bars), self::MAX_BARS), 'total' => count($bars), 'bars' => self::widths(array_slice($bars, 0, self::MAX_BARS))];
            }
        }

        return ['charts' => $charts];
    }

    /**
     * @param  list<array<string, mixed>>  $bars
     * @return list<array<string, mixed>>
     */
    public static function widths(array $bars): array
    {
        $most = max([0, ...array_column($bars, 'value')]);

        return array_map(static fn (array $bar): array => $bar + ['width' => $most > 0 ? round($bar['value'] / $most * 100, 2) : 0], $bars);
    }

    /**
     * @param  list<array<string, mixed>>  $rows
     * @param  array<string, array<string, mixed>>  $columns
     * @return array<string, mixed>
     */
    private function funnel(array $rows, array $columns): array
    {
        $groupedBy = array_diff(array_keys(array_filter($columns, static fn (array $column): bool => $column['role'] === 'dimension')), ['event']);
        $funnels = [];
        foreach ($rows as $row) {
            $name = implode(' / ', array_map(fn (string $by): string => $this->text($row[$by] ?? null, $columns[$by]), $groupedBy));
            $funnels[$name][] = [
                'step' => $row['step'],
                'name' => Format::label((string) $row['event']),
                'value' => $row['identities'],
                'text' => Format::number($row['identities']),
                'width' => round((float) $row['conversion_from_start'] * 100, 2),
                'fromStart' => Format::percent((float) $row['conversion_from_start']),
                'fromPrevious' => Format::percent((float) $row['conversion_from_previous']),
            ];
        }

        return ['funnels' => array_slice($funnels, 0, self::MAX_SERIES, true), 'funnelTotal' => count($funnels)];
    }

    /**
     * @param  list<array<string, mixed>>  $rows
     * @return array<string, mixed>
     */
    private function retention(array $rows, string $timezone): array
    {
        $cohorts = [];
        $offsets = [];
        foreach ($rows as $row) {
            $offsets[(int) $row['offset']] = true;
            $cohort = &$cohorts[(string) $row['cohort']];
            $cohort['size'] = max($cohort['size'] ?? 0, (int) $row['cohort_size']);
            $rate = $row['rate'] === null ? null : (float) $row['rate'];
            $cohort['cells'][(int) $row['offset']] = [
                'text' => $rate === null ? 'not yet' : Format::percent($rate),
                'level' => $rate === null ? 0 : min(6, (int) ceil($rate * 6)),
                'title' => Format::number((int) $row['returned']).' of '.Format::number((int) $row['cohort_size']).' came back'.($row['censored'] ? '. Not everyone has reached this day yet' : ''),
                'open' => $rate !== null && $row['censored'],
            ];
            unset($cohort);
        }
        ksort($offsets);
        ksort($cohorts);

        $named = [];
        foreach ($cohorts as $at => $cohort) {
            $named[] = ['name' => Format::time($at, $timezone, 'j M Y'), 'size' => Format::number($cohort['size']), 'cells' => $cohort['cells']];
        }

        return ['cohorts' => $named, 'offsets' => array_keys($offsets)];
    }

    /**
     * @param  list<array<string, mixed>>  $rows
     * @param  array<string, array<string, mixed>>  $columns
     * @return array<string, mixed>
     */
    private function table(array $rows, array $columns, ?string $bucket, string $timezone): array
    {
        return [
            'starts' => array_map(static fn (array $row): ?string => isset($row['bucket']) ? (string) $row['bucket'] : null, array_slice($rows, 0, self::MAX_TABLE_ROWS)),
            'columns' => array_values(array_map(static fn (array $column): array => [
                'label' => $column['label'],
                'number' => $column['role'] === 'measure',
            ], $columns)),
            'rows' => array_map(fn (array $row): array => array_values(array_map(
                fn (array $column): string => $this->text($row[$column['name']] ?? null, $column, $bucket, $timezone),
                $columns,
            )), array_slice($rows, 0, self::MAX_TABLE_ROWS)),
            'total' => count($rows),
        ];
    }

    /** @return list<string> */
    private function notes(Result $result, int $rows, bool $logs): array
    {
        $notes = [];
        if ($rows > self::MAX_TABLE_ROWS) {
            $notes[] = sprintf('The table shows the first %s of %s rows.', Format::number(self::MAX_TABLE_ROWS), Format::number($rows));
        }
        if ($result->meta->truncated) {
            $notes[] = 'The engine stopped at its row limit: this is not everything.';
        }
        if ($result->meta->skippedLines > 0) {
            $notes[] = Format::number($result->meta->skippedLines).($logs
                ? ' lines are not counted: they are not entries of their own, such as the lines of a stack trace.'
                : ' lines could not be read and are not counted.');
        }
        if ($result->meta->skippedNullIdentity > 0) {
            $notes[] = Format::number($result->meta->skippedNullIdentity).' events have no user and are not counted.';
        }

        return $notes;
    }

    /** @param  array<string, mixed>  $column */
    private function plotted(int|float $value, array $column): int|float
    {
        return $column['scale'] !== null ? $value / 10 ** $column['scale'] : $value;
    }

    /** @param  array<string, mixed>  $column */
    private function text(mixed $value, array $column, ?string $bucket = null, string $timezone = 'UTC'): string
    {
        return match (true) {
            $value === null => 'none',
            is_bool($value) => $value ? 'yes' : 'no',
            $column['type'] === 'timestamp' => $column['name'] === 'bucket' && $bucket !== null
                ? Timeline::longLabel(\Carbon\CarbonImmutable::parse((string) $value)->setTimezone($timezone), $bucket)
                : Format::time((string) $value, $timezone, $column['name'] === 'cohort' ? 'j M Y' : 'j M Y, H:i'),
            $column['role'] === 'measure' && $column['scale'] !== null && (is_int($value) || is_float($value)) => Format::money($value, (string) $column['currency'], $column['scale']),
            $column['role'] === 'measure' && (in_array($column['name'], ['conversion_from_start', 'conversion_from_previous', 'rate'], true)) && $column['fn'] === null => Format::percent((float) $value),
            is_int($value), is_float($value) => $column['role'] === 'measure' ? Format::number($value) : (string) $value,
            default => (string) $value,
        };
    }
}
