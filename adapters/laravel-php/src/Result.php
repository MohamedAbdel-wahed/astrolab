<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Exceptions\ResultDecodeError;
use Illuminate\Support\Collection;

/**
 * What `get()` returns: `rows` as a Collection of associative arrays, `meta` as a typed Meta.
 *
 * Money columns are decoded to `int` minor units by their DECLARED type in `meta.columns`, never by
 * the shape of the value. `rawRows` keeps the wire strings for BCMath / arbitrary-precision callers.
 */
final class Result
{
    /**
     * @param  Collection<int, array<string, mixed>>  $rows  Decoded rows (money as int).
     * @param  Collection<int, array<string, mixed>>  $rawRows  Rows as received (money as strings).
     */
    public function __construct(
        public readonly Collection $rows,
        public readonly Meta $meta,
        public readonly Collection $rawRows,
    ) {}

    /**
     * Decode a `{rows, meta}` result object from the engine.
     *
     * @param  array<mixed>  $result
     */
    public static function fromArray(array $result): self
    {
        if (! isset($result['rows']) || ! is_array($result['rows']) || ! isset($result['meta']) || ! is_array($result['meta'])) {
            throw new ResultDecodeError('Result must contain "rows" and "meta".');
        }

        $meta = Meta::fromArray($result['meta']);
        $types = [];
        foreach ($meta->columns as $column) {
            $types[$column->name] = $column;
        }

        $decoded = [];
        $raw = [];
        foreach ($result['rows'] as $index => $row) {
            if (! is_array($row)) {
                throw new ResultDecodeError(sprintf('Row %s is not an object.', (string) $index));
            }
            $out = [];
            foreach ($row as $name => $value) {
                $name = (string) $name;
                if (! isset($types[$name])) {
                    throw new ResultDecodeError(sprintf('Row %s has column "%s" that meta.columns does not declare.', (string) $index, $name));
                }
                $out[$name] = self::decode($types[$name], $value);
            }
            $decoded[] = $out;
            $raw[] = $row;
        }

        return new self(new Collection($decoded), $meta, new Collection($raw));
    }

    /**
     * Build a result from rows already in PHP types. For fakes and tests; no wire decoding happens.
     *
     * @param  iterable<array<string, mixed>>  $rows
     */
    public static function fromRows(iterable $rows, ?Meta $meta = null): self
    {
        $collection = new Collection($rows instanceof Collection ? $rows->all() : (is_array($rows) ? $rows : iterator_to_array($rows, false)));
        $collection = $collection->values();

        return new self($collection, $meta ?? self::inferMeta($collection), $collection);
    }

    public function withMeta(Meta $meta): self
    {
        return new self($this->rows, $meta, $this->rawRows);
    }

    /**
     * Divide two columns of every row, e.g. `errorRate()` rows: `errors / requests`. The spec has
     * no arithmetic by design, so the division is here. A zero or null denominator yields null.
     *
     * @return Collection<int, array<string, mixed>>
     */
    public function withRatio(string $numerator, string $denominator, string $as = 'rate'): Collection
    {
        return $this->rows->map(static function (array $row) use ($numerator, $denominator, $as): array {
            $n = $row[$numerator] ?? null;
            $d = $row[$denominator] ?? null;
            $row[$as] = (is_int($n) || is_float($n)) && (is_int($d) || is_float($d)) && $d != 0
                ? $n / $d
                : null;

            return $row;
        });
    }

    /** Shorthand for the `errorRate()` shape: adds `error_rate` = `errors` / `requests`. */
    public function withErrorRate(string $as = 'error_rate'): Collection
    {
        return $this->withRatio('errors', 'requests', $as);
    }

    private static function decode(Column $column, mixed $value): mixed
    {
        if ($value === null) {
            return null; // an empty sum is null (D2); a null group key is a real group.
        }

        switch ($column->type) {
            case 'money':
                return self::decodeMoney($column, $value);
            case 'i64':
                if (is_int($value)) {
                    return $value;
                }
                if (is_string($value) && preg_match('/^-?\d+$/D', $value) === 1 && (string) (int) $value === $value) {
                    return (int) $value;
                }
                break;
            case 'f64':
                if (is_int($value) || is_float($value)) {
                    return (float) $value;
                }
                break;
            case 'bool':
                if (is_bool($value)) {
                    return $value;
                }
                break;
            case 'string':
            case 'timestamp':
                if (is_string($value)) {
                    return $value;
                }
                break;
        }

        throw new ResultDecodeError(sprintf('Column "%s" is declared %s but the value is not.', $column->name, $column->type));
    }

    private static function decodeMoney(Column $column, mixed $value): int
    {
        // Money is a JSON string of integer minor units. A bare number is a protocol violation:
        // it may already have been rounded by a parser, so it is refused, not trusted.
        if (! is_string($value) || preg_match('/^-?(0|[1-9]\d*)$/D', $value) !== 1) {
            throw new ResultDecodeError(sprintf('Money column "%s" must be a JSON string of integer minor units.', $column->name));
        }
        if (PHP_INT_SIZE < 8) {
            throw new ResultDecodeError('Money needs a 64-bit PHP build to decode as int; use rawRows with BCMath.');
        }
        $int = (int) $value;
        if ((string) $int !== $value) {
            throw new ResultDecodeError(sprintf('Money column "%s" is outside the 64-bit integer range.', $column->name));
        }

        return $int;
    }

    /**
     * @param  Collection<int, array<string, mixed>>  $rows
     */
    private static function inferMeta(Collection $rows): Meta
    {
        $types = [];
        foreach ($rows as $row) {
            foreach ($row as $name => $value) {
                $types[$name] ??= match (true) {
                    is_int($value) => 'i64',
                    is_float($value) => 'f64',
                    is_bool($value) => 'bool',
                    is_string($value) => 'string',
                    default => 'null',
                };
            }
        }

        $columns = [];
        foreach ($types as $name => $type) {
            $columns[] = new Column((string) $name, $type);
        }

        return (new Meta($columns, $rows->count(), 0, 0, false))->withTransport('fake');
    }
}
