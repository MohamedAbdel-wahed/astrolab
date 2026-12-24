<?php

declare(strict_types=1);

use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\Protocol;
use Astrolab\Client\SocketTransport;
use Astrolab\Client\Transport;
use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\NewerEngineRequired;
use Astrolab\Exceptions\ProtocolError;
use Astrolab\Exceptions\UnknownSource;
use Astrolab\Facades\Astrolab;
use Astrolab\Providers\DashboardServiceProvider;
use Astrolab\Support\ErrorMapper;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\ScriptedTransport;
use Astrolab\Tests\Support\SpyTransport;
use Illuminate\Routing\RouteCollection;
use Illuminate\Support\Facades\Route;

beforeEach(function () {
    config(['app.key' => 'base64:'.base64_encode(str_repeat('k', 32))]);
    app()->instance('env', 'local');
    $this->travelTo('2026-12-24 12:00:00');
});

/** An entry as `docs/log-entries.md` puts it on the wire. */
function logEntry(array $with = []): array
{
    return $with + ['id' => '81-4096', 'ts' => '2026-12-24T09:00:05Z', 'level' => 'ERROR', 'channel' => 'production', 'message' => 'Payment failed', 'truncated' => false];
}

function nginxEntry(array $with = []): array
{
    return $with + ['id' => '7-12', 'ts' => '2026-12-24T09:00:05Z', 'method' => 'GET', 'path' => '/orders/9', 'endpoint' => '/orders/:id', 'status' => 502, 'bytes' => 12, 'seconds' => 1.5, 'ip' => '203.0.113.9'];
}

function logAnswer(array $with = []): array
{
    return $with + ['source' => 'app_log', 'parser' => 'laravel', 'entries' => [logEntry()], 'groups' => [], 'next' => null, 'complete' => true, 'reached' => '2026-12-17T12:00:00Z', 'unreadable_lines' => 0];
}

/** Charts get rows of the query engine; questions about entries get `$entries`. */
function logEngine(array|Closure $entries = [], string $day = '2026-12-22T00:00:00Z'): ScriptedTransport
{
    $transport = new ScriptedTransport(static function (array $payload) use ($entries, $day): array {
        if (isset($payload['spec_version'])) {
            return isset($payload['time']['bucket'])
                ? ScriptedTransport::result(['bucket' => 'timestamp', 'level' => 'string', 'entries' => 'i64'], [[$day, 'ERROR', 3]])
                : ScriptedTransport::result(['endpoint' => 'string', 'seconds' => 'f64'], [['/slow', 2.5]]);
        }

        return $entries instanceof Closure ? $entries($payload) : logAnswer($entries);
    });
    app()->instance(Transport::class, $transport);
    app()->forgetInstance('astrolab');

    return $transport;
}

/** The questions about entries, without the queries for charts. */
function asked(ScriptedTransport $transport): array
{
    return array_values(array_filter($transport->queries, static fn (array $payload): bool => ! isset($payload['spec_version'])));
}

function withNginx(): void
{
    config(['astrolab.sources.nginx' => ['kind' => 'logs', 'parser' => 'nginx_combined', 'base_dir' => sys_get_temp_dir(), 'glob' => 'access.log*']]);
    app()->forgetInstance(Settings::class);
}

// ---- the client ------------------------------------------------------------------------------

it('asks for entries with exactly what was chosen', function () {
    $spy = new SpyTransport;
    $spy->result = logAnswer(['next' => 'abc', 'complete' => false, 'unreadable_lines' => 2]);
    app()->instance(Transport::class, $spy);
    app()->forgetInstance('astrolab');

    $answer = Astrolab::entries('app_log')->levels('error', 'critical')->search('x')->since('2026-12-01T00:00:00Z')
        ->until(new DateTimeImmutable('2026-12-02T03:00:00+02:00'))->limit(10)->after('c1')->get();

    expect($spy->sent[0]['op'])->toBe('entries')
        ->and($spy->sent[0]['payload'])->toEqual(['source' => 'app_log', 'levels' => ['error', 'critical'], 'search' => 'x', 'from' => '2026-12-01T00:00:00Z', 'to' => '2026-12-02T03:00:00+02:00', 'limit' => 10, 'cursor' => 'c1'])
        ->and($answer->entries->first()['message'])->toBe('Payment failed')
        ->and([$answer->next, $answer->complete, $answer->reached, $answer->unreadableLines])->toBe(['abc', false, '2026-12-17T12:00:00Z', 2]);

    Astrolab::entries('nginx')->status(500, 599)->path('/api')->ip('203.0.113.9')->slowerThan(1.5)->after('c1')->groups();
    expect($spy->sent[1]['payload'])->toEqual(['source' => 'nginx', 'status_min' => 500, 'status_max' => 599, 'path' => '/api', 'ip' => '203.0.113.9', 'min_seconds' => 1.5, 'mode' => 'groups']);

    expect(Astrolab::entries('app_log')->search('x')->find('81-4096')['id'])->toBe('81-4096')
        ->and($spy->sent[2]['payload'])->toBe(['source' => 'app_log', 'mode' => 'entry', 'id' => '81-4096']);
    $spy->result = logAnswer(['entries' => []]);
    expect(Astrolab::entries('app_log')->find('gone'))->toBeNull();
});

