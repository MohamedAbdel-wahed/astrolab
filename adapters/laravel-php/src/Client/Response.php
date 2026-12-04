<?php

declare(strict_types=1);

namespace Astrolab\Client;

/**
 * A successful engine answer plus how it travelled.
 */
final class Response
{
    /**
     * @param  array<mixed>  $result  The decoded `result` object.
     * @param  'socket'|'cli'  $transport
     * @param  ?string  $fallbackReason  Why the socket was abandoned, when `mode = auto` fell back.
     */
    public function __construct(
        public readonly array $result,
        public readonly string $transport,
        public readonly ?string $fallbackReason = null,
    ) {}
}
