<?php

declare(strict_types=1);

use Astrolab\Tests\Support\Engine as Dirs;
use Astrolab\Tests\Support\FakeHost;
use Astrolab\Update\Host;
use Illuminate\Support\Facades\Artisan;
use Symfony\Component\Console\Output\BufferedOutput;

/** A stand-in engine that says it is `$version`. */
function engineScript(string $version): string
{
    return "#!/bin/sh\necho '{\"version\":\"$version\"}'\n";
}

function publishRelease(string $release, string $version, ?string $sum = null): string
{
    $name = "astrolab-$version-linux-x86_64";
    mkdir("$release/v$version", 0755, true);
    file_put_contents("$release/v$version/$name", engineScript($version));
    $sum ??= hash('sha256', engineScript($version));
    file_put_contents("$release/v$version/SHA256SUMS", str_repeat('1', 64)."  other\n$sum  $name\n");

    return hash('sha256', engineScript($version));
}

/** The package's config, as a release that wants another engine would ship it. */
function packageWanting(string $dir, string $engine): string
{
    $file = $dir.'/package-config.php';
    file_put_contents($file, preg_replace(
        "/'ASTROLAB_ENGINE_VERSION', '[^']+'/",
        "'ASTROLAB_ENGINE_VERSION', '$engine'",
        (string) file_get_contents(dirname(__DIR__, 2).'/config/astrolab.php'),
    ));

    return $file;
}

beforeEach(function () {
    $this->root = Dirs::dir();
    foreach (['config', 'storage/astrolab/bin', 'app/Providers', 'public', 'bootstrap/cache'] as $dir) {
        mkdir($this->root.'/'.$dir, 0750, true);
    }
    $this->app->setBasePath($this->root);
    $this->app->useConfigPath($this->root.'/config');
    $this->app->useAppPath($this->root.'/app');
    $this->app->useEnvironmentPath($this->root);
    $this->app->usePublicPath($this->root.'/public');
    file_put_contents($this->root.'/app/Providers/AstrolabServiceProvider.php', "<?php\n");

    $this->config = $this->root.'/config/astrolab.php';
    $this->binary = $this->root.'/storage/astrolab/bin/astrolab';
    $this->env = $this->root.'/.env';
    $this->composerJson = '{"require": {"mohamedabdel-wahed/laravel-astrolab": "0.2.0"}}';
    file_put_contents($this->root.'/composer.json', $this->composerJson);
    file_put_contents($this->root.'/composer.lock', 'lock');

    $this->release = $this->root.'/release';
    $this->host = new FakeHost($this->release, packageWanting(Dirs::dir(), '0.1.0'));
    $this->app->instance(Host::class, $this->host);

    // As `astrolab:install` of 0.2.0 leaves it.
    copy(dirname(__DIR__).'/Fixtures/configs/v0.2.0.php', $this->config);
    file_put_contents($this->binary, engineScript('0.1.0'));
    chmod($this->binary, 0755);
    $this->oldSha = hash('sha256', engineScript('0.1.0'));
    file_put_contents($this->env, "APP_NAME=x\nASTROLAB_BINARY_SHA256={$this->oldSha}\nOTHER=1\n");
    $this->host->reload();

    $this->update = function (array $options = []): array {
        $this->host->reload();
        $buffer = new BufferedOutput;
        $status = Artisan::call('astrolab:update', $options, $buffer);

        return [$status, $buffer->fetch()];
    };
    $this->snapshot = function (): array {
        $files = [];
        foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($this->root, FilesystemIterator::SKIP_DOTS)) as $file) {
            $files[substr($file->getPathname(), strlen($this->root))] = hash_file('sha256', $file->getPathname());
        }
        ksort($files);

        return $files;
    };
});

afterEach(function () {
    putenv('ASTROLAB_BINARY_SHA256');
    putenv('ASTROLAB_ENGINE_VERSION');
    unset($_ENV['ASTROLAB_ENGINE_VERSION'], $_SERVER['ASTROLAB_ENGINE_VERSION']);
});