it('refuses an answer that is not about entries', function () {
    $spy = new SpyTransport;
    $spy->result = ['rows' => []];
    app()->instance(Transport::class, $spy);
    app()->forgetInstance('astrolab');

    Astrolab::entries('app_log')->get();
})->throws(ProtocolError::class);

it('is an op that may be repeated, over the daemon or the command line', function () {
    expect(Protocol::OPS)->toContain('entries')->and(Protocol::IDEMPOTENT)->toContain('entries');

    $spy = new SpyTransport;
    $spy->result = logAnswer();
    $lost = new SpyTransport;
    $lost->throw = new EngineUnavailable('gone', requestMayHaveBeenDelivered: true);
    (new AutoTransport($lost, $spy))->send('entries', ['source' => 'app_log']);
    expect($spy->sentOps('entries'))->toHaveCount(1);
});

it('gives the command line the question on stdin, and says when the engine is too old', function () {
    $dir = Engine::dir('-entries');
    $cli = new CliTransport(Engine::installCli($dir));
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');
    putenv('FAKE_ENGINE_RESULT='.json_encode(logAnswer()));

    try {
        expect($cli->send('entries', ['source' => 'app_log', 'search' => 'secret words'])->result['source'])->toBe('app_log');
        $run = Engine::readLog($dir.'/log')[0];
        expect($run['argv'])->toBe(['entries'])->and($run['stdin'])->toBe('{"source":"app_log","search":"secret words"}');

        putenv('FAKE_ENGINE_RESULT');
        app()->instance(Transport::class, $cli);
        app()->forgetInstance('astrolab');
        expect(fn () => Astrolab::entries('app_log')->get())->toThrow(NewerEngineRequired::class, 'newer engine');
    } finally {
        putenv('FAKE_ENGINE_LOG');
        putenv('FAKE_ENGINE_RESULT');
        Engine::remove($dir);
    }
});

it('says the same of an old daemon, and leaves other refusals as they are', function () {
    $spy = new SpyTransport;
    app()->instance(Transport::class, $spy);
    app()->forgetInstance('astrolab');

    $spy->throw = ErrorMapper::fromCode('unknown_op', 'unknown op');
    expect(fn () => Astrolab::entries('app_log')->get())->toThrow(NewerEngineRequired::class);
    $spy->throw = ErrorMapper::fromCode('source_unknown', 'no');
    expect(fn () => Astrolab::entries('app_log')->get())->toThrow(UnknownSource::class);
});

it('can be faked', function () {
    $fake = Astrolab::fake();
    $fake->fakeEntries(['entries' => [logEntry()]]);

    expect(Astrolab::entries('app_log')->levels('error')->get()->entries)->toHaveCount(1)
        ->and($fake->askedEntries())->toBe([['levels' => ['error'], 'source' => 'app_log']]);
});

// ---- the list ---------------------------------------------------------------------------------

it('turns the address into the question', function () {
    $transport = logEngine();

    $this->get('/astrolab/logs?range=24h&level[]=Error&level[]=warning&q=card')->assertOk();

    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-23T12:00:00Z', 'levels' => ['error', 'warning'], 'search' => 'card', 'limit' => 50]);
});

it('asks an access log with its own filters, and no other source', function () {
    withNginx();
    $transport = logEngine(['entries' => [nginxEntry()], 'parser' => 'nginx']);

    $this->get('/astrolab/logs/nginx?status=5xx&path=/orders&slow=1.5&level[]=error')->assertOk()
        ->assertSee('GET /orders/9')->assertSee('502')->assertSee('1.5 s')->assertSee('203.0.113.9')->assertSee('Slowest pages');
    expect(asked($transport)[0])->toEqual(['source' => 'nginx', 'from' => '2026-12-17T12:00:00Z', 'status_min' => 500, 'status_max' => 599, 'path' => '/orders', 'min_seconds' => 1.5, 'limit' => 50]);

    $transport = logEngine();
    $this->get('/astrolab/logs/app_log?status=5xx&path=/x&slow=1')->assertOk()->assertDontSee('Slowest pages');
    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'limit' => 50]);
});

it('ignores what is not a value', function (string $query) {
    withNginx();
    $transport = logEngine();

    $this->get('/astrolab/logs/app_log?'.$query)->assertOk();
    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'limit' => 50]);
    $this->get('/astrolab/logs/nginx?'.$query)->assertOk();
})->with([
    'range=1y', 'range[]=24h', 'level=%3Cb%3E', 'level[]=a%20b', 'level[][]=x', 'q[]=x', 'q=', 'q=%ff', 'cursor[]=x',
    'from=2026-12-01T00:00:00Z', 'from=yesterday&to=2026-12-02T00:00:00Z', 'from=2026-12-02T00:00:00Z&to=2026-12-01T00:00:00Z',
    'status=9xx&slow=-1&path[]=x', 'slow=abc', 'at=-5', 'view=pie', 'q='.str_repeat('a', 201),
]);

