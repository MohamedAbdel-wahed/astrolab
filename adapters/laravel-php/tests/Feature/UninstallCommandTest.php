<?php

declare(strict_types=1);

use Astrolab\Dashboard\Marks;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine as Dirs;
use Astrolab\Tests\Support\FakeHost;
use Astrolab\Update\Host;
use Astrolab\Update\Leftovers;
use Illuminate\Support\Facades\Artisan;
use Symfony\Component\Console\Output\BufferedOutput;

beforeEach(function () {
    $this->root = Dirs::dir();
    foreach (['config', 'storage/astrolab/bin', 'storage/astrolab/backups', 'storage/app/astrolab/events/raw', 'storage/logs', 'app/Providers', 'bootstrap/cache', 'routes'] as $dir) {
        mkdir($this->root.'/'.$dir, 0750, true);
    }
    $this->app->setBasePath($this->root);
    $this->app->useConfigPath($this->root.'/config');
    $this->app->useAppPath($this->root.'/app');
    $this->app->useStoragePath($this->root.'/storage');
    $this->app->useBootstrapPath($this->root.'/bootstrap');
    $this->app->useEnvironmentPath($this->root);
    $this->files = [
        '.env' => "APP_NAME=x\nASTROLAB_BINARY_SHA256=abc\nASTROLAB_PASSWORD='h'\nASTROLAB_HASH_KEY=key\n# ASTROLAB is great\nOTHER=1\n",
        'composer.json' => '{"require": {"mohamedabdel-wahed/laravel-astrolab": "^0.3"}}',
        'composer.lock' => 'lock',
        'bootstrap/providers.php' => "<?php\n\nreturn [\n    // Ours\n    App\\Providers\\AppServiceProvider::class,\n    App\\Providers\\AstrolabServiceProvider::class,\n];\n",
        'bootstrap/cache/packages.php' => "<?php return ['Astrolab\\\\AstrolabServiceProvider'];",
        'app/Providers/AstrolabServiceProvider.php' => "<?php\nuse Astrolab\\Providers\\AstrolabApplicationServiceProvider;\n",
        'app/Providers/AppServiceProvider.php' => "<?php\n// Astrolab::track() was here\n",
        'config/astrolab.php' => file_get_contents(dirname(__DIR__, 2).'/config/astrolab.php'),
        'config/astrolab.php.bak-0.3.1' => 'old',
        'storage/astrolab/.gitignore' => "*\n",
        'storage/astrolab/bin/astrolab' => 'engine',
        'storage/astrolab/astrolab.toml' => 'x',
        'storage/astrolab/backups/astrolab.php.bak-0.3.2' => 'old',
        'storage/app/astrolab/events/raw/1.ndjson' => '{}',
        'storage/app/astrolab-marks.json' => '{}',
        'storage/logs/laravel.log' => 'log',
    ];
    foreach ($this->files as $file => $text) {
        file_put_contents($this->root.'/'.$file, $text);
    }
    config(['astrolab' => require dirname(__DIR__, 2).'/config/astrolab.php']);
    $this->app->instance(Settings::class, new Settings(config('astrolab'), $this->root));
    $this->app->instance(Marks::class, new Marks($this->root.'/storage/app/astrolab-marks.json'));
    $this->host = new FakeHost($this->root, dirname(__DIR__, 2).'/config/astrolab.php');
    $this->host->look = fn (): array => [file_exists($this->root.'/app/Providers/AstrolabServiceProvider.php'), file_get_contents($this->root.'/bootstrap/providers.php')];
    $this->app->instance(Host::class, $this->host);

    $this->left = function (): array {
        $files = [];
        foreach (new RecursiveIteratorIterator(new RecursiveDirectoryIterator($this->root, FilesystemIterator::SKIP_DOTS)) as $file) {
            $files[substr($file->getPathname(), strlen($this->root) + 1)] = file_get_contents($file->getPathname());
        }
        ksort($files);

        return $files;
    };
    $this->uninstall = function (array $options): array {
        $buffer = new BufferedOutput;

        return [Artisan::call('astrolab:uninstall', $options, $buffer), $buffer->fetch()];
    };
});

