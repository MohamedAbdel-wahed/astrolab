<?php

declare(strict_types=1);

use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\Protocol;
use Astrolab\Client\SocketTransport;
use Astrolab\Exceptions\EngineError;
use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\LimitExceeded;
use Astrolab\Exceptions\PathRefused;
use Astrolab\Exceptions\QueryTimeout;
use Astrolab\Exceptions\RequestTooLarge;
use Astrolab\Exceptions\ResultTooLarge;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Tests\Support\ArrayLogger;
use Astrolab\Tests\Support\Engine;

function sampleSpec(): array
{
    return Query::make()->events('order_paid')->sum('amount')->groupBy('city')
        ->between('2026-11-04T00:00:00Z', '2026-12-04T00:00:00Z')->daily()->toSpec();
}

afterEach(function () {
    putenv('FAKE_ENGINE_LOG');
    putenv('FAKE_ENGINE_ERROR');
    putenv('FAKE_ENGINE_SLEEP');
    putenv('FAKE_ENGINE_VERSION');
    foreach (['CRASH', 'ERROR_PADDING', 'STDERR_NOISE', 'STDERR_BEFORE', 'STDERR_AFTER'] as $var) {
        putenv('FAKE_ENGINE_'.$var);
    }
});

// ---- framing ----------------------------------------------------------------------------------

it('frames a request as u32 big-endian length then JSON', function () {
    $body = Protocol::encodeRequest('query', sampleSpec(), 'id-1');
    $frame = Protocol::frame($body);

    expect(unpack('N', substr($frame, 0, 4))[1])->toBe(strlen($body))
        ->and(substr($frame, 4))->toBe($body);

    $decoded = json_decode($body, true);
    expect($decoded)->toMatchArray(['protocol_version' => 1, 'id' => 'id-1', 'op' => 'query'])
        ->and($decoded['payload']['spec_version'])->toBe('1.0');
});

it('refuses a request frame over 256 KiB before touching any socket', function () {
    $huge = ['events' => [['event' => 'x', 'properties' => ['blob' => str_repeat('a', 300_000)]]]];

    // The socket does not exist: if this tried to connect we would see EngineUnavailable instead.
    $transport = new SocketTransport('/nonexistent/astrolab.sock');

    expect(fn () => $transport->send('ingest', $huge))->toThrow(RequestTooLarge::class);
    expect(Protocol::MAX_REQUEST_BYTES)->toBe(262_144);
});

it('accepts a request frame exactly at the cap and refuses one byte over', function () {
    $overhead = strlen(Protocol::encodeRequest('ingest', ['x' => ''], 'id'));
    $atCap = ['x' => str_repeat('a', Protocol::MAX_REQUEST_BYTES - $overhead)];

    expect(strlen(Protocol::encodeRequest('ingest', $atCap, 'id')))->toBe(Protocol::MAX_REQUEST_BYTES);

    $atCap['x'] .= 'a';
    expect(fn () => Protocol::encodeRequest('ingest', $atCap, 'id'))->toThrow(RequestTooLarge::class);
});

// ---- socket -----------------------------------------------------------------------------------