it('takes a column of the chart as the time, and offers each column as one', function () {
    $transport = logEngine();

    $response = $this->get('/astrolab/logs?from=2026-12-22T00:00:00Z&to=2026-12-23T00:00:00Z&q=x')->assertOk();

    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-22T00:00:00Z', 'to' => '2026-12-23T00:00:00Z', 'search' => 'x', 'limit' => 50]);
    // The chart keeps the whole range: only time applies to it, and it has no search.
    $chart = array_values(array_filter($transport->queries, static fn (array $p): bool => isset($p['spec_version'])))[0];
    expect($chart['time']['last'])->toBe(['days' => 7])->and($chart['time']['timezone'])->toBe('UTC')->and(json_encode($chart))->not->toContain('"x"');
    $link = '/astrolab/logs/app_log?from=2026-12-22T00%3A00%3A00Z&amp;to=2026-12-23T00%3A00%3A00Z&amp;range=7d&amp;q=x';
    $response->assertSee('href="'.$link.'"', false)->assertSee('Show the whole range');
    preg_match('/data-chart="([^"]+)"/', $response->getContent(), $found);
    expect(json_decode(html_entity_decode($found[1], ENT_QUOTES), true)['links'])->toContain(html_entity_decode($link));
});

it('starts a day of the chart where the dashboard’s days start', function () {
    config(['astrolab.dashboard.timezone' => 'Africa/Cairo']);
    app()->forgetInstance(Settings::class);
    // As the engine answers for Cairo: a day begins at 22:00 the evening before in winter.
    logEngine(day: '2026-12-21T22:00:00Z');

    $this->get('/astrolab/logs?range=30d')->assertOk()->assertSee('24 Dec, 11:00:05')->assertSee('Times are in Africa/Cairo')
        ->assertSee('from=2026-12-21T22%3A00%3A00Z&amp;to=2026-12-22T22%3A00%3A00Z', false);
});

it('goes to older entries with the same filters and the same start', function () {
    $transport = logEngine(['next' => 'n/1+2']);

    $page = $this->get('/astrolab/logs?level[]=error&q=a%26b')->assertOk()->assertSee('Older entries');
    preg_match('/class="older"><a href="([^"]+)"/', $page->getContent(), $found);
    $older = html_entity_decode($found[1]);

    $this->travel(2)->hours();
    $this->get($older)->assertOk();

    [$first, $second] = asked($transport);
    expect($second)->toEqual($first + ['cursor' => 'n/1+2']);
});

it('starts again at the newest entries when the cursor is refused', function () {
    $transport = logEngine(static fn (array $payload): array => isset($payload['cursor'])
        ? throw ErrorMapper::fromCode('spec_invalid', 'bad cursor') : logAnswer());

    $this->get('/astrolab/logs?cursor=old')->assertOk()->assertSee('Payment failed');
    expect(asked($transport))->toHaveCount(2);
});

it('keeps looking when the engine stopped early and found nothing', function () {
    logEngine(['entries' => [], 'complete' => false, 'next' => 'n2', 'reached' => '2026-12-20T08:00:00Z']);

    $this->get('/astrolab/logs?q=x')->assertOk()->assertSee('Nothing found back to 20 Dec, 08:00:00')->assertSee('Keep looking')->assertSee('cursor=n2', false)->assertDontSee('No entries');
});

it('says when nothing matches, and how many lines belong to no entry', function () {
    logEngine(['entries' => [], 'unreadable_lines' => 1234]);

    $this->get('/astrolab/logs?q=x')->assertOk()->assertSee('No entries match these filters')->assertSee('1,234 lines belong to no entry')->assertDontSee('Older entries');
    $this->get('/astrolab/logs')->assertSee('No entries in this time range');
});

it('shows what repeats, one click away', function () {
    $transport = logEngine(['entries' => [], 'groups' => [['id' => '81-9', 'level' => 'warning', 'channel' => 'local', 'message' => 'Queue is slow', 'count' => 1200, 'first' => '2026-12-20T01:00:00Z', 'last' => '2026-12-24T09:00:00Z']]]);

    $this->get('/astrolab/logs')->assertSee('view=groups', false);
    $this->get('/astrolab/logs?view=groups&level[]=warning')->assertOk()->assertSee('Queue is slow')->assertSee('1,200 times')->assertSee('first 20 Dec, 01:00:00')->assertSee('/astrolab/logs/app_log/81-9?', false);

    expect(asked($transport)[1])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'levels' => ['warning'], 'limit' => 50, 'mode' => 'groups']);
});

it('updates itself only on the newest page of the list', function () {
    logEngine();

    $this->get('/astrolab/logs')->assertSee('data-live="10"', false)->assertSee('data-live-toggle', false);
    foreach (['cursor=c', 'view=groups'] as $query) {
        $this->get('/astrolab/logs?'.$query)->assertDontSee('data-live="10"', false)->assertDontSee('data-live-toggle', false);
    }
});

it('works with entries that have left fields out', function () {
    logEngine(['entries' => [['id' => '1-1', 'ts' => '2026-12-24T09:00:00Z']]]);

    $this->get('/astrolab/logs')->assertOk()->assertSee('/astrolab/logs/app_log/1-1', false);
    $this->get('/astrolab/logs/app_log/1-1')->assertOk();
});

