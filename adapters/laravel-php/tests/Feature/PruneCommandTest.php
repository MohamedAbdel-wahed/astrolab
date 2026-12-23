<?php

declare(strict_types=1);

use Astrolab\Client\Transport;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Support\Facades\Artisan;

/** `prune` deletes data: a dry run must stay a dry run on every route to the engine. */
beforeEach(function () {
    $this->dir = Engine::dir();
    config([
        'astrolab.engine.binary' => Engine::installCli($this->dir),
        'astrolab.engine.socket' => $this->dir.'/a.sock',
        'astrolab.engine.config' => $this->dir.'/astrolab.toml',
    ]);
    $this->useMode = function (string $mode): void {
        config(['astrolab.engine.mode' => $mode]);
        foreach ([Settings::class, Transport::class] as $abstract) {
            app()->forgetInstance($abstract);
        }
    };
    putenv('FAKE_ENGINE_LOG='.$this->dir.'/cli.log');
});

afterEach(function () {
    foreach (['RESULT', 'ERROR', 'LOG'] as $var) {
        putenv('FAKE_ENGINE_'.$var);
    }
});

function pruneReport(array $counts = []): string
{
    return json_encode($counts + [
        'raw_deleted' => 0, 'raw_kept' => 0, 'parts_deleted' => 0, 'bytes_freed' => 0, 'days_expired' => 0,
    ]);
}

/** @return array{0: string, 1: list<mixed>} the command output, and what the fake daemon received */
function pruneThroughDaemon(string $dir, array $options): array
{
    [$daemon, $log] = Engine::startDaemon($dir.'/a.sock');

    try {
        expect(Artisan::call('astrolab:prune', $options))->toBe(0);

        return [Artisan::output(), array_column(array_column(Engine::readLog($log), 'request'), 'payload')];
    } finally {
        Engine::stopDaemon($daemon);
    }
}

it('passes --dry-run to the CLI', function (string $mode) {
    // `auto` has no daemon here: this is the fallback.
    ($this->useMode)($mode);

    expect(Artisan::call('astrolab:prune', ['--dry-run' => true]))->toBe(0);

    expect(array_column(Engine::readLog($this->dir.'/cli.log'), 'argv'))->toBe([['prune', '--dry-run']]);
})->with(['cli', 'auto']);

it('keeps the flag after --config', function () {
    ($this->useMode)('cli');
    file_put_contents($this->dir.'/astrolab.toml', '');

    Artisan::call('astrolab:prune', ['--dry-run' => true]);

    expect(Engine::readLog($this->dir.'/cli.log')[0]['argv'])->toBe(['prune', '--config', $this->dir.'/astrolab.toml', '--dry-run']);
});

it('passes dry_run to the daemon and never also runs the CLI', function (string $mode) {
    ($this->useMode)($mode);

    [, $payloads] = pruneThroughDaemon($this->dir, ['--dry-run' => true]);

    expect($payloads)->toBe([['dry_run' => true]])
        ->and(Engine::readLog($this->dir.'/cli.log'))->toBe([]);
})->with(['daemon', 'auto']);

it('asks for a real prune only without --dry-run', function () {
    ($this->useMode)('cli');
    Artisan::call('astrolab:prune');
    expect(Engine::readLog($this->dir.'/cli.log')[0]['argv'])->toBe(['prune']);

    ($this->useMode)('daemon');
    [, $payloads] = pruneThroughDaemon($this->dir, []);
    expect($payloads)->toBe([[]]);
});

it('does not repeat a dry run, or anything, on the CLI once the daemon has the request', function () {
    ($this->useMode)('auto');
    [$daemon] = Engine::startDaemon($this->dir.'/a.sock', 'hangup');

    try {
        expect(Artisan::call('astrolab:prune', ['--dry-run' => true]))->toBe(1)
            ->and(Engine::readLog($this->dir.'/cli.log'))->toBe([]);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('says plainly that a dry run deleted nothing', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_RESULT='.pruneReport([
        'raw_deleted' => 3, 'raw_kept' => 2, 'parts_deleted' => 1, 'bytes_freed' => 4096, 'days_expired' => 1,
    ]));

    expect(Artisan::call('astrolab:prune', ['--dry-run' => true]))->toBe(0);

    expect(Artisan::output())
        ->toContain('Dry run: nothing was deleted.')
        ->toContain('Would delete 3 raw files and 1 Parquet part (4096 bytes).')
        ->toContain('Days past Parquet retention, removed entirely: 1.')
        ->toContain('Raw files kept because they are not fully compacted, changed, or busy: 2.')
        ->not->toContain('Deleted')->not->toContain('raw_deleted');
});

it('reports what a real prune deleted', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_RESULT='.pruneReport(['raw_deleted' => 1, 'parts_deleted' => 2, 'bytes_freed' => 10]));

    Artisan::call('astrolab:prune');

    expect(Artisan::output())
        ->toContain('Deleted 1 raw file and 2 Parquet parts (10 bytes).')
        ->not->toContain('Dry run')->not->toContain('kept')->not->toContain('Days past');
});

it('says there was nothing to prune, and still mentions kept files', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_RESULT='.pruneReport(['raw_kept' => 4]));

    expect(Artisan::call('astrolab:prune'))->toBe(0);

    expect(Artisan::output())->toContain('Nothing to prune.')->toContain('busy: 4.')->not->toContain('Deleted');
});

it('fails on a held lock', function () {
    ($this->useMode)('cli');
    putenv('FAKE_ENGINE_ERROR=compaction_locked');

    expect(Artisan::call('astrolab:prune', ['--dry-run' => true]))->toBe(1);
    expect(Artisan::output())->toContain('[compaction_locked]')->not->toContain('nothing was deleted');
});

it('schedules compact and prune daily, apart and without overlap, and not aggregate', function () {
    $events = [];
    foreach (app(Schedule::class)->events() as $event) {
        if (preg_match('/astrolab:(\w+)/', (string) $event->command, $m) === 1) {
            $events[$m[1]] = [$event->expression, $event->withoutOverlapping];
        }
    }

    expect($events)->toBe(['compact' => ['0 3 * * *', true], 'prune' => ['0 4 * * *', true]]);
});