it('round-trips a query over a real Unix socket and decodes money exactly', function () {
    $socket = Engine::dir().'/a.sock';
    [$daemon, $log] = Engine::startDaemon($socket);

    try {
        $response = (new SocketTransport($socket))->send('query', sampleSpec());
        $result = Result::fromArray($response->result);

        expect($response->transport)->toBe('socket')
            ->and($result->rows[0]['amount_sum'])->toBe(9_007_199_254_740_993)
            ->and($result->meta->cacheHit)->toBeTrue();

        $seen = Engine::readLog($log);
        expect($seen)->toHaveCount(1)
            ->and($seen[0]['declared'])->toBe($seen[0]['actual'])
            ->and($seen[0]['request']['op'])->toBe('query')
            ->and($seen[0]['request']['protocol_version'])->toBe(1)
            ->and($seen[0]['request']['payload'])->toEqual(sampleSpec());
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('maps a daemon error envelope by code', function () {
    $socket = Engine::dir().'/a.sock';
    [$daemon] = Engine::startDaemon($socket, 'error');

    try {
        (new SocketTransport($socket))->send('query', sampleSpec());
        $this->fail('expected LimitExceeded');
    } catch (LimitExceeded $e) {
        expect($e->limit())->toBe('max_group_cardinality')->and($e->value())->toBe(100000);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('refuses to read a response larger than max_response_bytes', function () {
    $socket = Engine::dir().'/a.sock';
    [$daemon] = Engine::startDaemon($socket, 'huge');

    try {
        expect(fn () => (new SocketTransport($socket, maxResponseBytes: 1_000_000))->send('query', sampleSpec()))
            ->toThrow(ResultTooLarge::class);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('reports a missing socket as EngineUnavailable', function () {
    expect(fn () => (new SocketTransport(Engine::dir().'/none.sock'))->send('ping', []))
        ->toThrow(EngineUnavailable::class);
});

// ---- CLI --------------------------------------------------------------------------------------

it('sends the spec on STDIN and never on argv', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    $spec = sampleSpec();
    $response = (new CliTransport($binary))->send('query', $spec);

    [$call] = Engine::readLog($dir.'/log');
    expect($call['argv'])->toBe(['query', '--format', 'json'])
        ->and(json_decode($call['stdin'], true))->toEqual($spec)
        ->and(implode(' ', $call['argv']))->not->toContain('order_paid')
        ->and($response->transport)->toBe('cli')
        ->and(Result::fromArray($response->result)->rows[0]['amount_sum'])->toBe(9_007_199_254_740_993);
});

it('names the configuration file explicitly, so the engine never picks one by working directory', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');
    $config = $dir.'/astrolab.toml';
    file_put_contents($config, "[limits]\ntimeout_ms = 5000\n");

    (new CliTransport($binary, configPath: $config))->send('query', sampleSpec());
    (new CliTransport($binary, configPath: $config))->send('ingest', ['events' => []]);

    $calls = Engine::readLog($dir.'/log');
    // The flag follows the subcommand, which the engine's parser requires.
    expect($calls[0]['argv'])->toBe(['query', '--config', $config, '--format', 'json'])
        ->and($calls[1]['argv'])->toBe(['ingest', '--config', $config]);
});

it('omits --config when the file is not there, instead of making every call fail', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    // An explicit path the engine cannot read is a hard error there; an application that has not
    // run astrolab:install yet must still work, and doctor is what reports the gap.
    (new CliTransport($binary, configPath: $dir.'/missing.toml'))->send('query', sampleSpec());

    expect(Engine::readLog($dir.'/log')[0]['argv'])->toBe(['query', '--format', 'json']);
});

it('uses an argument array: a hostile binary path is never interpreted by a shell', function () {
    // Relative marker, so the hostile directory name contains no '/' (it must stay ONE path
    // component). If a shell ever parsed the command, `touch` would create it in the cwd.
    $marker = 'astrolab-PWNED-'.getmypid();
    if (file_exists(getcwd().'/'.$marker)) {
        unlink(getcwd().'/'.$marker);
    }

    $dir = Engine::dir(' x; touch '.$marker.' $(touch '.$marker.') `touch '.$marker.'` & touch '.$marker.' | touch '.$marker);
    $binary = Engine::installCli($dir);

    $response = (new CliTransport($binary))->send('query', sampleSpec());

    expect($response->result)->toHaveKey('rows')
        ->and(file_exists(getcwd().'/'.$marker))->toBeFalse();
});

it('keeps hostile characters in a spec inert: they travel on stdin as data', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');
    $spec = Query::make()->count()->where('city', "'; touch /tmp/pwned; $(id) `id`")->lastDays(1)->toSpec();

    (new CliTransport($binary))->send('query', $spec);

    [$call] = Engine::readLog($dir.'/log');
    expect(json_decode($call['stdin'], true))->toEqual($spec)
        ->and(implode(' ', $call['argv']))->not->toContain('touch');
});

it('sends an ingest batch as NDJSON on stdin, one process per flush', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    $events = [
        ['event' => 'a', 'ts' => '2026-12-04T00:00:00Z', 'properties' => ['n' => 1]],
        ['event' => 'b', 'ts' => '2026-12-04T00:00:01Z', 'properties' => ['n' => 2]],
    ];
    (new CliTransport($binary))->send('ingest', ['events' => $events]);

    $calls = Engine::readLog($dir.'/log');
    expect($calls)->toHaveCount(1)
        ->and($calls[0]['argv'])->toBe(['ingest'])
        ->and(array_map(fn (string $l) => json_decode($l, true), array_filter(explode("\n", $calls[0]['stdin']))))->toEqual($events);
});

it('does not deadlock on a large stdin and a large stdout', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    $events = array_fill(0, 200, ['event' => 'x', 'properties' => ['pad' => str_repeat('p', 1_000)]]);

    $response = (new CliTransport($binary, timeoutMs: 10_000))->send('ingest', ['events' => $events]);

    expect($response->result['accepted'])->toBe(200);
});

it('maps an engine error printed with a non-zero exit by code', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_ERROR=path_refused');

    try {
        (new CliTransport($binary))->send('query', sampleSpec());
        $this->fail('expected PathRefused');
    } catch (PathRefused $e) {
        expect($e->source())->toBe('nginx')->and($e->reason())->toBe('symlink');
    }
});

it('finds the error envelope among log lines on stderr', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_ERROR=path_refused');
    putenv("FAKE_ENGINE_STDERR_BEFORE=warn: opening /srv/secret/app\n{\"level\":\"warn\"}\n");
    putenv("FAKE_ENGINE_STDERR_AFTER={\"level\":\"info\"}\ninfo: done with /srv/secret/app\n");
    // Far more than any tail the transport keeps: the envelope is still at the end.
    putenv('FAKE_ENGINE_STDERR_NOISE=1000000');

    try {
        (new CliTransport($binary))->send('query', sampleSpec());
        $this->fail('expected PathRefused');
    } catch (PathRefused $e) {
        expect($e->getMessage())->toBe('engine said no');
    }
});

it('maps a usage failure (exit 2) by code', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_ERROR=usage_error');

    try {
        (new CliTransport($binary))->send('query', sampleSpec());
        $this->fail('expected EngineError');
    } catch (EngineError $e) {
        expect($e->errorCode())->toBe('usage_error');
    }
});

