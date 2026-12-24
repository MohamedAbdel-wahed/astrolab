<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Exceptions\ProtocolError;
use Illuminate\Support\Collection;

/** The engine's answer about log entries. Entries and groups are as it sent them. */
final class Entries
{
    /**
     * @param  Collection<int, array<string, mixed>>  $entries
     * @param  Collection<int, array<string, mixed>>  $groups
     * @param  ?string  $next  For after(), or null when there is nothing older.
     * @param  bool  $complete  False: the engine stopped after its share of bytes, not at the end.
     * @param  ?string  $reached  The oldest time it looked at.
     * @param  ?int  $remaining  With counting(): how many follow these.
     * @param  bool  $remainingExact  False: there may be more than that.
     */
    public function __construct(
        public readonly string $source,
        public readonly string $parser,
        public readonly Collection $entries,
        public readonly Collection $groups,
        public readonly ?string $next = null,
        public readonly bool $complete = true,
        public readonly ?string $reached = null,
        public readonly int $unreadableLines = 0,
        public readonly ?int $remaining = null,
        public readonly bool $remainingExact = false,
    ) {}

    /** @param  array<mixed>  $answer  The engine's result object. */
    public static function fromArray(array $answer): self
    {
        if (! is_string($answer['source'] ?? null) || ! is_bool($answer['complete'] ?? null)) {
            throw new ProtocolError('Engine output is not a list of log entries.');
        }

        $rows = static fn (mixed $list): Collection => new Collection(array_values(array_filter((array) $list, 'is_array')));
        $text = static fn (mixed $value): ?string => is_string($value) && $value !== '' ? $value : null;

        return new self(
            $answer['source'],
            (string) ($answer['parser'] ?? ''),
            $rows($answer['entries'] ?? []),
            $rows($answer['groups'] ?? []),
            $text($answer['next'] ?? null),
            $answer['complete'],
            $text($answer['reached'] ?? null),
            (int) ($answer['unreadable_lines'] ?? 0),
            is_int($answer['remaining'] ?? null) ? $answer['remaining'] : null,
            ($answer['remaining_exact'] ?? null) === true,
        );
    }
}
