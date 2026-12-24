<?php

declare(strict_types=1);

/**
 * The package claims support only for the framework versions it is actually tested against: the lock
 * file covers Laravel 12, and `scripts/release/gates.sh php` also runs the suite on Laravel 13.
 *
 * `^11.0` was removed because it is unsatisfiable, not merely untested. With Composer 2.10's
 * default advisory policy, EVERY laravel/framework 11.x release (v11.0.0 through v11.57.2) is
 * refused as "affected by security advisories", so `orchestra/testbench ^9.0` has no resolvable
 * framework and the Laravel 11 matrix cannot be installed, let alone verified. Reproduce with:
 *
 *   composer update --dry-run -W --with "illuminate/support:11.*" --with "orchestra/testbench:9.*"
 *
 * Re-adding `^11.0` therefore requires two things, in this order: the upstream advisory block to
 * be gone, and a green `vendor/bin/pest` run on testbench ^9.0. Not one without the other.
 */
it('claims support for exactly the framework versions the test suite runs on', function () {
    $composer = json_decode((string) file_get_contents(dirname(__DIR__, 2).'/composer.json'), true, flags: JSON_THROW_ON_ERROR);

    $illuminate = array_filter(
        $composer['require'],
        static fn (string $package): bool => str_starts_with($package, 'illuminate/'),
        ARRAY_FILTER_USE_KEY,
    );

    expect($illuminate)->not->toBeEmpty()
        ->and(array_unique(array_values($illuminate)))->toBe(['^12.0 || ^13.0'])
        ->and($composer['require-dev']['orchestra/testbench'])->toBe('^10.0 || ^11.0')
        ->and($composer['require']['php'])->toBe('^8.2');
});
