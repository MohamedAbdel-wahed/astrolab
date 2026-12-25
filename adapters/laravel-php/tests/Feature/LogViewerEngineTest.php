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

    $next = static fn (string $page): ?string => preg_match('~href="([^"]+)" rel="next"~', $page, $m) === 1 ? html_entity_decode($m[1]) : null;
    $links = static fn (string $page): array => preg_match_all('~href="(/astrolab/logs/app_log/[^"?]+)~', $page, $m) ? $m[1] : [];
    $seen = [];
    $pages = 0;
    for ($url = '/astrolab/logs/app_log'; $url !== null && $pages < 20; $pages++) {
        $body = (string) $this->get($url)->assertOk()->getContent();
        expect($body)->not->toContain('<script>alert(1)');
        $seen = [...$seen, ...$links($body)];
        $url = $next($body);
        // Logged while somebody reads: the pages stay where they are.
        $log->info('Meanwhile');
    }
    expect($seen)->toHaveCount(130)->and(array_unique($seen))->toHaveCount(130)->and($pages)->toBe(3);
    // 130, and one for each page read.
    $first = (string) $this->get('/astrolab/logs/app_log')->assertSee('1 to 50 of 133')->getContent();
    preg_match('~href="([^"]+)" aria-label="Page 3"~', $first, $m);
    expect($links((string) $this->get(html_entity_decode($m[1]))->assertSee('101 to 133 of 133')->getContent()))->toHaveCount(33);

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

it('reads every file of the log, the newest entries first', function () {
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
        'astrolab.engine.binary' => $binary,
        'astrolab.engine.mode' => 'cli',
        'astrolab.engine.config' => $dir.'/astrolab.toml',
        'astrolab.storage.root' => $dir.'/data',
        'astrolab.storage.export_dir' => $dir.'/data/exports',
        'astrolab.sources.app_log.base_dir' => $dir.'/logs',
    ]);
    $this->app['env'] = 'local';
    file_put_contents($dir.'/astrolab.toml', EngineConfig::render($this->app->make(Settings::class)));

    // Daily files, rotated ones and the live file, by the age of what they hold in hours.
    $files = ['laravel.log' => 1, 'laravel-'.gmdate('Y-m-d').'.log' => 2, 'laravel-2026-01-01.log' => 50, 'laravel.log.1' => 30, 'laravel.log.2' => 70];
    foreach ($files as $name => $age) {
        file_put_contents("$dir/logs/$name", '['.gmdate('Y-m-d H:i:s', time() - $age * 3600)."] production.ERROR: written $age hours ago\n");
    }
    // A backup or a copy changes a file's time, not that of its entries.
    touch($dir.'/logs/laravel.log.2', time() + 5);
    file_put_contents($dir.'/logs/laravel.log.3.gz', gzencode('['.gmdate('Y-m-d H:i:s', time() - 7200)."] production.ERROR: packed\n"));

    $this->get('/astrolab/logs/app_log')->assertOk()
        ->assertSeeInOrder(['written 1 hours ago', 'written 2 hours ago', 'written 30 hours ago', 'written 50 hours ago', 'written 70 hours ago'])
        ->assertDontSee('packed');
});

