<?php

declare(strict_types=1);

namespace Astrolab\Exceptions;

/** `path_refused`: the core refused a file. `source()`, `file()` and `reason()` come from `details`. */
final class PathRefused extends AstrolabException
{
    public function source(): ?string
    {
        return $this->detail('source');
    }

    public function file(): ?string
    {
        return $this->detail('file');
    }

    public function reason(): ?string
    {
        return $this->detail('reason');
    }

    private function detail(string $key): ?string
    {
        $value = $this->details()[$key] ?? null;

        return is_string($value) ? $value : null;
    }
}
