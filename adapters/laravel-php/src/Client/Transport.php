<?php

declare(strict_types=1);

namespace Astrolab\Client;

/**
 * One request/response exchange with the engine. Implementations differ in WHERE the engine is
 * (daemon socket, CLI process), never in what they send: the payload is a spec document for
 * `query`/`export`, the question for `entries`, `{events: [...]}` for `ingest`, and `[]` for the rest.
 */
interface Transport
{
    /**
     * @param  'query'|'export'|'ingest'|'compact'|'aggregate'|'prune'|'ping'|'version'|'entries'  $op
     * @param  array<mixed>  $payload
     *
     * @throws \Astrolab\Exceptions\AstrolabException  A mapped core error, or EngineUnavailable.
     */
    public function send(string $op, array $payload): Response;
}
