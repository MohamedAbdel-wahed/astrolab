<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Entries;
use Carbon\CarbonImmutable;

/**
 * Turns log entries into what the pages draw. Every member of an entry may be absent: a source's
 * `queryable` leaves fields out. Nothing here makes HTML; the views escape all of it.
 */
final class LogPresenter
{
    /** What nginx's own words usually mean. The first that is in the message counts. */
    private const MEANINGS = [
        'Connection refused' => 'Nothing was listening where nginx sends requests. PHP was probably stopped or restarting.',
        '(2: No such file or directory) while connecting to upstream' => 'The socket of PHP was not there. PHP was stopped or restarting, or nginx names another socket than PHP has.',
        '(13: Permission denied) while connecting to upstream' => 'nginx was not allowed to use the socket of PHP. Look at listen.owner and listen.group in the PHP-FPM pool.',
        'Address already in use' => 'Another program already used the port, so nginx could not start.',
        'prematurely closed connection' => 'PHP stopped before it had answered. It may have crashed, run out of memory or been restarted.',
        'Connection reset by peer' => 'PHP stopped before it had answered. It may have crashed, run out of memory or been restarted.',
        'timed out' => 'PHP took longer to answer than nginx waits.',
        'too large body' => 'The upload was larger than nginx accepts (client_max_body_size).',
        'too big header' => 'The headers of the answer, cookies among them, were larger than nginx accepts from PHP.',
        'no live upstreams' => 'nginx had stopped sending requests to PHP because the ones before had failed.',
    ];

    public function __construct(private readonly Marks $marks) {}

    /** @return array<string, mixed> */
    public function list(Entries $answer, string $source, LogFilter $filter, string $timezone): array
    {
        return [
            'entries' => $answer->entries->map(fn (array $entry): array => $this->row($entry, $source, $filter, $timezone))->all(),
            // The engine stopped before it came to this page's entries: the same page, from there.
            'older' => $answer->next === null ? null : route('astrolab.logs', ['source' => $source] + $filter->at(max(2, $filter->page), $answer->next, max(2, $filter->page)), false),
            'pages' => $this->pages($answer, $answer->entries->count(), $source, $filter),
        ] + $this->reading($answer, $timezone);
    }

    /** @return array<string, mixed> */
    public function groups(Entries $answer, string $source, LogFilter $filter, string $timezone): array
    {
        return [
            'groups' => $answer->groups->map(fn (array $group): array => [
                'count' => Format::number((int) ($group['count'] ?? 0)),
                'times' => (int) ($group['count'] ?? 0) === 1 ? 'time' : 'times',
                'first' => $this->time($group['first'] ?? null, $timezone),
                'last' => $this->time($group['last'] ?? null, $timezone),
            ] + $this->row(['ts' => $group['last'] ?? null] + $group, $source, $filter, $timezone))->all(),
            'pages' => $this->pages($answer, $answer->groups->count(), $source, $filter),
        ] + $this->reading($answer, $timezone);
    }

