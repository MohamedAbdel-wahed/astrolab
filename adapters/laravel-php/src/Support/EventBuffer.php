<?php

declare(strict_types=1);

namespace Astrolab\Support;

/**
 * The in-memory batch behind `track()`. A PHP array append and nothing else: no file, no socket,
 * no logger. `drain()` hands the batch over exactly once, so a flush cannot send an event twice.
 */
final class EventBuffer
{
    /** A runaway loop must not exhaust memory; excess events are counted, not stored. */
    public const MAX_EVENTS = 5_000;

    /** @var list<array<string, mixed>> */
    private array $events = [];

    private int $overflow = 0;

    /**
     * @param  array<string, mixed>  $event
     */
    public function add(array $event): void
    {
        if (count($this->events) >= self::MAX_EVENTS) {
            $this->overflow++;

            return;
        }
        $this->events[] = $event;
    }

    public function count(): int
    {
        return count($this->events);
    }

    /**
     * @return array{events: list<array<string, mixed>>, overflow: int}
     */
    public function drain(): array
    {
        $batch = ['events' => $this->events, 'overflow' => $this->overflow];
        $this->events = [];
        $this->overflow = 0;

        return $batch;
    }
}
