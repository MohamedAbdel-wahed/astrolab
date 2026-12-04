<?php

declare(strict_types=1);

use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Exceptions\InvalidSpec;
use Astrolab\Query;
use Astrolab\Result;
use Astrolab\Tests\Support\Specs;

/**
 * Integration tests against a REAL `astrolab` binary.
 *
 * The engine binary does not exist yet (it lands in phase 2d), so every test here is SKIPPED with
 * an explicit reason. A skip is not a pass: these are listed as skipped in the Pest summary, and
 * they start running by themselves the moment `ASTROLAB_ENGINE_BIN` points at a binary:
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
        $this->markTestSkipped('engine binary lands in phase 2d');
    }
    $this->binary = $binary;
});

it('runs every valid example spec through the real engine', function (string $example) {
    $transport = new CliTransport($this->binary);

    $response = $transport->send('query', Specs::example($example));

    expect($response->result)->toHaveKeys(['rows', 'meta']);
})->with(fn () => Specs::exampleNames());

it('has the real engine reject every invalid example as spec_invalid', function (string $example) {
    $transport = new CliTransport($this->binary);

    expect(fn () => $transport->send('query', Specs::example($example, invalid: true)))->toThrow(InvalidSpec::class);
})->with(fn () => Specs::exampleNames(invalid: true));

it('resolves a relative window in the core and reports it in meta.effective_window', function () {
    $spec = Query::make()->count('n')->lastDays(30)->daily()->toSpec();

    $result = Result::fromArray((new CliTransport($this->binary))->send('query', $spec)->result);

    expect($result->meta->effectiveWindow)->not->toBeNull()
        ->and($result->meta->tzdataVersion)->not->toBeNull();
});

it('round-trips money beyond 2^53 exactly through the real engine', function () {
    // Requires a seeded events store with an amount of 9007199254740993 minor units.
    $spec = Query::make()->events('order_paid')->sum('amount')->between('2026-01-01T00:00:00Z', '2027-01-01T00:00:00Z')->toSpec();

    $result = Result::fromArray((new CliTransport($this->binary))->send('query', $spec)->result);

    expect($result->meta->column('amount_sum')->type)->toBe('money')
        ->and($result->rawRows[0]['amount_sum'])->toBeString();
});

it('ingests a tracked batch through the CLI and reads it back', function () {
    $transport = new CliTransport($this->binary);
    $transport->send('ingest', ['events' => [['event' => 'order_paid', 'ts' => '2026-12-04T09:00:00Z', 'properties' => ['amount' => 45075, 'city' => 'Cairo']]]]);

    $result = Result::fromArray($transport->send('query', Query::make()->events('order_paid')->count('n')->between('2026-12-04T00:00:00Z', '2026-12-05T00:00:00Z')->toSpec())->result);

    expect($result->rows[0]['n'])->toBeGreaterThanOrEqual(1);
});

it('rejects a float for a declared money field with money_must_be_minor_units', function () {
    $transport = new CliTransport($this->binary);

    expect(fn () => $transport->send('ingest', ['events' => [['event' => 'order_paid', 'properties' => ['amount' => 450.75]]]]))
        ->toThrow(\Astrolab\Exceptions\InvalidMoney::class);
});

it('answers a ping on the daemon socket with a compatible protocol_version', function () {
    $socket = getenv('ASTROLAB_ENGINE_SOCKET');
    if ($socket === false || $socket === '') {
        $this->markTestSkipped('engine binary lands in phase 2d (and ASTROLAB_ENGINE_SOCKET names a running daemon)');
    }

    expect((new SocketTransport($socket))->send('ping', [])->transport)->toBe('socket');
});

it('maps a real limit breach to LimitExceeded', function () {
    $spec = Query::make()->count('n')->groupBy('user_id')->lastDays(3650)->withLimits(['max_group_cardinality' => 1])->toSpec();

    expect(fn () => (new CliTransport($this->binary))->send('query', $spec))->toThrow(\Astrolab\Exceptions\LimitExceeded::class);
});
