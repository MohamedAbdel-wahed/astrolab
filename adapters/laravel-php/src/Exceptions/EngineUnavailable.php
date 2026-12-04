<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

use Throwable;

/**
 * `engine_unavailable`, and also every local transport failure: no socket, no binary, a dead
 * child, a truncated frame.
 */
final class EngineUnavailable extends AstrolabException
{
    /**
     * @param  bool  $requestMayHaveBeenDelivered  True once any byte of the request was written.
     *                                             `mode = auto` never retries a non-idempotent op
     *                                             (ingest) over the CLI after this, to avoid duplicates.
     */
    public function __construct(
        string $message = '',
        ?string $errorCode = 'engine_unavailable',
        array $details = [],
        ?Throwable $previous = null,
        private readonly bool $requestMayHaveBeenDelivered = false,
    ) {
        parent::__construct($message, $errorCode, $details, $previous);
    }

    public function requestMayHaveBeenDelivered(): bool
    {
        return $this->requestMayHaveBeenDelivered;
    }
}
