<?php

declare(strict_types=1);

use Astrolab\Tests\Support\Engine;

/** `astrolab:install --engine-config`: regenerate astrolab.toml without touching the user's PHP config. */
beforeEach(function () {
    $this->published = config_path('astrolab.php');
    $this->original = is_file($this->published) ? file_get_contents($this->published) : null;

    $this->storage = Engine::dir();
    $this->toml = $this->storage.'/astrolab.toml';
    // Every directory install can create stays inside this one; other tests expect the shared
    // storage root to be absent.
    config([
        'astrolab.engine.config' => $this->toml,
        'astrolab.engine.binary' => $this->storage.'/bin/astrolab',
        'astrolab.storage.root' => $this->storage,
        'astrolab.storage.export_dir' => $this->storage.'/exports',
    ]);
    app()->forgetInstance(\Astrolab\Support\Settings::class);
});

afterEach(function () {
    if ($this->original !== null) {
        file_put_contents($this->published, $this->original);
    } elseif (is_file($this->published)) {
        unlink($this->published);
    }
});

it('regenerates astrolab.toml and leaves config/astrolab.php byte for byte', function (array $extra) {
    $mine = "<?php\n\n// hand edited\nreturn ['limits' => ['timeout_ms' => 1234]];\n";
    file_put_contents($this->published, $mine);
    file_put_contents($this->toml, "# stale\n");

    $this->artisan('astrolab:install', ['--engine-config' => true] + $extra)
        ->expectsOutputToContain('Engine configuration written')
        ->assertSuccessful();

    expect(file_get_contents($this->published))->toBe($mine)
        ->and(file_get_contents($this->toml))->toContain('[limits]')->not->toContain('# stale');
})->with([
    'alone' => [[]],
    'with --force' => [['--force' => true]],
]);

it('never publishes config/astrolab.php', function () {
    if (is_file($this->published)) {
        unlink($this->published);
    }

    // No engine binary here: regenerating the file does not depend on it.
    $this->artisan('astrolab:install', ['--engine-config' => true])->assertSuccessful();

    expect(file_exists($this->published))->toBeFalse()
        ->and(file_exists($this->toml))->toBeTrue();
});

it('advises --engine-config, not --force, for regenerating astrolab.toml', function () {
    file_put_contents($this->toml, "# mine\n");

    $this->artisan('astrolab:install', ['--no-publish' => true])
        ->expectsOutputToContain('Re-run with --engine-config');

    $this->artisan('astrolab:install', ['--engine-config' => true])->assertSuccessful();
    expect(file_get_contents($this->toml))->toContain('re-run with --engine-config')->not->toContain('--force');
});
