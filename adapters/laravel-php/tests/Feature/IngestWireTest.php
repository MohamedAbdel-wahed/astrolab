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
