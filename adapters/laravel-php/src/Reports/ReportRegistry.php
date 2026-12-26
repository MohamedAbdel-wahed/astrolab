<?php

declare(strict_types=1);

namespace Astrolab\Reports;

use Astrolab\Exceptions\ReportNameCollision;
use Astrolab\Exceptions\UnknownReport;
use Astrolab\Report;
use Astrolab\Support\Quiet;
use Closure;
use Illuminate\Contracts\Cache\Repository;
use Illuminate\Contracts\Container\Container;
use PhpToken;
use ReflectionClass;
use Throwable;

/**
 * Finds Report classes in the configured directory and resolves them by kebab-case name.
 *
 * The name -> class map is cached in the framework cache, like Laravel's own event discovery.
 * A cached map can go stale when a report is added or removed, so a miss (or a class that no
 * longer exists) triggers one fresh scan before anything is reported missing.
 *
 * A name collision is a HARD error naming both classes, raised at discovery time. It is never
 * last-one-wins, and it is raised even when the name being resolved is some other, unaffected one.
 */
final class ReportRegistry
{
    /** @var array<string, class-string<Report>> */
    private array $explicit = [];

    /** @var list<string> */
    private array $skipped = [];

    /** @var ?array<string, class-string<Report>> */
    private ?array $map = null;

    public function __construct(
        private readonly Container $container,
        private readonly ?Repository $cache,
        private readonly string $directory,
        private readonly string $cacheKey = 'astrolab:reports',
        private readonly bool $autoDiscover = true,
    ) {}

    /**
     * Register a report class explicitly (always available, even with `auto_discover = false`).
     *
     * @param  class-string<Report>  $class
     */
    public function register(string $class): void
    {
        $this->map = null;
        $this->explicit[Report::nameFor($class)] = $class;
        // Fail now, not at first use, if this collides with a discovered class.
        $this->refresh();
    }

    /**
     * The name -> class map, from the cache when present.
     *
     * @return array<string, class-string<Report>>
     */
    public function all(): array
    {
        if ($this->map !== null) {
            return $this->map;
        }

        $cached = $this->cached(fn (Repository $cache): mixed => $cache->get($this->cacheKey));
        if (is_array($cached)) {
            /** @var array<string, class-string<Report>> $cached */
            return $this->map = $cached + $this->explicitOnly($cached);
        }

        return $this->refresh();
    }

    /**
     * Rescan the directory, store the map, and return it. Throws ReportNameCollision.
     *
     * @return array<string, class-string<Report>>
     */
    public function refresh(): array
    {
        $map = $this->discover();
        $this->cached(fn (Repository $cache): bool => $cache->forever($this->cacheKey, $map));

        return $this->map = $map;
    }

    public function forget(): void
    {
        $this->map = null;
        $this->cached(fn (Repository $cache): bool => $cache->forget($this->cacheKey));
    }

    /**
     * The cache only saves a scan. One that cannot be used (a file another user made, a store that is
     * down) means scanning again, never a page that fails.
     */
    private function cached(Closure $use): mixed
    {
        try {
            return $this->cache === null ? null : $use($this->cache);
        } catch (Throwable) {
            return null;
        }
    }

    /**
     * Files in the reports directory that were parsed but are not usable reports (not autoloadable,
     * abstract, ...). `astrolab:doctor` prints these so a silently missing report is visible.
     *
     * @return list<string>
     */
    public function skipped(): array
    {
        return $this->skipped;
    }

    /** Whether there is anything to show, also when it is that two have the same name. */
    public function any(): bool
    {
        try {
            return $this->all() !== [] || $this->skipped() !== [];
        } catch (ReportNameCollision) {
            return true;
        }
    }

    public function has(string $name): bool
    {
        return isset($this->all()[$name]);
    }

    public function resolve(string $name): Report
    {
        $class = $this->all()[$name] ?? null;

        if ($class === null || ! class_exists($class)) {
            // The cache may predate this report (or outlive a deleted one): rescan exactly once.
            $class = $this->refresh()[$name] ?? null;
        }

        if ($class === null) {
            throw new UnknownReport(sprintf(
                'No report named "%s". Known reports: %s.',
                $name,
                $this->map === [] || $this->map === null ? '(none)' : implode(', ', array_keys($this->map)),
            ));
        }

        $report = $this->container->make($class);
        if (! $report instanceof Report) {
            throw new UnknownReport(sprintf('%s does not extend %s.', $class, Report::class));
        }

        return $report;
    }