it('says an application is up to date, runs doctor and changes nothing', function () {
    ($this->update)(['--yes' => true]); // writes astrolab.toml
    $before = ($this->snapshot)();

    [$status, $out] = ($this->update)();

    expect($status)->toBe(0)->and($out)->toContain('up to date', 'doctor ran')
        ->and(($this->snapshot)())->toBe($before)
        ->and(array_slice($this->host->artisans(), -2))->toBe(['view:clear', 'astrolab:doctor'])
        ->and(array_filter($this->host->commands, fn ($c) => in_array('require', $c, true) || $c[0] === 'curl'))->toBe([]);
});

it('exits non-zero when doctor finds a problem in an up to date application', function () {
    ($this->update)(['--yes' => true]);
    $this->host->doctorStatus = 1;

    expect(($this->update)()[0])->toBe(1);
});

it('changes nothing on --dry-run, and without a terminal or an answer', function (array $options, int $exit, string $says) {
    $this->host->latest = '0.3.0';
    $before = ($this->snapshot)();

    [$status, $out] = ($this->update)($options);

    expect($status)->toBe($exit)->and($out)->toContain('Installed: 0.2.0', 'Newest: 0.3.0', 'composer require', $says)
        ->and(($this->snapshot)())->toBe($before)
        ->and(count($this->host->commands))->toBe(1);
})->with([
    'dry run' => [['--dry-run' => true], 0, 'Dry run'],
    'dry run with --yes' => [['--dry-run' => true, '--yes' => true], 0, 'Dry run'],
    'no terminal' => [[], 1, '--yes'],
    'no interaction' => [['--no-interaction' => true], 1, '--yes'],
]);

it('asks once on a terminal, and stops at no', function () {
    $this->host->terminal = true;
    $this->host->latest = '0.3.0';

    $this->artisan('astrolab:update')->expectsConfirmation('Update now?', 'no')->assertExitCode(1);
    expect(count($this->host->commands))->toBe(1);

    $this->artisan('astrolab:update')->expectsConfirmation('Update now?', 'yes')->assertExitCode(0);
    expect($this->host->installed)->toBe('0.3.0');
});

it('requires the newest version and lets the new code do the rest', function () {
    $this->host->latest = '0.3.0';

    [$status, $out] = ($this->update)(['--yes' => true]);

    $require = array_values(array_filter($this->host->commands, fn ($c) => in_array('require', $c, true)))[0];
    $after = array_values(array_filter($this->host->commands, fn ($c) => ($c[2] ?? '') === 'astrolab:update'))[0];
    expect($status)->toBe(0)
        ->and($require)->toContain('composer', '--working-dir='.$this->root, '--no-interaction', 'mohamedabdel-wahed/laravel-astrolab:0.3.0')
        ->not->toContain('--dev')
        ->and($after)->toContain('--after=0.2.0')
        ->and($this->host->artisans())->toBe(['astrolab:update', 'view:clear', 'astrolab:install', 'astrolab:doctor'])
        ->and($out)->toContain('package 0.2.0 → 0.3.0', 'Dashboard: http://localhost/astrolab')
        ->and(file_get_contents($this->root.'/storage/astrolab/astrolab.toml'))->toContain('[limits]');
});

it('keeps a development requirement a development one', function () {
    file_put_contents($this->root.'/composer.json', '{"require-dev": {"mohamedabdel-wahed/laravel-astrolab": "0.2.0"}}');
    $this->host->latest = '0.3.0';

    ($this->update)(['--yes' => true]);

    expect(array_merge(...$this->host->commands))->toContain('--dev');
});

it('shows why Composer refused and leaves everything as it was', function (bool $dirties) {
    $this->host->latest = '0.3.0';
    $this->host->requireError = 'requires laravel/framework ^14.0 -> found laravel/framework[v12.0.0]';
    $this->host->requireDirties = $dirties;
    $before = ($this->snapshot)();

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(1)->and($out)->toContain('requires laravel/framework ^14.0')
        ->and(($this->snapshot)())->toBe($before)
        ->and($this->host->artisans())->toBe([])
        ->and(in_array('install', end($this->host->commands), true))->toBe($dirties);
})->with(['composer reverted' => [false], 'composer left changes' => [true]]);

