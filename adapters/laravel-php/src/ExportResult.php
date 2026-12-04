<?php

declare(strict_types=1);

namespace Astrolab;

/**
 * The outcome of `export()`: the file was written by the ENGINE into the configured export dir;
 * PHP never sees its path or contents.
 */
final class ExportResult
{
    /**
     * @param  string  $filename  The single path component the spec asked for.
     * @param  array<string, mixed>  $details  Whatever extra the engine reported, verbatim.
     */
    public function __construct(
        public readonly string $filename,
        public readonly string $format,
        public readonly ?Meta $meta = null,
        public readonly array $details = [],
    ) {}
}
