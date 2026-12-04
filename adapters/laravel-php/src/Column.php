<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Exceptions\ResultDecodeError;

/**
 * One entry of `meta.columns`: the declared type that drives decoding (semantics section 11).
 */
final class Column
{
    public const TYPES = ['string', 'i64', 'f64', 'money', 'bool', 'timestamp', 'null'];

    public function __construct(
        public readonly string $name,
        public readonly string $type,
        public readonly ?string $currency = null,
        public readonly ?int $scale = null,
    ) {}

    /**
     * @param  array<mixed>  $column
     */
    public static function fromArray(array $column): self
    {
        $name = $column['name'] ?? null;
        $type = $column['type'] ?? null;
        if (! is_string($name) || ! is_string($type)) {
            throw new ResultDecodeError('meta.columns entries need a string "name" and "type".');
        }
        // An unknown type is an error, not a string: a future type must not be mangled by an old adapter.
        if (! in_array($type, self::TYPES, true)) {
            throw new ResultDecodeError(sprintf('Unknown column type "%s" for column "%s"; upgrade the adapter.', $type, $name));
        }

        $currency = null;
        $scale = null;
        if ($type === 'money') {
            $currency = $column['currency'] ?? null;
            $scale = $column['scale'] ?? null;
            if (! is_string($currency) || ! is_int($scale) || $scale < 0) {
                throw new ResultDecodeError(sprintf('Money column "%s" must declare a currency and a non-negative integer scale.', $name));
            }
        }

        return new self($name, $type, $currency, $scale);
    }

    public function isMoney(): bool
    {
        return $this->type === 'money';
    }

    /**
     * Render integer minor units as a decimal string using this column's scale, without floats and
     * without BCMath: `45075` at scale 2 is `"450.75"`. Accepts the raw wire string or an int.
     */
    public function formatMinor(int|string $minor): string
    {
        if (! $this->isMoney() || $this->scale === null) {
            throw new ResultDecodeError(sprintf('Column "%s" is not a money column.', $this->name));
        }

        return self::decimalString((string) $minor, $this->scale);
    }

    public static function decimalString(string $minor, int $scale): string
    {
        if (preg_match('/^-?\d+$/D', $minor) !== 1) {
            throw new ResultDecodeError('Minor units must be an integer string.');
        }
        $negative = str_starts_with($minor, '-');
        $digits = ltrim($negative ? substr($minor, 1) : $minor, '0');
        $digits = str_pad($digits === '' ? '0' : $digits, $scale + 1, '0', STR_PAD_LEFT);

        $whole = $scale === 0 ? $digits : substr($digits, 0, -$scale);
        $fraction = $scale === 0 ? '' : '.'.substr($digits, -$scale);

        return ($negative && $digits !== str_repeat('0', strlen($digits)) ? '-' : '').$whole.$fraction;
    }
}