it('changes nothing when Composer cannot name the newest version', function () {
    $this->host->showError = 'Could not resolve host';
    $before = ($this->snapshot)();

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(1)->and($out)->toContain('Could not resolve host')->and(($this->snapshot)())->toBe($before);
});

it('clears a cached configuration before the new process and caches it again', function () {
    $this->app->instance('config_loaded_from_cache', true);

    ($this->update)(['--yes' => true]);

    expect($this->host->artisans())->toBe(['config:clear', 'astrolab:update', 'view:clear', 'astrolab:install', 'astrolab:doctor', 'config:cache']);
});

it('downloads the wanted engine, checks it, replaces the old one and records its checksum', function () {
    $sha = publishRelease($this->release, '0.4.0');
    $this->host->package = packageWanting($this->root, '0.4.0');
    putenv('ASTROLAB_BINARY_SHA256='.$this->oldSha); // as Laravel loaded it from .env
    file_put_contents($this->root.'/storage/astrolab/astrolab.sock', '');

    [$status, $out] = ($this->update)(['--yes' => true]);

    $urls = array_values(array_map(fn ($c) => end($c), array_filter($this->host->commands, fn ($c) => $c[0] === 'curl')));
    expect($status)->toBe(0)
        ->and($urls)->toBe([FakeHost::URL.'/v0.4.0/astrolab-0.4.0-linux-x86_64', FakeHost::URL.'/v0.4.0/SHA256SUMS'])
        ->and(file_get_contents($this->binary))->toBe(engineScript('0.4.0'))
        ->and(is_executable($this->binary))->toBeTrue()
        ->and(file_get_contents($this->env))->toBe("APP_NAME=x\nASTROLAB_BINARY_SHA256=$sha\nOTHER=1\n")
        ->and(getenv('ASTROLAB_BINARY_SHA256'))->toBe($sha)
        // the shipped default in the published config moves with it
        ->and(file_get_contents($this->config))->toContain("env('ASTROLAB_ENGINE_VERSION', '0.4.0')")
        ->and(is_dir($this->root.'/storage/astrolab/bin/.download'))->toBeFalse()
        ->and($out)->toContain('engine 0.1.0 → 0.4.0', 'Restart the engine daemon');

    $before = ($this->snapshot)();
    $this->host->commands = [];
    [$status] = ($this->update)(['--yes' => true]);
    expect($status)->toBe(0)->and(($this->snapshot)())->toBe($before)
        ->and(array_filter($this->host->commands, fn ($c) => $c[0] === 'curl'))->toBe([]);
});

it('refuses a download that does not match SHA256SUMS and keeps the old engine', function () {
    publishRelease($this->release, '0.4.0', str_repeat('0', 64));
    $this->host->package = packageWanting($this->root, '0.4.0');
    $env = file_get_contents($this->env);

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(1)->and($out)->toContain('does not match SHA256SUMS')
        ->and(file_get_contents($this->binary))->toBe(engineScript('0.1.0'))
        ->and(file_get_contents($this->env))->toBe($env)
        ->and(file_get_contents($this->config))->toContain("'ASTROLAB_ENGINE_VERSION', '0.1.0'")
        ->and(glob($this->root.'/storage/astrolab/bin/{,.}*', GLOB_BRACE))->not->toContain($this->root.'/storage/astrolab/bin/.download');
});

it('keeps the old engine when the release cannot be downloaded', function () {
    $this->host->package = packageWanting($this->root, '0.4.0');

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(1)->and($out)->toContain('could not download')
        ->and(file_get_contents($this->binary))->toBe(engineScript('0.1.0'));
});

it('leaves a checksum it does not know in .env and prints the line', function () {
    $sha = publishRelease($this->release, '0.4.0');
    $this->host->package = packageWanting($this->root, '0.4.0');
    file_put_contents($this->env, "ASTROLAB_BINARY_SHA256=mine\n");

    [, $out] = ($this->update)(['--yes' => true]);

    expect(file_get_contents($this->env))->toBe("ASTROLAB_BINARY_SHA256=mine\n")
        ->and($out)->toContain("ASTROLAB_BINARY_SHA256=$sha");
});

