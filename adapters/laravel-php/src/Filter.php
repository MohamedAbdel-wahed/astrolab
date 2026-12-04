<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Exceptions\InvalidQuery;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Support\Name;

/**
 * An immutable boolean tree over comparisons: the spec's `filter`, built without any caller-supplied
 * expression. The operator set is closed; there is no regex, LIKE or raw predicate.
 *
 * Depth and width are bounded exactly as the schema bounds them (three combinators above a leaf, at
 * most eight children), so an over-deep tree fails here rather than after a round trip.
 */
final class Filter
{
    public const MAX_COMBINATOR_DEPTH = 3;

    public const MAX_WIDTH = 8;

    public const MAX_STRING_CHARS = 512;

    public const MAX_SAFE_INT = 9_007_199_254_740_992; // 2^53, semantics section 14

    private const SCALAR_OPS = ['eq', 'ne', 'lt', 'lte', 'gt', 'gte', 'contains', 'starts_with', 'ends_with'];

    private const SYMBOLS = [
        '=' => 'eq', '==' => 'eq', '!=' => 'ne', '<>' => 'ne',
        '<' => 'lt', '<=' => 'lte', '>' => 'gt', '>=' => 'gte',
    ];

    /**
     * @param  array<string, mixed>  $node
     */
    private function __construct(private readonly array $node, private readonly int $depth) {}

    /**
     * `Filter::where('city', 'Cairo')`, `Filter::where('status', '>=', 400)`,
     * `Filter::where('city', 'in', ['Cairo', 'Giza'])`, `Filter::where('amount', 'between', [1, 9])`.
     *
     * Two arguments mean equality, and a null value means "is null" (an `eq null` leaf can never
     * match, so it is refused rather than silently emitted).
     */
    public static function where(string $field, mixed $operatorOrValue = null, mixed $value = null): self
    {
        $argc = func_num_args();
        Name::assert($field);

        if ($argc === 1) {
            throw new InvalidQuery('where() needs a value: where($field, $value) or where($field, $operator, $value).', 'spec_invalid');
        }

        if ($argc === 2) {
            return $operatorOrValue === null
                ? self::whereNull($field)
                : self::leaf($field, 'eq', $operatorOrValue);
        }

        if (! is_string($operatorOrValue)) {
            throw new InvalidQuery('where() operator must be a string.', 'spec_invalid');
        }
        $op = self::SYMBOLS[$operatorOrValue] ?? $operatorOrValue;

        if (in_array($op, self::SCALAR_OPS, true)) {
            if ($value === null) {
                throw new InvalidQuery(sprintf('where(%s, %s, null) can never match; use whereNull() / whereNotNull().', $field, $op), 'spec_invalid');
            }

            return self::leaf($field, $op, $value);
        }

        return match ($op) {
            'in' => self::in($field, self::list($value, 'in')),
            'not_in' => self::notIn($field, self::list($value, 'not_in')),
            'between' => self::between($field, ...self::pair($value)),
            default => throw new InvalidQuery(sprintf('Unknown filter operator "%s".', $operatorOrValue), 'spec_invalid'),
        };
    }

    /** @param  list<mixed>  $values */
    public static function in(string $field, array $values): self
    {
        return self::set($field, 'in', $values);
    }

    /** @param  list<mixed>  $values */
    public static function notIn(string $field, array $values): self
    {
        return self::set($field, 'not_in', $values);
    }

    public static function between(string $field, mixed $low, mixed $high): self
    {
        Name::assert($field);
        $low = self::scalar($low);
        $high = self::scalar($high);
        self::sameType([$low, $high], 'between');
        if ($low === null || is_bool($low)) {
            throw new InvalidQuery('between() needs two numbers or two strings.', 'spec_invalid');
        }
        if ($low > $high) {
            throw new InvalidQuery('between() range is reversed (low > high); the core rejects it as spec_invalid.', 'spec_invalid');
        }

        return new self(['field' => $field, 'op' => 'between', 'low' => $low, 'high' => $high], 0);
    }

    public static function whereNull(string $field): self
    {
        return new self(['field' => Name::assert($field), 'op' => 'is_null'], 0);
    }

    public static function whereNotNull(string $field): self
    {
        return new self(['field' => Name::assert($field), 'op' => 'is_not_null'], 0);
    }

    public static function all(self ...$filters): self
    {
        return self::combine('all', $filters);
    }

    public static function any(self ...$filters): self
    {
        return self::combine('any', $filters);
    }

    public static function not(self $filter): self
    {
        return self::combine('not', [$filter]);
    }

    /** Number of boolean combinators between the root and the deepest leaf (a bare leaf is 0). */
    public function depth(): int
    {
        return $this->depth;
    }

    /**
     * @return array<string, mixed>
     */
    public function toArray(): array
    {
        return $this->node;
    }

