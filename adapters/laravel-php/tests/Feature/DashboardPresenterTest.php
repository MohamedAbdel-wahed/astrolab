<?php

declare(strict_types=1);

use Astrolab\Contracts\QueryRunner;
use Astrolab\Dashboard\Format;
use Astrolab\Dashboard\Presenter;
use Astrolab\Dashboard\Timeline;
use Astrolab\EffectiveWindow;
use Astrolab\ExportResult;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\ScriptedTransport;

/** A query whose answer is given. */
function answered(array $columns, array $rows, array $meta = []): QueryRunner
{
    return new class(Result::fromArray(ScriptedTransport::result($columns, $rows, $meta))) implements QueryRunner
    {
        public function __construct(private readonly Result $result) {}

        public function execute(Query $query): Result
        {
            return $this->result;
        }

        public function export(Query $query): ExportResult
        {
            throw new LogicException('not here');
        }

        public function exportSpec(array $spec): ExportResult
        {
            throw new LogicException('not here');
        }
    };
}

function present(Query $query): array
{
    return (new Presenter(new Settings(config('astrolab'))))->present($query->lastDays(4));
}

const EGP = ['type' => 'money', 'currency' => 'EGP', 'scale' => 2];

it('draws a day without rows: zero for a count or a sum, nothing for an average', function () {
    $view = present(Query::make(answered(
        ['bucket' => 'timestamp', 'orders' => 'i64', 'revenue' => EGP, 'average' => 'f64'],
        [['2026-12-01T00:00:00Z', 2, '100050', 50025.0], ['2026-12-03T00:00:00Z', 1, '500', 500.0]],
    ))->count('orders')->sum('amount', 'revenue')->avg('amount', 'average')->daily());

    [$orders, $revenue, $average] = $view['charts'];
    expect($orders['data']['x'])->toBe(['1 Dec', '2 Dec', '3 Dec', '4 Dec'])
        ->and($orders['data']['series'][0]['values'])->toBe([2, 0, 1, 0])
        ->and($orders['data']['type'])->toBe('columns')
        ->and($revenue['data']['series'][0]['texts'])->toBe(['1,000.50 EGP', '0.00 EGP', '5.00 EGP', '0.00 EGP'])
        // An average of money is money too, though the engine sends it as a plain number.
        ->and($average['data']['series'][0]['texts'])->toBe(['500.25 EGP', 'none', '5.00 EGP', 'none'])
        ->and($average['data']['series'][0]['values'])->toBe([500.25, null, 5.0, null])
        ->and($average['data']['type'])->toBe('lines')
        // The table has the rows as they came, not the filled-in ones.
        ->and($view['table']['rows'])->toBe([
            ['Tue 1 Dec 2026', '2', '1,000.50 EGP', '500.25 EGP'],
            ['Thu 3 Dec 2026', '1', '5.00 EGP', '5.00 EGP'],
        ]);
});

it('draws the five largest groups and says how many there are', function () {
    $rows = [];
    foreach (['a' => 1, 'b' => 9, 'c' => 3, 'd' => 4, 'e' => 5, 'f' => 6] as $city => $n) {
        $rows[] = ['2026-12-01T00:00:00Z', $city, $n];
    }
    $chart = present(Query::make(answered(['bucket' => 'timestamp', 'city' => 'string', 'n' => 'i64'], $rows))->count('n')->groupBy('city')->daily())['charts'][0];

    expect(array_column($chart['data']['series'], 'name'))->toBe(['b', 'f', 'e', 'd', 'c'])
        ->and([$chart['shown'], $chart['total']])->toBe([5, 6]);
});

it('draws groups without time as bars, largest first, and a missing group as none', function () {
    $view = present(Query::make(answered(['city' => 'string', 'revenue' => EGP], [['Giza', '100'], [null, '400'], ['Tanta', null]]))->sum('amount', 'revenue')->groupBy('city'));

    expect(array_map(static fn (array $bar): array => [$bar['name'], $bar['text'], $bar['width']], $view['charts'][0]['bars']))
        ->toBe([['none', '4.00 EGP', 100.0], ['Giza', '1.00 EGP', 25.0]])
        ->and($view['table']['total'])->toBe(3);
});

it('does not draw bars for negative values', function () {
    $view = present(Query::make(answered(['city' => 'string', 'refunds' => EGP], [['Giza', '-100'], ['Tanta', '400']]))->sum('amount', 'refunds')->groupBy('city'));

    expect($view['charts'])->toBe([])->and($view['table']['rows'][0])->toBe(['Giza', '-1.00 EGP']);
});

it('shows one row as figures', function () {
    expect(present(Query::make(answered(['n' => 'i64'], [[1234567]]))->count('n'))['figures'])->toBe([['label' => 'N', 'value' => '1,234,567']]);
});

