<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidFieldName;
use Astrolab\Exceptions\InvalidQuery;
use Astrolab\Query;
use Astrolab\Security;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Specs;

/**
 * The strongest test in the package: the fluent builder must reproduce every reference spec in
 * spec/v1/examples/. Key order is normalised; nothing else is.
 */
function expectSameSpec(Query $query, string $example): void
{
    $built = $query->toSpec();
    $expected = Specs::example($example);

    expect(Specs::normalise($built))->toEqual(Specs::normalise($expected));
    // ...and what we emit is itself valid against the closed schema.
    expect(Specs::violations($built))->toBe([]);
}

const FROM = '2026-11-04T00:00:00Z';
const TO = '2026-12-04T00:00:00Z';

it('reproduces adhoc-distinct-monthly.json', function () {
    expectSameSpec(
        Query::make()->where('city', 'Cairo')->countDistinct('user_id')
            ->between('2026-01-01T00:00:00Z', '2027-01-01T00:00:00Z')->monthly(),
        'adhoc-distinct-monthly',
    );
});

it('reproduces daily-revenue.json', function () {
    expectSameSpec(
        Query::make()->named('daily-revenue')->events('order_paid')->sum('amount')->groupBy('city')
            ->between(FROM, TO)->daily(),
        'daily-revenue',
    );
});

it('reproduces export-revenue-csv.json', function () {
    expectSameSpec(
        Query::make()->named('daily-revenue')->events('order_paid')->sum('amount')->groupBy('city')
            ->between(FROM, TO)->daily()->cached(600)->exportAs('revenue.csv'),
        'export-revenue-csv',
    );
});

it('reproduces funnel-checkout.json', function () {
    expectSameSpec(
        Query::funnel(['product_viewed', 'added_to_cart', 'order_paid'])
            ->identity('user_id')->within('1 day')->between(FROM, TO),
        'funnel-checkout',
    );
});

it('reproduces nginx-error-rate.json', function () {
    expectSameSpec(
        Query::onLogs('nginx')->named('nginx_error_rate')->errorRate()->byEndpoint()
            ->between('2026-12-03T00:00:00Z', TO)->bucket('none'),
        'nginx-error-rate',
    );
});

it('reproduces nginx-slowest-endpoints.json', function () {
    expectSameSpec(
        Query::onLogs('nginx')->slowestEndpoints(10)->between('2026-12-03T00:00:00Z', TO),
        'nginx-slowest-endpoints',
    );
});

it('reproduces retention-signup.json', function () {
    expectSameSpec(
        Query::retention('user_signed_up')->identity('user_id')->weekly()->days([1, 7, 30])
            ->between('2026-06-01T00:00:00Z', TO),
        'retention-signup',
    );
});

it('reproduces security-failed-logins.json (sliding, per decision A5)', function () {
    $security = new Security(new Settings([
        'sources' => ['auth' => ['kind' => 'logs']],
        'security' => [
            'source' => 'auth',
            'failed_logins' => ['outcome_field' => 'outcome', 'failed_value' => 'failed', 'actor_field' => 'remote_addr'],
        ],
    ]));

    // failedLogins() defaults to SLIDING (A5): tumbling is evadable, since 19 attempts per
    // aligned 10-minute window defeats a threshold of 20 indefinitely. Sliding results carry
    // first_breach_at/peak rather than a per-window measure, so the ordering key is `peak`
    // (semantics §12 permits only dimensions, first_breach_at or peak for sliding).
    expectSameSpec(
        $security->failedLogins()->threshold(20)->perMinutes(10)->orderBy('peak', 'desc')
            ->between('2026-12-03T00:00:00Z', TO),
        'security-failed-logins',
    );
});

it('defaults failedLogins() to a SLIDING window (decision A5)', function () {
    $security = new Security(new Settings([
        'sources' => ['auth' => ['kind' => 'logs']],
        'security' => [
            'source' => 'auth',
            'failed_logins' => ['outcome_field' => 'outcome', 'failed_value' => 'failed', 'actor_field' => 'remote_addr'],
        ],
    ]));

    $spec = $security->failedLogins()->threshold(20)->perMinutes(10)->between(FROM, TO)->toSpec();

    expect($spec['query']['window_mode'])->toBe('sliding')
        ->and($spec['query']['window_seconds'])->toBe(600)
        ->and(Specs::violations($spec))->toBe([]);
});

it('covers every valid example file', function () {
    expect(Specs::exampleNames())->toHaveCount(8);
});

// ---- the invalid examples ------------------------------------------------------------------

it('knows the schema rejects each invalid example it is meant to reject', function (string $name) {
    expect(Specs::violations(Specs::example($name, invalid: true)))->not->toBe([]);
})->with([
    'unknown-field', 'bad-field-name', 'sql-injection-attempt', 'path-traversal-filename',
    'wrong-spec-version', 'filter-too-deep', 'missing-required', 'quantile-out-of-range',
]);

it('refuses to BUILD the invalid examples it can be asked to build', function (Closure $build, string $exception) {
    expect($build)->toThrow($exception);
})->with([
    'bad-field-name' => [
        fn () => Query::make()->sum('amount')->groupBy("ci ty'"), InvalidFieldName::class,
    ],
    'sql-injection-attempt' => [
        fn () => Query::make()->sum('amount; DROP TABLE users--'), InvalidFieldName::class,
    ],
    'path-traversal-filename' => [
        fn () => Query::make()->sum('amount')->exportAs('../../etc/passwd'), InvalidQuery::class,
    ],
    'quantile-out-of-range' => [
        fn () => Query::make()->quantile('amount', 1.0), InvalidQuery::class,
    ],
    'filter-too-deep' => [
        fn () => Query::make()->sum('amount')->where(
            \Astrolab\Filter::all(\Astrolab\Filter::all(\Astrolab\Filter::all(\Astrolab\Filter::all(\Astrolab\Filter::where('city', 'Cairo'))))),
        ), InvalidQuery::class,
    ],
    'missing-required (no time window)' => [
        fn () => Query::make()->sum('amount')->toSpec(), InvalidQuery::class,
    ],
    'events-on-log-source' => [
        fn () => Query::onLogs('nginx')->events('order_paid'), InvalidQuery::class,
    ],
]);

it('cannot express unknown-field, wrong-spec-version or funnel-on-log-source at all', function () {
    // Closed API: there is no method that adds an arbitrary key, and the version is a constant.
    $spec = Query::make()->count()->between(FROM, TO)->toSpec();
    expect($spec['spec_version'])->toBe('1.0')
        ->and(array_keys($spec))->toBe(['spec_version', 'source', 'time', 'query']);

    // A funnel is always built over the event store; a log source cannot be switched to one.
    expect(Query::funnel(['a', 'b'])->identity('u')->within('1 hour')->between(FROM, TO)->toSpec()['source'])
        ->toBe(['kind' => 'events']);
});
