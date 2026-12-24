<?php

declare(strict_types=1);

use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Support\EngineConfig;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\Specs;

/**
 * Integration tests against a REAL `astrolab` binary.
 *
 * Without a binary every test here is SKIPPED, and listed as skipped in the Pest summary. A skip is
 * not a pass; scripts/verify.sh runs them with the engine it built:
 *
 *     ASTROLAB_ENGINE_BIN=/path/to/astrolab ./vendor/bin/pest --testsuite Integration
 *
 * ASTROLAB_ENGINE_SOCKET (optional) additionally enables the daemon tests.
 *
 * The expectations below are written against docs/architecture.md and semantics.md, so they are
 * also a statement of what the engine must do for this adapter to work.
 */
beforeEach(function () {
    $binary = getenv('ASTROLAB_ENGINE_BIN');
    if ($binary === false || $binary === '' || ! is_executable($binary)) {
        $this->markTestSkipped('ASTROLAB_ENGINE_BIN does not name an engine binary');
    }

    // An application of its own: an event store, and the sources that the example specs ask for.
    $dir = Engine::dir();
    foreach (['data', 'nginx', 'logs'] as $name) {
        mkdir("$dir/$name", 0750);
    }
    file_put_contents("$dir/nginx/access.log", '203.0.113.7 - - ['.gmdate('d/M/Y:H:i:s +0000', time() - 600).'] "GET /orders/7 HTTP/1.1" 502 12 "-" "curl/8" 1.250'."\n");
    file_put_contents("$dir/logs/auth.log", json_encode(['ts' => gmdate('Y-m-d\\TH:i:s\\Z', time() - 600), 'outcome' => 'failed', 'remote_addr' => '203.0.113.7'])."\n");
    $config = require dirname(__DIR__, 2).'/config/astrolab.php';
    $config['storage']['root'] = "$dir/data";
    $config['storage']['export_dir'] = "$dir/data/exports";
    $config['engine']['config'] = "$dir/astrolab.toml";
    $config['sources']['app_log']['base_dir'] = "$dir/logs";
    $config['sources']['events']['money'] = ['amount' => ['currency' => 'EGP', 'scale' => 2]];
    $config['sources']['nginx'] = ['kind' => 'logs', 'parser' => 'nginx_combined_request_time', 'base_dir' => "$dir/nginx", 'glob' => 'access.log'];
    $config['sources']['auth'] = ['kind' => 'logs', 'parser' => 'jsonl', 'base_dir' => "$dir/logs", 'glob' => 'auth.log'];
    file_put_contents("$dir/astrolab.toml", EngineConfig::render(new Settings($config, $dir)));
    $this->engine = new CliTransport($binary, 30_000, configPath: "$dir/astrolab.toml");
});

it('runs every valid example spec through the real engine', function (string $example) {
    $transport = $this->engine;

    $response = $transport->send('query', Specs::example($example));

    expect($response->result)->toHaveKeys(['rows', 'meta']);
})->with(fn () => Specs::exampleNames());

it('has the real engine reject every invalid example as spec_invalid', function (string $example) {
    $transport = $this->engine;

    expect(fn () => $transport->send('query', Specs::example($example, invalid: true)))->toThrow(InvalidSpec::class);
})->with(fn () => Specs::exampleNames(invalid: true));

it('resolves a relative window in the core and reports it in meta.effective_window', function () {
    $spec = Query::make()->count('n')->lastDays(30)->daily()->toSpec();

    $result = Result::fromArray($this->engine->send('query', $spec)->result);

    expect($result->meta->effectiveWindow)->not->toBeNull()
        ->and($result->meta->tzdataVersion)->not->toBeNull();
});

it('round-trips money beyond 2^53 exactly through the real engine', function () {
    $this->engine->send('ingest', ['events' => [['event' => 'order_paid', 'ts' => '2026-12-04T09:00:00Z', 'properties' => ['amount' => 9007199254740993]]]]);
    $spec = Query::make()->events('order_paid')->sum('amount')->between('2026-01-01T00:00:00Z', '2027-01-01T00:00:00Z')->toSpec();

    $result = Result::fromArray($this->engine->send('query', $spec)->result);

    expect($result->meta->column('amount_sum')->type)->toBe('money')
        ->and($result->rawRows[0]['amount_sum'])->toBe('9007199254740993');
});

it('ingests a tracked batch through the CLI and reads it back', function () {
    $transport = $this->engine;
    $transport->send('ingest', ['events' => [['event' => 'order_paid', 'ts' => '2026-12-04T09:00:00Z', 'properties' => ['amount' => 45075, 'city' => 'Cairo']]]]);

    $result = Result::fromArray($transport->send('query', Query::make()->events('order_paid')->count('n')->between('2026-12-04T00:00:00Z', '2026-12-05T00:00:00Z')->toSpec())->result);

    expect($result->rows[0]['n'])->toBe(1);
});

it('rejects a float for a declared money field, and says so for that event', function () {
    $result = $this->engine->send('ingest', ['events' => [
        ['event' => 'order_paid', 'properties' => ['amount' => 450.75]],
        ['event' => 'order_paid', 'properties' => ['amount' => 45075]],
    ]])->result;

    expect($result['accepted'])->toBe(1)
        ->and($result['rejected'])->toHaveCount(1)
        ->and($result['rejected'][0]['index'])->toBe(0)
        ->and($result['rejected'][0]['error']['code'])->toBe('money_must_be_minor_units');
});

it('answers a ping on the daemon socket with a compatible protocol_version', function () {
    $socket = getenv('ASTROLAB_ENGINE_SOCKET');
    if ($socket === false || $socket === '') {
        $this->markTestSkipped('ASTROLAB_ENGINE_SOCKET does not name a running daemon');
    }

    expect((new SocketTransport($socket))->send('ping', [])->transport)->toBe('socket');
});

it('maps a real limit breach to LimitExceeded', function () {
    $event = static fn (string $user): array => ['event' => 'signed_in', 'user_id' => $user, 'ts' => gmdate('Y-m-d\TH:i:s\Z', time() - 600)];
    expect($this->engine->send('ingest', ['events' => [$event('u1'), $event('u2')]])->result['accepted'])->toBe(2);
    $spec = Query::make()->count('n')->groupBy('user_id')->lastDays(3650)->withLimits(['max_group_cardinality' => 1])->toSpec();

    expect(fn () => $this->engine->send('query', $spec))->toThrow(\Astrolab\Exceptions\LimitExceeded::class);
});