it('shows a funnel by its steps, one for each group', function () {
    $columns = ['step' => 'i64', 'event' => 'string', 'identities' => 'i64', 'conversion_from_start' => 'f64', 'conversion_from_previous' => 'f64', 'city' => 'string'];
    $view = present(Query::funnel(['signup', 'order_paid'], answered($columns, [
        [1, 'signup', 60, 1.0, 1.0, 'Giza'], [2, 'order_paid', 10, 1 / 6, 1 / 6, 'Giza'], [1, 'signup', 0, 0.0, 0.0, 'Tanta'],
    ]))->identity('user_id')->within('7 days')->groupBy('city'));

    expect(array_keys($view['funnels']))->toBe(['Giza', 'Tanta'])
        ->and($view['funnels']['Giza'][1])->toMatchArray(['name' => 'Order paid', 'text' => '10', 'width' => 16.67, 'fromStart' => '16.7%']);
});

it('shows retention by when people started, and does not call an open day zero', function () {
    $columns = ['cohort' => 'timestamp', 'offset' => 'i64', 'cohort_size' => 'i64', 'returned' => 'i64', 'rate' => 'f64', 'censored' => 'bool'];
    $view = present(Query::retention('signup', answered($columns, [
        ['2026-12-01T00:00:00Z', 7, 10, 5, 0.5, false], ['2026-12-01T00:00:00Z', 14, 0, 0, null, true], ['2026-11-24T00:00:00Z', 7, 20, 0, 0.0, false],
    ]))->identity('user_id')->weekly()->days([7, 14]));

    expect($view['offsets'])->toBe([7, 14])
        ->and(array_column($view['cohorts'], 'name'))->toBe(['24 Nov 2026', '1 Dec 2026'])
        ->and($view['cohorts'][0]['cells'][7])->toMatchArray(['text' => '0%', 'level' => 0])
        ->and($view['cohorts'][1]['cells'][7])->toMatchArray(['text' => '50%', 'level' => 3, 'title' => '5 of 10 came back'])
        ->and($view['cohorts'][1]['cells'][14])->toMatchArray(['text' => 'not yet', 'open' => false]);
});

it('says when an answer is not complete', function () {
    $view = present(Query::make(answered(['n' => 'i64'], [[1]], ['truncated' => true, 'skipped_lines' => 3, 'skipped_null_identity' => 1200]))->count('n'));

    expect($view['notes'])->toHaveCount(3)->and(implode(' ', $view['notes']))->toContain('not everything')->toContain('3 lines')->toContain('1,200 events');
});

it('steps over a clock change without losing or doubling a bucket', function (string $bucket, string $row, string $from, string $to, int $count) {
    $points = Timeline::buckets([$row], $bucket, 'Africa/Cairo', new EffectiveWindow($from, $to));
    $instants = array_map(static fn ($at): int => $at->getTimestamp(), $points);

    expect($points)->toHaveCount($count)->and(array_unique($instants))->toHaveCount($count);
})->with([
    // Cairo sets its clocks forward at midnight on 24 April 2026 and back at midnight on 30 October.
    'days, forward' => ['day', '2026-04-22T00:00:00+02:00', '2026-04-21T22:00:00Z', '2026-04-26T21:00:00Z', 5],
    'days, back' => ['day', '2026-11-01T00:00:00+02:00', '2026-10-28T21:00:00Z', '2026-11-01T22:00:00Z', 4],
    'hours, back' => ['hour', '2026-10-29T20:00:00+03:00', '2026-10-29T17:00:00Z', '2026-10-30T01:00:00Z', 8],
]);

it('keeps the rows when the window cannot be filled in', function () {
    $window = new EffectiveWindow('2026-01-01T00:00:00Z', '2026-12-01T00:00:00Z');

    expect(Timeline::buckets(['2026-05-01T00:00:00Z'], 'minute', 'UTC', $window))->toHaveCount(1)
        ->and(Timeline::buckets(['2026-05-01T00:00:00Z', '2026-05-01T07:00:00Z'], 'day', 'UTC', $window))->toHaveCount(2)
        ->and(Timeline::buckets([], 'day', 'UTC', $window))->toBe([]);
});

it('writes numbers as people read them', function () {
    expect(Format::money(-4507500, 'EGP', 2))->toBe('-45,075.00 EGP')
        ->and(Format::money(1500, 'JPY', 0))->toBe('1,500 JPY')
        ->and(Format::money(PHP_INT_MAX, 'EGP', 2))->toBe('92,233,720,368,547,758.07 EGP')
        ->and(Format::number(0.5))->toBe('0.5')->and(Format::number(1200.0))->toBe('1,200')->and(Format::number(100))->toBe('100')
        ->and(Format::percent(0.3333))->toBe('33.3%')->and(Format::percent(1))->toBe('100%');
});
