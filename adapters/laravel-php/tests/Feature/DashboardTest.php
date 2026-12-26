<?php

declare(strict_types=1);

use Astrolab\Client\Transport;
use Astrolab\Exceptions\LimitExceeded;
use Astrolab\Facades\Astrolab;
use Astrolab\Providers\AstrolabApplicationServiceProvider;
use Astrolab\Providers\DashboardServiceProvider;
use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\ScriptedTransport;
use Astrolab\Tests\Support\SpyTransport;
use Illuminate\Foundation\Auth\User;
use Illuminate\Routing\RouteCollection;
use Illuminate\Support\Facades\Gate;
use Illuminate\Support\Facades\Route;

// The `web` middleware encrypts cookies, so it needs the key every real application has.
beforeEach(fn () => config(['app.key' => 'base64:'.base64_encode(str_repeat('k', 32))]));

/** The application as it is on a developer's own computer, where the dashboard is open. */
function local(): void
{
    app()->instance('env', 'local');
}

function answering(Closure $answer): ScriptedTransport
{
    $transport = new ScriptedTransport($answer);
    app()->instance(Transport::class, $transport);
    app()->forgetInstance('astrolab');

    return $transport;
}

/** What the engine says to the overview's four questions. */
function overviewAnswer(string $event = 'order_paid'): Closure
{
    return static function (array $spec) use ($event): array {
        $by = array_column($spec['query']['group_by'] ?? [], 'field');

        return match (true) {
            $by === ['ts', 'event'] => ScriptedTransport::result(['ts' => 'string', 'event' => 'string', 'n' => 'i64'], [['2026-12-04T09:59:00Z', $event, 12]]),
            $by === ['event'] => ScriptedTransport::result(['event' => 'string', 'events' => 'i64', 'last' => 'string'], [[$event, 4683, '2026-12-04T09:59:00Z']]),
            isset($spec['time']['bucket']) => ScriptedTransport::result(['bucket' => 'timestamp', 'events' => 'i64'], [['2026-12-01T00:00:00Z', 5], ['2026-12-03T00:00:00Z', 7]]),
            default => ScriptedTransport::result(['events' => 'i64', 'users' => 'i64'], [[4683, 657]]),
        };
    };
}

/** Boots the dashboard's provider again under another configuration, as a fresh request would. */
function rebootDashboard(array $config): void
{
    config($config);
    Route::setRoutes(new RouteCollection);
    (new DashboardServiceProvider(app()))->boot();
    Route::getRoutes()->refreshNameLookups();
}

// ---- who may see it ---------------------------------------------------------------------------

it('lets nobody in outside the local environment until the gate says so', function (string $path) {
    $this->get('/astrolab'.$path)->assertForbidden();

    $this->actingAs((new User)->forceFill(['id' => 1, 'email' => 'someone@example.com']));
    $this->get('/astrolab'.$path)->assertForbidden();
})->with(['', '/reports', '/reports/daily-revenue', '/logs', '/health']);

it('lets in exactly whom the gate names', function () {
    answering(overviewAnswer());
    Gate::define('viewAstrolab', static fn ($user): bool => $user->email === 'owner@example.com');

    $this->get('/astrolab')->assertForbidden(); // a guest
    $this->actingAs((new User)->forceFill(['id' => 1, 'email' => 'someone@example.com']))->get('/astrolab')->assertForbidden();
    $this->actingAs((new User)->forceFill(['id' => 2, 'email' => 'owner@example.com']))->get('/astrolab')->assertOk();
});

it('has a base provider that lets nobody in', function () {
    (new class(app()) extends AstrolabApplicationServiceProvider {})->boot();

    $this->actingAs((new User)->forceFill(['id' => 1, 'email' => 'someone@example.com']))->get('/astrolab')->assertForbidden();
});

it('is open in the local environment', function () {
    local();
    answering(overviewAnswer());

    $this->get('/astrolab')->assertOk()->assertSee('4,683')->assertSee('657')->assertSee('order_paid');
});

// ---- on and off -------------------------------------------------------------------------------

