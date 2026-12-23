<?php

namespace Tests;

use Astrolab\Client\Response;
use Astrolab\Client\Transport;
use Closure;

/** Stands in for the engine at the package's transport seam, so real decoding runs. */
final class StubTransport implements Transport
{
    /** @var list<array{string, array<mixed>}> */
    public array $sent = [];

    /** @param  Closure(string, array<mixed>): array<mixed>  $answer */
    public function __construct(private readonly Closure $answer) {}

    public function send(string $op, array $payload): Response
    {
        $this->sent[] = [$op, $payload];

        return new Response(($this->answer)($op, $payload), 'cli');
    }

    public static function install(Closure $answer): self
    {
        $stub = new self($answer);
        app()->instance(Transport::class, $stub);
        app()->forgetInstance('astrolab');
        \Astrolab\Facades\Astrolab::clearResolvedInstances();

        return $stub;
    }
}