    /**
     * The numbered pages: the first, those around this one and the last, null where some are left
     * out. Empty when there is one page.
     *
     * @return array{numbers?: list<?array{page: int, url: string, on: bool, far: bool}>, previous?: ?string, next?: ?string, says?: string}
     */
    private function pages(Entries $answer, int $shown, string $source, LogFilter $filter): array
    {
        $remaining = $answer->remaining ?? ($answer->next === null ? 0 : 1);
        if ($filter->page === 1 && $remaining === 0) {
            return [];
        }

        // Where the list's second page begins: this answer says, or the address does already.
        $cursor = $filter->grouped ? null : ($filter->cursor ?? $answer->next);
        $url = static fn (int $page): string => route('astrolab.logs', ['source' => $source] + $filter->at($page, $cursor, $filter->start), false);
        $last = $filter->page + (int) ceil($remaining / LogFilter::PAGE);
        $can = static fn (int $page): bool => $page <= $last && $filter->reaches($page);
        $chosen = array_filter(array_unique([1, ...range(max(1, $filter->page - 2), $filter->page + 2), max(1, $last)]), $can);

        $numbers = [];
        $before = 0;
        foreach ($chosen as $page) {
            if ($page > $before + 1) {
                $numbers[] = null;
            }
            $numbers[] = ['page' => $page, 'url' => $url($page), 'on' => $page === $filter->page, 'far' => false];
            $before = $page;
        }
        if ($before < $last || ! $answer->remainingExact) {
            $numbers[] = null;
        }

        // Next to a gap, so a narrow screen can leave it out and no number seems to be missing.
        foreach ($numbers as $i => $number) {
            if ($number !== null && abs($number['page'] - $filter->page) === 2 && in_array(null, array_slice($numbers, max(0, $i - 1), 3), true)) {
                $numbers[$i]['far'] = true;
            }
        }

        $from = ($filter->page - 1) * LogFilter::PAGE;
        $total = Format::number($from + $shown + $remaining);

        return [
            'numbers' => $numbers,
            'previous' => $filter->page > 1 && $can($filter->page - 1) ? $url($filter->page - 1) : null,
            'next' => $filter->page < $last && $can($filter->page + 1) ? $url($filter->page + 1) : null,
            // Where the engine had stopped early, how many are before this page is not known.
            'says' => $shown === 0 || $filter->start !== null ? '' : Format::number($from + 1).' to '.Format::number($from + $shown).' of '.($answer->remainingExact ? $total : 'more than '.$total),
        ];
    }

    /**
     * @param  array<string, mixed>  $entry
     * @return array<string, mixed>
     */
    public function entry(array $entry, bool $nginxErrors, string $timezone): array
    {
        $head = [
            'at' => is_string($entry['ts'] ?? null) ? $entry['ts'] : null,
            'time' => $this->time($entry['ts'] ?? null, $timezone, 'D j M Y, H:i:s'),
            'level' => $this->level($entry),
            'tone' => $this->tone($entry),
            'slot' => $this->slot($entry),
        ];

        // nginx's error log names the request; an application's log has none of these.
        $fields = $this->request($entry, ['method' => 'Method', 'target' => 'Target', 'endpoint' => 'Endpoint', 'upstream' => 'Sent on to', 'ip' => 'Address', 'host' => 'Host', 'server' => 'Server', 'referer' => 'Referrer']);
        $exception = is_array($entry['exception'] ?? null) ? $entry['exception'] : [];
        $exception = array_filter($exception, static fn (mixed $part): bool => is_scalar($part) && $part !== '');
        $context = $entry['context'] ?? null;

        return $head + [
            'message' => $this->text($entry),
            'meaning' => $nginxErrors ? $this->meaning($entry) : null,
            'fields' => $fields,
            'channel' => isset($entry['channel']) ? (string) $entry['channel'] : '',
            'exception' => $exception === [] ? null : [
                'class' => (string) ($exception['class'] ?? 'Exception'),
                // Laravel logs an exception under its own message: once is enough.
                'message' => ($exception['message'] ?? '') === $this->text($entry) ? '' : (string) ($exception['message'] ?? ''),
                'code' => (string) ($exception['code'] ?? ''),
                'where' => isset($exception['file']) ? $this->inApplication((string) $exception['file']).(isset($exception['line']) ? ':'.$exception['line'] : '') : '',
            ],
            'context' => $context === null || $context === [] ? null
                : (string) json_encode($context, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_INVALID_UTF8_SUBSTITUTE | JSON_PARTIAL_OUTPUT_ON_ERROR),
            'trace' => $this->trace(is_array($entry['trace'] ?? null) ? $entry['trace'] : []),
        ];
    }

