<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidQuery;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Filter;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Tests\Support\Specs;

const W_FROM = '2026-11-04T00:00:00Z';
const W_TO = '2026-12-04T00:00:00Z';

function agg(): Query
{
    return Query::make()->count('n')->between(W_FROM, W_TO);
}

it('is immutable: every call returns a new query and leaves the original alone', function () {
    $base = Query::make()->count('n');
    $withCity = $base->where('city', 'Cairo');

    expect($withCity)->not->toBe($base)
        ->and($base->between(W_FROM, W_TO)->toSpec()['query'])->not->toHaveKey('filter')
        ->and($withCity->between(W_FROM, W_TO)->toSpec()['query']['filter'])->toBe(['field' => 'city', 'op' => 'eq', 'value' => 'Cairo']);
});

it('emits a spec that validates against the closed schema for every builder shape', function (Closure $build) {
    $spec = $build()->toSpec();

    expect(Specs::violations($spec))->toBe([]);
})->with([
    'every measure' => [fn () => Query::make()->count()->sum('a')->avg('b')->min('c')->max('d')->countDistinct('e')->quantile('f', 0.5)->between(W_FROM, W_TO)],
    'per-measure filter' => [fn () => Query::make()->count('all')->count('big', Filter::where('amount', '>', 1000))->between(W_FROM, W_TO)],
    'order, limit, offset' => [fn () => agg()->groupBy('city')->orderBy('n', 'desc', 'last')->limit(5)->offset(10)],
    'limits' => [fn () => agg()->withLimits(['timeout_ms' => 1000, 'max_result_rows' => 50])],
    'time field and week start' => [fn () => agg()->timeField('time_local')->weekly()->weekStart('sunday')->timezone('Africa/Cairo')],
    'quarterly' => [fn () => agg()->quarterly()],
    'cache refresh' => [fn () => agg()->cached(60, refresh: true)],
    'any-order funnel with step filter and group' => [fn () => Query::funnel([['event' => 'a', 'where' => Filter::where('plan', 'pro')], 'b'])->identity('u')->within('2 hours')->anyOrder()->groupBy('city')->between(W_FROM, W_TO)],
    'retention return event, months' => [fn () => Query::retention('signup')->returnEvent('login')->identity('u')->monthly()->months([1, 3])->between(W_FROM, W_TO)],
    'sliding threshold' => [fn () => Query::make()->events('login_failed')->count('n')->groupBy('ip')->threshold(5, '>')->perMinutes(10)->sliding()->limit(20)->between(W_FROM, W_TO)],
    'tumbling threshold with order' => [fn () => Query::make()->sum('amount', 'total')->threshold(100.5, '<=')->perHours(1)->orderBy('window_start')->between(W_FROM, W_TO)],
]);

// ---- filters ----------------------------------------------------------------------------------

it('maps filter operators and symbols', function (array $args, array $leaf) {
    expect(Filter::where(...$args)->toArray())->toBe($leaf);
})->with([
    [['city', 'Cairo'], ['field' => 'city', 'op' => 'eq', 'value' => 'Cairo']],
    [['n', '>=', 400], ['field' => 'n', 'op' => 'gte', 'value' => 400]],
    [['n', '!=', 1], ['field' => 'n', 'op' => 'ne', 'value' => 1]],
    [['n', '<>', 1], ['field' => 'n', 'op' => 'ne', 'value' => 1]],
    [['n', '<', 1.5], ['field' => 'n', 'op' => 'lt', 'value' => 1.5]],
    [['city', 'contains', 'air'], ['field' => 'city', 'op' => 'contains', 'value' => 'air']],
    [['city', 'starts_with', 'Ca'], ['field' => 'city', 'op' => 'starts_with', 'value' => 'Ca']],
    [['city', 'in', ['a', 'b', 'a']], ['field' => 'city', 'op' => 'in', 'values' => ['a', 'b']]],
    [['city', 'not_in', ['a']], ['field' => 'city', 'op' => 'not_in', 'values' => ['a']]],
    [['n', 'between', [1, 9]], ['field' => 'n', 'op' => 'between', 'low' => 1, 'high' => 9]],
    [['city', null], ['field' => 'city', 'op' => 'is_null']],
]);