it('has no routes when switched off', function (array $config) {
    expect(Route::has('astrolab.overview'))->toBeTrue();
    rebootDashboard($config);

    expect(Route::has('astrolab.overview'))->toBeFalse();
    local();
    $this->get('/astrolab')->assertNotFound();
})->with([
    'the dashboard' => [['astrolab.dashboard.enabled' => false]],
    'the dashboard, as text' => [['astrolab.dashboard.enabled' => 'off']],
    'everything' => [['astrolab.enabled' => false]],
    'everything, as text' => [['astrolab.enabled' => '0']],
]);

it('answers at the configured path and domain', function () {
    local();
    answering(overviewAnswer());
    rebootDashboard(['astrolab.dashboard.path' => '/admin/stats/', 'astrolab.dashboard.domain' => 'stats.example.com']);

    $this->get('http://stats.example.com/admin/stats')->assertOk()->assertSee('data-health="/admin/stats/health"', false);
    $this->get('http://example.com/admin/stats')->assertNotFound();
    $this->get('/astrolab')->assertNotFound();
});

it('records nothing and schedules nothing when switched off, and still answers reports', function () {
    $spy = new SpyTransport;
    $spy->result = Engine::QUERY_RESULT;
    app()->instance(Transport::class, $spy);
    app()->forgetInstance('astrolab');
    app()->forgetInstance(Settings::class);
    config(['astrolab.enabled' => 'false']);

    Astrolab::track('order_paid', ['amount' => 1]);
    Astrolab::track('not a name', ['amount' => 1.5]); // not even checked
    Astrolab::flush();

    expect($spy->sent)->toBe([])
        ->and((new Settings(config('astrolab')))->scheduleEnabled())->toBeFalse()
        ->and(Astrolab::events()->sum('amount')->groupBy('city')->lastDays(1)->get()->rows)->toHaveCount(1);
});

it('reads a switch from the environment as people write it', function (mixed $written, bool $on) {
    expect((new Settings(['enabled' => $written]))->enabled())->toBe($on);
})->with([['true', true], ['1', true], ['on', true], ['yes', true], [true, true], ['false', false], ['0', false], ['off', false], ['no', false], [false, false], ['', false], ['perhaps', true]]);

it('is on unless told otherwise, also with a config published before the switches existed', function () {
    expect((new Settings([]))->enabled())->toBeTrue()
        ->and((new Settings([]))->dashboardEnabled())->toBeTrue()
        ->and((new Settings([]))->scheduleEnabled())->toBeFalse();
});

it('leaves the engine configuration alone when the dashboard is switched', function () {
    $before = EngineConfig::render(new Settings(config('astrolab'), '/srv/app'));
    config(['astrolab.dashboard.enabled' => false, 'astrolab.dashboard.path' => 'elsewhere', 'astrolab.enabled' => false]);

    expect(EngineConfig::render(new Settings(config('astrolab'), '/srv/app')))->toBe($before);
});

// ---- the pages --------------------------------------------------------------------------------

it('asks about one event, and keeps it when the range changes', function () {
    local();
    $transport = answering(overviewAnswer());

    $this->get('/astrolab?range=30d&event=order_paid')->assertOk()->assertSee('?range=90d&amp;event=order_paid', false);

    foreach ($transport->queries as $spec) {
        expect($spec['query']['events'])->toBe(['order_paid']);
    }
    expect($transport->queries[0]['time']['last'])->toBe(['days' => 30]);
});

it('refuses an event name that track() would refuse, and ignores an unknown range', function () {
    local();
    $transport = answering(overviewAnswer());

    $this->get('/astrolab?event='.urlencode('<script>'))->assertNotFound();
    $this->get('/astrolab?event[]=x')->assertNotFound();
    expect($transport->queries)->toBe([]);

    $this->get('/astrolab?range[]=x')->assertOk();
    expect($transport->queries[0]['time']['last'])->toBe(['days' => 7]);
});

it('says how to begin when there are no events', function () {
    local();
    answering(static fn (): array => ScriptedTransport::result(['events' => 'i64', 'users' => 'i64'], []));

    $this->get('/astrolab')->assertOk()->assertSee('Astrolab::track(');
});

it('never lets a name from the data become HTML', function () {
    local();
    answering(overviewAnswer('<img src=x onerror=alert(1)>'));

    $this->get('/astrolab')->assertOk()->assertDontSee('<img', false)->assertSee('&lt;img', false);
});