it('names no time where the source does not let its time out', function (array $queryable, bool $timed) {
    config(['astrolab.sources.app_log.queryable' => $queryable]);
    app()->forgetInstance(Settings::class);
    $transport = logEngine();

    $this->get('/astrolab/logs')->assertOk();
    expect(array_key_exists('from', asked($transport)[0]))->toBe($timed);
})->with([[[], true], [['ts', 'level'], true], [['level', 'message'], false]]);

it('passes on a cursor as long as the engine may make one', function () {
    $transport = logEngine();

    $this->get('/astrolab/logs?cursor=1_'.str_repeat('9', 4000))->assertOk();
    expect(strlen(asked($transport)[0]['cursor']))->toBe(4002);
});

it('gives each level its own colour and place, whatever the counts and whichever are there', function (array $counts, array $expected) {
    app()->instance(Transport::class, new ScriptedTransport(static fn (array $payload): array => isset($payload['spec_version'])
        ? ScriptedTransport::result(['bucket' => 'timestamp', 'level' => 'string', 'entries' => 'i64'], array_map(static fn (string $level, int $n): array => ['2026-12-22T00:00:00Z', $level, $n], array_keys($counts), $counts))
        : logAnswer()));
    app()->forgetInstance('astrolab');

    preg_match('/data-chart="([^"]+)"/', $this->get('/astrolab/logs')->assertOk()->getContent(), $found);
    $series = json_decode(html_entity_decode($found[1], ENT_QUOTES), true)['series'];

    expect(array_column($series, 'slot', 'name'))->toBe($expected);
})->with([
    // More levels than other charts show: the rare, severe ones stay.
    'every level' => [
        ['DEBUG' => 900, 'INFO' => 800, 'NOTICE' => 700, 'WARNING' => 600, 'ERROR' => 500, 'CRITICAL' => 3, 'ALERT' => 2, 'EMERGENCY' => 1],
        ['EMERGENCY' => 'severe', 'ALERT' => 'severe', 'CRITICAL' => 'severe', 'ERROR' => 'error', 'WARNING' => 'warning', 'NOTICE' => 'notice', 'INFO' => 'info', 'DEBUG' => 'debug'],
    ],
    'two, the other way round' => [['info' => 1, 'error' => 900], ['error' => 'error', 'info' => 'info']],
    'one alone' => [['ERROR' => 4], ['ERROR' => 'error']],
    'names of other loggers' => [['verbose' => 50, 'warn' => 2, 'fatal' => 1], ['fatal' => 'severe', 'warn' => 'warning', 'verbose' => 'other']],
]);

it('has a colour for every slot, light and dark', function () {
    $css = (string) file_get_contents(__DIR__.'/../../resources/dist/astrolab.css');

    foreach (['severe', 'error', 'warning', 'notice', 'info', 'debug', 'other'] as $slot) {
        expect($css)->toMatch('/--k-'.$slot.': light-dark\(#[0-9a-f]{6}, #[0-9a-f]{6}\);/')->toContain('.k-'.$slot.' { stroke:')->toContain('circle.k-'.$slot.' {')->toContain('.column.k-'.$slot.' {');
    }
});

// ---- one entry --------------------------------------------------------------------------------

it('shows one entry in full, the framework’s lines folded', function () {
    $transport = logEngine(['entries' => [logEntry([
        'message' => "Payment failed\nsecond line",
        'context' => ['order' => 7, 'url' => 'https://shop.example/pay'],
        'exception' => ['class' => 'App\\Exceptions\\CardDeclined', 'message' => 'declined', 'file' => '/srv/app/Pay.php', 'line' => 41],
        'trace' => ['#0 /srv/app/Pay.php(41): charge()', '#1 /srv/vendor/a.php(2): a()', '#2 /srv/vendor/b.php(3): b()', '#3 {main}'],
    ])]]);

    $this->get('/astrolab/logs/app_log/81-4096?level%5B0%5D=error')->assertOk()
        ->assertSeeInOrder(['Payment failed', 'second line', 'CardDeclined', '/srv/app/Pay.php:41', '"order": 7', '"url": "https://shop.example/pay"', 'Pay.php(41)', '3 framework lines', 'vendor/a.php'])
        ->assertSee('/astrolab/logs/app_log?level%5B0%5D=error', false);

    expect(asked($transport)[0])->toBe(['source' => 'app_log', 'mode' => 'entry', 'id' => '81-4096'])
        // Ten minutes before it, to the end of its own second; then half a minute after.
        ->and(asked($transport)[1])->toEqual(['source' => 'app_log', 'from' => '2026-12-24T08:50:05Z', 'to' => '2026-12-24T09:00:06Z', 'limit' => 7])
        ->and(asked($transport)[2])->toEqual(['source' => 'app_log', 'from' => '2026-12-24T09:00:06Z', 'to' => '2026-12-24T09:00:35Z', 'limit' => 50]);
});