    // ---------------------------------------------------------------------------------------------

    /**
     * @return array<string, class-string<Report>>
     */
    private function discover(): array
    {
        $this->skipped = [];
        /** @var array<string, class-string<Report>> $map */
        $map = [];

        $claim = static function (array &$map, string $class): void {
            $name = Report::nameFor($class);
            if (isset($map[$name]) && $map[$name] !== $class) {
                throw new ReportNameCollision($name, $map[$name], $class);
            }
            $map[$name] = $class;
        };

        if ($this->autoDiscover && is_dir($this->directory)) {
            foreach ($this->phpFiles() as $file) {
                foreach ($this->classesIn($file) as $class) {
                    if (! class_exists($class)) {
                        $this->skipped[] = basename($file).': '.$class.' is not autoloadable';

                        continue;
                    }
                    $reflection = new ReflectionClass($class);
                    if (! $reflection->isSubclassOf(Report::class)) {
                        continue; // a helper class living next to the reports
                    }
                    if (! $reflection->isInstantiable()) {
                        $this->skipped[] = basename($file).': '.$class.' is abstract';

                        continue;
                    }
                    /** @var class-string<Report> $class */
                    $claim($map, $class);
                }
            }
        }

        foreach ($this->explicit as $class) {
            $claim($map, $class);
        }

        ksort($map);

        return $map;
    }

    /**
     * @param  array<string, class-string<Report>>  $cached
     * @return array<string, class-string<Report>>
     */
    private function explicitOnly(array $cached): array
    {
        return array_diff_key($this->explicit, $cached);
    }

    /**
     * Sorted, so which class is "first" in a collision message is deterministic.
     *
     * @return list<string>
     */
    private function phpFiles(): array
    {
        $files = [];
        $iterator = new \RecursiveIteratorIterator(new \RecursiveDirectoryIterator($this->directory, \FilesystemIterator::SKIP_DOTS));
        foreach ($iterator as $file) {
            if ($file instanceof \SplFileInfo && $file->isFile() && $file->getExtension() === 'php') {
                $files[] = $file->getPathname();
            }
        }
        sort($files);

        return $files;
    }

    /**
     * Fully qualified names of the classes DECLARED in a file, read from its tokens. The file is
     * never executed or included; autoloading does that, only for files that really declare a class.
     *
     * @return list<string>
     */
    private function classesIn(string $file): array
    {
        $source = Quiet::call(static fn () => file_get_contents($file));
        if ($source === false) {
            return [];
        }

        $namespace = '';
        $classes = [];
        $tokens = PhpToken::tokenize($source);
        $count = count($tokens);

        for ($i = 0; $i < $count; $i++) {
            $token = $tokens[$i];

            if ($token->is(T_NAMESPACE)) {
                $namespace = '';
                for ($j = $i + 1; $j < $count && ! $tokens[$j]->is([';', '{']); $j++) {
                    if ($tokens[$j]->is([T_STRING, T_NAME_QUALIFIED])) {
                        $namespace .= $tokens[$j]->text;
                    }
                }
            } elseif ($token->is(T_CLASS)) {
                $previous = $this->previousSignificant($tokens, $i);
                // `Foo::class` and `new class {...}` are not declarations.
                if ($previous !== null && $previous->is([T_DOUBLE_COLON, T_NEW])) {
                    continue;
                }
                $next = $this->nextSignificant($tokens, $i, $count);
                if ($next !== null && $next->is(T_STRING)) {
                    $classes[] = ($namespace !== '' ? $namespace.'\\' : '').$next->text;
                }
            }
        }

        return $classes;
    }

    /** @param  list<PhpToken>  $tokens */
    private function previousSignificant(array $tokens, int $index): ?PhpToken
    {
        for ($i = $index - 1; $i >= 0; $i--) {
            if (! $tokens[$i]->is([T_WHITESPACE, T_COMMENT, T_DOC_COMMENT])) {
                return $tokens[$i];
            }
        }

        return null;
    }

    /** @param  list<PhpToken>  $tokens */
    private function nextSignificant(array $tokens, int $index, int $count): ?PhpToken
    {
        for ($i = $index + 1; $i < $count; $i++) {
            if (! $tokens[$i]->is([T_WHITESPACE, T_COMMENT, T_DOC_COMMENT])) {
                return $tokens[$i];
            }
        }

        return null;
    }
}
