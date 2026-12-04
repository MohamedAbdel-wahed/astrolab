<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `limit_exceeded`. `limit()` names the limit, `value()` is the configured ceiling. */
final class LimitExceeded extends AstrolabException
{
    public function limit(): ?string
    {
        $limit = $this->details()['limit'] ?? null;

        return is_string($limit) ? $limit : null;
    }

    public function value(): int|string|null
    {
        $value = $this->details()['value'] ?? null;

        return is_int($value) || is_string($value) ? $value : null;
    }
}
