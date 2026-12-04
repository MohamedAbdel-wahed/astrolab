<?php

declare(strict_types=1);

use Astrolab\Client\Transport;
use Astrolab\Contracts\AstrolabClient;
use Astrolab\Exceptions\ReportNameCollision;
use Astrolab\Exceptions\UnknownReport;
use Astrolab\Facades\Astrolab;
use Astrolab\Report;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Tests\Fixtures\ReportsCollision\A\DailyRevenue as CollidingA;
use Astrolab\Tests\Fixtures\ReportsCollision\B\DailyRevenue as CollidingB;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\SpyTransport;
use Astrolab\Tests\Support\Specs;
use Illuminate\Contracts\Cache\Repository;
use Illuminate\Support\Facades\Cache;

function registry(string $directory, ?Repository $cache = null): ReportRegistry
{
    return new ReportRegistry(app(), $cache, $directory, 'astrolab:reports');
}

it('resolves kebab-case names from class basenames', function (string $class, string $name) {
    expect(Report::nameFor($class))->toBe($name);
})->with([
    ['DailyRevenue', 'daily-revenue'],
    ['App\\Reports\\DailyRevenue', 'daily-revenue'],
    ['Checkout', 'checkout'],
    ['HTTPErrors', 'http-errors'],
    ['Q4Revenue', 'q4-revenue'],
    ['Top10Pages', 'top10-pages'],
    ['Daily_Revenue', 'daily-revenue'],
    ['NginxP95Latency', 'nginx-p95-latency'],
]);

it('discovers reports in the configured directory and skips non-reports', function () {
    $map = registry(__DIR__.'/../Fixtures/Reports')->all();

    expect($map)->toBe([
        'checkout' => \Astrolab\Tests\Fixtures\Reports\Checkout::class,
        'daily-revenue' => \Astrolab\Tests\Fixtures\Reports\DailyRevenue::class,
    ]);
});

it('raises a hard error NAMING BOTH CLASSES on a name collision', function () {
    try {
        registry(__DIR__.'/../Fixtures/ReportsCollision')->all();
        $this->fail('expected ReportNameCollision');
    } catch (ReportNameCollision $e) {
        expect($e->getMessage())
            ->toContain(CollidingA::class)
            ->toContain(CollidingB::class)
            ->toContain('daily-revenue')
            ->and($e->name)->toBe('daily-revenue')
            ->and([$e->firstClass, $e->secondClass])->toBe([CollidingA::class, CollidingB::class]);
    }
});

it('is never last-one-wins: the collision is raised even for an unrelated name', function () {
    $registry = registry(__DIR__.'/../Fixtures/ReportsCollision');

    expect(fn () => $registry->resolve('something-else'))->toThrow(ReportNameCollision::class);
    expect(fn () => $registry->resolve('daily-revenue'))->toThrow(ReportNameCollision::class);
});

it('does not cache a colliding map', function () {
    $cache = Cache::store('array');
    $registry = registry(__DIR__.'/../Fixtures/ReportsCollision', $cache);

    expect(fn () => $registry->all())->toThrow(ReportNameCollision::class);
    expect($cache->has('astrolab:reports'))->toBeFalse();
});

it('treats an explicit registration colliding with a discovered report as a collision too', function () {
    $registry = registry(__DIR__.'/../Fixtures/Reports');

    expect(fn () => $registry->register(CollidingA::class))->toThrow(ReportNameCollision::class);
});

it('caches the map in the framework cache', function () {
    $cache = Cache::store('array');
    registry(__DIR__.'/../Fixtures/Reports', $cache)->all();

    expect($cache->get('astrolab:reports'))->toHaveKey('daily-revenue');

    // A second registry over an EMPTY directory still resolves: it read the cache, not the disk.
    $empty = Engine::dir();
    $report = registry($empty, $cache)->resolve('daily-revenue');
    expect($report)->toBeInstanceOf(\Astrolab\Tests\Fixtures\Reports\DailyRevenue::class);
});

it('rescans once on a miss, so a stale cache never hides a new report', function () {
    $cache = Cache::store('array');
    $cache->forever('astrolab:reports', ['ghost' => 'App\\Reports\\Ghost']);

    $registry = registry(__DIR__.'/../Fixtures/Reports', $cache);

    expect($registry->resolve('daily-revenue'))->toBeInstanceOf(Report::class);
    expect($cache->get('astrolab:reports'))->not->toHaveKey('ghost');
});

it('rescans when a cached class no longer exists', function () {
    $cache = Cache::store('array');
    $cache->forever('astrolab:reports', ['daily-revenue' => 'App\\Reports\\Deleted']);

    expect(registry(__DIR__.'/../Fixtures/Reports', $cache)->resolve('daily-revenue'))
        ->toBeInstanceOf(\Astrolab\Tests\Fixtures\Reports\DailyRevenue::class);
});

it('throws UnknownReport listing what exists', function () {
    expect(fn () => registry(__DIR__.'/../Fixtures/Reports')->resolve('nope'))
        ->toThrow(UnknownReport::class, 'daily-revenue');
});

it('honours auto_discover = false but still accepts explicit registration', function () {
    $registry = new ReportRegistry(app(), null, __DIR__.'/../Fixtures/Reports', 'astrolab:reports', autoDiscover: false);
    expect($registry->all())->toBe([]);

    $registry->register(\Astrolab\Tests\Fixtures\Reports\Checkout::class);
    expect($registry->all())->toBe(['checkout' => \Astrolab\Tests\Fixtures\Reports\Checkout::class]);
});

it('resolves Astrolab::report() through the container to a bound, named query', function () {
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;
    app()->instance(Transport::class, $spy);

    $query = app(AstrolabClient::class)->report('daily-revenue')->between('2026-11-04T00:00:00Z', '2026-12-04T00:00:00Z');

    expect(Specs::normalise($query->toSpec()))->toEqual(Specs::normalise(Specs::example('daily-revenue')));

    $result = $query->get();
    expect($result->rows[0]['amount_sum'])->toBe(9_007_199_254_740_993)
        ->and($spy->sentOps('query'))->toHaveCount(1)
        ->and($spy->sentOps('query')[0]['payload']['report'])->toBe('daily_revenue');
});

it('binds a report that builds its own Query (a funnel)', function () {
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;
    app()->instance(Transport::class, $spy);

    $spec = app(AstrolabClient::class)->report('checkout')->lastDays(30)->toSpec();

    expect($spec['report'])->toBe('checkout')
        ->and($spec['query']['kind'])->toBe('funnel')
        ->and($spec['time'])->toBe(['last' => ['days' => 30]]);

    app(AstrolabClient::class)->report('checkout')->lastDays(30)->get();
    expect($spy->sentOps('query'))->toHaveCount(1);
});

it('is reachable through the facade', function () {
    app()->instance(Transport::class, new SpyTransport);

    expect(Astrolab::report('daily-revenue')->lastDays(30)->toSpec()['time'])
        ->toBe(['last' => ['days' => 30], 'bucket' => 'day', 'timezone' => 'UTC']);
});
