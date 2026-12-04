<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidFieldName;
use Astrolab\Filter;
use Astrolab\Query;
use Astrolab\Support\Name;

const BAD_NAMES = [
    'space' => 'ci ty',
    'quote' => "ci'ty",
    'sql injection' => 'amount; DROP TABLE users--',
    'hyphen' => 'order-id',
    'leading digit' => '1city',
    'leading dot' => '.city',
    'wildcard' => 'city*',
    'paren' => 'sum(amount)',
    'empty' => '',
    'path' => '../etc/passwd',
    'unicode' => 'città',
    'empty segment' => 'a..b',
    'trailing dot' => 'a.',
    'newline' => "city\n",
    '65 chars' => 'a123456789012345678901234567890123456789012345678901234567890123x',
];

it('rejects invalid names client-side, everywhere a name can go', function (string $bad) {
    $q = Query::make();

    foreach ([
        fn () => $q->sum($bad),
        fn () => $q->count($bad),
        fn () => $q->count('ok')->groupBy($bad),
        fn () => $q->count('ok')->groupBy('city', $bad),
        fn () => $q->count('ok')->orderBy($bad),
        fn () => $q->where($bad, 'x'),
        fn () => $q->events($bad),
        fn () => $q->timeField($bad),
        fn () => Query::onLogs($bad),
        fn () => Query::retention($bad),
        fn () => Query::funnel([$bad, 'b']),
        fn () => Query::funnel(['a', 'b'])->identity($bad),
        fn () => Filter::whereNull($bad),
    ] as $attempt) {
        expect($attempt)->toThrow(InvalidFieldName::class);
    }

    // named() folds kebab-case to snake_case (report names are kebab), so a hyphen is the one
    // character it legitimately accepts; every other bad character must still be refused.
    if (! str_contains($bad, '-')) {
        expect(fn () => Query::make()->named($bad))->toThrow(InvalidFieldName::class);
    }
})->with(BAD_NAMES);

it('accepts valid names, including dotted paths and a 64-char name', function (string $good) {
    expect(Name::isValid($good))->toBeTrue();
    expect(Query::make()->sum($good, 'total')->between('2026-11-04T00:00:00Z', '2026-12-04T00:00:00Z')->toSpec()['query']['select'][0]['field'])
        ->toBe($good);
})->with(['city', '_x', 'billing.country', 'a1_b2.c3', str_repeat('a', 64)]);

it('names the offending value and the rule in the message', function () {
    try {
        Query::make()->sum('amount; DROP TABLE users--');
        $this->fail('expected InvalidFieldName');
    } catch (InvalidFieldName $e) {
        expect($e->getMessage())->toContain('amount; DROP TABLE users--')
            ->and($e->getMessage())->toContain('^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$')
            ->and($e->errorCode())->toBe('spec_invalid');
    }
});

it('is an InvalidSpec, so one catch covers local and remote spec errors', function () {
    expect(fn () => Query::make()->sum('a b'))->toThrow(\Astrolab\Exceptions\InvalidSpec::class);
});

it('rejects an over-long derived alias with a clear message instead of emitting a bad spec', function () {
    $field = str_repeat('a', 60);

    expect(fn () => Query::make()->countDistinct($field))->toThrow(InvalidFieldName::class);
    // and passing an explicit alias fixes it
    expect(Query::make()->countDistinct($field, 'n')->between('2026-11-04T00:00:00Z', '2026-12-04T00:00:00Z')->toSpec())->toBeArray();
});