    /**
     * A thing that goes wrong, as a card on the first page.
     *
     * @param  array<string, mixed>  $group
     * @return array<string, mixed>
     */
    public function problem(array $group, string $source, Range $range, string $timezone, ?int $today): array
    {
        $id = is_scalar($group['id'] ?? null) ? (string) $group['id'] : '';

        return [
            'id' => $id,
            'url' => $id === '' ? null : route('astrolab.logs.entry', ['source' => $source, 'id' => $id, 'range' => $range->key], false),
            'slot' => $this->slot($group),
            'level' => $this->level($group),
            'text' => $this->inApplication(strtok($this->text($group), "\n") ?: ''),
            'number' => (int) ($group['count'] ?? 0),
            'count' => Format::number((int) ($group['count'] ?? 0)),
            'today' => $today === null ? null : Format::number($today),
            'last' => is_string($group['last'] ?? null) ? CarbonImmutable::parse($group['last'])->locale('en')->diffForHumans() : '',
            'at' => $this->time($group['last'] ?? null, $timezone, 'D j M Y, H:i:s'),
            'first' => $this->time($group['first'] ?? null, $timezone, 'j M, H:i'),
            'mark' => $id === '' ? null : $this->marks->state($source, $group, $group['last'] ?? null),
            'which' => $source.'/'.$id,
        ];
    }

    /**
     * The rows as they are drawn: what is marked as done is folded away, where it stands in the list
     * and after the others among groups, whose order is not that of one time.
     *
     * @param  list<array<string, mixed>>  $rows
     * @return list<array{done: bool, rows: list<array<string, mixed>>}>
     */
    public static function runs(array $rows, bool $grouped): array
    {
        if ($grouped) {
            usort($rows, static fn (array $a, array $b): int => ($a['mark'] === 'done') <=> ($b['mark'] === 'done'));
        }
        $runs = [];
        foreach ($rows as $row) {
            $done = $row['mark'] === 'done';
            if ($runs === [] || $runs[array_key_last($runs)]['done'] !== $done) {
                $runs[] = ['done' => $done, 'rows' => []];
            }
            $runs[array_key_last($runs)]['rows'][] = $row;
        }

        return $runs;
    }

    /**
     * The place in the code to look at first: where it was thrown, or, when that is inside the
     * framework, the nearest line of the application that led there.
     *
     * @param  array<string, mixed>  $entry
     */
    public function where(array $entry): string
    {
        $exception = is_array($entry['exception'] ?? null) ? $entry['exception'] : [];
        if (! is_string($exception['file'] ?? null) || $exception['file'] === '') {
            return '';
        }
        $file = $this->inApplication($exception['file']);
        if (preg_match('#(?:^|[/\\\\])vendor[/\\\\]#', $file) === 1) {
            foreach ($this->trace(is_array($entry['trace'] ?? null) ? $entry['trace'] : []) as $run) {
                if (! $run['vendor'] && preg_match('/^#\d+ (.+)\((\d+)\)/', $run['lines'][0], $line) === 1) {
                    return $line[1].':'.$line[2];
                }
            }
        }

        return $file.(is_int($exception['line'] ?? null) ? ':'.$exception['line'] : '');
    }

    /**
     * What an entry says about its request, by the names a reader knows. Without what says nothing:
     * nginx writes "-" for a thing that is not there, and an endpoint only counts as a template.
     *
     * @param  array<string, mixed>  $entry
     * @param  array<string, string>  $labels
     * @return array<string, string>
     */
    private function request(array $entry, array $labels): array
    {
        $fields = [];
        foreach ($labels as $key => $label) {
            $value = $entry[$key] ?? null;
            if (is_scalar($value) && ! in_array($value, ['', '-'], true) && ! ($key === 'endpoint' && in_array($value, ['(other)', $entry['path'] ?? null], true))) {
                $fields[$label] = (string) $value;
            }
        }

        return $fields;
    }

    /** @return list<array<string, mixed>>  Entries shown on the page of another one. */
    public function related(Entries $answer, string $source, string $timezone): array
    {
        return $answer->entries->map(fn (array $entry): array => $this->row($entry, $source, null, $timezone))->values()->all();
    }

    /** @param  array<string, mixed>  $entry */
    private function meaning(array $entry): ?string
    {
        foreach (self::MEANINGS as $words => $meaning) {
            // "timed out" of a client is the visitor's connection, not PHP.
            if (str_contains($this->text($entry), $words) && ($words !== 'timed out' || str_contains($this->text($entry), 'upstream'))) {
                return $meaning;
            }
        }

        return null;
    }

