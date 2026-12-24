<?php

declare(strict_types=1);

use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine as Dirs;

/** The log pages over a real engine (ASTROLAB_ENGINE_BIN) and a file that Laravel wrote. */
it('reads the application\'s own log', function (string $timezone) {
    $binary = getenv('ASTROLAB_ENGINE_BIN');
    if ($binary === false || ! is_executable($binary)) {
        $this->markTestSkipped('ASTROLAB_ENGINE_BIN does not name an engine binary');
    }
    $dir = Dirs::dir();
    mkdir($dir.'/logs');
    mkdir($dir.'/data', 0750);
    config([
        'app.key' => 'base64:'.base64_encode(random_bytes(32)),
        'app.env' => 'local',
        'logging.channels.real' => ['driver' => 'single', 'path' => $dir.'/logs/laravel.log', 'replace_placeholders' => true],
        'astrolab.engine.binary' => $binary,
        'astrolab.engine.mode' => 'cli',
        'astrolab.engine.config' => $dir.'/astrolab.toml',
        'astrolab.storage.root' => $dir.'/data',
        'astrolab.storage.export_dir' => $dir.'/data/exports',
        'astrolab.sources.app_log.base_dir' => $dir.'/logs',
    ]);
    $this->app['env'] = 'local';
    // As Laravel does with app.timezone.
    date_default_timezone_set($timezone);
    file_put_contents($dir.'/astrolab.toml', EngineConfig::render($this->app->make(Settings::class)));

    $log = logger()->channel('real');
    foreach (range(1, 130) as $n) {
        $n % 13 === 0
            ? $log->error("Order $n failed", ['password' => 'hunter2', 'exception' => new RuntimeException("Order $n failed", 42, new LogicException('the card was declined'))])
            : $log->info("Order $n paid\n<script>alert(1)</script>", ['total' => 4.5]);
    }

    $links = static fn (string $page): array => preg_match_all('~href="(/astrolab/logs/app_log/[^"?]+)~', $page, $m) ? $m[1] : [];
    $seen = [];
    $pages = 0;
    for ($url = '/astrolab/logs/app_log'; $url !== null && $pages < 20; $pages++) {
        $body = (string) $this->get($url)->assertOk()->getContent();
        expect($body)->not->toContain('<script>alert(1)');
        $seen = [...$seen, ...$links($body)];
        $url = preg_match('~href="([^"]+)"[^>]*>\s*Older entries~', $body, $m) === 1 ? html_entity_decode($m[1]) : null;
    }
    expect($seen)->toHaveCount(130)->and(array_unique($seen))->toHaveCount(130)->and($pages)->toBeGreaterThan(1);

    $errors = $links((string) $this->get('/astrolab/logs/app_log?level[]=error')->getContent());
    expect($errors)->toHaveCount(10);
    $this->get($errors[0])->assertOk()
        ->assertSeeInOrder(['Order 130 failed', 'RuntimeException', 'LogViewerEngineTest.php:', '[hidden]', 'the card was declined'])
        ->assertDontSee('hunter2');

    expect($links((string) $this->get('/astrolab/logs/app_log?q=hunter2')->getContent()))->toBe([]);
    $this->get('/astrolab/logs/app_log?view=groups')->assertSeeInOrder(['120 times'])->assertSee('10 times');

    // The last hour, so a zone read wrongly finds nothing.
    $since = gmdate('Y-m-d\TH:i:s\Z', time() - 3600);
    $until = gmdate('Y-m-d\TH:i:s\Z', time() + 60);
    expect($links((string) $this->get("/astrolab/logs/app_log?from=$since&to=$until")->getContent()))->toHaveCount(50);
})->with(['UTC', 'Africa/Cairo', 'America/New_York']);

afterEach(fn () => date_default_timezone_set('UTC'));
