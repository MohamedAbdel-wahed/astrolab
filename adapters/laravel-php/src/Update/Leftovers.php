<?php

declare(strict_types=1);

namespace Astrolab\Update;

use Astrolab\Support\Quiet;
use Astrolab\Support\Settings;
use FilesystemIterator;
use RecursiveDirectoryIterator;
use RecursiveIteratorIterator;

/** What Astrolab put into an application besides the package, and how to take it out again. */
final class Leftovers
{
    public const PROVIDER = 'Providers\\AstrolabServiceProvider';

    /** @param  string  $home  storage/astrolab, whatever the config says. */
    public function __construct(
        private readonly Settings $settings,
        private readonly string $home,
        private readonly string $marks,
    ) {}

    /**
     * A list of providers without the application's own one for Astrolab. Only its line goes: Laravel's
     * helper would write the whole file again and lose its comments.
     *
     * @return ?string  Null: it is named in a way that cannot be taken out safely.
     */
    public static function withoutProvider(string $code): ?string
    {
        $new = (string) preg_replace('/^[ \t]*\\\\?(?:[A-Za-z_]\w*\\\\)*AstrolabServiceProvider::class[ \t]*,?[ \t]*(?:\/\/[^\r\n]*)?(?:\R|\z)/m', '', $code);
        $new = (string) preg_replace('/^use [A-Za-z_\\\\]+\\\\AstrolabServiceProvider;\R/m', '', $new);

        return self::mentions($new, '/\bAstrolabServiceProvider\b/') === [] ? $new : null;
    }

    /**
     * The lines of PHP code, not of its comments, that match.
     *
     * @return list<int>
     */
    public static function mentions(string $code, string $pattern): array
    {
        $plain = '';
        foreach (token_get_all($code) as $token) {
            $text = is_array($token) ? $token[1] : $token;
            $plain .= is_array($token) && in_array($token[0], [T_COMMENT, T_DOC_COMMENT], true) ? str_repeat("\n", substr_count($text, "\n")) : $text;
        }

        return array_values(array_map(static fn (int $i): int => $i + 1, array_keys(preg_grep($pattern, explode("\n", $plain)) ?: [])));
    }

    /**
     * Where the application's own code uses the package, which would fail without it.
     *
     * @param  list<string>  $dirs
     * @param  list<string>  $except
     * @return list<string>  file:line
     */
    public static function uses(string $base, array $dirs, array $except): array
    {
        $found = [];
        foreach ($dirs as $dir) {
            if (! is_dir($base.'/'.$dir)) {
                continue;
            }
            $files = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($base.'/'.$dir, FilesystemIterator::SKIP_DOTS), RecursiveIteratorIterator::LEAVES_ONLY, RecursiveIteratorIterator::CATCH_GET_CHILD);
            foreach ($files as $file) {
                $path = $file->getPathname();
                // Laravel's own lists, which name every package, and it writes them again.
                if (str_starts_with($path, $base.'/bootstrap/cache/') || str_starts_with($path, $base.'/resources/views/vendor/')) {
                    continue;
                }
                if (! str_ends_with($path, '.php') || in_array($path, $except, true)) {
                    continue;
                }
                $code = (string) Files::read($path);
                if (stripos($code, 'astrolab') === false) {
                    continue;
                }
                // The classes, the facade's alias, and the commands in a schedule.
                foreach (self::mentions($code, '/\bAstrolab\\\\|\bAstrolab::|[\'"]astrolab:[a-z]/') as $line) {
                    $found[] = substr($path, strlen($base) + 1).':'.$line;
                }
            }
        }
        sort($found, SORT_NATURAL);

        return $found;
    }

    /**
     * The engine and what belongs to it. In the layout before 0.3.1 events are beside them, so
     * the folder itself goes only when nothing else is in it.
     *
     * @return list<string>
     */
    public function engine(): array
    {
        return array_values(array_filter(
            [$this->settings->binary(), $this->settings->configPath(), $this->settings->socket(), $this->home.'/backups'],
            fn (string $path): bool => str_starts_with($path, $this->home.'/') && ! str_contains($path, '/../') && (file_exists($path) || is_link($path)),
        ));
    }

    /**
     * Recorded events and done marks, which nothing brings back.
     *
     * @return list<string>
     */
    public function data(): array
    {
        $root = rtrim($this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab')), '/');
        // Inside the engine's folder, before 0.3.1: whatever is not the engine's.
        $events = $root === $this->home ? $this->others() : (is_dir($root) || is_link($root) ? [$root] : []);

        return [...$events, ...(is_file($this->marks) ? [$this->marks] : [])];
    }

    /** Whether a folder is one that Astrolab makes by itself, and not one that the application chose. */
    public function isOurs(string $path): bool
    {
        return $path === $this->marks || str_starts_with($path, $this->home.'/') || $path === dirname($this->marks).'/astrolab';
    }

    public function removeEngine(): bool
    {
        $done = true;
        foreach ($this->engine() as $path) {
            $done = self::remove($path) && $done;
        }
        $bin = $this->home.'/bin';
        if (is_dir($bin) && ! is_link($bin)) {
            Quiet::call(static fn () => rmdir($bin));
        }
        if (is_dir($this->home) && ! is_link($this->home) && $this->others() === []) {
            Quiet::call(fn () => unlink($this->home.'/.gitignore'));
            $done = Quiet::call(fn () => rmdir($this->home)) === true && $done;
        }

        return $done;
    }

    /**
     * A file, or a folder with all that is in it. Never follows a link. What the website made may be
     * closed to whoever types the command: then as much as can be, and false.
     */
    public static function remove(string $path): bool
    {
        if (is_link($path) || ! is_dir($path)) {
            return Quiet::call(static fn () => unlink($path)) === true;
        }
        $names = Quiet::call(static fn () => scandir($path));
        $done = is_array($names);
        foreach (array_diff($done ? $names : [], ['.', '..']) as $name) {
            $done = self::remove($path.'/'.$name) && $done;
        }

        return $done && Quiet::call(static fn () => rmdir($path)) === true;
    }

    /** @return list<string> */
    private function others(): array
    {
        $names = is_dir($this->home) ? (Quiet::call(fn () => scandir($this->home)) ?: []) : [];
        $engine = $this->engine();

        return array_values(array_filter(
            array_map(fn (string $name): string => $this->home.'/'.$name, array_diff($names, ['.', '..', '.gitignore', 'bin'])),
            static fn (string $path): bool => ! in_array($path, $engine, true),
        ));
    }
}