it('never puts stderr text that is not an envelope into an exception message', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_CRASH=thread panicked at /srv/secret/app: {"error":"/srv/secret/app"}');

    try {
        (new CliTransport($binary))->send('query', sampleSpec());
        $this->fail('expected EngineUnavailable');
    } catch (EngineUnavailable $e) {
        expect($e->getMessage())->toBe('The Astrolab engine exited with status 1.');
    }
});

it('bounds how much of stderr it keeps: an envelope larger than the bound is not read', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_ERROR=path_refused');
    putenv('FAKE_ENGINE_ERROR_PADDING=100000');

    expect(fn () => (new CliTransport($binary))->send('query', sampleSpec()))->toThrow(EngineUnavailable::class);
});

it('reports a real engine error in auto mode as itself, not as unavailability', function () {
    $dir = Engine::dir();
    putenv('FAKE_ENGINE_ERROR=path_refused');

    $auto = new AutoTransport(new SocketTransport($dir.'/none.sock'), new CliTransport(Engine::installCli($dir)));

    expect(fn () => $auto->send('query', sampleSpec()))->toThrow(PathRefused::class);
});

it('reports a missing or non-executable binary as EngineUnavailable', function () {
    expect(fn () => (new CliTransport('/nonexistent/astrolab'))->send('query', sampleSpec()))
        ->toThrow(EngineUnavailable::class);

    $dir = Engine::dir();
    file_put_contents($dir.'/astrolab', '#!/bin/true');
    chmod($dir.'/astrolab', 0644);
    expect(fn () => (new CliTransport($dir.'/astrolab'))->send('query', sampleSpec()))->toThrow(EngineUnavailable::class);
});