it('shows a part that fails as a problem, and the others as usual', function () {
    local();
    answering(static function (array $spec): array {
        if (isset($spec['time']['bucket'])) {
            throw new LimitExceeded('secret detail', 'limit_exceeded');
        }

        return overviewAnswer()($spec);
    });

    config(['app.debug' => false]);
    $this->get('/astrolab')->assertOk()->assertSee('There is too much data for this')->assertSee('limit_exceeded')->assertSee('4,683')->assertDontSee('secret detail');

    config(['app.debug' => true]);
    $this->get('/astrolab')->assertOk()->assertSee('secret detail');
});

it('lists the reports and shows one', function () {
    local();
    $transport = answering(static fn (): array => ScriptedTransport::result(
        ['bucket' => 'timestamp', 'amount_sum' => ['type' => 'money', 'currency' => 'EGP', 'scale' => 2]],
        [['2026-12-01T00:00:00Z', '9007199254740993']],
    ));

    // The page asks the engine nothing itself: each report is fetched from its own page, for the same time.
    $this->get('/astrolab/reports?range=30d')->assertOk()->assertSee('Daily revenue')
        ->assertSee('data-report-from="/astrolab/reports/daily-revenue?range=30d"', false)
        ->assertSee('id="daily-revenue"', false);
    expect($transport->queries)->toBe([]);

    $card = ['X-Requested-With' => 'XMLHttpRequest'];
    $html = (string) $this->get('/astrolab/reports/daily-revenue?range=24h', $card)->assertOk()->assertSee('90,071,992,547,409.93 EGP')->getContent();
    // A piece for its card, not a page; opened by hand it leads to the card.
    expect($html)->toMatch('/^<div data-report>\s*<section class="panel">/')->toContain('data-report-note')->not->toContain('<html');
    $this->get('/astrolab/reports/daily-revenue?range=24h')->assertRedirect('/astrolab/reports?range=24h#daily-revenue');
    expect($transport->queries[0]['time']['last'])->toBe(['hours' => 24]);

    $this->get('/astrolab/reports/no-such-report')->assertNotFound();
});

it('shows the log sources that are configured, and no others', function () {
    local();
    $transport = answering(static fn (): array => ScriptedTransport::result(['level' => 'string', 'entries' => 'i64'], [['ERROR', 3]], ['skipped_lines' => 9]));

    $this->get('/astrolab/logs')->assertOk()->assertSee('ERROR')->assertSee('9 lines are not counted');
    expect($transport->queries[0]['source'])->toBe(['kind' => 'logs', 'name' => 'app_log']);

    config(['astrolab.sources.app-two' => config('astrolab.sources.app_log')]);
    app()->forgetInstance(Settings::class);
    $this->get('/astrolab/logs/app-two')->assertOk();

    $this->get('/astrolab/logs/events')->assertNotFound();
    $this->get('/astrolab/logs/nowhere')->assertNotFound();
});

it('shows what doctor finds, the problems first', function () {
    local();

    $this->get('/astrolab/health')->assertOk()->assertSeeInOrder(['Fix this', 'The engine is missing', 'Download it:', 'php artisan astrolab:update'])
        ->assertDontSee('Working')->assertDontSee('signature');
});

it('has Health out of the menu, and tells the other pages how much needs fixing', function () {
    local();
    answering(overviewAnswer());

    foreach (['/astrolab', '/astrolab/reports'] as $url) {
        $page = (string) $this->get($url)->assertOk()->assertSee('data-health="/astrolab/health"', false)->getContent();
        expect((string) strstr((string) strstr($page, '<nav id="pages"'), '</nav>', true))->toContain('Overview')->not->toContain('Health');
    }
    // Its own page has the whole answer already.
    $page = (string) $this->get('/astrolab/health')->assertOk()->assertDontSee('data-health', false)->getContent();

    $answer = $this->get('/astrolab/health', ['X-Requested-With' => 'XMLHttpRequest'])->assertOk()->assertHeader('Cache-Control', 'no-store, private');
    expect($answer->json())->toBe(['failing' => substr_count($page, 'class="panel bad"')])
        ->and($answer->json('failing'))->toBeGreaterThan(0);
});

