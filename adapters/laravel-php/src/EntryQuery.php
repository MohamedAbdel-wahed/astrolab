<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Support\Rfc3339;
use Closure;
use DateTimeInterface;

/**
 * A question about single log entries (`docs/log-entries.md`). Immutable, like Query. The engine
 * reads, filters and masks; values it does not accept come back as InvalidSpec.
 */
final class EntryQuery
{
    /**
     * @param  Closure(array<string, mixed>): Entries  $send
     * @param  array<string, mixed>  $payload
     */
    public function __construct(private readonly Closure $send, private readonly array $payload) {}

    /** Any of these levels, whatever their case. Not for nginx's access log. */
    public function levels(string ...$levels): self
    {
        return $this->with('levels', array_values($levels));
    }

    /** nginx's access log only, both ends included. */
    public function status(int $min, int $max): self
    {
        return $this->with('status_min', $min)->with('status_max', $max);
    }

    /** nginx's logs only: part of the path. */
    public function path(string $part): self
    {
        return $this->with('path', $part);
    }

    /** nginx's logs only: the client's address, exactly as the log has it. */
    public function ip(string $address): self
    {
        return $this->with('ip', $address);
    }

    /** nginx's access log only: requests that took at least this long. */
    public function slowerThan(int|float $seconds): self
    {
        return $this->with('min_seconds', $seconds);
    }

    public function search(string $text): self
    {
        return $this->with('search', $text);
    }

    /** From this instant, included. */
    public function since(DateTimeInterface|string $from): self
    {
        return $this->with('from', Rfc3339::from($from, 'since()'));
    }

    /** Up to this instant, excluded. */
    public function until(DateTimeInterface|string $to): self
    {
        return $this->with('to', Rfc3339::from($to, 'until()'));
    }

    /** Entries or groups in one answer, 1 to 200. */
    public function limit(int $limit): self
    {
        return $this->with('limit', $limit);
    }

    /** Go on from the `next` of an earlier answer to the same question. */
    public function after(string $cursor): self
    {
        return $this->with('cursor', $cursor);
    }

    /** Pass over this many first, 0 to 100,000; after a cursor, counted from there. */
    public function offset(int $offset): self
    {
        return $this->with('offset', $offset);
    }

    /** Also say how many follow (`remaining`), counting at most this many, 1 to 10,000. */
    public function counting(int $most): self
    {
        return $this->with('count', $most);
    }

    /** The newest entries first. */
    public function get(): Entries
    {
        return ($this->send)($this->payload);
    }

    /** Entries that repeat, as one group each, the most recent first. */
    public function groups(): Entries
    {
        // A cursor belongs to a list.
        return ($this->send)(array_diff_key($this->payload, ['cursor' => true]) + ['mode' => 'groups']);
    }

    /**
     * One entry with everything it holds, or null when it is no longer in the log.
     *
     * @return ?array<string, mixed>
     */
    public function find(string $id): ?array
    {
        return ($this->send)(['source' => $this->payload['source'], 'mode' => 'entry', 'id' => $id])->entries->first();
    }

    private function with(string $member, mixed $value): self
    {
        return new self($this->send, [$member => $value] + $this->payload);
    }
}
