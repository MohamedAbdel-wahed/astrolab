<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\EntryQuery;
use Astrolab\Support\Rfc3339;
use Carbon\CarbonImmutable;
use Illuminate\Http\Request;

/**
 * What the query string of a log page asks for. A bad value is left out, so a page never fails
 * because of its address.
 */
final class LogFilter
{
    public const LEVELS = ['debug', 'info', 'notice', 'warning', 'error', 'critical', 'alert', 'emergency'];

    /** @param  list<string>  $levels */
    private function __construct(
        public readonly Range $range,
        public readonly ?string $from,
        public readonly ?string $to,
        public readonly array $levels,
        public readonly ?string $search,
        public readonly bool $grouped,
        public readonly ?string $cursor,
        private readonly ?int $at,
    ) {}

    public static function from(Request $request): self
    {
        $text = static function (string $name, int $bytes) use ($request): ?string {
            $value = $request->query($name);

            return is_string($value) && $value !== '' && strlen($value) <= $bytes && mb_check_encoding($value, 'UTF-8') ? $value : null;
        };

        $from = $text('from', 40);
        $to = $text('to', 40);
        $start = $from === null ? null : Rfc3339::parse($from);
        $end = $to === null ? null : Rfc3339::parse($to);
        // Both or neither: they are one column of the chart.
        if ($start === null || $end === null || $start >= $end || preg_match('/T.*(Z|[+-]\d\d:\d\d)$/D', $from.'') !== 1) {
            $from = $to = null;
        }

        $levels = [];
        foreach ((array) $request->query('level', []) as $level) {
            if (is_string($level) && preg_match('/^[A-Za-z0-9_-]{1,32}$/D', $level) === 1) {
                $levels[strtolower($level)] = true;
            }
        }

        $at = $text('at', 11);

        return new self(
            Range::from($request->query('range')),
            $from,
            $to,
            array_slice(array_map('strval', array_keys($levels)), 0, 16),
            $text('q', 200),
            $request->query('view') === 'groups',
            // The engine's own ceiling: a cursor names a place in every file it has open.
            $text('cursor', 16_384),
            $at !== null && ctype_digit($at) && (int) $at > 0 && (int) $at <= CarbonImmutable::now()->getTimestamp() ? (int) $at : null,
        );
    }

    /** True when something besides the range narrows the list. */
    public function narrows(): bool
    {
        return $this->from !== null || $this->levels !== [] || $this->search !== null;
    }

    public function withoutCursor(): self
    {
        return new self($this->range, $this->from, $this->to, $this->levels, $this->search, $this->grouped, null, null);
    }

    /** @param  bool  $timed  False where the source does not let its time out: the engine would refuse. */
    public function applyTo(EntryQuery $query, bool $timed = true): EntryQuery
    {
        if (! $timed) {
            // no window
        } elseif ($this->from !== null) {
            $query = $query->since($this->from)->until((string) $this->to);
        } else {
            // The engine takes instants only. The older pages of one list keep the first page's
            // start, so that they ask the same question the cursor came from.
            $now = CarbonImmutable::createFromTimestampUTC($this->at ?? CarbonImmutable::now()->getTimestamp());
            $query = $query->since($this->range->key === '24h' ? $now->subHours(24) : $now->subDays((int) $this->range->key));
        }
        if ($this->levels !== []) {
            $query = $query->levels(...$this->levels);
        }
        if ($this->search !== null) {
            $query = $query->search($this->search);
        }

        return $this->cursor === null ? $query : $query->after($this->cursor);
    }

    /**
     * The query string that asks for the same again, the place in the list aside.
     *
     * @return array<string, mixed>
     */
    public function params(): array
    {
        return array_filter([
            'range' => $this->range->key,
            'from' => $this->from,
            'to' => $this->to,
            'level' => $this->levels,
            'q' => $this->search,
            'view' => $this->grouped ? 'groups' : null,
        ], static fn (mixed $value): bool => $value !== null && $value !== []);
    }

    /**
     * The same, at a place in the list.
     *
     * @return array<string, mixed>
     */
    public function older(string $cursor): array
    {
        return $this->params() + ['cursor' => $cursor] + ($this->from === null ? ['at' => $this->at ?? CarbonImmutable::now()->getTimestamp()] : []);
    }

    /** @return array<string, mixed>  Where this page is, for the way back from an entry. */
    public function here(): array
    {
        return $this->cursor === null ? $this->params() : $this->older($this->cursor);
    }
}
