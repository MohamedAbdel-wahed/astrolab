<?php

declare(strict_types=1);

namespace Astrolab\Client;

use Astrolab\Exceptions\EngineUnavailable;
use Psr\Log\LoggerInterface;
use Throwable;

/**
 * `engine.mode = "auto"`: the daemon if reachable, else the CLI, and "never silently neither".
 *
 * A fallback is REPORTED, not hidden: the Response carries `fallbackReason`, which ends up in
 * `Meta::$fallbackReason` and `Meta::$warnings`, and a warning is logged.
 *
 * Non-idempotent ops (ingest, export, compact, ...) are only retried over the CLI when the socket
 * failed BEFORE any byte of the request was written. After that the daemon may already have
 * applied it, and a retry would duplicate events.
 */
final class AutoTransport implements Transport
{
    public function __construct(
        private readonly Transport $socket,
        private readonly Transport $cli,
        private readonly ?LoggerInterface $logger = null,
    ) {}

    public function send(string $op, array $payload): Response
    {
        try {
            return $this->socket->send($op, $payload);
        } catch (EngineUnavailable $socketFailure) {
            if (! in_array($op, Protocol::IDEMPOTENT, true) && $socketFailure->requestMayHaveBeenDelivered()) {
                throw $socketFailure;
            }

            try {
                $this->logger?->warning('Astrolab: daemon unavailable, falling back to the CLI.', [
                    'op' => $op,
                    'reason' => $socketFailure->getMessage(),
                ]);
            } catch (Throwable) {
                // A log that cannot be written must not lose the answer; the Response says it too.
            }

            try {
                $response = $this->cli->send($op, $payload);
            } catch (EngineUnavailable $cliFailure) {
                throw new EngineUnavailable(sprintf(
                    'No Astrolab transport is available. Daemon: %s CLI: %s',
                    $socketFailure->getMessage(),
                    $cliFailure->getMessage(),
                ), previous: $cliFailure);
            }

            return new Response($response->result, $response->transport, $socketFailure->getMessage());
        }
    }
}
