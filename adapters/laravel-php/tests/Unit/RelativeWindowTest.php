<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidQuery;
use Astrolab\Query;
use Astrolab\Tests\Support\Specs;

it('emits lastDays(30) UNRESOLVED, as {"last":{"days":30}}', function () {
    $spec = Query::make()->count()->lastDays(30)->toSpec();

    expect($spec['time'])->toBe(['last' => ['days' => 30]])
        // no instants anywhere: the core is the only time authority (A3)
        ->and(json_encode($spec))->not->toContain('"from"')
        ->and(json_encode($spec))->not->toContain('"to"')
        ->and(Specs::violations($spec))->toBe([]);
});

it('emits every relative unit unresolved', function (string $method, string $unit) {
    $spec = Query::make()->count()->{$method}(3)->toSpec();

    expect($spec['time'])->toBe(['last' => [$unit => 3]]);
})->with([
    ['lastMinutes', 'minutes'], ['lastHours', 'hours'], ['lastDays', 'days'],
    ['lastWeeks', 'weeks'], ['lastMonths', 'months'],
]);

it('does not read the clock or the timezone to build a relative window', function () {
    // Same spec no matter when it is built: nothing here depends on "now".
    $first = Query::make()->count()->lastDays(30)->daily()->toSpec();
    usleep(2_000);
    $second = Query::make()->count()->lastDays(30)->daily()->toSpec();
    expect($first)->toBe($second);

    $previous = date_default_timezone_get();
    date_default_timezone_set('Pacific/Kiritimati');
    $third = Query::make()->count()->lastDays(30)->daily()->toSpec();
    date_default_timezone_set($previous);
    expect($third)->toBe($first);
});

it('passes the bucket and zone through beside the relative window', function () {
    $spec = Query::make()->count()->lastDays(30)->daily()->timezone('Africa/Cairo')->toSpec();

    expect($spec['time'])->toBe(['last' => ['days' => 30], 'bucket' => 'day', 'timezone' => 'Africa/Cairo']);
});

it('rejects relative windows outside the schema bounds', function (string $method, int $n) {
    expect(fn () => Query::make()->{$method}($n))->toThrow(InvalidQuery::class);
})->with([
    ['lastDays', 0], ['lastDays', -1], ['lastDays', 3651],
    ['lastHours', 8761], ['lastMinutes', 525601], ['lastWeeks', 521], ['lastMonths', 121],
]);

it('keeps an absolute window verbatim and keeps its offset', function () {
    $spec = Query::make()->count()
        ->between(new DateTimeImmutable('2026-11-04T00:00:00+02:00'), new DateTimeImmutable('2026-11-05T00:00:00+02:00'))
        ->toSpec();

    expect($spec['time'])->toBe(['from' => '2026-11-04T00:00:00+02:00', 'to' => '2026-11-05T00:00:00+02:00']);
});

it('renders a zero offset as Z and keeps microseconds', function () {
    $spec = Query::make()->count()
        ->between(new DateTimeImmutable('2026-11-04T00:00:00.250000Z'), new DateTimeImmutable('2026-11-05 00:00:00', new DateTimeZone('UTC')))
        ->toSpec();

    expect($spec['time'])->toBe(['from' => '2026-11-04T00:00:00.25Z', 'to' => '2026-11-05T00:00:00Z']);
});

it('rejects an absolute window that is reversed or not RFC 3339', function (mixed $from, mixed $to) {
    expect(fn () => Query::make()->between($from, $to))->toThrow(InvalidQuery::class);
})->with([
    'reversed' => ['2026-12-04T00:00:00Z', '2026-11-04T00:00:00Z'],
    'equal' => ['2026-12-04T00:00:00Z', '2026-12-04T00:00:00Z'],
    'no offset' => ['2026-11-04T00:00:00', '2026-12-04T00:00:00Z'],
    'date only' => ['2026-11-04', '2026-12-04T00:00:00Z'],
    'natural language' => ['yesterday', 'now'],
    'impossible date' => ['2026-02-30T00:00:00Z', '2026-12-04T00:00:00Z'],
]);