it('writes through a linked .env', function () {
    $sha = publishRelease($this->release, '0.4.0');
    $this->host->package = packageWanting($this->root, '0.4.0');
    rename($this->env, $this->root.'/shared.env');
    symlink($this->root.'/shared.env', $this->env);
    chmod($this->root.'/shared.env', 0600);

    ($this->update)(['--yes' => true]);

    expect(is_link($this->env))->toBeTrue()
        ->and(file_get_contents($this->root.'/shared.env'))->toContain($sha)
        ->and(fileperms($this->root.'/shared.env') & 0777)->toBe(0600);
});

it('does not touch an engine the operator manages', function (Closure $arrange, string $why) {
    publishRelease($this->release, '0.4.0');
    $this->host->package = packageWanting($this->root, '0.4.0');
    $arrange($this);
    $env = file_get_contents($this->env);

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(0)->and($out)->toContain($why, 'ASTROLAB_ENGINE_VERSION=0.4.0')
        ->and(array_filter($this->host->commands, fn ($c) => $c[0] === 'curl'))->toBe([])
        ->and(file_get_contents($this->binary))->toBe(engineScript('0.1.0'))
        ->and(file_get_contents($this->env))->toBe($env);
})->with([
    'pinned in the environment' => [fn ($t) => putenv('ASTROLAB_ENGINE_VERSION=0.1.0'), 'ASTROLAB_ENGINE_VERSION is set'],
    'pinned in .env' => [fn ($t) => file_put_contents($t->env, "ASTROLAB_ENGINE_VERSION=0.1.0\n"), 'ASTROLAB_ENGINE_VERSION is set'],
    'a binary elsewhere' => [function ($t) {
        rename($t->binary, $t->root.'/engine');
        file_put_contents($t->config, str_replace("'storage/astrolab/bin/astrolab'", "'engine'", file_get_contents($t->config)));
        $t->binary = $t->root.'/engine';
    }, 'under storage/astrolab'],
    'a linked binary' => [function ($t) {
        rename($t->binary, $t->root.'/engine');
        symlink($t->root.'/engine', $t->binary);
    }, 'under storage/astrolab'],
]);

it('puts the old config back when the application does not load the new one', function () {
    copy(dirname(__DIR__).'/Fixtures/configs/v0.1.0.php', $this->config);
    $this->host->loadError = 'boom';
    $before = file_get_contents($this->config);

    [$status, $out] = ($this->update)(['--yes' => true]);

    expect($status)->toBe(1)->and($out)->toContain('put back')->and(file_get_contents($this->config))->toBe($before);
});

it('backs up the old config, once, and never over another backup', function () {
    copy(dirname(__DIR__).'/Fixtures/configs/v0.1.0.php', $this->config);
    $before = file_get_contents($this->config);
    mkdir($this->root.'/storage/astrolab/backups');
    file_put_contents($this->root.'/storage/astrolab/backups/astrolab.php.bak-0.2.0', 'an earlier one');

    ($this->update)(['--yes' => true]);

    expect(file_get_contents($this->root.'/storage/astrolab/backups/astrolab.php.bak-0.2.0'))->toBe('an earlier one')
        ->and(file_get_contents($this->root.'/storage/astrolab/backups/astrolab.php.bak-0.2.0.2'))->toBe($before)
        ->and(file_get_contents($this->config))->not->toBe($before)
        ->and(glob($this->config.'.*'))->toBe([])
        ->and(glob($this->root.'/storage/astrolab/backups/*'))->toHaveCount(2);
});

it('runs astrolab:install where the dashboard provider is missing, and not otherwise', function () {
    ($this->update)(['--yes' => true]);
    $plain = fn () => array_filter($this->host->commands, fn ($c) => ($c[2] ?? '') === 'astrolab:install' && ! in_array('--engine-config', $c, true));
    expect($plain())->toBe([]);

    unlink($this->root.'/app/Providers/AstrolabServiceProvider.php');
    unlink($this->root.'/storage/astrolab/astrolab.toml');
    $this->host->loadError = 'not here: the stub publishes to the testbench application';
    ($this->update)(['--yes' => true]);

    expect($plain())->toHaveCount(1);
});
