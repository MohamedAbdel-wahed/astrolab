<?php

declare(strict_types=1);

use Astrolab\Astrolab as RealClient;
use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Client\Transport;
use Astrolab\Events\ExportFinished;
use Astrolab\Exceptions\LimitExceeded;
use Astrolab\Exceptions\ProtocolError;
use Astrolab\Facades\Astrolab;
use Astrolab\Jobs\ExportReport;
use Astrolab\Meta;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\SpyTransport;
use Illuminate\Support\Facades\Bus;
use Illuminate\Support\Facades\Event;

function clientOver(Transport $transport, array $config = []): RealClient
{
    return new RealClient(
        $transport,
        new Settings(array_replace_recursive(config('astrolab'), $config), base_path()),
        new ReportRegistry(app(), null, sys_get_temp_dir().'/astrolab-no-reports'),
    );
}

afterEach(function () {
    putenv('FAKE_ENGINE_LOG');
});

it('returns a typed Result: rows as a Collection, meta as a Meta object', function () {
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;

    $result = clientOver($spy)->events()->sum('amount')->groupBy('city')->lastDays(30)->get();

    expect($result->rows)->toBeInstanceOf(\Illuminate\Support\Collection::class)
        ->and($result->meta)->toBeInstanceOf(Meta::class)
        ->and($result->meta->rowsScanned)->toBe(3)
        ->and($result->meta->skippedLines)->toBe(0)
        ->and($result->meta->durationMs)->toBe(7)
        ->and($result->meta->cacheHit)->toBeFalse()
        ->and($result->meta->tzdataVersion)->toBe('2026b')
        ->and($result->meta->skippedNullIdentity)->toBe(0)
        ->and($result->meta->warnings)->toBe([])
        ->and($result->meta->effectiveWindow->from)->toBe('2026-11-05T00:00:00Z')
        ->and($result->meta->effectiveWindow->to)->toBe('2026-12-04T09:30:00Z')
        ->and($result->meta->columns)->toHaveCount(2)
        ->and($result->meta->column('amount_sum')->scale)->toBe(2)
        ->and($result->meta->column('amount_sum')->formatMinor($result->rows[0]['amount_sum']))->toBe('90071992547409.93')
        ->and($result->rows[0])->toBe(['city' => 'Cairo', 'amount_sum' => 9_007_199_254_740_993]);

    // the relative window went to the engine UNRESOLVED
    expect($spy->sentOps('query')[0]['payload']['time'])->toBe(['last' => ['days' => 30]]);
});

it('reports the CLI fallback in meta, not just in a log', function () {
    $dir = Engine::dir();
    $auto = new AutoTransport(new SocketTransport($dir.'/none.sock'), new CliTransport(Engine::installCli($dir)));

    $result = clientOver($auto)->events()->sum('amount')->groupBy('city')->lastDays(30)->get();

    expect($result->meta->transport)->toBe('cli')
        ->and($result->meta->fallbackReason)->toContain('Cannot connect')
        ->and($result->meta->warnings)->toHaveCount(1)
        ->and($result->meta->warnings[0])->toStartWith('transport_fallback:');
});