it('says an exception once and names files from the application', function () {
    logEngine(static fn (array $payload): array => ($payload['mode'] ?? '') !== 'entry' ? logAnswer(['entries' => []]) : logAnswer(['entries' => [logEntry([
        'message' => 'Order 9 could not be charged',
        'context' => [],
        'exception' => ['class' => 'RuntimeException', 'message' => 'Order 9 could not be charged', 'code' => 42, 'file' => base_path('app/Billing.php'), 'line' => 15],
        'trace' => ['#0 '.base_path('app/Order.php').'(11): charge()', '#1 '.base_path('vendor/a.php').'(2): a()', '#2 '.base_path('vendor/b.php').'(3): b()'],
    ])]]));

    $page = $this->get('/astrolab/logs/app_log/81-4096')->assertOk()
        ->assertSeeInOrder(['RuntimeException', '(code 42)', 'app/Billing.php:15', '#0 app/Order.php(11)', '2 framework lines', '#1 vendor/a.php(2)'])
        ->assertDontSee(base_path())
        ->assertDontSee('Details');

    expect(substr_count((string) $page->getContent(), 'Order 9 could not be charged'))->toBe(1);
});

it('shows the fields of a request', function () {
    withNginx();
    logEngine(['parser' => 'nginx', 'entries' => [nginxEntry(['target' => '/orders/9?page=2', 'protocol' => 'HTTP/1.1', 'referer' => 'https://shop.example/', 'user_agent' => 'curl/8', 'user' => 'sam'])]]);

    $this->get('/astrolab/logs/nginx/7-12')->assertOk()->assertSeeInOrder(['Target', '/orders/9?page=2', 'HTTP/1.1', 'Referrer', 'User agent', 'curl/8']);
});

it('explains a request that failed, with what the application logged while it ran', function () {
    withNginx();
    $transport = logEngine(static fn (array $payload): array => $payload['source'] === 'nginx'
        ? logAnswer(['parser' => 'nginx', 'entries' => [nginxEntry(['endpoint' => '(other)', 'user' => '-', 'referer' => '-'])]])
        : logAnswer());

    $this->get('/astrolab/logs/nginx/7-12')->assertOk()
        ->assertSeeInOrder(['502', 'nginx got no valid answer from PHP', 'What Laravel logged around this moment', 'Payment failed', 'Found by time only', 'add that log under sources'])
        ->assertDontSee('What nginx says')
        ->assertSee('/astrolab/logs/app_log/81-4096', false)
        ->assertDontSee('Endpoint')->assertDontSee('<dt>User</dt>', false)->assertDontSee('Referrer');

    // It ended at 09:00:05 after 1.5 seconds.
    expect(asked($transport)[1])->toEqual(['source' => 'app_log', 'from' => '2026-12-24T09:00:01Z', 'to' => '2026-12-24T09:00:08Z',
        'levels' => ['warning', 'error', 'critical', 'alert', 'emergency'], 'limit' => 5]);
});

it('shows nginx’s own reason for a request that failed, found by time, address and path', function () {
    withNginx();
    config(['astrolab.sources.nginx_error' => ['kind' => 'logs', 'parser' => 'nginx_error', 'base_dir' => sys_get_temp_dir(), 'glob' => 'error.log*']]);
    app()->forgetInstance(Settings::class);
    $line = ['id' => '9-1', 'ts' => '2026-12-24T09:00:04Z', 'level' => 'error', 'channel' => 'nginx', 'message' => 'connect() failed (111: Connection refused) while connecting to upstream', 'truncated' => true, 'method' => 'GET', 'path' => '/orders/9', 'ip' => '203.0.113.9'];
    $script = static fn (array $lines): Closure => static fn (array $payload): array => match ($payload['source']) {
        'nginx' => logAnswer(['parser' => 'nginx', 'entries' => [nginxEntry()]]),
        'nginx_error' => logAnswer(['parser' => 'nginx_error', 'entries' => $lines]),
        default => logAnswer(['entries' => []]),
    };

    $transport = logEngine($script([$line]));
    $this->get('/astrolab/logs/nginx/7-12')->assertOk()
        ->assertSeeInOrder(['What nginx says went wrong', 'connect() failed (111: Connection refused)', 'Found by time, address and path', 'What Laravel logged', 'No warnings or errors.'])
        ->assertSee('/astrolab/logs/nginx_error/9-1', false)->assertDontSee('add that log under sources');
    $asked = array_values(array_filter(asked($transport), static fn (array $question): bool => $question['source'] === 'nginx_error'));
    expect($asked)->toHaveCount(1)
        ->and($asked[0])->toEqual(['source' => 'nginx_error', 'from' => '2026-12-24T09:00:01Z', 'to' => '2026-12-24T09:00:08Z', 'ip' => '203.0.113.9', 'path' => '/orders/9', 'limit' => 5]);

    logEngine($script([]));
    $this->get('/astrolab/logs/nginx/7-12')->assertOk()->assertSee('error log about this request');

    // As a log of its own: levels to choose, and the request on the page of an entry.
    logEngine($script([$line + ['upstream' => 'fastcgi://127.0.0.1:9000', 'target' => '/orders/9?page=2']]));
    $this->get('/astrolab/logs/nginx_error')->assertOk()->assertSee('<h1>Nginx errors</h1>', false)->assertSee('name="level[]"', false)->assertDontSee('name="status"', false)->assertSee('GET /orders/9 · 203.0.113.9')->assertSee('class="entries calm"', false);
    $this->get('/astrolab/logs/nginx')->assertOk()->assertSee('class="entries"', false);
    $this->get('/astrolab/logs/nginx_error/9-1')->assertOk()->assertSeeInOrder(['connect() failed', 'Request', '/orders/9?page=2', 'Sent on to', 'fastcgi://127.0.0.1:9000', '203.0.113.9']);
});

