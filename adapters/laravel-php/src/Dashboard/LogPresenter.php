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
    /** What a status usually means, for somebody who has only the access log. */
    private const MEANINGS = [
        500 => 'The application failed while it answered. Laravel usually logs the exception.',
        502 => 'nginx got no valid answer from PHP. PHP may have been stopped, restarting or crashed.',
        503 => 'The application was not available. It may have been in maintenance mode or overloaded.',
        504 => 'PHP took longer to answer than nginx waits.',
        499 => 'The visitor left before the answer was ready.',
        429 => 'Too many requests from one visitor in a short time.',
        419 => 'The form or the session had expired.',
        413 => 'The upload was larger than nginx accepts.',
    ];

    /** @return array<string, mixed> */
    public function list(Entries $answer, string $source, LogFilter $filter, string $timezone): array
    {
        return [
            'entries' => $answer->entries->map(fn (array $entry): array => $this->row($entry, $source, $filter, $timezone))->all(),
            'older' => $answer->next === null ? null : route('astrolab.logs', ['source' => $source] + $filter->older($answer->next), false),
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
        ] + $this->reading($answer, $timezone);
    }

    /**
     * @param  array<string, mixed>  $entry
     * @return array<string, mixed>
     */
    public function entry(array $entry, bool $nginx, string $timezone): array
    {
        $head = [
            'at' => is_string($entry['ts'] ?? null) ? $entry['ts'] : null,
            'time' => $this->time($entry['ts'] ?? null, $timezone, 'D j M Y, H:i:s'),
            'level' => $this->level($entry),
            'tone' => $this->tone($entry),
            'slot' => $this->slot($entry),
        ];

        if ($nginx) {
            $fields = $this->request($entry, ['method' => 'Method', 'target' => 'Target', 'endpoint' => 'Endpoint', 'protocol' => 'Protocol', 'status' => 'Status', 'bytes' => 'Bytes', 'seconds' => 'Seconds', 'ip' => 'Address', 'user' => 'User', 'referer' => 'Referrer', 'user_agent' => 'User agent']);

            return $head + [
                'message' => $this->text($entry),
                'fields' => $fields,
                'meaning' => self::MEANINGS[(int) ($entry['status'] ?? 0)] ?? null,
                'moment' => $this->moment($entry),
            ];
        }

        // nginx's error log names the request; an application's log has none of these.
        $fields = $this->request($entry, ['method' => 'Method', 'target' => 'Target', 'endpoint' => 'Endpoint', 'upstream' => 'Sent on to', 'ip' => 'Address', 'host' => 'Host', 'server' => 'Server', 'referer' => 'Referrer']);
        $exception = is_array($entry['exception'] ?? null) ? $entry['exception'] : [];
        $exception = array_filter($exception, static fn (mixed $part): bool => is_scalar($part) && $part !== '');
        $context = $entry['context'] ?? null;

        return $head + [
            'message' => $this->text($entry),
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
        ];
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

    /**
     * While a request that failed was running: nginx writes its line at the end, to the second.
     *
     * @param  array<string, mixed>  $entry
     * @return ?array{from: string, to: string, ip: string, path: string}
     */
    private function moment(array $entry): ?array
    {
        if ((int) ($entry['status'] ?? 0) < 500 || ! is_string($entry['ts'] ?? null)) {
            return null;
        }
        try {
            $end = CarbonImmutable::parse($entry['ts'])->utc();
        } catch (\Carbon\Exceptions\InvalidFormatException) {
            return null;
        }
        $took = min(3600, max(0, (int) ceil((float) ($entry['seconds'] ?? 0))));

        return ['from' => $end->subSeconds($took + 2)->format('Y-m-d\TH:i:s\Z'), 'to' => $end->addSeconds(3)->format('Y-m-d\TH:i:s\Z'),
            'ip' => is_string($entry['ip'] ?? null) ? $entry['ip'] : '', 'path' => is_string($entry['path'] ?? null) ? $entry['path'] : ''];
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
        if (isset($entry['seconds'])) {
            $details[] = Format::number((float) $entry['seconds']).' s';
        }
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
        ];
    }

    /** @param  array<string, mixed>  $entry  An access log's status stands where a level does. */
    private function level(array $entry): string
    {
        $level = $entry['level'] ?? $entry['status'] ?? '';

        return is_scalar($level) ? (string) $level : '';
    }

    /** @param  array<string, mixed>  $entry */
    private function tone(array $entry): string
    {
        if (isset($entry['status'])) {
            return match (true) {
                (int) $entry['status'] >= 500 => 'bad',
                (int) $entry['status'] >= 400 => 'warn',
                default => '',
            };
        }

        return match (strtolower($this->level($entry))) {
            'error', 'critical', 'alert', 'emergency' => 'bad',
            'warning' => 'warn',
            default => '',
        };
    }

    /** @param  array<string, mixed>  $entry  Its colour, the one its level or status has in the chart. */
    private function slot(array $entry): string
    {
        return isset($entry['status'])
            ? Logs::STATUS_SLOTS[substr($this->level($entry), 0, 1).'xx'] ?? 'other'
            : Logs::LEVEL_SLOTS[strtolower($this->level($entry))] ?? 'other';
    }

    /** @param  array<string, mixed>  $entry */
    private function text(array $entry): string
    {
        if (isset($entry['message'])) {
            return (string) $entry['message'];
        }

        return trim(($entry['method'] ?? '').' '.($entry['path'] ?? $entry['endpoint'] ?? ''));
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
