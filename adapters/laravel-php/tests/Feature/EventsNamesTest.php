<?php

declare(strict_types=1);

use Astrolab\Exceptions\InvalidFieldName;
use Astrolab\Facades\Astrolab;

// PHP drops surplus arguments without a word, so a name given to a zero-argument events() would
// have counted every event in the store.
it('Astrolab::events() with names matches only those events', function () {
    $spec = fn ($query) => $query->count()->lastDays(1)->toSpec();

    expect($spec(Astrolab::events('order_paid', 'refund')))
        ->toBe($spec(Astrolab::events()->events('order_paid', 'refund')))
        ->and($spec(Astrolab::events('order_paid')))->not->toBe($spec(Astrolab::events()));
});

it('the fake narrows by name as well', function () {
    Astrolab::fake();

    expect(Astrolab::events('order_paid')->count()->lastDays(1)->toSpec()['query']['events'])->toBe(['order_paid']);
});

it('a bad event name is refused at once', function () {
    Astrolab::events('not a name');
})->throws(InvalidFieldName::class);
