<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

use Astrolab\Client\Response;
use Astrolab\Client\Transport;
use Closure;

/** Answers each request with what a closure returns for its payload, in the engine's wire format. */
final class ScriptedTransport implements Transport
{
    /** @var list<array<mixed>> */
    public array $queries = [];

    /** @param  Closure(array<mixed>): array<mixed>  $answer */
    public function __construct(private readonly Closure $answer) {}

    public function send(string $op, array $payload): Response
    {
        $this->queries[] = $payload;

        return new Response(($this->answer)($payload), 'socket');
    }

    /**
     * @param  array<string, string|array<string, mixed>>  $columns  name => type, or the whole column
     * @param  list<list<mixed>>  $rows
     * @param  array<string, mixed>  $meta
     * @return array<mixed>
     */
    public static function result(array $columns, array $rows, array $meta = []): array
    {
        return [
            'rows' => array_map(static fn (array $row): array => array_combine(array_keys($columns), $row), $rows),
            'meta' => $meta + [
                'columns' => array_map(static fn (string $name, string|array $type): array => ['name' => $name] + (is_array($type) ? $type : ['type' => $type]), array_keys($columns), $columns),
                'rows_scanned' => 1, 'skipped_lines' => 0, 'duration_ms' => 1, 'cache_hit' => false,
                'effective_window' => ['from' => '2026-12-01T00:00:00Z', 'to' => '2026-12-04T10:00:00Z'],
            ],
        ];
    }
}
