<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

use Astrolab\Client\Response;
use Astrolab\Client\Transport;
use Throwable;

/** Records every send and returns a canned answer (or throws). */
final class SpyTransport implements Transport
{
    /** @var list<array{op: string, payload: array<mixed>}> */
    public array $sent = [];

    /** @var array<mixed> */
    public array $result = [];

    public ?Throwable $throw = null;

    public ?string $fallbackReason = null;

    public function send(string $op, array $payload): Response
    {
        $this->sent[] = ['op' => $op, 'payload' => $payload];

        if ($this->throw !== null) {
            throw $this->throw;
        }

        return new Response($this->result, 'socket', $this->fallbackReason);
    }

    /** @return list<array{op: string, payload: array<mixed>}> */
    public function sentOps(string $op): array
    {
        return array_values(array_filter($this->sent, static fn (array $s): bool => $s['op'] === $op));
    }
}
