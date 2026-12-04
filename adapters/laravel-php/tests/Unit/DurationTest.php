<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidDuration;
use Astrolab\Query;

function funnelWithin(string $duration): int
{
    return Query::funnel(['a', 'b'])->identity('user_id')->within($duration)
        ->between('2026-11-04T00:00:00Z', '2026-12-04T00:00:00Z')->toSpec()['query']['within_seconds'];
}

it('normalises the closed grammar to within_seconds', function (string $duration, int $seconds) {
    expect(funnelWithin($duration))->toBe($seconds);
})->with([
    ['1 second', 1], ['30 seconds', 30], ['1 minute', 60], ['90 minutes', 5400],
    ['1 hour', 3600], ['24 hours', 86400], ['1 day', 86400], ['7 days', 604800],
    ['1 week', 604800], ['4 weeks', 2419200], ['30 days', 2592000], ['999999 seconds', 999999],
]);

it('rejects everything outside the grammar ^\d{1,6} (second|minute|hour|day|week)s?$', function (string $duration) {
    expect(fn () => Query::funnel(['a', 'b'])->identity('u')->within($duration))
        ->toThrow(InvalidDuration::class);
})->with([
    'empty' => [''],
    'no space' => ['1day'],
    'two spaces' => ['1  day'],
    'leading space' => [' 1 day'],
    'trailing space' => ['1 day '],
    'trailing newline' => ["1 day\n"],
    'capitalised' => ['1 Day'],
    'upper' => ['1 DAYS'],
    'month' => ['1 month'],
    'year' => ['1 year'],
    'fortnight' => ['2 fortnights'],
    'decimal' => ['1.5 hours'],
    'negative' => ['-1 day'],
    'plus' => ['+1 day'],
    'seven digits' => ['1000000 seconds'],
    'compound' => ['1 day 2 hours'],
    'natural language' => ['yesterday'],
    'relative expression' => ['next monday'],
    'iso 8601' => ['P1D'],
    'abbreviation' => ['1 d'],
    'unit only' => ['day'],
    'number only' => ['5'],
    'zero' => ['0 seconds'],
    'too long (31 days)' => ['31 days'],
    'too long (5 weeks)' => ['5 weeks'],
    'injection' => ['1 day; DROP TABLE'],
]);

it('is not a date parser: strtotime-style strings never get through', function () {
    foreach (['tomorrow', '+1 week', 'last friday', 'noon', '@86400'] as $input) {
        expect(fn () => Query::parseDuration($input))->toThrow(InvalidDuration::class);
    }
});

it('refuses within() on anything but a funnel', function () {
    expect(fn () => Query::make()->within('1 day'))->toThrow(\Astrolab\Exceptions\InvalidQuery::class);
});
