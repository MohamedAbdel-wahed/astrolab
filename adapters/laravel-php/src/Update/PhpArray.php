<?php

declare(strict_types=1);

namespace Astrolab\Update;

use ParseError;
use PhpToken;

/**
 * Where the keys of a `return [...]` config file are, as byte offsets, read from PHP's own tokens.
 * Only what a text insertion needs; anything unusual is null and the caller leaves it alone.
 */
final class PhpArray
{
    /**
     * @param  int  $open  Offset just after the `[`.
     * @param  int  $close  Offset of the `]`.
     * @param  array<string, PhpArrayEntry>  $entries
     */
    private function __construct(
        public readonly int $open,
        public readonly int $close,
        public readonly array $entries,
    ) {}

    /** The array the file returns, or null when it is not one plain `return [` with string keys. */
    public static function parse(string $code): ?self
    {
        try {
            $all = PhpToken::tokenize($code, TOKEN_PARSE);
        } catch (ParseError) {
            return null;
        }
        $tokens = array_values(array_filter($all, static fn (PhpToken $t): bool => ! $t->isIgnorable()));

        $depth = 0;
        $start = null;
        foreach ($tokens as $i => $token) {
            $depth += self::step($token);
            if ($depth === 0 && $token->is(T_RETURN)) {
                if ($start !== null || ($tokens[$i + 1]->text ?? '') !== '[') {
                    return null;
                }
                $start = $i + 1;
            }
        }

        return $start === null ? null : self::read($code, $tokens, $start, $end);
    }

    /**
     * Whether requiring the file a second time is safe: a named function or class in it is not.
     */
    public static function declaresNothing(string $code): bool
    {
        $tokens = array_values(array_filter(PhpToken::tokenize($code), static fn (PhpToken $t): bool => ! $t->isIgnorable()));
        foreach ($tokens as $i => $token) {
            $named = $token->is(T_FUNCTION) && ($tokens[$i + 1]->text ?? '(') !== '(' && ($tokens[$i + 1]->text ?? '') !== '&';
            $type = $token->is([T_CLASS, T_INTERFACE, T_TRAIT, T_ENUM]) && ! ($tokens[$i - 1] ?? $token)->is([T_DOUBLE_COLON, T_NEW]);
            if ($named || $type) {
                return false;
            }
        }

        return true;
    }

    /** How a token changes the bracket depth. */
    private static function step(PhpToken $token): int
    {
        return match (true) {
            $token->is(['(', '[', '{', T_CURLY_OPEN, T_DOLLAR_OPEN_CURLY_BRACES, T_ATTRIBUTE]) => 1,
            $token->is([')', ']', '}']) => -1,
            default => 0,
        };
    }

    /**
     * @param  list<PhpToken>  $tokens  Without whitespace and comments.
     * @param  int  $i  The index of the `[`.
     * @param  ?int  $end  Set to the index of the matching `]`.
     */
    private static function read(string $code, array $tokens, int $i, ?int &$end): ?self
    {
        $open = $tokens[$i]->pos + 1;
        $entries = [];
        $i++;
        while (isset($tokens[$i]) && $tokens[$i]->text !== ']') {
            $key = $tokens[$i];
            if (! $key->is(T_CONSTANT_ENCAPSED_STRING) || ! ($tokens[$i + 1] ?? $key)->is(T_DOUBLE_ARROW)) {
                return null;
            }
            $first = $i + 2;
            $depth = 0;
            for ($j = $first; isset($tokens[$j]); $j++) {
                if ($depth === 0 && ($tokens[$j]->text === ',' || $tokens[$j]->text === ']')) {
                    break;
                }
                $depth += self::step($tokens[$j]);
            }
            if (! isset($tokens[$j]) || $j === $first) {
                return null;
            }
            $last = $tokens[$j - 1];

            $child = null;
            if ($tokens[$first]->text === '[') {
                $child = self::read($code, $tokens, $first, $childEnd);
                $child = $childEnd === $j - 1 ? $child : null;
            }

            $comma = $tokens[$j]->text === ',' ? $tokens[$j] : null;
            $entries[substr($key->text, 1, -1)] = new PhpArrayEntry(
                key: $key->pos,
                value: $tokens[$first]->pos,
                valueEnd: $last->pos + strlen($last->text),
                comma: $comma !== null,
                end: self::lineEnd($code, $comma !== null ? $comma->pos + 1 : $last->pos + strlen($last->text)),
                child: $child,
            );
            $i = $comma !== null ? $j + 1 : $j;
        }
        if (! isset($tokens[$i])) {
            return null;
        }
        $end = $i;

        return new self($open, $tokens[$i]->pos, $entries);
    }

    /**
     * Just after the newline that ends this line, if only a comment is left on it; else null.
     */
    public static function lineEnd(string $code, int $from): ?int
    {
        return preg_match('~\G[ \t]*(?:(?://|#)[^\n]*|/\*(?:(?!\*/)[^\n])*\*/[ \t]*)?\n~', $code, $match, 0, $from) === 1
            ? $from + strlen($match[0])
            : null;
    }

    /** The start of the line `$offset` is on. */
    public static function lineStart(string $code, int $offset): int
    {
        $newline = strrpos(substr($code, 0, $offset), "\n");

        return $newline === false ? 0 : $newline + 1;
    }

    /** The start of the comment lines directly above the line `$offset` is on, or of that line. */
    public static function commentStart(string $code, int $offset): int
    {
        $start = self::lineStart($code, $offset);
        while ($start > 0) {
            $above = self::lineStart($code, $start - 1);
            if (preg_match('~^[ \t]*(//|#|/\*|\*)~', substr($code, $above, $start - $above)) !== 1) {
                break;
            }
            $start = $above;
        }

        return $start;
    }
}
