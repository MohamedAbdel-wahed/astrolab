<?php

declare(strict_types=1);

namespace Astrolab\Support;

use Astrolab\Exceptions\InvalidFieldName;

/**
 * The schema's `identifier`: `^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$`, plus the rule the core adds on top
 * (semantics section 12): no empty dotted segment (`a..b`) and no trailing dot.
 *
 * Checked here so a bad name fails in microseconds with a message naming it, instead of costing a
 * round trip to learn what the regex already says.
 */
final class Name
{
    public const PATTERN = '/^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$/D';

    public static function isValid(string $name): bool
    {
        return preg_match(self::PATTERN, $name) === 1
            && ! str_contains($name, '..')
            && ! str_ends_with($name, '.');
    }

    /**
     * @param  string  $what  What the name is for ("field", "event", ...), used in the message.
     */
    public static function assert(string $name, string $what = 'field'): string
    {
        if (! self::isValid($name)) {
            throw new InvalidFieldName(sprintf(
                'Invalid %s name %s: names must match ^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$ with no empty dotted segment. '
                .'No spaces, quotes, operators or wildcards are ever accepted.',
                $what,
                self::show($name),
            ), 'spec_invalid');
        }

        return $name;
    }

    /** Printable, length-capped form of an untrusted string for an exception message. */
    private static function show(string $name): string
    {
        $shown = mb_check_encoding($name, 'UTF-8')
            ? mb_substr($name, 0, 40, 'UTF-8')
            : '(invalid UTF-8)';

        return '"'.$shown.(mb_strlen($name) > 40 ? '...' : '').'"';
    }
}