it('takes everything out but the recorded data, the provider before the package', function () {
    [$status, $out] = ($this->uninstall)(['--yes' => true]);
    $providers = "<?php\n\nreturn [\n    // Ours\n    App\\Providers\\AppServiceProvider::class,\n];\n";

    expect($status)->toBe(0)->and($out)->toContain('Your recorded data stays', 'storage/app/astrolab-marks.json', 'Astrolab is removed')
        ->and($this->host->atRemoval)->toBe([false, $providers])
        ->and(($this->left)())->toEqual([
            '.env' => "APP_NAME=x\nASTROLAB_HASH_KEY=key\n# ASTROLAB is great\nOTHER=1\n",
            'bootstrap/providers.php' => $providers,
            ...array_intersect_key($this->files, array_flip(['composer.json', 'composer.lock', 'bootstrap/cache/packages.php', 'app/Providers/AppServiceProvider.php', 'storage/app/astrolab/events/raw/1.ndjson', 'storage/app/astrolab-marks.json', 'storage/logs/laravel.log'])),
        ])
        ->and(is_dir($this->root.'/storage/astrolab'))->toBeFalse();
});

it('deletes the recorded data when asked, and never a folder the application chose', function () {
    ($this->uninstall)(['--yes' => true, '--data' => true]);
    expect(is_dir($this->root.'/storage/app/astrolab'))->toBeFalse()
        ->and(file_exists($this->root.'/storage/app/astrolab-marks.json'))->toBeFalse()
        ->and(file_get_contents($this->root.'/.env'))->not->toContain('ASTROLAB_HASH_KEY');
});

it('leaves a folder that the application chose', function () {
    mkdir($this->root.'/elsewhere');
    $config = config('astrolab');
    $config['storage']['root'] = 'elsewhere';
    $this->app->instance(Settings::class, new Settings($config, $this->root));
    [, $out] = ($this->uninstall)(['--yes' => true, '--data' => true]);
    expect(is_dir($this->root.'/elsewhere'))->toBeTrue()->and($out)->toContain('Left for you', '- elsewhere');
});

it('finishes although the website’s data may not be deleted, and says how to', function () {
    if (posix_geteuid() === 0) {
        $this->markTestSkipped('root may delete everything');
    }
    chmod($this->root.'/storage/app/astrolab/events', 0);
    [$status, $out] = ($this->uninstall)(['--yes' => true, '--data' => true]);
    chmod($this->root.'/storage/app/astrolab/events', 0750);
    expect($status)->toBe(0)->and($out)->toContain('Astrolab is removed', "sudo rm -r 'storage/app/astrolab'")
        ->and(file_exists($this->root.'/config/astrolab.php'))->toBeFalse()
        ->and(is_dir($this->root.'/storage/astrolab'))->toBeFalse()
        ->and(file_get_contents($this->root.'/.env'))->not->toContain('ASTROLAB_B');
});

it('keeps events that lie beside the engine, as before 0.3.1', function () {
    mkdir($this->root.'/storage/astrolab/events');
    $config = config('astrolab');
    $config['storage']['root'] = 'storage/astrolab';
    $this->app->instance(Settings::class, new Settings($config, $this->root));
    expect(($this->uninstall)(['--yes' => true])[0])->toBe(0)
        ->and(is_dir($this->root.'/storage/astrolab/events'))->toBeTrue()
        ->and(file_exists($this->root.'/storage/astrolab/bin'))->toBeFalse();

    foreach ($this->files as $file => $text) {
        is_dir(dirname($this->root.'/'.$file)) || mkdir(dirname($this->root.'/'.$file), 0750, true);
        file_put_contents($this->root.'/'.$file, $text);
    }
    ($this->uninstall)(['--yes' => true, '--data' => true]);
    expect(is_dir($this->root.'/storage/astrolab'))->toBeFalse();
});

