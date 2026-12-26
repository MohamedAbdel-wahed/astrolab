<?php

declare(strict_types=1);

use Astrolab\Tests\Support\Engine;
use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Support\Facades\Artisan;

beforeEach(function () {
    $this->storage = config('astrolab.storage.root');
    Engine::remove($this->storage);
    mkdir($this->storage.'/bin', 0750, true);
    $this->binary = Engine::installCli($this->storage.'/bin');
    $this->reportsDir = Engine::dir('-reports');
    config(['astrolab.reports.path' => $this->reportsDir, 'astrolab.engine.mode' => 'cli']);
    // singletons built by earlier tests hold the previous config
    app()->forgetInstance('astrolab');
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    app()->forgetInstance(\Astrolab\Client\Transport::class);
    app()->forgetInstance(\Astrolab\Reports\ReportRegistry::class);
});

afterEach(function () {
    foreach (['FAKE_ENGINE_ERROR', 'FAKE_ENGINE_VERSION', 'FAKE_ENGINE_LOG'] as $var) {
        putenv($var);
    }
    Engine::remove($this->storage);
});

// ---- make-report ------------------------------------------------------------------------------

it('make-report writes a valid Report class to the configured directory', function () {
    $this->artisan('astrolab:make-report', ['name' => 'DailyRevenue'])->assertSuccessful();

    $file = $this->reportsDir.'/DailyRevenue.php';
    expect(file_exists($file))->toBeTrue();

    $source = (string) file_get_contents($file);
    expect($source)->toContain('namespace App\\Reports;')
        ->toContain('class DailyRevenue extends Report')
        ->toContain('public function query(Query $q): Query');

    // it is syntactically valid PHP (linted with an argument array, like everything else here)
    $lint = proc_open([PHP_BINARY, '-l', $file], [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
    $out = stream_get_contents($pipes[1]);
    proc_close($lint);
    expect($out)->toContain('No syntax errors');
});

it('make-report refuses to overwrite without --force and rejects non-class names', function () {
    $this->artisan('astrolab:make-report', ['name' => 'Same'])->assertSuccessful();
    file_put_contents($this->reportsDir.'/Same.php', '<?php // edited');

    $this->artisan('astrolab:make-report', ['name' => 'Same'])->assertFailed();
    expect(file_get_contents($this->reportsDir.'/Same.php'))->toBe('<?php // edited');

    $this->artisan('astrolab:make-report', ['name' => 'Same', '--force' => true])->assertSuccessful();

    foreach (['../Evil', 'lower', 'Has Space', 'With/Slash', '1Digit', ''] as $bad) {
        $this->artisan('astrolab:make-report', ['name' => $bad])->assertFailed();
    }
    expect(glob($this->reportsDir.'/*'))->toHaveCount(1);
});

// ---- maintenance ------------------------------------------------------------------------------

it('compact, aggregate and prune call the engine and report success', function (string $command, string $op, array $flags = []) {
    putenv('FAKE_ENGINE_LOG='.$this->storage.'/log');

    $this->artisan($command)->expectsOutputToContain($op)->assertSuccessful();

    expect(Engine::readLog($this->storage.'/log')[0]['argv'])->toBe([$op, ...$flags]);
})->with([
    ['astrolab:compact', 'compact'],
    ['astrolab:aggregate', 'aggregate'],
    ['astrolab:prune', 'prune', ['--retention-days-raw', '14', '--retention-days-parquet', '400']],
]);

it('exits non-zero and shows the CODE when the engine fails', function () {
    putenv('FAKE_ENGINE_ERROR=io_error');

    $this->artisan('astrolab:compact')->expectsOutputToContain('[io_error]')->assertFailed();
});

it('daemon runs the engine in the foreground and returns its status', function () {
    $this->artisan('astrolab:daemon')->assertSuccessful();

    unlink($this->binary);
    $this->artisan('astrolab:daemon')->assertFailed();
});

// ---- install ----------------------------------------------------------------------------------

it('install creates storage with the configured mode and verifies the binary SHA-256', function () {
    Engine::remove($this->storage);
    mkdir($this->storage.'/bin', 0750, true);
    $binary = Engine::installCli($this->storage.'/bin');
    config(['astrolab.engine.sha256' => hash_file('sha256', $binary)]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:install', ['--no-publish' => true])
        ->expectsOutputToContain('SHA-256 verified')
        ->assertSuccessful();

    // The website may run as another user and has to start the engine in there; exports stay closed.
    expect(fileperms($this->storage) & 0777)->toBe(0755)
        ->and(fileperms($this->storage.'/bin') & 0777)->toBe(0755)
        ->and(is_dir(config('astrolab.storage.export_dir')))->toBeTrue()
        ->and(fileperms(config('astrolab.storage.export_dir')) & 0777)->toBe(0750);
});

it('install keeps storage/astrolab out of git, and never overwrites its .gitignore', function () {
    $home = base_path('storage/astrolab');
    Engine::remove($home);
    config([
        'astrolab.storage.root' => 'storage/astrolab',
        'astrolab.storage.export_dir' => 'storage/astrolab/exports',
        'astrolab.engine.config' => 'storage/astrolab/astrolab.toml',
    ]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    // It fails here for want of a binary; the file is written all the same.
    Artisan::call('astrolab:install', ['--no-publish' => true]);
    expect(file_get_contents($home.'/.gitignore'))->toBe("*\n!.gitignore\n");

    file_put_contents($home.'/.gitignore', "mine\n");
    Artisan::call('astrolab:install', ['--no-publish' => true]);
    expect(file_get_contents($home.'/.gitignore'))->toBe("mine\n");

    Engine::remove($home);
});

it('install writes no .gitignore when nothing is configured in storage/astrolab', function () {
    $home = base_path('storage/astrolab');
    Engine::remove($home);
    mkdir($home, 0750, true);
    config(['astrolab.engine.config' => $this->storage.'/astrolab.toml']);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    Artisan::call('astrolab:install', ['--no-publish' => true]);
    expect(file_exists($home.'/.gitignore'))->toBeFalse();

    Engine::remove($home);
});

it('install writes astrolab.toml from config/astrolab.php, with the storage file mode', function () {
    $config = $this->storage.'/astrolab.toml';
    config(['astrolab.engine.config' => $config]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:install', ['--no-publish' => true])
        ->expectsOutputToContain('Engine configuration written')
        ->assertSuccessful();

    $toml = (string) file_get_contents($config);
    expect(fileperms($config) & 0777)->toBe(0644)
        ->and($toml)->toContain('[limits]')
        ->and($toml)->toContain('timeout_ms = 5000')
        // the engine is given absolute paths: its working directory is not the application root
        ->and($toml)->toContain('root = "'.$this->storage.'"')
        ->and($toml)->toContain('binary = "'.config('astrolab.engine.binary').'"')
        // adapter-only keys would make the engine refuse the whole file
        ->and($toml)->not->toContain('namespace');
});

it('install keeps a hand-edited astrolab.toml unless --force is given', function () {
    $config = $this->storage.'/astrolab.toml';
    config(['astrolab.engine.config' => $config]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    file_put_contents($config, "# hand written\n");

    $this->artisan('astrolab:install', ['--no-publish' => true])
        ->expectsOutputToContain('exists and was kept')
        ->assertSuccessful();
    expect(file_get_contents($config))->toBe("# hand written\n");

    $this->artisan('astrolab:install', ['--no-publish' => true, '--force' => true])->assertSuccessful();
    expect(file_get_contents($config))->toContain('[limits]');
});

it('install refuses to write the engine configuration under the public directory', function () {
    config(['astrolab.engine.config' => public_path('astrolab.toml')]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:install', ['--no-publish' => true])
        ->expectsOutputToContain('resolves under the public directory')
        ->assertFailed();

    expect(file_exists(public_path('astrolab.toml')))->toBeFalse();
});

it('doctor reports a missing astrolab.toml, and a stale one, without failing the run', function () {
    $config = $this->storage.'/astrolab.toml';
    config(['astrolab.engine.config' => $config, 'astrolab.engine.sha256' => hash_file('sha256', $this->binary)]);
    chmod($this->storage, 0755);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('astrolab.toml has not been written')
        ->assertSuccessful();

    $this->artisan('astrolab:install', ['--no-publish' => true])->assertSuccessful();
    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('astrolab.toml matches config/astrolab.php')
        ->assertSuccessful();

    // A limit changed in PHP but not regenerated: the engine would apply the OLD ceiling.
    config(['astrolab.limits.max_result_rows' => 25]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('no longer matches config/astrolab.php')
        ->assertSuccessful();
});

it('install fails on a SHA-256 mismatch and on a missing binary', function () {
    config(['astrolab.engine.sha256' => str_repeat('0', 64)]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    $this->artisan('astrolab:install', ['--no-publish' => true])->expectsOutputToContain('does not match')->assertFailed();

    unlink($this->binary);
    config(['astrolab.engine.sha256' => null]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    $this->artisan('astrolab:install', ['--no-publish' => true])->expectsOutputToContain('not found')->assertFailed();
});

// ---- doctor -----------------------------------------------------------------------------------

it('doctor reports a healthy setup and lists the discovered reports and money fields', function () {
    config([
        'astrolab.reports.path' => __DIR__.'/../Fixtures/Reports',
        'astrolab.engine.sha256' => hash_file('sha256', $this->binary),
    ]);
    chmod($this->storage, 0755);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    app()->forgetInstance(\Astrolab\Reports\ReportRegistry::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('reports: checkout, daily-revenue')
        ->expectsOutputToContain('money events.amount: EGP, scale 2')
        ->expectsOutputToContain('containment: openat2')
        ->assertSuccessful();
});

it('doctor FAILS on a version mismatch, a bad hash key setup, and inconsistent limits', function () {
    putenv('FAKE_ENGINE_VERSION=9.9.9');
    config([
        'astrolab.ingest.privacy.ip_strategy' => 'hash',
        'astrolab.limits.max_result_rows' => 100,
        'astrolab.limits.max_rows_scanned' => 10,
    ]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('binary is 9.9.9 but astrolab.engine.version pins 0.3.0')
        ->expectsOutputToContain('ASTROLAB_HASH_KEY is not set')
        ->expectsOutputToContain('max_result_rows exceeds max_rows_scanned')
        ->assertFailed();
});

it('doctor FAILS when storage sits under the public directory', function () {
    $public = public_path();
    if (! is_dir($public)) {
        mkdir($public, 0755, true);
    }
    $inside = $public.'/astrolab-test-storage';
    mkdir($inside, 0750, true);
    config(['astrolab.storage.root' => $inside]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    try {
        $this->artisan('astrolab:doctor')->expectsOutputToContain('resolves under the web-served public directory')->assertFailed();
    } finally {
        rmdir($inside);
    }
});

it('doctor does not warn about a schedule that is off', function () {
    config(['astrolab.schedule.enabled' => false]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('nothing is compacted or pruned')
        ->doesntExpectOutputToContain('schedule astrolab:compact');
});

it('doctor never advises --force for a stale engine config', function () {
    $this->artisan('astrolab:install', ['--engine-config' => true])->assertSuccessful();
    config(['astrolab.limits.timeout_ms' => 4321]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('--engine-config')
        ->doesntExpectOutputToContain('--force');
});

it('doctor FAILS when a configured source base_dir does not exist', function () {
    config(['astrolab.sources.app_log.base_dir' => $this->storage.'/no-such-directory']);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain('source app_log: base_dir does not exist or is not readable')
        ->assertFailed();
});

it('doctor FAILS when a log file cannot be read, names it and says what to run', function () {
    if (posix_geteuid() === 0) {
        $this->markTestSkipped('root may read everything');
    }
    $dir = $this->storage.'/closed';
    mkdir($dir);
    foreach (['error.log', 'error.log.1', 'error.log.2.gz', 'other.txt'] as $name) {
        file_put_contents($dir.'/'.$name, 'x');
        chmod($dir.'/'.$name, 0);
    }
    config(['astrolab.sources.app_log.base_dir' => $dir, 'astrolab.sources.app_log.glob' => 'error.log*']);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
    $user = posix_getpwuid(posix_geteuid())['name'];

    $this->artisan('astrolab:doctor')
        ->expectsOutputToContain("source app_log: the user $user may not read $dir/error.log and 1 more. Run: sudo setfacl -m u:$user:r $dir/error.log $dir/error.log.1 For files made there later: sudo setfacl -d -m u:$user:r $dir")
        ->assertFailed();

    // Only what the source reads counts.
    chmod($dir.'/error.log', 0600);
    chmod($dir.'/error.log.1', 0600);
    $this->artisan('astrolab:doctor')->expectsOutputToContain('source app_log: base_dir readable');
});

it('ships a config whose log sources are all inside the application, so a new one passes doctor', function () {
    $sources = (require dirname(__DIR__, 2).'/config/astrolab.php')['sources'];

    foreach (array_filter($sources, static fn (array $source): bool => $source['kind'] === 'logs') as $source) {
        expect($source['base_dir'])->not->toStartWith('/');
    }
    expect(array_keys($sources))->toBe(['events', 'app_log']);
});

it('doctor names both classes of a report collision', function () {
    config(['astrolab.reports.path' => __DIR__.'/../Fixtures/ReportsCollision']);
    app()->forgetInstance(\Astrolab\Reports\ReportRegistry::class);

    $this->artisan('astrolab:doctor')->expectsOutputToContain('ReportsCollision\\A\\DailyRevenue')->assertFailed();
});

it('doctor FAILS with no engine binary', function () {
    unlink($this->binary);

    $this->artisan('astrolab:doctor')->expectsOutputToContain('missing or not executable')->assertFailed();
});

// ---- scheduling and registration --------------------------------------------------------------

it('registers the commands and the schedule', function () {
    $names = array_keys(Artisan::all());
    foreach (['install', 'make-report', 'compact', 'aggregate', 'prune', 'daemon', 'doctor'] as $command) {
        expect($names)->toContain('astrolab:'.$command);
    }

    $scheduled = array_map(fn ($e) => $e->command, app(Schedule::class)->events());
    expect(implode(' ', $scheduled))->toContain('astrolab:compact')->toContain('astrolab:prune')->not->toContain('astrolab:aggregate');
});

it('publishes config/astrolab.php under the astrolab-config tag', function () {
    $paths = \Illuminate\Support\ServiceProvider::pathsToPublish(\Astrolab\AstrolabServiceProvider::class, 'astrolab-config');

    expect(array_keys($paths))->toHaveCount(1)
        ->and(basename((string) array_key_first($paths)))->toBe('astrolab.php');
});

it('ships a config that mirrors every top-level key of docs/configuration.md', function () {
    $config = require __DIR__.'/../../config/astrolab.php';

    foreach (['engine', 'storage', 'limits', 'ingest', 'sources', 'security', 'reports', 'cache', 'dashboard'] as $section) {
        expect($config)->toHaveKey($section);
    }
    // Two adapter-only keys, which EngineConfig does not emit: `config` names the file this adapter
    // WRITES for the engine and passes as --config, and `maintenance_timeout_ms` bounds how long
    // this adapter waits for compact, aggregate and prune.
    expect(array_keys($config['engine']))->toBe(['binary', 'version', 'sha256', 'signature', 'mode', 'socket', 'connect_timeout_ms', 'maintenance_timeout_ms', 'config'])
        ->and($config['engine']['mode'])->toBe('auto')
        ->and($config['limits']['max_spec_bytes'])->toBe(262_144)
        ->and($config['ingest']['on_oversize'])->toBe('truncate_and_warn')
        // Neither a currency nor a field of somebody else's application.
        ->and($config['sources']['events']['money'])->toBe([])
        ->and($config['enabled'])->toBeTrue()
        // On, but open to nobody outside `local` until the application names them (DashboardTest).
        ->and($config['dashboard']['enabled'])->toBeTrue();
});

it('leaves the directory of an engine binary outside storage alone when installing', function (string $suffix) {
    $shared = sys_get_temp_dir().'/astrolab-shared-'.getmypid();
    @mkdir($shared, 0755, true);
    chmod($shared, 0755);
    file_put_contents($shared.'/astrolab', "#!/bin/sh\n");
    chmod($shared.'/astrolab', 0755);
    $root = (string) config('astrolab.storage.root');
    config()->set('astrolab.engine.binary', ($suffix === '' ? $shared : $root.'/../'.basename($shared)).'/astrolab');

    try {
        $this->artisan('astrolab:install', ['--no-publish' => true])->assertSuccessful();
        clearstatcache();
        expect(fileperms($shared) & 0777)->toBe(0755);
    } finally {
        unlink($shared.'/astrolab');
        rmdir($shared);
    }
})->with(['absolute path' => '', 'path that climbs out of storage' => 'climb']);

it('doctor notes a Laravel log that has grown very big, and only the one that keeps growing', function () {
    $dir = $this->storage.'/big';
    mkdir($dir);
    foreach (['laravel.log' => 600_000_000, 'laravel-2026-01-02.log' => 600_000_000, 'small.log' => 10] as $name => $size) {
        $file = fopen($dir.'/'.$name, 'w');
        ftruncate($file, $size); // takes no space
        fclose($file);
    }
    config(['astrolab.sources.app_log.base_dir' => $dir, 'astrolab.sources.app_log.glob' => '*.log', 'logging.default' => 'stack', 'logging.channels.stack.channels' => ['single']]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);

    $this->artisan('astrolab:doctor')->expectsOutputToContain("$dir/laravel.log is 0.6 GB. LOG_STACK=daily")->doesntExpectOutputToContain('laravel-2026-01-02.log is')->doesntExpectOutputToContain('signature');
    expect(\Astrolab\Support\Doctor::dailyLogs(['default' => 'single']))->toBe('LOG_CHANNEL=daily')
        ->and(\Astrolab\Support\Doctor::dailyLogs(['default' => 'daily']))->not->toContain('=');
});