it('refuses filters the core would refuse', function (Closure $build) {
    expect($build)->toThrow(InvalidSpec::class);
})->with([
    'eq null' => [fn () => Filter::where('c', '=', null)],
    'contains a number' => [fn () => Filter::where('c', 'contains', 5)],
    'contains a bool' => [fn () => Filter::where('c', 'contains', false)],
    'lt a bool' => [fn () => Filter::where('c', '<', true)],
    'reversed range' => [fn () => Filter::between('c', 10, 1)],
    'mixed-type range' => [fn () => Filter::between('c', 1, 'z')],
    'mixed-type set' => [fn () => Filter::in('c', [1, 'a'])],
    'empty set' => [fn () => Filter::in('c', [])],
    '101-value set' => [fn () => Filter::in('c', range(1, 101))],
    'unknown operator' => [fn () => Filter::where('c', 'like', '%x%')],
    'regex-ish operator' => [fn () => Filter::where('c', '~', '.*')],
    'string over 512 chars' => [fn () => Filter::where('c', str_repeat('a', 513))],
    'integer beyond 2^53' => [fn () => Filter::where('c', 9_007_199_254_740_993)],
    'NaN' => [fn () => Filter::where('c', NAN)],
    'infinity' => [fn () => Filter::where('c', INF)],
    'object value' => [fn () => Filter::where('c', new stdClass)],
    'invalid UTF-8' => [fn () => Filter::where('c', "\xFF")],
]);

it('accepts a 512-character string and 2^53 exactly', function () {
    expect(Filter::where('c', str_repeat('a', 512))->toArray()['value'])->toHaveLength(512);
    expect(Filter::where('c', 9_007_199_254_740_992)->toArray()['value'])->toBe(9_007_199_254_740_992);
});

it('combines filters with all/any/not, bounded at three combinators', function () {
    $leaf = Filter::where('a', 1);

    expect(Filter::all($leaf, $leaf)->depth())->toBe(1)
        ->and(Filter::not(Filter::any($leaf, Filter::all($leaf)))->depth())->toBe(3)
        ->and(fn () => Filter::not(Filter::not(Filter::not(Filter::not($leaf)))))->toThrow(InvalidQuery::class)
        ->and(fn () => Filter::all(...array_fill(0, 9, $leaf)))->toThrow(InvalidQuery::class)
        ->and(fn () => Filter::all())->toThrow(InvalidQuery::class);
});

it('AND-s repeated where() calls into one all node', function () {
    $spec = agg()->where('city', 'Cairo')->where('plan', 'pro')->whereIn('tier', ['a', 'b'])->toSpec();

    expect($spec['query']['filter'])->toBe(['all' => [
        ['field' => 'city', 'op' => 'eq', 'value' => 'Cairo'],
        ['field' => 'plan', 'op' => 'eq', 'value' => 'pro'],
        ['field' => 'tier', 'op' => 'in', 'values' => ['a', 'b']],
    ]]);
    expect(Specs::violations($spec))->toBe([]);
});

it('refuses a combined filter nested deeper than the schema allows', function () {
    $nested = Filter::any(Filter::all(Filter::where('a', 1)));    // 2 combinators
    $q = agg()->where($nested)->where('b', 2);                    // wrapped in `all`: 3, still fine
    expect(Specs::violations($q->toSpec()))->toBe([]);

    $tooDeep = agg()->where(Filter::not(Filter::any(Filter::all(Filter::where('a', 1)))));
    expect(fn () => $tooDeep->where('b', 2)->toSpec())->toThrow(InvalidQuery::class);
});

it('supports whereAny, whereNull, whereNotNull, whereBetween, whereNotIn', function () {
    $spec = agg()
        ->whereAny(Filter::where('a', 1), Filter::where('b', 2))
        ->whereNull('c')->whereNotNull('d')->whereBetween('e', 1, 5)->whereNotIn('f', ['x'])
        ->toSpec();

    expect(Specs::violations($spec))->toBe([])
        ->and(count($spec['query']['filter']['all']))->toBe(5);
});

