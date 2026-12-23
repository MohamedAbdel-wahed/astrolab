<?php

declare(strict_types=1);

use Astrolab\Astrolab as RealClient;
use Astrolab\Client\CliTransport;
use Astrolab\Client\Protocol;
use Astrolab\Client\Transport;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Settings;
use Astrolab\Tests\Support\ArrayLogger;
use Astrolab\Tests\Support\Engine;
use Astrolab\Tests\Support\SpyTransport;
use Psr\Log\AbstractLogger;
use Psr\Log\LoggerInterface;

/** What flush() puts on the wire, and what it does with the engine's ingest report. */
function ingestClient(Transport $transport, ?LoggerInterface $logger = null): RealClient
{
    return new RealClient(
        $transport,
        new Settings(config('astrolab'), base_path()),
        new ReportRegistry(app(), null, sys_get_temp_dir().'/astrolab-no-reports'),
        $logger,
    );
}

it('sends empty properties as an object in the daemon frame', function (array $properties) {
    $client = ingestClient($spy = new SpyTransport);
    $client->track('signup', $properties);
    $client->flush();

    $body = Protocol::encodeRequest('ingest', $spy->sent[0]['payload'], 'id');

    expect($body)->toContain('"properties":{}')->not->toContain('"properties":[]');
})->with([
    'no properties' => [[]],
    'identity only' => [['user_id' => 7]],
]);

it('sends empty properties as an object in the CLI NDJSON', function () {
    $dir = Engine::dir();
    $binary = Engine::installCli($dir);
    putenv('FAKE_ENGINE_LOG='.$dir.'/log');

    $client = ingestClient(new CliTransport($binary));
    $client->track('signup');
    $client->flush();
    putenv('FAKE_ENGINE_LOG');

    expect(Engine::readLog($dir.'/log')[0]['stdin'])->toContain('"properties":{}');
});

it('never sends a property bag as a JSON list, even when its keys look like indexes', function () {
    $client = ingestClient($spy = new SpyTransport);
    $client->track('signup', ['a', 'b']);
    $client->flush();

    expect(Protocol::encodeRequest('ingest', $spy->sent[0]['payload'], 'id'))->toContain('"properties":{"0":"a","1":"b"}');
});

it('logs one warning per batch for rejected events, with the count and distinct codes only', function () {
    $spy = new SpyTransport;
    $secret = 'alice@example.com';
    $spy->result = ['accepted' => 0, 'rejected' => [
        ['index' => 0, 'error' => ['code' => 'money_must_be_minor_units', 'message' => $secret, 'details' => ['field' => $secret]]],
        ['index' => 1, 'error' => ['code' => 'spec_invalid', 'message' => $secret]],
        ['index' => 2, 'error' => ['code' => 'spec_invalid']],
        ['index' => 3, 'error' => ['code' => 'not a code: '.$secret]],
    ]];
    $client = ingestClient($spy, $logger = new ArrayLogger);
    $client->track('signup', ['email' => $secret]);
    $client->flush();

    expect($logger->warnings())->toHaveCount(1)
        ->and($logger->warnings()[0]['context'])->toBe(['events' => 4, 'codes' => ['money_must_be_minor_units', 'spec_invalid', 'unknown']])
        ->and(json_encode($logger->records))->not->toContain($secret);
});

it('logs nothing when the engine rejects nothing or reports nothing', function (array $result) {
    $spy = new SpyTransport;
    $spy->result = $result;
    $client = ingestClient($spy, $logger = new ArrayLogger);
    $client->track('signup');
    $client->flush();

    expect($logger->records)->toBe([]);
})->with([
    'empty list' => [['accepted' => 1, 'rejected' => []]],
    'no report' => [[]],
    'malformed' => [['rejected' => 'nope']],
]);

it('does not throw into the request when the logger itself fails', function () {
    $spy = new SpyTransport;
    $spy->result = ['rejected' => [['index' => 0, 'error' => ['code' => 'spec_invalid']]]];
    $client = ingestClient($spy, new class extends AbstractLogger
    {
        public function log($level, \Stringable|string $message, array $context = []): void
        {
            throw new RuntimeException('disk full');
        }
    });
    $client->track('signup');
    $client->flush();

    expect($client->pendingCount())->toBe(0);
});