it('asks for no reason where a request did not fail', function () {
    withNginx();
    $transport = logEngine(['parser' => 'nginx', 'entries' => [nginxEntry(['status' => 200])]]);

    $this->get('/astrolab/logs/nginx/7-12')->assertOk()->assertDontSee('What Laravel logged');
    foreach (array_slice(asked($transport), 1) as $question) {
        expect($question)->not->toHaveKey('levels');
    }
});

it('says when the application logged nothing, and when its log cannot be read', function () {
    withNginx();
    $nginx = logAnswer(['parser' => 'nginx', 'entries' => [nginxEntry()]]);
    logEngine(static fn (array $payload): array => $payload['source'] === 'nginx' ? $nginx : logAnswer(['entries' => []]));
    $this->get('/astrolab/logs/nginx/7-12')->assertOk()->assertSee('No warnings or errors.');

    logEngine(static fn (array $payload): array => $payload['source'] === 'nginx' ? $nginx : throw new \Astrolab\Exceptions\IoError('x', 'io_error'));
    $this->get('/astrolab/logs/nginx/7-12')->assertOk()->assertSee('/orders/9')->assertSee('The engine cannot read this data');
});

it('counts requests by the class of their status', function (array $queryable, bool $classes) {
    withNginx();
    config(['astrolab.sources.nginx.queryable' => $queryable]);
    app()->forgetInstance(Settings::class);
    $day = '2026-12-22T00:00:00Z';
    $transport = new ScriptedTransport(static fn (array $payload): array => match (true) {
        ! isset($payload['spec_version']) => logAnswer(['parser' => 'nginx', 'entries' => [nginxEntry()]]),
        isset($payload['query']['group_by']) && isset($payload['time']['bucket']) => ScriptedTransport::result(['bucket' => 'timestamp', 'status' => 'i64', 'requests' => 'i64'], [[$day, 200, 1500], [$day, 502, 3], [$day, 504, 4]]),
        isset($payload['time']['bucket']) => ScriptedTransport::result(['bucket' => 'timestamp', 'requests' => 'i64'], [[$day, 9]]),
        default => ScriptedTransport::result(['endpoint' => 'string', 'seconds' => 'f64'], [['/slow', 2.5]]),
    });
    app()->instance(Transport::class, $transport);
    app()->forgetInstance('astrolab');

    $page = (string) $this->get('/astrolab/logs/nginx')->assertOk()->getContent();
    preg_match('/data-chart="([^"]+)"/', $page, $found);
    $series = json_decode(html_entity_decode($found[1], ENT_QUOTES), true)['series'];
    expect(array_column($series, 'name'))->toBe($classes ? ['5xx', '2xx'] : ['Requests'])
        ->and(str_contains($page, '<b data-count="5xx">7</b>'))->toBe($classes)
        ->and(str_contains($page, '<b data-count="2xx">1,500</b>'))->toBe($classes);
})->with(['every field' => [[], true], 'status hidden' => [['time_local', 'method', 'path', 'endpoint', 'request_time'], false]]);

it('names its own logs plainly, says which files they are, and lists them in the menu', function () {
    withNginx();
    logEngine();

    $this->get('/astrolab/logs')->assertOk()->assertSeeInOrder(['Laravel log', 'Nginx requests'])->assertSee('<h1>Laravel log</h1>', false)->assertSee('/laravel*.log</code>', false);
});