// ---- presets ----------------------------------------------------------------------------------

it('errorRate() emits ONE query with two measures and leaves the division to the adapter', function () {
    $spec = Query::onLogs('nginx')->errorRate()->byEndpoint()->lastHours(24)->toSpec();

    expect($spec['query']['select'])->toBe([
        ['as' => 'requests', 'fn' => 'count'],
        ['as' => 'errors', 'fn' => 'count', 'filter' => ['field' => 'status', 'op' => 'gte', 'value' => 400]],
    ])->and($spec['query'])->not->toHaveKey('expression')
        ->and(json_encode($spec))->not->toContain('/');
});

it('divides the two returned columns in the adapter, with null for a zero denominator', function () {
    $result = Result::fromRows([
        ['endpoint' => '/a', 'requests' => 200, 'errors' => 50],
        ['endpoint' => '/b', 'requests' => 0, 'errors' => 0],
        ['endpoint' => '/c', 'requests' => 10, 'errors' => null],
    ]);

    $rates = $result->withErrorRate()->pluck('error_rate')->all();

    expect($rates)->toBe([0.25, null, null]);
});

it('keeps slowestEndpoints grouping on the configured field', function () {
    $normalised = Query::onLogs('nginx')->slowestEndpoints(5, 'endpoint')->lastHours(1)->toSpec();

    // No redundant `as`: the schema defaults an omitted alias to the field name, and
    // semantics §8 makes `endpoint` the config-derived field to group on in the first place.
    expect($normalised['query']['group_by'])->toBe([['field' => 'endpoint']])
        ->and($normalised['query']['limit'])->toBe(5);
});

it('log presets are refused off a log source', function () {
    expect(fn () => Query::make()->slowestEndpoints())->toThrow(InvalidQuery::class)
        ->and(fn () => Query::make()->errorRate())->toThrow(InvalidQuery::class)
        ->and(fn () => Query::make()->byEndpoint())->toThrow(InvalidQuery::class);
});

it('lets a Report switch an events query to a log source before adding measures', function () {
    $spec = Query::make()->logs('nginx')->slowestEndpoints(3)->lastHours(1)->toSpec();

    expect($spec['source'])->toBe(['kind' => 'logs', 'name' => 'nginx']);
    expect(fn () => Query::make()->events('a')->logs('nginx'))->toThrow(InvalidQuery::class);
});

// ---- structural validation --------------------------------------------------------------------

it('refuses calls that do not belong to the query kind', function (Closure $build) {
    expect($build)->toThrow(InvalidQuery::class);
})->with([
    'sum on a funnel' => [fn () => Query::funnel(['a', 'b'])->sum('x')],
    'daily on a funnel (time.bucket must stay none)' => [fn () => Query::funnel(['a', 'b'])->daily()],
    'hourly on a retention' => [fn () => Query::retention('a')->hourly()],
    'bucket on a threshold' => [fn () => Query::make()->count()->threshold(1)->daily()],
    'orderBy on a funnel' => [fn () => Query::funnel(['a', 'b'])->orderBy('step')],
    'limit on a retention' => [fn () => Query::retention('a')->limit(5)],
    'identity on an aggregate' => [fn () => Query::make()->identity('u')],
    'days() on a funnel' => [fn () => Query::funnel(['a', 'b'])->days([1])],
    'sliding on an aggregate' => [fn () => Query::make()->sliding()],
    'offset on a threshold' => [fn () => Query::make()->count()->threshold(1)->offset(5)],
    'one-step funnel' => [fn () => Query::funnel(['a'])],
    'eleven-step funnel' => [fn () => Query::funnel(range('a', 'k'))],
    'duplicate retention offsets' => [fn () => Query::retention('a')->days([1, 1])],
    'retention offset 366' => [fn () => Query::retention('a')->days([366])],
    'zero limit' => [fn () => Query::make()->limit(0)],
    'unknown limit name' => [fn () => Query::make()->withLimits(['max_everything' => 1])],
    'limit above its schema maximum' => [fn () => Query::make()->withLimits(['timeout_ms' => 3_600_001])],
    'cache ttl zero' => [fn () => Query::make()->cached(0)],
    'unknown bucket' => [fn () => Query::make()->bucket('fortnight')],
    'bad weekStart' => [fn () => Query::make()->weekStart('friday')],
    'bad timezone' => [fn () => Query::make()->timezone('Not A Zone!')],
    'export with a path' => [fn () => Query::make()->exportAs('exports/a.csv')],
    'export dotfile' => [fn () => Query::make()->exportAs('.hidden.csv')],
    'export unknown format' => [fn () => Query::make()->exportAs('a.xlsx')],
    'q = 0' => [fn () => Query::make()->quantile('x', 0.0)],
    'q = 1' => [fn () => Query::make()->quantile('x', 1.0)],
    'q = NaN' => [fn () => Query::make()->quantile('x', NAN)],
]);

