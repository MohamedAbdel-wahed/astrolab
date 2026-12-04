<?php

declare(strict_types=1);

use Astrolab\Astrolab as RealClient;
use Astrolab\Client\Transport;
use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\InvalidFieldName;
use Astrolab\Exceptions\InvalidMoney;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Http\FlushAstrolabEvents;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\EventBuffer;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\ArrayLogger;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\FileIoSpy;
use Astrolab\Tests\Support\SpyTransport;
use Illuminate\Http\Request;
use Illuminate\Http\Response;

function realClient(SpyTransport $spy, ?ArrayLogger $logger = null, array $config = []): RealClient
{
    $config = array_replace_recursive(config('astrolab'), $config);

    return new RealClient(
        $spy,
        new Settings($config, base_path()),
        new ReportRegistry(app(), null, sys_get_temp_dir().'/astrolab-no-reports'),
        $logger,
    );
}

it('performs NO disk I/O in track()', function () {
    $client = realClient($spy = new SpyTransport);
    $client->track('warm_up', ['amount' => 1]); // loads every class track() touches

    FileIoSpy::start();
    try {
        for ($i = 0; $i < 50; $i++) {
            $client->track('order_paid', ['amount' => 450, 'city' => 'Cairo', 'user_id' => 'u'.$i]);
        }
    } finally {
        $operations = FileIoSpy::stop();
    }

    expect($operations)->toBe([])
        // and it never touched the engine either
        ->and($spy->sent)->toBe([]);
});

it('has a working I/O spy: it does see a file operation when one happens', function () {
    FileIoSpy::start();
    try {
        file_exists('/etc/hostname');
        file_get_contents(__FILE__);
    } finally {
        $operations = FileIoSpy::stop();
    }

    expect($operations)->not->toBe([])
        ->and(implode("\n", $operations))->toContain('stat /etc/hostname');
});

it('buffers in memory in well under a millisecond per call', function () {
    $client = realClient(new SpyTransport);
    $client->track('warm_up');

    $n = 2_000;
    $start = hrtime(true);
    for ($i = 0; $i < $n; $i++) {
        $client->track('order_paid', ['amount' => 450, 'city' => 'Cairo', 'user_id' => 'u'.$i, 'plan' => 'pro']);
    }
    $averageMs = (hrtime(true) - $start) / 1e6 / $n;

    expect($averageMs)->toBeLessThan(1.0)  // the contract
        ->and($client->pendingCount())->toBe($n + 1);
});

it('flushes exactly once per cycle and clears the buffer', function () {
    $spy = new SpyTransport;
    $client = realClient($spy);

    $client->track('a', ['n' => 1]);
    $client->track('b', ['n' => 2]);
    $client->track('c', ['n' => 3]);

    $client->flush();
    expect($spy->sentOps('ingest'))->toHaveCount(1)
        ->and($spy->sentOps('ingest')[0]['payload']['events'])->toHaveCount(3)
        ->and($client->pendingCount())->toBe(0);

    // a second flush in the same cycle has nothing to send
    $client->flush();
    $client->flush();
    expect($spy->sentOps('ingest'))->toHaveCount(1);

    // the next cycle starts clean
    $client->track('d');
    $client->flush();
    expect($spy->sentOps('ingest'))->toHaveCount(2)
        ->and($spy->sentOps('ingest')[1]['payload']['events'])->toHaveCount(1);
});

it('sends nothing at all when nothing was tracked', function () {
    $spy = new SpyTransport;
    realClient($spy)->flush();

    expect($spy->sent)->toBe([]);
});

it('sends events in the core IncomingEvent shape and does no redaction itself', function () {
    $spy = new SpyTransport;
    $client = realClient($spy);

    // raw PII goes to the transport UNTOUCHED: redaction is the core's job (Principle I).
    $client->track('signup', ['email' => 'a@example.com', 'ip' => '203.0.113.9', 'user_id' => 7, 'city' => 'Cairo']);
    $client->flush();

    $event = $spy->sentOps('ingest')[0]['payload']['events'][0];
    expect($event['event'])->toBe('signup')
        ->and($event['user_id'])->toBe('7')
        ->and($event['properties'])->toBe(['email' => 'a@example.com', 'ip' => '203.0.113.9', 'city' => 'Cairo'])
        ->and($event['ts'])->toMatch('/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$/');
});

it('drops the batch with a logged warning when no transport is available, and never spools it', function () {
    $spy = new SpyTransport;
    $spy->throw = new EngineUnavailable('No Astrolab transport is available.');
    $logger = new ArrayLogger;
    $client = realClient($spy, $logger);

    $before = glob(sys_get_temp_dir().'/astrolab*') ?: [];
    $client->track('signup', ['email' => 'secret@example.com']);
    $client->flush();

    expect($logger->warnings())->toHaveCount(1)
        ->and($logger->warnings()[0]['message'])->toContain('batch dropped')
        ->and($logger->warnings()[0]['context'])->toBe(['events' => 1])
        // the warning names counts and codes only: never event contents
        ->and(json_encode($logger->records))->not->toContain('secret@example.com')
        // dropped, not retried and not kept
        ->and($client->pendingCount())->toBe(0)
        ->and(glob(sys_get_temp_dir().'/astrolab*') ?: [])->toBe($before);

    $client->flush();
    expect($spy->sentOps('ingest'))->toHaveCount(1);
});

it('never throws into the caller when the flush fails', function () {
    $spy = new SpyTransport;
    $spy->throw = new RuntimeException('boom');
    $client = realClient($spy, new ArrayLogger);
    $client->track('a');

    $client->flush();

    expect($client->pendingCount())->toBe(0);
});

