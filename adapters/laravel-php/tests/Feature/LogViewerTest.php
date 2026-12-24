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

function nginxError(array $with = []): array
{
    return $with + ['id' => '9-1', 'ts' => '2026-12-24T09:00:04Z', 'level' => 'error', 'channel' => 'nginx', 'message' => 'connect() failed (111: Connection refused) while connecting to upstream', 'truncated' => true, 'method' => 'GET', 'path' => '/orders/9', 'ip' => '203.0.113.9'];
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
                : ScriptedTransport::result(['events' => 'i64'], []);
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
    config(['astrolab.sources.nginx_error' => ['kind' => 'logs', 'parser' => 'nginx_error', 'base_dir' => sys_get_temp_dir(), 'glob' => 'error.log*']]);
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

    Astrolab::entries('app_log')->offset(100)->counting(9)->get();
    expect(array_pop($spy->sent)['payload'])->toEqual(['source' => 'app_log', 'offset' => 100, 'count' => 9]);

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

    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-23T12:00:00Z', 'levels' => ['error', 'warning'], 'search' => 'card', 'limit' => 50, 'count' => 5000]);
});

it('leaves nginx’s access log out: it lists requests, not problems', function (string $parser) {
    config(['astrolab.sources.nginx' => ['kind' => 'logs', 'parser' => $parser, 'base_dir' => sys_get_temp_dir(), 'glob' => 'access.log*']]);
    app()->forgetInstance(Settings::class);
    $transport = logEngine();

    foreach (['/astrolab', '/astrolab/logs', '/astrolab/logs/app_log/81-4096', '/astrolab/health'] as $url) {
        $this->get($url)->assertOk()->assertDontSee('/astrolab/logs/nginx', false);
    }
    $this->get('/astrolab/logs/nginx')->assertNotFound();
    $this->get('/astrolab/logs/nginx/7-12')->assertNotFound();
    expect(array_unique(array_column(asked($transport), 'source')))->toBe(['app_log']);
})->with(['nginx_combined', 'nginx_combined_request_time']);

it('ignores what is not a value', function (string $query) {
    $transport = logEngine();

    $this->get('/astrolab/logs/app_log?'.$query)->assertOk();
    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'limit' => 50, 'count' => 5000]);
})->with([
    'range=1y', 'range[]=24h', 'level=%3Cb%3E', 'level[]=a%20b', 'level[][]=x', 'q[]=x', 'q=', 'q=%ff', 'cursor[]=x',
    'from=2026-12-01T00:00:00Z', 'from=yesterday&to=2026-12-02T00:00:00Z', 'from=2026-12-02T00:00:00Z&to=2026-12-01T00:00:00Z',
    'status=5xx&slow=1&path=/x', 'at=-5', 'view=pie', 'q='.str_repeat('a', 201),
]);