it('reports the socket transport with no fallback when the daemon answers', function () {
    $dir = Engine::dir();
    [$daemon] = Engine::startDaemon($dir.'/a.sock');

    try {
        $auto = new AutoTransport(new SocketTransport($dir.'/a.sock'), new CliTransport(Engine::installCli($dir)));
        $result = clientOver($auto)->events()->sum('amount')->lastDays(1)->get();

        expect($result->meta->transport)->toBe('socket')
            ->and($result->meta->fallbackReason)->toBeNull()
            ->and($result->meta->warnings)->toBe([]);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('surfaces a mapped exception from the transport unchanged', function () {
    $spy = new SpyTransport;
    $spy->throw = new LimitExceeded('over', 'limit_exceeded', ['limit' => 'max_result_rows', 'value' => 10_000]);

    expect(fn () => clientOver($spy)->events()->count()->lastDays(1)->get())->toThrow(LimitExceeded::class);
});

it('validates the spec BEFORE any I/O', function () {
    $spy = new SpyTransport;

    expect(fn () => clientOver($spy)->events()->sum('bad field')->lastDays(1)->get())->toThrow(\Astrolab\Exceptions\InvalidFieldName::class);
    expect($spy->sent)->toBe([]);
});

it('applies cache.default_ttl only when the query did not ask for caching itself', function () {
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;
    $client = clientOver($spy, ['cache' => ['default_ttl' => 120]]);

    $client->events()->count()->lastDays(1)->get();
    $client->events()->count()->lastDays(1)->cached(600)->get();

    expect($spy->sentOps('query')[0]['payload']['cache'])->toBe(['ttl_seconds' => 120])
        ->and($spy->sentOps('query')[1]['payload']['cache'])->toBe(['ttl_seconds' => 600]);

    // default 0 = no caching unless asked
    $spy2 = new SpyTransport;
    $spy2->result = Engine::QUERY_RESULT;
    clientOver($spy2)->events()->count()->lastDays(1)->get();
    expect($spy2->sentOps('query')[0]['payload'])->not->toHaveKey('cache');
});

it('leaves cache keys to the engine: nothing in PHP hashes an unresolved window', function () {
    // The adapter must not cache a relative window itself: its key would describe a window that
    // moves (the bug docs/configuration.md "Cache keys" describes). It forwards cache.ttl_seconds.
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;
    $client = clientOver($spy);

    $client->events()->count()->lastDays(1)->cached(60)->get();
    $client->events()->count()->lastDays(1)->cached(60)->get();

    expect($spy->sentOps('query'))->toHaveCount(2);
});

it('exports through the engine and returns an ExportResult', function () {
    $spy = new SpyTransport;
    $spy->result = ['meta' => Engine::QUERY_RESULT['meta'], 'rows' => []];

    $export = clientOver($spy)->events()->sum('amount')->groupBy('city')->lastDays(30)->export('revenue.csv');

    expect($export->filename)->toBe('revenue.csv')
        ->and($export->format)->toBe('csv')
        ->and($export->meta)->toBeInstanceOf(Meta::class)
        ->and($spy->sentOps('export')[0]['payload']['output'])->toBe(['format' => 'csv', 'filename' => 'revenue.csv']);
});

it('refuses to export a spec without an output section', function () {
    expect(fn () => clientOver(new SpyTransport)->exportSpec(['spec_version' => '1.0']))->toThrow(ProtocolError::class);
});

it('queues heavy exports as a job that carries the already-validated spec', function () {
    Bus::fake();

    Astrolab::events()->sum('amount')->groupBy('city')->lastDays(30)->exportLater('revenue.parquet');

    Bus::assertDispatched(ExportReport::class, function (ExportReport $job) {
        return $job->spec['output'] === ['format' => 'parquet', 'filename' => 'revenue.parquet']
            && $job->spec['time'] === ['last' => ['days' => 30]];
    });
});

it('fails exportLater at the call site when the query is invalid, not in the worker', function () {
    Bus::fake();

    expect(fn () => Astrolab::events()->lastDays(30)->exportLater('x.csv'))->toThrow(\Astrolab\Exceptions\InvalidQuery::class);
    Bus::assertNothingDispatched();
});

it('the export job runs the export once and announces the result', function () {
    Event::fake([ExportFinished::class]);
    $spy = new SpyTransport;
    $spy->result = ['meta' => Engine::QUERY_RESULT['meta'], 'rows' => []];
    $spec = \Astrolab\Query::make()->count()->lastDays(1)->exportAs('a.ndjson')->toSpec();

    (new ExportReport($spec))->handle(clientOver($spy), app(\Illuminate\Contracts\Events\Dispatcher::class));

    expect($spy->sentOps('export'))->toHaveCount(1);
    Event::assertDispatched(ExportFinished::class, fn (ExportFinished $e) => $e->result->filename === 'a.ndjson');
    expect((new ExportReport($spec))->tries)->toBe(1); // exports are not retried
});

it('routes the export job to the configured queue', function () {
    config(['astrolab.queue.connection' => 'redis', 'astrolab.queue.queue' => 'exports']);

    $job = new ExportReport(\Astrolab\Query::make()->count()->lastDays(1)->exportAs('a.csv')->toSpec());

    expect($job->connection)->toBe('redis')->and($job->queue)->toBe('exports');
});

it('builds the transport from engine.mode', function (string $mode, string $class) {
    config(['astrolab.engine.mode' => $mode]);
    app()->forgetInstance(Transport::class);
    app()->forgetInstance(Settings::class);

    expect(app(Transport::class))->toBeInstanceOf($class);
})->with([
    ['auto', AutoTransport::class],
    ['daemon', SocketTransport::class],
    ['cli', CliTransport::class],
    ['bogus', AutoTransport::class], // an unknown mode never silently disables transport
]);

it('daemon mode never falls back: a dead socket is an error', function () {
    config(['astrolab.engine.mode' => 'daemon']);
    app()->forgetInstance(Transport::class);
    app()->forgetInstance(Settings::class);

    expect(fn () => app(Transport::class)->send('ping', []))->toThrow(\Astrolab\Exceptions\EngineUnavailable::class);
});

it('security() is unconfigured by default and says which key to set', function () {
    config(['astrolab.security.source' => null]);
    app()->forgetInstance(Settings::class);
    app()->forgetInstance('astrolab');

    try {
        Astrolab::security()->failedLogins();
        $this->fail('expected SecurityNotConfigured');
    } catch (\Astrolab\Exceptions\SecurityNotConfigured $e) {
        expect($e->getMessage())->toContain('astrolab.security.source')
            ->and($e->errorCode())->toBe('security_not_configured');
    }
});

it('security() refuses a source that is not declared in config', function () {
    config(['astrolab.security.source' => 'undeclared']);
    app()->forgetInstance(Settings::class);
    app()->forgetInstance('astrolab');

    expect(fn () => Astrolab::security()->failedLogins())->toThrow(\Astrolab\Exceptions\SecurityNotConfigured::class, 'undeclared');
});

it('security() works against a configured log source end to end', function () {
    config(['astrolab.security.source' => 'app_log', 'astrolab.sources.app_log.kind' => 'logs']);
    app()->forgetInstance(Settings::class);
    app()->forgetInstance('astrolab');

    $spec = Astrolab::security()->failedLogins()->threshold(20)->perMinutes(10)->lastHours(24)->toSpec();

    expect($spec['source'])->toBe(['kind' => 'logs', 'name' => 'app_log'])
        ->and($spec['query']['window_mode'])->toBe('sliding')
        ->and($spec['time'])->toBe(['last' => ['hours' => 24]]);
});
