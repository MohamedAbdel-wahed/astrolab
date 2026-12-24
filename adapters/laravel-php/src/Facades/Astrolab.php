<?php

declare(strict_types=1);

namespace Astrolab\Facades;

use Astrolab\Contracts\AstrolabClient;
use Astrolab\EntryQuery;
use Astrolab\Query;
use Astrolab\Security;
use Astrolab\Testing\FakeAstrolab;
use Closure;
use Illuminate\Support\Facades\Facade;

/**
 * @method static void track(string $name, array $properties = [])
 * @method static Query events(string ...$names)
 * @method static Query logs(string $source)
 * @method static EntryQuery entries(string $source)
 * @method static Query funnel(array $steps)
 * @method static Query retention(string $cohortEvent)
 * @method static Security security()
 * @method static Query report(string $name)
 * @method static void flush()
 * @method static void assertTracked(string $name, ?Closure $callback = null)
 * @method static void assertNotTracked(string $name)
 * @method static void assertNothingTracked()
 * @method static void assertTrackedCount(int $expected, ?string $name = null)
 * @method static FakeAstrolab fakeReport(string $name, iterable|\Astrolab\Result $rows)
 * @method static FakeAstrolab fakeResult(iterable|\Astrolab\Result $rows)
 * @method static FakeAstrolab fakeEntries(array $answer)
 *
 * @see AstrolabClient
 * @see FakeAstrolab
 */
final class Astrolab extends Facade
{
    protected static function getFacadeAccessor(): string
    {
        return 'astrolab';
    }

    /**
     * Swap the client for the in-memory recorder. Nothing touches disk or the engine.
     *
     * @param  array<string, mixed>|null  $config  Defaults to the app's `astrolab` config.
     */
    public static function fake(?array $config = null): FakeAstrolab
    {
        $real = static::isFake() ? null : static::getFacadeRoot();
        $config ??= static::$app !== null ? (array) static::$app->make('config')->get('astrolab', []) : [];
        $registry = $real instanceof \Astrolab\Astrolab ? $real->reports() : null;

        $fake = new FakeAstrolab($config, $registry);
        static::swap($fake);

        return $fake;
    }

    public static function isFake(): bool
    {
        return static::getFacadeRoot() instanceof FakeAstrolab;
    }
}
