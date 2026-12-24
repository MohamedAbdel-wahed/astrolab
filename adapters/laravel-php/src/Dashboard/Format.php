<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Column;
use Carbon\CarbonImmutable;

/** Numbers, money and times as people read them. */
final class Format
{
    /** `signup_completed` and `daily-revenue` as words. */
    public static function label(string $name): string
    {
        return ucfirst(trim(str_replace(['_', '-', '.'], ' ', $name)));
    }

    public static function number(int|float $value): string
    {
        if (is_int($value)) {
            return number_format($value);
        }

        $text = number_format($value, abs($value) >= 100 ? 1 : 3);

        return str_contains($text, '.') ? rtrim(rtrim($text, '0'), '.') : $text;
    }

    public static function money(int|float $minor, string $currency, int $scale): string
    {
        // Whole minor units never pass through a float; an average is one already.
        $text = is_int($minor) ? Column::decimalString((string) $minor, $scale) : number_format($minor / 10 ** $scale, $scale, '.', '');

        return self::group($text).' '.$currency;
    }

    public static function percent(int|float $ratio): string
    {
        $text = number_format($ratio * 100, 1);

        return (str_ends_with($text, '.0') ? substr($text, 0, -2) : $text).'%';
    }

    public static function time(string $instant, string $timezone, string $format = 'j M Y, H:i:s'): string
    {
        return CarbonImmutable::parse($instant)->setTimezone($timezone)->format($format);
    }

    private static function group(string $decimal): string
    {
        [$whole, $fraction] = array_pad(explode('.', $decimal, 2), 2, null);
        $whole = (string) preg_replace('/\B(?=(\d{3})+(?!\d))/', ',', $whole);

        return $fraction === null ? $whole : $whole.'.'.$fraction;
    }
}