it('takes a column of the chart as the time, and offers each column as one', function () {
    $transport = logEngine();

    $response = $this->get('/astrolab/logs?from=2026-12-22T00:00:00Z&to=2026-12-23T00:00:00Z&q=x')->assertOk();

    expect(asked($transport)[0])->toEqual(['source' => 'app_log', 'from' => '2026-12-22T00:00:00Z', 'to' => '2026-12-23T00:00:00Z', 'search' => 'x', 'limit' => 50, 'count' => 5000]);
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

/** The buttons of the pages: number => address, '…' for a gap, and the addresses of the arrows. */
function pageButtons(string $html): array
{
    if (preg_match('~<nav class="pages".*?</nav>~s', $html, $nav) !== 1) {
        return [];
    }
    preg_match_all('~<li(?: class="gap"[^>]*>(…)|[^>]*><a href="([^"]+)"[^>]*aria-label="([^"]+)"(\s+aria-current="page")?)~', $nav[0], $found, PREG_SET_ORDER);

    return array_map(static fn (array $one): array => $one[1] !== '' ? ['…', ''] : [str_replace('Page ', '', $one[3]).(isset($one[4]) ? '*' : ''), html_entity_decode($one[2])], $found);
}

function pageNames(string $html): string
{
    return implode(' ', array_column(pageButtons($html), 0));
}

it('goes to a page by its number, with the same filters and the same start', function () {
    $transport = logEngine(['entries' => array_fill(0, 50, logEntry()), 'next' => 'n/1+2', 'remaining' => 2962, 'remaining_exact' => true]);

    $page = (string) $this->get('/astrolab/logs?level[]=error&q=a%26b')->assertOk()->assertSee('1 to 50 of 3,012')->getContent();
    expect(pageNames($page))->toBe('1* 2 3 … 61 Next page');
    $url = array_column(pageButtons($page), 1, 0);

    $this->travel(2)->hours();
    $this->get($url['2'])->assertOk();
    $this->get($url['Next page'])->assertOk();
    $third = (string) $this->get($url['3'])->assertOk()->assertSee('101 to 150 of 3,112')->getContent();
    // From another page the same place counts, not the answer's own.
    $this->get(array_column(pageButtons($third), 1, 0)['5'])->assertOk();
    $this->get(array_column(pageButtons($third), 1, 0)['Previous page'])->assertOk();
    $this->get(array_column(pageButtons($third), 1, 0)['1'])->assertOk();

    $asked = asked($transport);
    expect($asked[0])->toMatchArray(['limit' => 50, 'count' => 5000, 'from' => '2026-12-17T12:00:00Z'])->not->toHaveKeys(['cursor', 'offset'])
        ->and($asked[1])->toEqual($asked[0] + ['cursor' => 'n/1+2'])
        ->and($asked[2])->toEqual($asked[1])
        ->and($asked[3])->toEqual($asked[0] + ['cursor' => 'n/1+2', 'offset' => 50])
        ->and($asked[4])->toEqual($asked[0] + ['cursor' => 'n/1+2', 'offset' => 150])
        ->and($asked[5])->toEqual($asked[1])
        // The first page is the newest again.
        ->and($asked[6])->not->toHaveKeys(['cursor', 'offset'])->toMatchArray(['from' => '2026-12-17T14:00:00Z']);
});

it('shows the first page, those around this one and the last', function (int $page, int $remaining, bool $exact, string $buttons) {
    logEngine(['entries' => array_fill(0, 50, logEntry()), 'next' => $remaining > 0 ? 'n' : null, 'remaining' => $remaining, 'remaining_exact' => $exact]);

    expect(pageNames((string) $this->get('/astrolab/logs'.($page > 1 ? "?cursor=c&page=$page" : ''))->assertOk()->getContent()))->toBe($buttons);
})->with([
    'one page' => [1, 0, true, ''],
    'two pages' => [1, 1, true, '1* 2 Next page'],
    'exactly two' => [1, 50, true, '1* 2 Next page'],
    'one more' => [1, 51, true, '1* 2 3 Next page'],
    'in the middle' => [6, 250, true, 'Previous page 1 … 4 5 6* 7 8 … 11 Next page'],
    'near the start' => [4, 50, true, 'Previous page 1 2 3 4* 5 Next page'],
    'the last' => [6, 0, true, 'Previous page 1 … 4 5 6*'],
    'more than was counted' => [1, 5000, false, '1* 2 3 … 101 … Next page'],
]);

it('leaves only numbers beside a gap out on a phone', function (int $page, array $far) {
    logEngine(['entries' => array_fill(0, 50, logEntry()), 'next' => 'n', 'remaining' => 500, 'remaining_exact' => true]);

    preg_match_all('~<li class="far"><a [^>]*aria-label="Page (\d+)"~', (string) $this->get("/astrolab/logs?cursor=c&page=$page")->getContent(), $found);
    expect(array_map('intval', $found[1]))->toBe($far);
})->with([[4, [6]], [8, [6, 10]], [2, [4]]]);

it('says that there are more than were counted', function () {
    logEngine(['entries' => array_fill(0, 50, logEntry()), 'next' => 'n', 'remaining' => 5000, 'remaining_exact' => false]);

    $this->get('/astrolab/logs')->assertSee('1 to 50 of more than 5,050');
});

it('has pages for what repeats', function () {
    $group = ['id' => '81-9', 'level' => 'warning', 'channel' => 'local', 'message' => 'Queue is slow', 'count' => 2, 'first' => '2026-12-20T01:00:00Z', 'last' => '2026-12-24T09:00:00Z'];
    $transport = logEngine(['entries' => [], 'groups' => array_fill(0, 50, $group), 'remaining' => 60, 'remaining_exact' => true]);

    $page = (string) $this->get('/astrolab/logs?view=groups')->assertOk()->assertSee('1 to 50 of 110')->getContent();
    expect(pageNames($page))->toBe('1* 2 3 Next page');
    $this->get(array_column(pageButtons($page), 1, 0)['3'])->assertOk();
    expect(asked($transport)[1])->toMatchArray(['mode' => 'groups', 'offset' => 100])->not->toHaveKey('cursor');
});

it('leaves a page number out that makes no sense', function (string $query, array $expected) {
    $transport = logEngine();

    $this->get('/astrolab/logs?'.$query)->assertOk();
    expect(array_intersect_key(asked($transport)[0], ['cursor' => 1, 'offset' => 1]))->toBe($expected);
})->with([
    // Only the first page's answer says where the second begins.
    ['page=7', []],
    ['page=-1&cursor=c', ['cursor' => 'c']],
    ['page=x&cursor=c', ['cursor' => 'c']],
    ['page[]=3&cursor=c', ['cursor' => 'c']],
    ['page=1&cursor=c', ['cursor' => 'c']],
    ['page=999999&cursor=c', ['cursor' => 'c', 'offset' => 100_000]],
    ['page=5&start=4&cursor=c', ['cursor' => 'c', 'offset' => 50]],
    ['view=groups&page=2&cursor=c', ['offset' => 50]],
]);

it('says so on a page that is past the end', function () {
    logEngine(['entries' => [], 'remaining' => 0, 'remaining_exact' => true]);

    $this->get('/astrolab/logs?cursor=c&page=9')->assertOk()->assertSee('Nothing on this page')->assertSee('Go to the first page')->assertDontSee('No entries');
});

it('goes on from where the engine stopped, without numbers it does not know', function () {
    $transport = logEngine(['complete' => false, 'next' => 'n2', 'remaining' => 0, 'remaining_exact' => false, 'reached' => '2026-12-20T08:00:00Z']);

    $page = (string) $this->get('/astrolab/logs?q=x')->assertOk()->assertSee('Payment failed')->assertSee('Looked back to 20 Dec, 08:00:00 only')->getContent();
    preg_match('~href="([^"]+)">Keep looking~', $page, $found);
    logEngine(['entries' => array_fill(0, 50, logEntry()), 'next' => 'n3', 'remaining' => 50, 'remaining_exact' => true]);
    $second = (string) $this->get(html_entity_decode($found[1]))->assertOk()->assertDontSee('51 to 100')->getContent();
    expect($found[1])->toContain('cursor=n2')->and(pageNames($second))->toBe('Previous page 1 2* 3 Next page');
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

    $this->get('/astrolab/logs?q=x')->assertOk()->assertSee('No entries match these filters')->assertSee('1,234 lines belong to no entry')->assertDontSee('class="pages"', false);
    $this->get('/astrolab/logs')->assertSee('No entries in this time range');
});

it('shows what repeats, one click away', function () {
    $transport = logEngine(['entries' => [], 'groups' => [['id' => '81-9', 'level' => 'warning', 'channel' => 'local', 'message' => 'Queue is slow', 'count' => 1200, 'first' => '2026-12-20T01:00:00Z', 'last' => '2026-12-24T09:00:00Z']]]);

    $this->get('/astrolab/logs')->assertSee('view=groups', false);
    $this->get('/astrolab/logs?view=groups&level[]=warning')->assertOk()->assertSee('Queue is slow')->assertSee('1,200 times')->assertSee('first 20 Dec, 01:00:00')->assertSee('/astrolab/logs/app_log/81-9?', false);

    expect(asked($transport)[1])->toEqual(['source' => 'app_log', 'from' => '2026-12-17T12:00:00Z', 'levels' => ['warning'], 'limit' => 50, 'count' => 5000, 'mode' => 'groups']);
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

it('lists nginx’s errors calmly, and says what one means and which request it was', function () {
    withNginx();
    logEngine(['parser' => 'nginx_error', 'entries' => [nginxError(['upstream' => 'fastcgi://127.0.0.1:9000', 'target' => '/orders/9?page=2', 'endpoint' => '(other)', 'referer' => '-'])]]);

    $this->get('/astrolab/logs/nginx_error')->assertOk()->assertSee('<h1>Nginx errors</h1>', false)->assertSee('name="level[]"', false)
        ->assertSee('GET /orders/9 · 203.0.113.9')->assertSee('class="entries calm"', false);
    $this->get('/astrolab/logs')->assertOk()->assertSee('class="entries"', false);
    $this->get('/astrolab/logs/nginx_error/9-1')->assertOk()
        ->assertSeeInOrder(['connect() failed', 'PHP was probably stopped', 'Request', '/orders/9?page=2', 'Sent on to', 'fastcgi://127.0.0.1:9000', '203.0.113.9'])
        ->assertDontSee('Endpoint')->assertDontSee('Referrer');
});

it('explains only what it knows, and only in nginx’s own log', function (string $message, ?string $meaning) {
    withNginx();
    logEngine(['entries' => [nginxError(['message' => $message])]]);

    $page = $this->get('/astrolab/logs/nginx_error/9-1')->assertOk();
    $meaning === null ? $page->assertDontSee('class="meaning"', false) : $page->assertSee($meaning);
    $this->get('/astrolab/logs/app_log/9-1')->assertOk()->assertDontSee('class="meaning"', false);
})->with([
    ['upstream prematurely closed connection while reading response header from upstream', 'PHP stopped before it had answered'],
    ['upstream timed out (110: Connection timed out) while reading response header from upstream', 'longer to answer than nginx waits'],
    ['client timed out (110: Connection timed out) while waiting for request', null],
    ['client intended to send too large body: 9000000 bytes', 'client_max_body_size'],
    // As nginx 1.24 wrote them on a server.
    ['connect() to unix:/run/php/shop.sock failed (2: No such file or directory) while connecting to upstream', 'PHP was stopped or restarting'],
    ['connect() to unix:/run/php/shop.sock failed (13: Permission denied) while connecting to upstream', 'listen.owner'],
    ['recv() failed (104: Connection reset by peer) while reading response header from upstream', 'PHP stopped before it had answered'],
    ['open() "/srv/shop/public/a.png" failed (2: No such file or directory)', null],
    ['something new', null],
]);

it('shows what the other logs say when one cannot be read, and names that one', function () {
    withNginx();
    $refuse = static fn () => throw new \Astrolab\Exceptions\IoError('x', 'io_error');
    $group = ['id' => '5-1', 'level' => 'ERROR', 'channel' => 'local', 'message' => 'Not charged', 'count' => 3, 'first' => '2026-12-20T01:00:00Z', 'last' => '2026-12-24T10:00:00Z'];
    $script = static fn (array $groups): Closure => static fn (array $payload): array => match (true) {
        $payload['source'] === 'nginx_error' => $refuse(),
        ($payload['mode'] ?? '') === 'groups' => logAnswer(['groups' => $groups]),
        ($payload['from'] ?? '') === '2026-12-24T08:50:05Z' => logAnswer(['entries' => [logEntry(), logEntry(['id' => '81-1', 'message' => 'Order made', 'ts' => '2026-12-24T09:00:01Z'])]]),
        ($payload['mode'] ?? '') === 'entry' => logAnswer(),
        default => logAnswer(['entries' => []]),
    };

    logEngine($script([$group]));
    $this->get('/astrolab')->assertOk()->assertSeeInOrder(['1 problem needs your attention', 'Could not be read', 'Nginx errors', 'Not charged']);
    $this->get('/astrolab/logs/app_log/81-4096')->assertOk()->assertSeeInOrder(['What led up to it', 'Order made', 'Could not be read: Nginx errors.']);
    // Not a clean bill of health while one is missing.
    logEngine($script([]));
    $this->get('/astrolab')->assertOk()->assertSee('No problems in the logs that could be read, last 7 days');

    logEngine($refuse);
    $this->get('/astrolab')->assertOk()->assertSee('The engine cannot read this data')->assertDontSee('No problems');
});

it('names its own logs plainly, says which files they are, and lists them in the menu', function () {
    withNginx();
    logEngine();

    $this->get('/astrolab/logs')->assertOk()->assertSeeInOrder(['Laravel log', 'Nginx errors'])->assertSee('<h1>Laravel log</h1>', false)->assertSee('/laravel*.log*</code>', false);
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
            $payload['source'] === 'nginx_error' => logAnswer(['parser' => 'nginx_error', 'entries' => $later ? [nginxError(['id' => '7-13', 'message' => 'PHP went away', 'ts' => '2026-12-24T09:00:07Z'])] : [nginxError(['message' => 'PHP was slow', 'ts' => '2026-12-24T08:59:00Z'])]]),
            // Newest first, as the engine answers; two of them in one second.
            default => logAnswer(['entries' => $later ? [] : [logEntry(), logEntry(['id' => '81-2', 'message' => 'Card checked', 'ts' => '2026-12-24T09:00:05Z']), logEntry(['id' => '81-1', 'message' => 'Order made', 'ts' => '2026-12-24T09:00:01Z'])]]),
        };
    });

    $page = (string) $this->get('/astrolab/logs/app_log/81-4096')->assertOk()
        ->assertSeeInOrder(['What led up to it', 'PHP was slow', 'Order made', 'Card checked', '<b>Payment failed</b>', 'PHP went away'], false)
        ->assertSee('/astrolab/logs/nginx_error/7-13', false)->getContent();
    expect(substr_count($page, 'aria-current="true"'))->toBe(1);
});

it('has the pages in the menu, with each log under Logs, and the filters above the list', function () {
    withNginx();
    logEngine();
    $menu = static fn (string $url): string => (string) strstr((string) strstr((string) test()->get($url)->assertOk()->getContent(), '<nav id="pages"'), '</nav>', true);

    // On every page, without a log marked where none is open.
    expect($menu('/astrolab/reports'))->toContain('Overview', 'Reports', '/astrolab/logs/app_log"', '/astrolab/logs/nginx_error"')
        ->and(substr_count($menu('/astrolab/reports'), 'aria-current="page"'))->toBe(1);
    // The one that is open is marked, not Logs as well, and the next one keeps the time.
    foreach (['/astrolab/logs/nginx_error?range=30d', '/astrolab/logs/nginx_error/7-12'] as $url) {
        expect($menu($url))->toMatch('~logs/nginx_error[^>]*aria-current="page"~')
            ->and(substr_count($menu($url), 'aria-current="page"'))->toBe(1);
    }
    expect($menu('/astrolab/logs/nginx_error?range=30d'))->toContain('/astrolab/logs/app_log?range=30d')
        ->and($menu('/astrolab/logs/nginx_error?range=x"y'))->toContain('/astrolab/logs/app_log"')
        ->and($menu('/astrolab/logs'))->toMatch('~logs/app_log[^>]*aria-current="page"~')
        // No filters in the menu.
        ->and($menu('/astrolab/logs'))->not->toContain('level[]')->not->toContain('Last 24 hours');
    $this->get('/astrolab/logs')->assertSeeInOrder(['Last 24 hours', 'name="q"', 'name="level[]"', 'class="entries"'], false);

    // One log needs no list of logs.
    config(['astrolab.sources.nginx_error' => null]);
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
    logEngine(['parser' => 'nginx_error', 'entries' => [nginxError(['message' => $evil, 'method' => $evil, 'path' => $evil, 'ip' => $evil, 'target' => $evil, 'referer' => 'javascript:alert(1)', 'upstream' => $evil])]]);
    foreach (['/astrolab/logs/nginx_error?q='.urlencode($evil), '/astrolab/logs/nginx_error/x'] as $url) {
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

it('keeps the search, the days and the views in place, apart from the entries that move', function () {
    $html = (string) $this->get('/astrolab/logs/app_log')->assertOk()->getContent();
    $stay = strpos($html, 'data-stay');
    $entries = strpos($html, 'class="stream" data-live-part');

    expect($stay)->toBeInt()->and($entries)->toBeInt()
        // Both parts take over new numbers; the script pairs them by their order.
        ->and(substr_count($html, 'data-live-part'))->toBe(2);
    foreach (['name="q"', 'name="level[]"', 'class="tabs"'] as $part) {
        expect(strpos($html, $part))->toBeGreaterThan($stay)->toBeLessThan($entries);
    }
});