it('puts each problem once on the first page, the worst first, and none where the log pages are off', function () {
    $group = static fn (string $id, string $level, string $message, int $count): array => ['id' => $id, 'level' => $level, 'channel' => 'production', 'message' => $message, 'count' => $count, 'first' => '2026-12-20T01:00:00Z', 'last' => '2026-12-24T10:00:00Z'];
    // No events, so that the page has only the log to show.
    $engine = static function (array $groups, bool $complete = true) use ($group): ScriptedTransport {
        $transport = new ScriptedTransport(static fn (array $payload): array => match (true) {
            isset($payload['spec_version']) => ScriptedTransport::result(['events' => 'i64'], []),
            ($payload['mode'] ?? '') === 'entry' => logAnswer(['entries' => [logEntry(['id' => $payload['id'],
                'exception' => ['class' => 'QueryException', 'message' => 'x', 'file' => base_path('vendor/laravel/Connection.php'), 'line' => 862],
                'trace' => ['#0 '.base_path('vendor/laravel/Builder.php').'(3): run()', '#1 '.base_path('app/Models/Order.php').'(88): get()']])]]),
            // Of the last day: one of them, fewer times.
            $payload['from'] === '2026-12-23T12:00:00Z' => logAnswer(['groups' => [$group('5-2', 'ERROR', 'Not charged', 4)]]),
            default => logAnswer(['groups' => $groups, 'complete' => $complete]),
        });
        app()->instance(Transport::class, $transport);
        app()->forgetInstance('astrolab');

        return $transport;
    };

    $transport = $engine([$group('5-1', 'WARNING', 'Slow', 900), $group('5-2', 'ERROR', 'Not charged', 1200), $group('5-3', 'CRITICAL', 'Worker stopped', 2)]);
    $this->get('/astrolab')->assertOk()
        ->assertSeeInOrder(['2 problems need your attention', 'Worker stopped', '1,200', 'Not charged', 'app/Models/Order.php:88', 'last seen 2 hours ago', '4 in the last 24 hours', 'Slow'])
        ->assertSee('/astrolab/logs/app_log/5-2?range=7d', false)->assertDontSee('Connection.php')->assertDontSee('Read back to');
    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'levels' => ['warning', 'error', 'critical', 'alert', 'emergency'], 'limit' => 100, 'mode' => 'groups']);

    $engine([$group('5-1', 'WARNING', 'Slow', 1)], false);
    $this->get('/astrolab')->assertOk()->assertSee('No errors, 1 warning to look at')->assertSee('Read back to 17 Dec, 12:00 only');
    $engine([]);
    $this->get('/astrolab')->assertOk()->assertSee('No problems in the last 7 days');

    config(['astrolab.dashboard.logs' => false]);
    app()->forgetInstance(Settings::class);
    $transport = $engine([$group('5-1', 'ERROR', 'Slow', 1)]);
    $this->get('/astrolab')->assertOk()->assertDontSee('attention');
    expect(asked($transport))->toBe([]);
});

it('puts what every log said around an entry in order, the entry itself marked', function () {
    withNginx();
    logEngine(static function (array $payload): array {
        $later = ($payload['from'] ?? '') >= '2026-12-24T09:00:06Z';

        return match (true) {
            ($payload['mode'] ?? '') === 'entry' => logAnswer(['entries' => [logEntry()]]),
            $payload['source'] === 'nginx' => logAnswer(['parser' => 'nginx', 'entries' => $later ? [nginxEntry(['id' => '7-13', 'ts' => '2026-12-24T09:00:07Z'])] : [nginxEntry(['status' => 200, 'path' => '/cart', 'ts' => '2026-12-24T08:59:00Z'])]]),
            // Newest first, as the engine answers; two of them in one second.
            default => logAnswer(['entries' => $later ? [] : [logEntry(), logEntry(['id' => '81-2', 'message' => 'Card checked', 'ts' => '2026-12-24T09:00:05Z']), logEntry(['id' => '81-1', 'message' => 'Order made', 'ts' => '2026-12-24T09:00:01Z'])]]),
        };
    });

    $page = (string) $this->get('/astrolab/logs/app_log/81-4096')->assertOk()
        ->assertSeeInOrder(['What led up to it', 'GET /cart', 'Order made', 'Card checked', '<b>Payment failed</b>', 'GET /orders/9'], false)
        ->assertSee('/astrolab/logs/nginx/7-13', false)->getContent();
    expect(substr_count($page, 'aria-current="true"'))->toBe(1);
});

it('has the pages in the menu, with each log under Logs, and the filters above the list', function () {
    withNginx();
    logEngine();
    $menu = static fn (string $url): string => (string) strstr((string) strstr((string) test()->get($url)->assertOk()->getContent(), '<nav id="pages"'), '</nav>', true);

    // On every page, without a log marked where none is open.
    expect($menu('/astrolab/health'))->toContain('Overview', 'Reports', '/astrolab/logs/app_log"', '/astrolab/logs/nginx"')
        ->and(substr_count($menu('/astrolab/health'), 'aria-current="page"'))->toBe(1);
    // The one that is open is marked, not Logs as well, and the next one keeps the time.
    foreach (['/astrolab/logs/nginx?range=30d', '/astrolab/logs/nginx/7-12'] as $url) {
        expect($menu($url))->toMatch('~logs/nginx[^>]*aria-current="page"~')
            ->and(substr_count($menu($url), 'aria-current="page"'))->toBe(1);
    }
    expect($menu('/astrolab/logs/nginx?range=30d'))->toContain('/astrolab/logs/app_log?range=30d')
        ->and($menu('/astrolab/logs/nginx?range=x"y'))->toContain('/astrolab/logs/app_log"')
        ->and($menu('/astrolab/logs'))->toMatch('~logs/app_log[^>]*aria-current="page"~')
        // No filters in the menu.
        ->and($menu('/astrolab/logs'))->not->toContain('level[]')->not->toContain('Last 24 hours');
    $this->get('/astrolab/logs')->assertSeeInOrder(['Last 24 hours', 'name="q"', 'name="level[]"', 'class="entries"'], false);

    // One log needs no list of logs.
    config(['astrolab.sources.nginx' => null]);
    app()->forgetInstance(Settings::class);
    expect($menu('/astrolab/logs'))->not->toContain('class="under"')->toMatch('~/astrolab/logs"[^>]*aria-current="page"~');
});