    /**
     * The lines of a trace in runs: the application's own, and the framework's to fold away.
     *
     * @param  array<mixed>  $lines
     * @return list<array{vendor: bool, lines: list<string>}>
     */
    private function trace(array $lines): array
    {
        $runs = [];
        foreach ($lines as $line) {
            if (! is_scalar($line)) {
                continue;
            }
            // Shortened first: the application itself may live below a directory named vendor.
            $line = $this->inApplication((string) $line);
            $vendor = preg_match('#(?:^|[\s/\\\\])vendor[/\\\\]|\{main\}|\[internal function\]#', $line) === 1;
            if ($runs === [] || $runs[array_key_last($runs)]['vendor'] !== $vendor) {
                $runs[] = ['vendor' => $vendor, 'lines' => []];
            }
            $runs[array_key_last($runs)]['lines'][] = $line;
        }

        return $runs;
    }

    /** Paths as a developer knows them: `app/Services/Billing.php`, not from the root of the disk. */
    private function inApplication(string $line): string
    {
        return str_replace(rtrim(base_path(), '/\\').DIRECTORY_SEPARATOR, '', $line);
    }

    /**
     * @param  array<string, mixed>  $entry
     * @return array<string, mixed>
     */
    private function row(array $entry, string $source, ?LogFilter $filter, string $timezone): array
    {
        $id = isset($entry['id']) && is_scalar($entry['id']) ? (string) $entry['id'] : '';
        $details = [];
        if (isset($entry['message'], $entry['method'], $entry['path'])) {
            $details[] = $entry['method'].' '.$entry['path'];
        }
        if (isset($entry['ip'])) {
            $details[] = (string) $entry['ip'];
        }

        return [
            'id' => $id,
            'at' => is_string($entry['ts'] ?? null) ? $entry['ts'] : '',
            'clock' => $this->time($entry['ts'] ?? null, $timezone, 'H:i:s'),
            'url' => $id === '' ? null : route('astrolab.logs.entry', ['source' => $source, 'id' => $id] + ($filter?->here() ?? []), false),
            'time' => $this->time($entry['ts'] ?? null, $timezone),
            'full' => $this->time($entry['ts'] ?? null, $timezone, 'D j M Y, H:i:s'),
            'level' => $this->level($entry),
            'tone' => $this->tone($entry),
            'slot' => $this->slot($entry),
            'text' => $this->text($entry),
            'details' => implode(' · ', $details),
            'more' => (bool) ($entry['truncated'] ?? false),
            'mark' => $id === '' ? null : $this->marks->state($source, $entry, $entry['ts'] ?? null),
            'which' => $source.'/'.$id,
        ];
    }

    /** @param  array<string, mixed>  $entry */
    private function level(array $entry): string
    {
        return is_scalar($entry['level'] ?? null) ? (string) $entry['level'] : '';
    }

    /** @param  array<string, mixed>  $entry */
    private function tone(array $entry): string
    {
        return match (strtolower($this->level($entry))) {
            'error', 'critical', 'alert', 'emergency' => 'bad',
            'warning' => 'warn',
            default => '',
        };
    }

    /** @param  array<string, mixed>  $entry  Its colour, the one its level has in the chart. */
    private function slot(array $entry): string
    {
        return Logs::LEVEL_SLOTS[strtolower($this->level($entry))] ?? 'other';
    }

    /** @param  array<string, mixed>  $entry */
    private function text(array $entry): string
    {
        return is_scalar($entry['message'] ?? null) ? (string) $entry['message'] : '';
    }

    /** @return array<string, mixed>  How far the engine read, and what it could not. */
    private function reading(Entries $answer, string $timezone): array
    {
        return [
            'complete' => $answer->complete,
            'reached' => $this->time($answer->reached, $timezone),
            'unreadable' => $answer->unreadableLines > 0 ? Format::number($answer->unreadableLines) : null,
        ];
    }

    private function time(mixed $instant, string $timezone, string $format = 'j M, H:i:s'): string
    {
        if (! is_string($instant) || $instant === '') {
            return '';
        }
        try {
            return CarbonImmutable::parse($instant)->setTimezone($timezone)->format($format);
        } catch (\Carbon\Exceptions\InvalidFormatException) {
            return $instant;
        }
    }
}
