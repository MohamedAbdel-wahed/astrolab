<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `manifest_corrupt`: the record of compacted files cannot be used. `reason()` is `corrupt`, `version_unsupported` or `too_large`. */
final class ManifestCorrupt extends AstrolabException
{
    public function reason(): ?string
    {
        $value = $this->details()['reason'] ?? null;

        return is_string($value) ? $value : null;
    }
}