it('changes nothing when it cannot finish, or may not', function (Closure $arrange, array $options, int $status, string $says) {
    $arrange($this);
    $before = ($this->left)();
    [$exit, $out] = ($this->uninstall)($options);
    expect($exit)->toBe($status)->and($out)->toContain($says)->and(($this->left)())->toBe($before);
})->with([
    'dry run' => [fn () => null, ['--dry-run' => true], 0, 'Dry run'],
    'no terminal' => [fn () => null, [], 1, '--yes'],
    'composer fails' => [fn ($t) => $t->host->requireError = 'no network', ['--yes' => true], 1, 'no network'],
    'not required here' => [fn ($t) => file_put_contents($t->root.'/composer.json', '{}'), ['--yes' => true], 1, 'does not name'],
    'own code uses it' => [fn ($t) => file_put_contents($t->root.'/routes/web.php', "<?php\n\nuse Astrolab\\Facades\\Astrolab;\nAstrolab::track('x');\n"), ['--yes' => true], 1, 'routes/web.php:4'],
    'a schedule runs it' => [fn ($t) => file_put_contents($t->root.'/routes/console.php', "<?php\nSchedule::command('astrolab:prune');\n"), ['--yes' => true], 1, 'routes/console.php:2'],
    'a provider named some other way' => [fn ($t) => file_put_contents($t->root.'/bootstrap/providers.php', "<?php\nreturn ['App\\\\Providers\\\\AstrolabServiceProvider'];\n"), ['--yes' => true], 1, 'by hand'],
]);

it('asks, and asks apart about the data', function () {
    $this->host->terminal = true;
    $this->artisan('astrolab:uninstall')->expectsConfirmation('Remove Astrolab now?', 'no')->assertFailed();
    expect(file_exists($this->root.'/config/astrolab.php'))->toBeTrue();

    $this->artisan('astrolab:uninstall')->expectsConfirmation('Remove Astrolab now?', 'yes')
        ->expectsConfirmation('Delete the recorded events and done marks too? Nothing brings them back.', 'no')->assertSuccessful();
    expect(file_exists($this->root.'/config/astrolab.php'))->toBeFalse()->and(is_dir($this->root.'/storage/app/astrolab'))->toBeTrue();
});

it('says how to take back what astrolab:nginx allowed', function () {
    $log = $this->root.'/storage/logs/laravel.log';
    config(['astrolab.dashboard.nginx_log' => $log]);
    $this->app->instance(Settings::class, new Settings(config('astrolab'), $this->root));
    $this->host->access = [$log => "user::rw-\nuser:www-data:r--\ngroup::r--\n", dirname($log) => "user::rwx\ndefault:user::rwx\ndefault:user:www-data:r--\n"];
    expect(($this->uninstall)(['--yes' => true])[1])->toContain("sudo setfacl -x u:www-data $log", 'sudo setfacl -d -x u:www-data '.dirname($log));
});

it('takes out only the line of the provider', function (string $code, ?string $new) {
    expect(Leftovers::withoutProvider($code))->toBe($new);
})->with([
    ["<?php\nreturn [\n  \\App\\Providers\\AstrolabServiceProvider::class, // logs\n  B::class,\n];\n", "<?php\nreturn [\n  B::class,\n];\n"],
    ["<?php\nuse App\\Providers\\AstrolabServiceProvider;\nreturn [\n  AstrolabServiceProvider::class,\n];\n", "<?php\nreturn [\n];\n"],
    ["<?php\nreturn [B::class];\n", "<?php\nreturn [B::class];\n"],
    ['<?php return [B::class, App\Providers\AstrolabServiceProvider::class];', null],
]);
