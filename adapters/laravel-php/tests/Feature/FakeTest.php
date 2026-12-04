<?php

declare(strict_types=1);

use Astrolab\Astrolab as RealClient;
use Astrolab\Contracts\AstrolabClient;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Exceptions\InvalidMoney;
use Astrolab\Facades\Astrolab;
use Astrolab\Testing\FakeAstrolab;
use PHPUnit\Framework\AssertionFailedError;

it('swaps the client binding for an in-memory recorder', function () {
    $fake = Astrolab::fake();

    expect($fake)->toBeInstanceOf(FakeAstrolab::class)
        ->and(app('astrolab'))->toBe($fake)
        ->and(app(AstrolabClient::class))->toBe($fake)
        ->and(Astrolab::isFake())->toBeTrue();
});

it('asserts a tracked event with a callback over its properties', function () {
    Astrolab::fake();

    Astrolab::track('order_paid', ['amount' => 450, 'city' => 'Cairo']);

    Astrolab::assertTracked('order_paid');
    Astrolab::assertTracked('order_paid', fn (array $p) => $p['city'] === 'Cairo');
    Astrolab::assertTracked('order_paid', fn (array $p) => $p['amount'] === 450);
});

it('fails assertTracked when the event, or a matching occurrence, is missing', function () {
    Astrolab::fake();
    Astrolab::track('order_paid', ['city' => 'Giza']);

    expect(fn () => Astrolab::assertTracked('refund'))->toThrow(AssertionFailedError::class, 'Expected "refund" to be tracked');
    expect(fn () => Astrolab::assertTracked('order_paid', fn (array $p) => $p['city'] === 'Cairo'))
        ->toThrow(AssertionFailedError::class, 'no occurrence matched');
});

it('lets the callback see identity columns lifted out of the properties', function () {
    Astrolab::fake();
    Astrolab::track('order_paid', ['user_id' => 42, 'city' => 'Cairo']);

    Astrolab::assertTracked('order_paid', fn (array $p) => $p['user_id'] === '42' && $p['city'] === 'Cairo');
});

it('assertNothingTracked passes on an untouched fake and fails after a track', function () {
    $fake = Astrolab::fake();

    Astrolab::assertNothingTracked();
    expect($fake->tracked())->toBeEmpty();

    Astrolab::track('page_viewed');

    expect(fn () => Astrolab::assertNothingTracked())
        ->toThrow(AssertionFailedError::class, 'Expected nothing to be tracked, but got: page_viewed');
});

it('assertTrackedCount counts all events or one name', function () {
    Astrolab::fake();
    Astrolab::track('a');
    Astrolab::track('a');
    Astrolab::track('b');

    Astrolab::assertTrackedCount(3);
    Astrolab::assertTrackedCount(2, 'a');
    Astrolab::assertTrackedCount(1, 'b');
    expect(fn () => Astrolab::assertTrackedCount(4))->toThrow(AssertionFailedError::class);
    expect(fn () => Astrolab::assertTrackedCount(0, 'a'))->toThrow(AssertionFailedError::class);
});

it('assertNotTracked', function () {
    Astrolab::fake();
    Astrolab::track('a');

    Astrolab::assertNotTracked('b');
    expect(fn () => Astrolab::assertNotTracked('a'))->toThrow(AssertionFailedError::class);
});

it('stubs a report result with fakeReport and returns typed rows and meta', function () {
    Astrolab::fake()->fakeReport('daily-revenue', [
        ['bucket' => '2026-11-04T00:00:00Z', 'city' => 'Cairo', 'amount_sum' => 184500],
    ]);

    $result = Astrolab::report('daily-revenue')->lastDays(30)->get();

    expect($result->rows)->toHaveCount(1)
        ->and($result->rows[0]['amount_sum'])->toBe(184500)
        ->and($result->meta)->toBeInstanceOf(\Astrolab\Meta::class)
        ->and($result->meta->transport)->toBe('fake')
        ->and($result->meta->rowsScanned)->toBe(1);
});

it('fakeReport needs no report class on disk and also works through the facade', function () {
    Astrolab::fake();
    Astrolab::fakeReport('weekly-signups', [['n' => 3]]);

    expect(Astrolab::report('weekly-signups')->lastWeeks(4)->get()->rows[0]['n'])->toBe(3);
});

it('refuses to invent an empty result for an unstubbed query', function () {
    Astrolab::fake();

    expect(fn () => Astrolab::events()->count()->lastDays(1)->get())
        ->toThrow(AstrolabException::class, 'FakeAstrolab has no result');
});

it('records the specs it was asked to run', function () {
    $fake = Astrolab::fake()->fakeResult([['n' => 1]]);

    Astrolab::events()->count('n')->lastDays(7)->get();

    expect($fake->executedSpecs())->toHaveCount(1)
        ->and($fake->executedSpecs()[0]['time'])->toBe(['last' => ['days' => 7]]);
});

it('applies the same local rules as the real client', function () {
    Astrolab::fake();

    expect(fn () => Astrolab::track('bad name!'))->toThrow(\Astrolab\Exceptions\InvalidFieldName::class);
    expect(fn () => Astrolab::track('x', ['event' => 'spoof']))->toThrow(\Astrolab\Exceptions\InvalidSpec::class);
    // money declared in config: a float is refused by the FAKE too
    expect(fn () => Astrolab::track('order_paid', ['amount' => 450.75]))->toThrow(InvalidMoney::class);
});

it('touches no disk and no engine', function () {
    $fake = Astrolab::fake();
    $storage = config('astrolab.storage.root');

    Astrolab::track('order_paid', ['amount' => 450]);
    $fake->flush();

    expect(file_exists($storage))->toBeFalse();
});

// ---- drift between the fake and the real client ------------------------------------------------

it('implements the same interface as the real client', function () {
    expect(is_subclass_of(RealClient::class, AstrolabClient::class))->toBeTrue()
        ->and(is_subclass_of(FakeAstrolab::class, AstrolabClient::class))->toBeTrue();
});

it('keeps parameter names, types and return types identical across both implementations', function () {
    $interface = new ReflectionClass(AstrolabClient::class);
    $methods = array_merge($interface->getMethods(), (new ReflectionClass(\Astrolab\Contracts\QueryRunner::class))->getMethods());

    expect($methods)->not->toBeEmpty();

    foreach ($methods as $method) {
        $real = new ReflectionMethod(RealClient::class, $method->getName());
        $fake = new ReflectionMethod(FakeAstrolab::class, $method->getName());

        $signature = static fn (ReflectionMethod $m): array => [
            array_map(static fn (ReflectionParameter $p): string => $p->getName().':'.$p->getType().($p->isOptional() ? '?' : ''), $m->getParameters()),
            (string) $m->getReturnType(),
        ];

        expect($signature($fake))->toBe($signature($real), $method->getName().' drifted');
    }
});

it('exposes on the fake every public call the real client has (beyond its accessors)', function () {
    $real = array_map(static fn (ReflectionMethod $m) => $m->getName(), (new ReflectionClass(RealClient::class))->getMethods(ReflectionMethod::IS_PUBLIC));
    $fake = array_map(static fn (ReflectionMethod $m) => $m->getName(), (new ReflectionClass(FakeAstrolab::class))->getMethods(ReflectionMethod::IS_PUBLIC));

    // Real-only helpers: the buffer depth and the wiring accessors the doctor uses.
    $realOnly = ['__construct', 'pendingCount', 'transport', 'settings', 'reports'];

    expect(array_values(array_diff($real, $fake, $realOnly)))->toBe([]);
});