it('reads nginx\'s errors, whatever the zone of the server, and not its access log', function () {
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
        'astrolab.engine.binary' => $binary,
        'astrolab.engine.mode' => 'cli',
        'astrolab.engine.config' => $dir.'/astrolab.toml',
        'astrolab.storage.root' => $dir.'/data',
        'astrolab.storage.export_dir' => $dir.'/data/exports',
        'astrolab.sources' => [
            'nginx' => ['kind' => 'logs', 'parser' => 'nginx_combined_request_time', 'log_format' => '$remote_addr - $remote_user [$time_local] "$request" $status $body_bytes_sent "$http_referer" "$http_user_agent" $request_time', 'base_dir' => $dir.'/logs', 'glob' => 'access.log'],
            'nginx_error' => ['kind' => 'logs', 'parser' => 'nginx_error', 'base_dir' => $dir.'/logs', 'glob' => 'error.log', 'timezone' => 'Asia/Tokyo'],
        ],
    ]);
    $this->app['env'] = 'local';
    file_put_contents($dir.'/astrolab.toml', EngineConfig::render($this->app->make(Settings::class)));

    $end = new DateTimeImmutable('-1 hour', new DateTimeZone('Asia/Tokyo'));
    $line = static fn (string $why, string $ip, string $path): string => $end->format('Y/m/d H:i:s').' [error] 8#8: *5 '.$why.', client: '.$ip.', server: shop.test, request: "POST '.$path.' HTTP/1.1", upstream: "fastcgi://127.0.0.1:9000", host: "shop.test"'."\n";
    file_put_contents($dir.'/logs/access.log', '203.0.113.9 - - ['.$end->format('d/M/Y:H:i:s O').'] "POST /checkout HTTP/1.1" 502 157 "-" "Mozilla/5.0" 2.500'."\n");
    file_put_contents($dir.'/logs/error.log', $line('its own reason', '203.0.113.9', '/checkout').$line('of another visitor', '203.0.113.8', '/checkout').$line('of another page', '203.0.113.9', '/cart'));

    $this->get('/astrolab/logs/nginx')->assertNotFound();
    // The last two hours, so a zone read wrongly finds nothing.
    $since = gmdate('Y-m-d\TH:i:s\Z', time() - 7200);
    $until = gmdate('Y-m-d\TH:i:s\Z', time() + 60);
    $list = (string) $this->get("/astrolab/logs/nginx_error?level[]=error&from=$since&to=$until")->assertOk()->assertSee('its own reason')->assertSee('of another visitor')->assertSee('POST /cart')->getContent();
    expect(preg_match_all('~href="(/astrolab/logs/nginx_error/[^"?]+)~', $list, $m))->toBe(3);
    $this->get($m[1][2])->assertOk()->assertSeeInOrder(['its own reason', 'Request', '/checkout', 'fastcgi://127.0.0.1:9000', '203.0.113.9', 'What led up to it']);
});

afterEach(fn () => date_default_timezone_set('UTC'));

it('calls the same what the engine counts together', function () {
    $binary = getenv('ASTROLAB_ENGINE_BIN');
    if ($binary === false || ! is_executable($binary)) {
        $this->markTestSkipped('ASTROLAB_ENGINE_BIN does not name an engine binary');
    }
    $dir = Dirs::dir();
    mkdir($dir.'/logs');
    mkdir($dir.'/data', 0750);
    config([
        'astrolab.engine.binary' => $binary, 'astrolab.engine.mode' => 'cli', 'astrolab.engine.config' => $dir.'/astrolab.toml',
        'astrolab.storage.root' => $dir.'/data', 'astrolab.storage.export_dir' => $dir.'/data/exports', 'astrolab.sources.app_log.base_dir' => $dir.'/logs',
    ]);
    $this->app->forgetInstance(Settings::class);
    file_put_contents($dir.'/astrolab.toml', EngineConfig::render($this->app->make(Settings::class)));
    $messages = ['Order 1 failed', 'Order 22 failed', 'Order 3.50 failed', 'Order x failed', "Can't open 'a.txt' now", "Can't open 'other name.txt' now", "Can't open it", 'User "Ann" left', 'User "Bob 7" left', 'User "Bob left',
        'id 9f86d081-884c-4d65-9a2f-feaa0c55ad01 gone', 'id 1f86d081-884c-4d65-9a2f-feaa0c55ad02 gone', 'job7b done', 'job8b done', 'beef done', 'v1,250 é 10.0.0.1:80', 'v2 é 10.0.0.2:443', "Two\nlines", "Two\nother lines", 'Ünï "x" 5', 'Ünï "y z" 6', 'a - 5 -b- 6', 'a - 7 -b- 8', "it's 5 o'clock", "it's 6 o'clock",
        'SQL '.str_repeat('column, ', 80).'9', 'SQL '.str_repeat('column, ', 80).'10'];
    foreach ($messages as $i => $message) {
        file_put_contents($dir.'/logs/laravel.log', sprintf("[%s] local.ERROR: %s  \n", gmdate('Y-m-d H:i:s', time() - 100 + $i), $message), FILE_APPEND);
    }

    $kinds = array_count_values(array_map(Astrolab\Dashboard\Marks::kind(...), $messages));
    $groups = Astrolab\Facades\Astrolab::entries('app_log')->limit(200)->groups()->groups;
    $engine = [];
    foreach ($groups as $group) {
        $engine[Astrolab\Dashboard\Marks::kind($group['message'])] = $group['count'];
    }
    ksort($kinds);
    ksort($engine);
    expect($engine)->toBe($kinds)->and($groups)->toHaveCount(count($kinds));
});