it('never writes NDJSON itself: the CLI path hands the batch to the engine on stdin', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    $client = new RealClient(
        new \Astrolab\Client\CliTransport($binary),
        new Settings(config('astrolab'), base_path()),
        new ReportRegistry(app(), null, $dir.'/none'),
    );
    $client->track('signup', ['city' => 'Cairo']);
    $client->flush();
    putenv('FAKE_ENGINE_LOG');

    expect(file_exists(config('astrolab.storage.root')))->toBeFalse() // we created no storage tree
        ->and(Engine::readLog($dir.'/log')[0]['argv'])->toBe(['ingest']);
});

it('splits a large batch into frames that each fit the 256 KiB cap, losing nothing', function () {
    $spy = new SpyTransport;
    $client = realClient($spy);

    for ($i = 0; $i < 1_000; $i++) {
        $client->track('bulk', ['i' => $i, 'pad' => str_repeat('p', 1_000)]);
    }
    $client->flush();

    $sent = 0;
    foreach ($spy->sentOps('ingest') as $call) {
        $frame = \Astrolab\Client\Protocol::encodeRequest('ingest', $call['payload'], 'id');
        expect(strlen($frame))->toBeLessThanOrEqual(\Astrolab\Client\Protocol::MAX_REQUEST_BYTES);
        $sent += count($call['payload']['events']);
    }

    expect(count($spy->sentOps('ingest')))->toBeGreaterThan(3)
        ->and($sent)->toBe(1_000);
});

it('drops one event that cannot fit a frame on its own, but still sends the rest', function () {
    $spy = new SpyTransport;
    $logger = new ArrayLogger;
    $client = realClient($spy, $logger);

    $client->track('ok_before');
    $client->track('huge', ['blob' => str_repeat('x', 300_000)]);
    $client->track('ok_after');
    $client->flush();

    $names = array_map(fn ($e) => $e['event'], $spy->sentOps('ingest')[0]['payload']['events']);
    expect($names)->toBe(['ok_before', 'ok_after'])
        ->and($logger->warnings()[0]['message'])->toContain('256 KiB');
});

it('caps the in-memory buffer instead of growing without bound', function () {
    $buffer = new EventBuffer;
    for ($i = 0; $i < EventBuffer::MAX_EVENTS + 25; $i++) {
        $buffer->add(['event' => 'x']);
    }

    ['events' => $events, 'overflow' => $overflow] = $buffer->drain();
    expect($events)->toHaveCount(EventBuffer::MAX_EVENTS)->and($overflow)->toBe(25);
});

// ---- local validation ---------------------------------------------------------------------------

it('rejects a float, numeric string or bool for a declared money field at the call site', function (mixed $value) {
    $client = realClient(new SpyTransport);

    expect(fn () => $client->track('order_paid', ['amount' => $value]))->toThrow(InvalidMoney::class);
})->with([
    'float' => [450.75],
    'whole float' => [450.0],
    'numeric string' => ['450'],
    'decimal string' => ['450.75'],
    'bool' => [true],
    'array' => [[4, 5]],
]);

it('accepts an integer for a money field and ignores money rules for other fields', function () {
    $client = realClient(new SpyTransport);

    $client->track('order_paid', ['amount' => 45075, 'discount_ratio' => 0.15]);

    expect($client->pendingCount())->toBe(1);
});

it('names the offending money field on the exception', function () {
    try {
        realClient(new SpyTransport)->track('order_paid', ['amount' => 450.75]);
        $this->fail('expected InvalidMoney');
    } catch (InvalidMoney $e) {
        expect($e->field())->toBe('amount')->and($e->errorCode())->toBe('money_must_be_minor_units');
    }
});

it('rejects reserved property names and invalid event names', function () {
    $client = realClient(new SpyTransport);

    foreach (['event', 'ingest_seq', 'writer_id'] as $reserved) {
        expect(fn () => $client->track('x', [$reserved => 'spoof']))->toThrow(InvalidSpec::class);
    }
    expect(fn () => $client->track('bad name'))->toThrow(InvalidFieldName::class);
    expect(fn () => $client->track(''))->toThrow(InvalidFieldName::class);
    expect($client->pendingCount())->toBe(0);
});

// ---- wiring -------------------------------------------------------------------------------------

it('flushes through the terminable middleware', function () {
    $spy = new SpyTransport;
    app()->instance(Transport::class, $spy);
    $client = app('astrolab');
    $client->track('page_viewed');

    $middleware = new FlushAstrolabEvents(app());
    $request = Request::create('/');
    $response = $middleware->handle($request, fn () => new Response('ok'));

    // nothing is sent while the response is being produced...
    expect($spy->sent)->toBe([]);

    // ...only afterwards, in terminate()
    $middleware->terminate($request, $response);
    expect($spy->sentOps('ingest'))->toHaveCount(1);
    $middleware->terminate($request, $response);
    expect($spy->sentOps('ingest'))->toHaveCount(1);
});

it('does not even construct the client for a request that never tracked', function () {
    $fresh = new FlushAstrolabEvents(app());
    $fresh->terminate(Request::create('/'), new Response);

    expect(app()->resolved('astrolab'))->toBeFalse();
});

it('registers the middleware on the HTTP kernel and flushes on the queue job events', function () {
    $kernel = app(\Illuminate\Contracts\Http\Kernel::class);

    expect($kernel->hasMiddleware(FlushAstrolabEvents::class))->toBeTrue();

    $spy = new SpyTransport;
    app()->instance(Transport::class, $spy);
    app('astrolab')->track('job_event');

    event(new \Illuminate\Queue\Events\JobProcessed('sync', Mockery::mock(\Illuminate\Contracts\Queue\Job::class)));

    expect($spy->sentOps('ingest'))->toHaveCount(1);
});
