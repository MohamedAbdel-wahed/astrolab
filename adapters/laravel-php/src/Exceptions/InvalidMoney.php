<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/**
 * `money_must_be_minor_units`. Thrown locally by `track()` for a declared money field that is not
 * an integer, and mapped from the core when the engine refuses one.
 */
final class InvalidMoney extends AstrolabException
{
    public function field(): ?string
    {
        $field = $this->details()['field'] ?? null;

        return is_string($field) ? $field : null;
    }
}