it('offers the days of a week, with the errors of each', function () {
    logEngine([], '2026-12-03T00:00:00Z'); // the window of the answer is 1 to 4 December
    $this->get('/astrolab/logs')->assertOk()->assertSeeInOrder(['<b>Thu</b> <span>3 Dec</span><small class="bad">3 errors</small>', '<b>Fri</b> <span>4 Dec</span><small class="">0 errors</small>'], false);
    $this->get('/astrolab/logs?from=2026-12-03T00:00:00Z&to=2026-12-04T00:00:00Z')->assertOk()->assertSee('title="3 entries"  aria-current="true"', false);
    $this->get('/astrolab/logs?range=30d')->assertOk()->assertDontSee('class="days"', false)->assertSee('data-chart', false);
});

it('answers 404 for an entry that is gone, an id the engine refuses, and an unknown source', function () {
    logEngine(['entries' => []]);
    $this->get('/astrolab/logs/app_log/81-1')->assertNotFound()->assertSee('no longer in the log');

    logEngine(static fn (): array => throw ErrorMapper::fromCode('spec_invalid', 'bad id'));
    $this->get('/astrolab/logs/app_log/nonsense')->assertNotFound()->assertSee('no longer in the log');

    $this->get('/astrolab/logs/nowhere/81-1')->assertNotFound()->assertDontSee('no longer in the log');
    $this->get('/astrolab/logs/events/81-1')->assertNotFound();
});

// ---- hostile text -----------------------------------------------------------------------------

it('never lets text from a log become HTML', function () {
    $evil = '"><script>alert(1)</script>';
    $hostile = logEntry([
        'id' => $evil, 'level' => $evil, 'channel' => $evil, 'message' => $evil,
        'context' => [$evil => $evil, 'url' => 'javascript:alert(1)'],
        'exception' => ['class' => $evil, 'message' => $evil, 'file' => $evil, 'line' => 1],
        'trace' => [$evil, '/vendor/'.$evil, '/vendor/'.$evil],
    ]);
    logEngine(['entries' => [$hostile], 'groups' => [$hostile + ['count' => 2, 'first' => $evil, 'last' => $evil]], 'next' => $evil, 'reached' => $evil]);

    foreach (['/astrolab/logs?q='.urlencode($evil).'&level[]=error', '/astrolab/logs?view=groups', '/astrolab/logs/app_log/x'] as $url) {
        $page = $this->get($url)->assertOk()->assertSee('&lt;script&gt;', false);
        expect($page->getContent())->not->toContain('<script>alert')->not->toContain('href="javascript:');
    }

    withNginx();
    logEngine(['parser' => 'nginx', 'entries' => [nginxEntry(['method' => $evil, 'path' => $evil, 'ip' => $evil, 'target' => $evil, 'referer' => 'javascript:alert(1)', 'user_agent' => $evil])]]);
    foreach (['/astrolab/logs/nginx?path='.urlencode($evil), '/astrolab/logs/nginx/x'] as $url) {
        expect($this->get($url)->assertOk()->getContent())->not->toContain('<script>alert')->not->toContain('href="javascript:');
    }
});

// ---- an older engine, the gate and the switch --------------------------------------------------

it('says that it needs a newer engine, and still draws the chart', function (string $code) {
    logEngine(static fn (): array => throw ErrorMapper::fromCode($code, 'no'));

    $this->get('/astrolab/logs')->assertOk()->assertSee('This needs a newer engine')->assertSee('Entries by level')->assertSee('data-chart', false);
    $this->get('/astrolab/logs/app_log/1-1')->assertOk()->assertSee('This needs a newer engine');
})->with(['unknown_op', 'usage_error']);

it('keeps the log pages behind the dashboard’s gate', function () {
    app()->instance('env', 'production');
    $transport = logEngine();

    $this->get('/astrolab/logs')->assertForbidden();
    $this->get('/astrolab/logs/app_log/1-1')->assertForbidden();
    expect($transport->queries)->toBe([]);
});

it('removes the log pages and their link, and nothing else, when switched off', function (mixed $written, bool $on) {
    config(['astrolab.dashboard.logs' => $written]);
    Route::setRoutes(new RouteCollection);
    app()->forgetInstance(Settings::class);
    (new DashboardServiceProvider(app()))->boot();
    Route::getRoutes()->refreshNameLookups();
    logEngine();

    $page = $this->get('/astrolab/health')->assertOk();
    $on ? $page->assertSee('/astrolab/logs', false) : $page->assertDontSee('/astrolab/logs', false);
    $this->get('/astrolab/logs')->assertStatus($on ? 200 : 404);
    $this->get('/astrolab/logs/app_log/81-4096')->assertStatus($on ? 200 : 404);
})->with([['false', false], [false, false], ['off', false], [true, true]]);

it('has the log pages on with a config published before the switch existed', function () {
    $dashboard = config('astrolab.dashboard');
    unset($dashboard['logs']);

    expect((new Settings(['dashboard' => $dashboard]))->logsEnabled())->toBeTrue()
        ->and(config('astrolab.dashboard.logs'))->toBeTrue();
});