it('has Reports in the menu once there is a report', function () {
    local();
    answering(overviewAnswer());
    $menu = fn (string $url): string => (string) strstr((string) strstr((string) $this->get($url)->assertOk()->getContent(), '<nav id="pages"'), '</nav>', true);

    config(['astrolab.reports.path' => sys_get_temp_dir().'/astrolab-no-reports']);
    app()->forgetInstance(Settings::class);
    app()->forgetInstance(\Astrolab\Reports\ReportRegistry::class);
    app(\Astrolab\Reports\ReportRegistry::class)->forget();
    expect($menu('/astrolab'))->not->toContain('Reports')->and($menu('/astrolab/reports'))->toContain('Reports');

    config(['astrolab.reports.path' => __DIR__.'/../Fixtures/Reports']);
    app()->forgetInstance(Settings::class);
    app()->forgetInstance(\Astrolab\Reports\ReportRegistry::class);
    app(\Astrolab\Reports\ReportRegistry::class)->forget();
    expect($menu('/astrolab'))->toContain('Reports');
});

it('serves its two files and nothing else', function () {
    local();

    $this->get('/astrolab/assets/style')->assertOk()->assertHeader('Content-Type', 'text/css; charset=utf-8');
    $this->get('/astrolab/assets/script')->assertOk()->assertHeader('Content-Type', 'text/javascript; charset=utf-8');
    foreach (['other.js', 'astrolabxjs', '..%2Fviews%2Foverview.blade.php'] as $file) {
        $this->get('/astrolab/assets/'.$file)->assertNotFound();
    }
});

it('needs nothing from another server', function () {
    $files = [...glob(__DIR__.'/../../resources/dist/*'), ...glob(__DIR__.'/../../resources/views/{,*/}*.blade.php', GLOB_BRACE)];
    expect(count($files))->toBeGreaterThan(8);
    foreach ($files as $file) {
        // The one address is the name of the SVG format; nothing is loaded from it.
        expect(str_replace('http://www.w3.org/2000/svg', '', (string) file_get_contents($file)))->not->toMatch('#https?://|(?<!::)url\(|@import|<script>|{!!#');
    }
});

// ---- installing -------------------------------------------------------------------------------

it('astrolab:install writes and registers the application provider once', function () {
    $file = app_path('Providers/AstrolabServiceProvider.php');
    $list = app()->getBootstrapProvidersPath();
    $before = is_file($list) ? file_get_contents($list) : null;
    @unlink($file);

    try {
        $this->artisan('astrolab:install')->run();
        expect(file_get_contents($file))->toContain('extends AstrolabApplicationServiceProvider')->toContain("Gate::define('viewAstrolab'");
        if ($before !== null) {
            expect(substr_count((string) file_get_contents($list), 'AstrolabServiceProvider::class'))->toBe(1);
        }

        file_put_contents($file, '<?php // edited');
        $this->artisan('astrolab:install', ['--force' => true])->run();
        expect(file_get_contents($file))->toBe('<?php // edited');
    } finally {
        @unlink($file);
        $before === null ? @unlink($list) : file_put_contents($list, $before);
        @unlink(config_path('astrolab.php'));
        Engine::remove(config('astrolab.storage.root'));
    }
});

it('astrolab:install says when the dashboard is off', function (bool $on) {
    config(['astrolab.dashboard.enabled' => $on]);
    app()->forgetInstance(Settings::class);
    $command = $this->artisan('astrolab:install', ['--no-publish' => true]);
    $on ? $command->doesntExpectOutputToContain('The dashboard is off') : $command->expectsOutputToContain('The dashboard is off');
    $command->run();
    Engine::remove(config('astrolab.storage.root'));
})->with([true, false]);

it('doctor hands the engine the application configuration, whatever the working directory', function () {
    $dir = Engine::dir('-doctor');
    config(['astrolab.engine.binary' => Engine::installCli($dir), 'astrolab.engine.config' => $dir.'/astrolab.toml']);
    app()->forgetInstance(Settings::class);
    file_put_contents($dir.'/astrolab.toml', '');
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    try {
        $this->artisan('astrolab:doctor')->run();
        expect(array_column(Engine::readLog($dir.'/log'), 'argv'))->toContain(['doctor', '--config', $dir.'/astrolab.toml']);
    } finally {
        putenv('FAKE_ENGINE_LOG');
        Engine::remove($dir);
    }
});