it('refuses specs the schema or semantics would reject, at toSpec() time', function (Closure $build) {
    expect($build)->toThrow(InvalidQuery::class);
})->with([
    'funnel without identity' => [fn () => Query::funnel(['a', 'b'])->within('1 day')->between(W_FROM, W_TO)->toSpec()],
    'funnel without within' => [fn () => Query::funnel(['a', 'b'])->identity('u')->between(W_FROM, W_TO)->toSpec()],
    'retention without offsets' => [fn () => Query::retention('a')->identity('u')->daily()->between(W_FROM, W_TO)->toSpec()],
    'retention without cohort bucket' => [fn () => Query::retention('a')->identity('u')->days([1])->between(W_FROM, W_TO)->toSpec()],
    'threshold without value' => [fn () => Query::make()->count()->asThreshold()->perMinutes(1)->between(W_FROM, W_TO)->toSpec()],
    'threshold without window' => [fn () => Query::make()->count()->threshold(1)->between(W_FROM, W_TO)->toSpec()],
    'threshold with two measures' => [fn () => Query::make()->count('a')->count('b')->threshold(1)->perMinutes(1)->between(W_FROM, W_TO)->toSpec()],
    'sliding with avg' => [fn () => Query::make()->avg('x')->threshold(1)->perMinutes(1)->sliding()->between(W_FROM, W_TO)->toSpec()],
    'threshold window over 24h' => [fn () => Query::make()->count()->threshold(1)->perHours(25)],
    'aggregate with no measure' => [fn () => Query::make()->between(W_FROM, W_TO)->toSpec()],
    'duplicate output names' => [fn () => Query::make()->count('n')->sum('x', 'n')->between(W_FROM, W_TO)->toSpec()],
    'measure collides with reserved bucket' => [fn () => Query::make()->count('bucket')->daily()->between(W_FROM, W_TO)->toSpec()],
    'group_by collides with a measure' => [fn () => Query::make()->count('city')->groupBy('city')->between(W_FROM, W_TO)->toSpec()],
    'threshold column collides' => [fn () => Query::make()->count('peak')->threshold(1)->perMinutes(1)->between(W_FROM, W_TO)->toSpec()],
]);

it('allows `bucket` as a name when no bucketing is requested', function () {
    expect(Specs::violations(Query::make()->count('bucket')->between(W_FROM, W_TO)->toSpec()))->toBe([]);
});

it('refuses to run an unbound query with a clear message', function () {
    expect(fn () => Query::make()->count()->lastDays(1)->get())->toThrow(LogicException::class, 'not bound to a client');
});

it('encodes floats with the shortest round-trip form regardless of php.ini', function () {
    $previous = ini_get('serialize_precision');
    ini_set('serialize_precision', '17');
    try {
        $json = Query::onLogs('nginx')->slowestEndpoints(10)->lastHours(1)->toJson();
    } finally {
        ini_set('serialize_precision', (string) $previous);
    }

    expect($json)->toContain('"q":0.95')->not->toContain('0.9499');
});

it('serialises as JSON via JsonSerializable', function () {
    $q = agg();

    expect(json_decode(json_encode($q), true))->toEqual($q->toSpec());
});

it('refuses non-UTF-8 and NaN anywhere in the spec instead of emitting a lossy document', function () {
    expect(fn () => agg()->where('c', "bad\xB1")->toSpec())->toThrow(InvalidSpec::class);
});
