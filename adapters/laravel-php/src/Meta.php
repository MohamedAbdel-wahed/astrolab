<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Exceptions\ResultDecodeError;

/**
 * The typed result envelope metadata. Not an array: a caller cannot mistake it for data.
 */
final class Meta
{
    /**
     * @param  list<Column>  $columns
     * @param  array<string, int>  $effectiveLimits
     * @param  list<string>  $warnings
     * @param  'socket'|'cli'|'fake'|null  $transport  How this answer reached us.
     * @param  ?string  $fallbackReason  Set when `mode = auto` abandoned the socket for the CLI. Never hidden.
     */
    public function __construct(
        public readonly array $columns,
        public readonly int $rowsScanned,
        public readonly int $skippedLines,
        public readonly int $durationMs,
        public readonly bool $cacheHit,
        public readonly ?EffectiveWindow $effectiveWindow = null,
        public readonly array $effectiveLimits = [],
        public readonly ?string $tzdataVersion = null,
        public readonly int $skippedNullIdentity = 0,
        public readonly array $warnings = [],
        public readonly ?string $specVersion = null,
        public readonly ?string $engineVersion = null,
        public readonly ?int $partitionsScanned = null,
        public readonly ?string $rollupUsed = null,
        public readonly bool $truncated = false,
        public readonly ?string $transport = null,
        public readonly ?string $fallbackReason = null,
    ) {}

    /**
     * @param  array<mixed>  $meta
     */
    public static function fromArray(array $meta): self
    {
        $columns = [];
        if (! isset($meta['columns']) || ! is_array($meta['columns'])) {
            throw new ResultDecodeError('Result meta has no "columns"; refusing to guess column types.');
        }
        foreach ($meta['columns'] as $column) {
            if (! is_array($column)) {
                throw new ResultDecodeError('meta.columns entries must be objects.');
            }
            $columns[] = Column::fromArray($column);
        }

        $window = null;
        if (isset($meta['effective_window']) && is_array($meta['effective_window'])) {
            $from = $meta['effective_window']['from'] ?? null;
            $to = $meta['effective_window']['to'] ?? null;
            if (is_string($from) && is_string($to)) {
                $window = new EffectiveWindow($from, $to);
            }
        }

        $limits = [];
        if (isset($meta['effective_limits']) && is_array($meta['effective_limits'])) {
            foreach ($meta['effective_limits'] as $name => $value) {
                if (is_string($name) && is_int($value)) {
                    $limits[$name] = $value;
                }
            }
        }

        $warnings = [];
        if (isset($meta['warnings']) && is_array($meta['warnings'])) {
            foreach ($meta['warnings'] as $warning) {
                $warnings[] = is_string($warning) ? $warning : (json_encode($warning) ?: '(unprintable warning)');
            }
        }

        return new self(
            columns: $columns,
            rowsScanned: self::int($meta, 'rows_scanned'),
            skippedLines: self::int($meta, 'skipped_lines'),
            durationMs: self::int($meta, 'duration_ms'),
            cacheHit: (bool) ($meta['cache_hit'] ?? false),
            effectiveWindow: $window,
            effectiveLimits: $limits,
            tzdataVersion: isset($meta['tzdata_version']) && is_string($meta['tzdata_version']) ? $meta['tzdata_version'] : null,
            skippedNullIdentity: self::int($meta, 'skipped_null_identity', 0),
            warnings: $warnings,
            specVersion: isset($meta['spec_version']) && is_string($meta['spec_version']) ? $meta['spec_version'] : null,
            engineVersion: isset($meta['engine_version']) && is_string($meta['engine_version']) ? $meta['engine_version'] : null,
            partitionsScanned: isset($meta['partitions_scanned']) && is_int($meta['partitions_scanned']) ? $meta['partitions_scanned'] : null,
            rollupUsed: isset($meta['rollup_used']) && is_string($meta['rollup_used']) ? $meta['rollup_used'] : null,
            truncated: (bool) ($meta['truncated'] ?? false),
        );
    }

    public function column(string $name): ?Column
    {
        foreach ($this->columns as $column) {
            if ($column->name === $name) {
                return $column;
            }
        }

        return null;
    }

    /**
     * A copy recording how the answer travelled. The fallback reason is also appended to
     * `warnings`, so it shows up wherever warnings are surfaced.
     */
    public function withTransport(string $transport, ?string $fallbackReason = null): self
    {
        $warnings = $this->warnings;
        if ($fallbackReason !== null) {
            $warnings[] = 'transport_fallback: '.$fallbackReason;
        }

        return new self(
            $this->columns, $this->rowsScanned, $this->skippedLines, $this->durationMs, $this->cacheHit,
            $this->effectiveWindow, $this->effectiveLimits, $this->tzdataVersion, $this->skippedNullIdentity,
            $warnings, $this->specVersion, $this->engineVersion, $this->partitionsScanned, $this->rollupUsed,
            $this->truncated, $transport, $fallbackReason,
        );
    }

    /**
     * @param  array<mixed>  $meta
     */
    private static function int(array $meta, string $key, ?int $default = null): int
    {
        $value = $meta[$key] ?? $default;
        if (! is_int($value)) {
            throw new ResultDecodeError(sprintf('Result meta.%s must be an integer.', $key));
        }

        return $value;
    }
}
