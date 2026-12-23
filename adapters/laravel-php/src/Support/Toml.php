<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\ConfigurationError;

/**
 * Writes the subset of TOML the engine's configuration needs, and nothing more.
 *
 * It is a WRITER, not a parser: the engine remains the only authority on what a configuration
 * means (`core/src/config.rs` rejects an unknown key outright). Three deliberate restrictions:
 *
 *  - A float is REFUSED. Every number in a configuration is a count, a byte size, a millisecond
 *    or a money scale; writing `1.0e3` for a limit would turn an exact value into an inexact one.
 *  - `null` is written as an ABSENT key, never as an empty string. TOML has no null, and the
 *    engine spells "unset" as a missing key (`sha256`, `security.source`): an empty string there
 *    would be a value, and a value that fails validation.
 *  - Key order follows insertion order, so the emitted file is byte-stable for a given config
 *    and `astrolab:doctor` can detect staleness by comparing contents.
 */
final class Toml
{
    /**
     * @param  array<string, mixed>  $tree
     */
    public static function encode(array $tree): string
    {
        return self::table($tree, []);
    }

    /**
     * @param  array<array-key, mixed>  $tree
     * @param  list<string>  $path
     */
    private static function table(array $tree, array $path): string
    {
        $out = '';
        $nested = [];

        foreach ($tree as $key => $value) {
            $name = (string) $key;

            if ($value === null) {
                continue;                 // an unset option is an absent key, not an empty one
            }
            if ($value instanceof \stdClass) {
                $nested[$name] = (array) $value;  // a table even when empty, never `key = []`
                continue;
            }
            if (is_array($value) && ! self::isScalarList($value)) {
                $nested[$name] = $value;  // a table, or an array of tables
                continue;
            }
            $out .= self::key($name).' = '.(is_array($value) ? self::inlineArray($value) : self::scalar($value))."\n";
        }

        foreach ($nested as $name => $value) {
            $childPath = [...$path, $name];
            $header = implode('.', array_map(self::key(...), $childPath));

            if (self::isTableList($value)) {
                foreach ($value as $item) {
                    $out .= "\n[[".$header."]]\n".self::table((array) $item, $childPath);
                }

                continue;
            }

            $out .= "\n[".$header."]\n".self::table($value, $childPath);
        }

        return $out;
    }

    /** A bare key where TOML allows one, a quoted key otherwise. */
    private static function key(string $key): string
    {
        return preg_match('/^[A-Za-z0-9_-]+$/D', $key) === 1 ? $key : self::quote($key);
    }

    private static function scalar(mixed $value): string
    {
        if (is_bool($value)) {
            return $value ? 'true' : 'false';
        }
        if (is_int($value)) {
            return (string) $value;
        }
        if (is_float($value)) {
            throw new ConfigurationError('Refusing to write a float to astrolab.toml: every engine setting is an exact value.');
        }
        if (is_string($value)) {
            return self::quote($value);
        }

        throw new ConfigurationError(sprintf('Cannot write a %s to astrolab.toml.', get_debug_type($value)));
    }

    /**
     * @param  array<array-key, mixed>  $values
     */
    private static function inlineArray(array $values): string
    {
        return '['.implode(', ', array_map(self::scalar(...), $values)).']';
    }

    /** A TOML basic string. Control characters are escaped, never dropped. */
    private static function quote(string $value): string
    {
        $out = '';
        $length = strlen($value);
        for ($i = 0; $i < $length; $i++) {
            $char = $value[$i];
            $out .= match ($char) {
                '"' => '\\"',
                '\\' => '\\\\',
                "\n" => '\\n',
                "\r" => '\\r',
                "\t" => '\\t',
                "\x08" => '\\b',
                "\x0C" => '\\f',
                default => ord($char) < 0x20 || $char === "\x7F"
                    ? sprintf('\\u%04X', ord($char))
                    : $char,
            };
        }

        return '"'.$out.'"';
    }

    /**
     * @param  array<array-key, mixed>  $value
     */
    private static function isScalarList(array $value): bool
    {
        if (! array_is_list($value)) {
            return false;
        }
        foreach ($value as $item) {
            if (is_array($item)) {
                return false;
            }
        }

        return true;   // an empty array is a scalar list: it is written as `key = []`
    }

    /**
     * @param  array<array-key, mixed>  $value
     */
    private static function isTableList(array $value): bool
    {
        return array_is_list($value) && $value !== [];
    }
}
