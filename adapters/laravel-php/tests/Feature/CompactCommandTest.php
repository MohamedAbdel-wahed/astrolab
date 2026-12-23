<?php

declare(strict_types=1);

use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Client\Transport;
use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\QueryTimeout;
use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Support\Facades\Artisan;

/** `compact` is maintenance: its own timeout, its own report, never started twice. */
beforeEach(function () {
    $this->dir = Engine::dir();
    $this->binary = Engine::installCli($this->dir);
    config([
        'astrolab.engine.binary' => $this->binary,
        'astrolab.engine.socket' => $this->dir.'/a.sock',
        'astrolab.engine.config' => $this->dir.'/astrolab.toml',
    ]);
    // limits.timeout_ms = 1 makes the client give up on a QUERY after about a second.
    $this->useMode = function (string $mode): void {
        config(['astrolab.engine.mode' => $mode, 'astrolab.limits.timeout_ms' => 1]);
        foreach ([Settings::class, Transport::class] as $abstract) {
            app()->forgetInstance($abstract);
        }
    };
});

afterEach(function () {
    foreach (['SLEEP', 'RESULT', 'ERROR', 'LOG'] as $var) {
        putenv('FAKE_ENGINE_'.$var);
    }
});

function compactReport(array $counts = []): string
{
    return json_encode($counts + [
        'raw_files' => 0, 'parts_written' => 0, 'rows' => 0, 'skipped_lines' => 0,
        'bytes_read' => 0, 'orphans_removed' => 0, 'restarted_files' => 0,
    ]);
}

// ---- timeouts ---------------------------------------------------------------------------------

it('lets a compaction outlast the query timeout on the CLI', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_SLEEP=1.3');

    $this->artisan('astrolab:compact')->assertSuccessful();
});

it('lets a compaction outlast the query timeout over the socket', function () {
    ($this->useMode)('daemon');
    [$daemon] = Engine::startDaemon($this->dir.'/a.sock', 'slow');

    try {
        $this->artisan('astrolab:compact')->assertSuccessful();
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('gives maintenance ops their own deadline and leaves queries and ingest theirs', function (string $op) {
    putenv('FAKE_ENGINE_SLEEP=0.6');
    $payload = $op === 'ingest' ? ['events' => []] : [];

    $patient = new CliTransport($this->binary, timeoutMs: 200, maintenanceTimeoutMs: 5_000);
    $strict = new CliTransport($this->binary, timeoutMs: 5_000, maintenanceTimeoutMs: 200);

    if (in_array($op, ['compact', 'aggregate', 'prune'], true)) {
        expect($patient->send($op, $payload)->transport)->toBe('cli')
            ->and(fn () => $strict->send($op, $payload))->toThrow(QueryTimeout::class);
    } else {
        expect($strict->send($op, $payload)->transport)->toBe('cli')
            ->and(fn () => $patient->send($op, $payload))->toThrow(QueryTimeout::class);
    }
})->with(['compact', 'aggregate', 'prune', 'ingest', 'version']);

it('keeps the query timeout for a query over the socket', function () {
    [$daemon] = Engine::startDaemon($this->dir.'/a.sock', 'slow');

    try {
        $socket = new SocketTransport($this->dir.'/a.sock', readTimeoutMs: 200, maintenanceTimeoutMs: 5_000);

        expect(fn () => $socket->send('ping', []))->toThrow(EngineUnavailable::class);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('reads maintenance_timeout_ms like the other engine keys and never hands it to the engine', function () {
    expect(config('astrolab.engine.maintenance_timeout_ms'))->toBe(3_600_000)
        ->and((new Settings([], '/srv'))->maintenanceTimeoutMs())->toBe(3_600_000)
        ->and((new Settings(['engine' => ['maintenance_timeout_ms' => '90000']], '/srv'))->maintenanceTimeoutMs())->toBe(90_000)
        ->and((new Settings(['engine' => ['maintenance_timeout_ms' => 0]], '/srv'))->maintenanceTimeoutMs())->toBe(1)
        ->and(EngineConfig::render(app(Settings::class)))->not->toContain('maintenance');
});

// ---- auto mode --------------------------------------------------------------------------------

it('falls back to the CLI for compact only when nothing reached a daemon', function () {
    putenv('FAKE_ENGINE_LOG='.$this->dir.'/cli.log');
    $auto = new AutoTransport(new SocketTransport($this->dir.'/none.sock'), new CliTransport($this->binary));

    expect($auto->send('compact', [])->transport)->toBe('cli')
        ->and(Engine::readLog($this->dir.'/cli.log'))->toHaveCount(1);
});

it('never starts a second compaction once the daemon has the request', function (string $mode) {
    putenv('FAKE_ENGINE_LOG='.$this->dir.'/cli.log');
    [$daemon] = Engine::startDaemon($this->dir.'/a.sock', $mode);

    try {
        $auto = new AutoTransport(
            new SocketTransport($this->dir.'/a.sock', maintenanceTimeoutMs: 200),
            new CliTransport($this->binary),
        );

        expect(fn () => $auto->send('compact', []))->toThrow(EngineUnavailable::class)
            ->and(Engine::readLog($this->dir.'/cli.log'))->toBe([]);
    } finally {
        Engine::stopDaemon($daemon);
    }
})->with(['the daemon hangs up' => 'hangup', 'the daemon is still working' => 'slow']);

// ---- the command ------------------------------------------------------------------------------

it('prints what the engine did in plain words', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_RESULT='.compactReport([
        'raw_files' => 3, 'parts_written' => 2, 'rows' => 1500, 'skipped_lines' => 4,
        'orphans_removed' => 5, 'restarted_files' => 1,
    ]));

    expect(Artisan::call('astrolab:compact'))->toBe(0);
    $output = Artisan::output();

    expect($output)
        ->toContain('Compacted 3 raw files into 2 parts (1500 rows).')
        ->toContain('Skipped lines that were not events: 4.')
        ->toContain('Leftover files removed: 5.')
        ->toContain('Raw files that had been rotated or truncated, read again from the start: 1.')
        ->not->toContain('raw_files');
});

it('says there was nothing to compact, and succeeds', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_RESULT='.compactReport());

    expect(Artisan::call('astrolab:compact'))->toBe(0);
    expect(Artisan::output())->toContain('Nothing to compact.')->not->toContain('Skipped')->not->toContain('Leftover');
});

it('explains a held compaction lock and fails', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_ERROR=compaction_locked');

    expect(Artisan::call('astrolab:compact'))->toBe(1);
    expect(Artisan::output())->toContain('Another compaction is running')->toContain('[compaction_locked]');
});

it('schedules compact without overlapping runs', function () {
    $events = array_values(array_filter(
        app(Schedule::class)->events(),
        static fn ($event): bool => str_contains((string) $event->command, 'astrolab:compact'),
    ));

    expect($events)->toHaveCount(1)->and($events[0]->withoutOverlapping)->toBeTrue();
});