it('kills a child that outlives the timeout', function () {
    $binary = Engine::installCli(Engine::dir());
    putenv('FAKE_ENGINE_SLEEP=5');

    $started = microtime(true);
    expect(fn () => (new CliTransport($binary, timeoutMs: 300))->send('query', sampleSpec()))->toThrow(QueryTimeout::class);
    expect(microtime(true) - $started)->toBeLessThan(2.0);
});

// ---- auto -------------------------------------------------------------------------------------

it('falls back from a dead socket to the CLI and REPORTS it', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    $logger = new ArrayLogger;

    $auto = new AutoTransport(new SocketTransport($dir.'/none.sock'), new CliTransport($binary), $logger);
    $response = $auto->send('query', sampleSpec());

    expect($response->transport)->toBe('cli')
        ->and($response->fallbackReason)->toContain('Cannot connect')
        ->and($logger->warnings())->toHaveCount(1);
});

it('prefers the socket when the daemon answers, with no fallback reason', function () {
    $dir = Engine::dir();
    $socket = $dir.'/a.sock';
    [$daemon] = Engine::startDaemon($socket);

    try {
        $auto = new AutoTransport(new SocketTransport($socket), new CliTransport(Engine::installCli($dir)));
        $response = $auto->send('query', sampleSpec());

        expect($response->transport)->toBe('socket')->and($response->fallbackReason)->toBeNull();
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('never says "silently neither": both transports down is an error naming both', function () {
    $auto = new AutoTransport(new SocketTransport('/nonexistent/a.sock'), new CliTransport('/nonexistent/astrolab'));

    try {
        $auto->send('query', sampleSpec());
        $this->fail('expected EngineUnavailable');
    } catch (EngineUnavailable $e) {
        expect($e->getMessage())->toContain('Daemon:')->toContain('CLI:');
    }
});

it('retries an idempotent query over the CLI after the daemon hangs up mid-request', function () {
    $dir = Engine::dir();
    $socket = $dir.'/a.sock';
    [$daemon] = Engine::startDaemon($socket, 'hangup');

    try {
        $auto = new AutoTransport(new SocketTransport($socket), new CliTransport(Engine::installCli($dir)));
        $response = $auto->send('query', sampleSpec());

        expect($response->transport)->toBe('cli')->and($response->fallbackReason)->not->toBeNull();
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('does NOT retry ingest over the CLI once the daemon may have applied it', function () {
    $dir = Engine::dir();
    $socket = $dir.'/a.sock';
    putenv('FAKE_ENGINE_LOG='.$dir.'/cli.log');
    [$daemon] = Engine::startDaemon($socket, 'hangup');

    try {
        $auto = new AutoTransport(new SocketTransport($socket), new CliTransport(Engine::installCli($dir)));

        try {
            $auto->send('ingest', ['events' => [['event' => 'a', 'properties' => []]]]);
            $this->fail('expected EngineUnavailable');
        } catch (EngineUnavailable $e) {
            expect($e->requestMayHaveBeenDelivered())->toBeTrue();
        }

        // the CLI was never invoked: no duplicate events
        expect(Engine::readLog($dir.'/cli.log'))->toBe([]);
    } finally {
        Engine::stopDaemon($daemon);
    }
});

it('does retry ingest over the CLI when the socket failed before anything was sent', function () {
    $dir = Engine::dir();
    $auto = new AutoTransport(new SocketTransport($dir.'/none.sock'), new CliTransport(Engine::installCli($dir)));

    $response = $auto->send('ingest', ['events' => [['event' => 'a', 'properties' => []]]]);

    expect($response->transport)->toBe('cli');
});
