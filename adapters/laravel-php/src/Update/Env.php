<?php

declare(strict_types=1);

namespace Astrolab\Update;

final class Env
{
    /** The text of an .env with these lines and no others of the same names. Null takes a name out. */
    public static function with(string $text, array $lines): string
    {
        foreach ($lines as $name => $value) {
            $text = (string) preg_replace('/^'.preg_quote((string) $name, '/').'=.*(\R|\z)/m', '', $text);
            if ($value !== null) {
                $text .= ($text === '' || str_ends_with($text, "\n") ? '' : "\n").$name.'='.$value."\n";
            }
        }

        return $text;
    }
}