    // ---------------------------------------------------------------------------------------------

    private static function leaf(string $field, string $op, mixed $value): self
    {
        $value = self::scalar($value);

        if (in_array($op, ['contains', 'starts_with', 'ends_with'], true) && ! is_string($value)) {
            throw new InvalidQuery(sprintf('Operator "%s" needs a string operand (semantics section 13).', $op), 'spec_invalid');
        }
        if (in_array($op, ['lt', 'lte', 'gt', 'gte'], true) && (is_bool($value) || $value === null)) {
            throw new InvalidQuery(sprintf('Operator "%s" needs a number or a string operand.', $op), 'spec_invalid');
        }

        return new self(['field' => $field, 'op' => $op, 'value' => $value], 0);
    }

    /** @param  list<mixed>  $values */
    private static function set(string $field, string $op, array $values): self
    {
        Name::assert($field);
        if ($values === [] || count($values) > 100) {
            throw new InvalidQuery(sprintf('%s needs between 1 and 100 values.', $op), 'spec_invalid');
        }
        $values = array_map(self::scalar(...), array_values($values));
        self::sameType($values, $op);

        // Duplicates have no semantic effect (semantics section 13); drop them.
        $unique = [];
        foreach ($values as $v) {
            $unique[json_encode($v)] = $v;
        }

        return new self(['field' => $field, 'op' => $op, 'values' => array_values($unique)], 0);
    }

    /**
     * @param  list<self>  $filters
     */
    private static function combine(string $kind, array $filters): self
    {
        if ($filters === [] || count($filters) > self::MAX_WIDTH) {
            throw new InvalidQuery(sprintf('%s() needs between 1 and %d filters.', $kind, self::MAX_WIDTH), 'spec_invalid');
        }

        $depth = 1 + max(array_map(static fn (self $f): int => $f->depth, $filters));
        if ($depth > self::MAX_COMBINATOR_DEPTH) {
            throw new InvalidQuery(sprintf(
                'Filter nesting is too deep: at most %d nested all/any/not above a comparison.',
                self::MAX_COMBINATOR_DEPTH,
            ), 'spec_invalid');
        }

        $children = array_map(static fn (self $f): array => $f->node, array_values($filters));

        return new self([$kind => $kind === 'not' ? $children[0] : $children], $depth);
    }

    /**
     * @return list<mixed>
     */
    private static function list(mixed $value, string $op): array
    {
        if (! is_array($value) || ! array_is_list($value)) {
            throw new InvalidQuery(sprintf('%s needs a list of values.', $op), 'spec_invalid');
        }

        return $value;
    }

    /**
     * @return array{0: mixed, 1: mixed}
     */
    private static function pair(mixed $value): array
    {
        if (! is_array($value) || ! array_is_list($value) || count($value) !== 2) {
            throw new InvalidQuery('between needs a [low, high] pair.', 'spec_invalid');
        }

        return [$value[0], $value[1]];
    }

    /**
     * Validate one comparison value against the schema's `scalar`.
     */
    private static function scalar(mixed $value): string|int|float|bool|null
    {
        if ($value === null || is_bool($value)) {
            return $value;
        }
        if (is_int($value)) {
            if (abs($value) > self::MAX_SAFE_INT) {
                throw new InvalidSpec('Integers beyond 2^53 cannot appear in a spec (semantics section 14).', 'spec_invalid');
            }

            return $value;
        }
        if (is_float($value)) {
            if (! is_finite($value)) {
                throw new InvalidSpec('NaN and infinity cannot appear in a spec (semantics section 14).', 'spec_invalid');
            }

            return $value;
        }
        if (is_string($value)) {
            if (! mb_check_encoding($value, 'UTF-8')) {
                throw new InvalidSpec('Filter values must be well-formed UTF-8.', 'spec_invalid');
            }
            if (mb_strlen($value, 'UTF-8') > self::MAX_STRING_CHARS) {
                throw new InvalidSpec(sprintf('A filter string is capped at %d characters.', self::MAX_STRING_CHARS), 'spec_invalid');
            }

            return $value;
        }

        throw new InvalidSpec('A filter value must be a string, number, boolean or null.', 'spec_invalid');
    }

    /**
     * No cross-type coercion, ever (semantics section 13): a mixed-type set or range is rejected.
     *
     * @param  list<mixed>  $values
     */
    private static function sameType(array $values, string $op): void
    {
        $types = array_unique(array_map(
            static fn (mixed $v): string => match (true) {
                is_int($v), is_float($v) => 'number',
                is_string($v) => 'string',
                is_bool($v) => 'bool',
                default => 'null',
            },
            $values,
        ));

        if (count($types) > 1) {
            throw new InvalidQuery(sprintf('%s needs operands of one type; got %s.', $op, implode(' and ', $types)), 'spec_invalid');
        }
    }
}
