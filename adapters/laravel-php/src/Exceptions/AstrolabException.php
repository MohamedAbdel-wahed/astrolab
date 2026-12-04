<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

use RuntimeException;
use Throwable;

/**
 * Base of every exception this package throws on purpose.
 *
 * `errorCode()` is the stable core code (`limit_exceeded`, ...) when the failure came from the
 * engine, and null for failures detected locally. Callers switch on the exception CLASS; nothing
 * in this package ever parses a message.
 */
class AstrolabException extends RuntimeException
{
    /**
     * @param  array<string, mixed>  $details  The `error.details` object from the core, verbatim.
     */
    public function __construct(
        string $message = '',
        private readonly ?string $errorCode = null,
        private readonly array $details = [],
        ?Throwable $previous = null,
    ) {
        parent::__construct($message, 0, $previous);
    }

    public function errorCode(): ?string
    {
        return $this->errorCode;
    }

    /**
     * @return array<string, mixed>
     */
    public function details(): array
    {
        return $this->details;
    }
}
