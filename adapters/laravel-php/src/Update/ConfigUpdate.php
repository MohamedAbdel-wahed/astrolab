<?php

declare(strict_types=1);

namespace Astrolab\Update;

use Throwable;

/**
 * Adds to the application's published config/astrolab.php what the package's file has and it
 * lacks, as text, so that the application's changes, comments and order stay. What cannot be
 * placed safely is left for the person.
 */
final class ConfigUpdate
{
    private const VERSION_DEFAULT = '/^env\(\s*([\'"])ASTROLAB_ENGINE_VERSION\1\s*,\s*([\'"])(\d+\.\d+\.\d+)\2\s*\)$/';

    /** The dashboard section 0.1 published, from before there was a dashboard. */
    private const OLD_DASHBOARD = "'dashboard' => [\n        'enabled' => false,\n        'path' => '/astrolab',\n        'gate' => 'viewAstrolab',\n    ],";

    private const OLD_DASHBOARD_COMMENT = "    // ─── Dashboard: off by default, gated when on ───────────────────────────────────────────\n";

    /**
     * @param  ?string  $code  The new file, or null when nothing is to be changed.
     * @param  list<string>  $added  What the new file gains or changes, for people.
     * @param  list<string>  $left  What the person has to do.
     */
    private function __construct(
        public readonly ?string $code,
        public readonly array $added,
        public readonly array $left,
    ) {}

    /** The `'x.y.z'` of `env('ASTROLAB_ENGINE_VERSION', 'x.y.z')`, or null. */
    public static function pin(string $file): ?string
    {
        $code = str_replace("\r\n", "\n", (string) Files::read($file));
        $entry = PhpArray::parse($code)?->entries['engine']->child?->entries['version'] ?? null;
        if ($entry === null) {
            return null;
        }

        return preg_match(self::VERSION_DEFAULT, substr($code, $entry->value, $entry->valueEnd - $entry->value), $match) === 1 ? $match[3] : null;
    }

    /**
     * @param  ?string  $engineVersion  Set a shipped engine.version default to this; null leaves it.
     */
    public static function plan(string $appFile, string $packageFile, ?string $engineVersion): self
    {
        $original = Files::read($appFile);
        if ($original === null) {
            // Never published: the package's own file is in force.
            return new self(null, [], []);
        }

        $crlf = str_contains($original, "\r\n");
        $code = str_replace("\r\n", "\n", $original);
        $package = str_replace("\r\n", "\n", (string) Files::read($packageFile));

        $new = require $packageFile;
        $old = PhpArray::declaresNothing($code) ? self::load($appFile) : null;
        if ($old === null) {
            return new self(null, [], ["config/astrolab.php could not be read on its own: compare it with the package's config/astrolab.php."]);
        }

        $added = [];
        $left = [];
        $changed = [];

        [$code, $dashboardDone] = self::dashboard($code, $package, $old, $added, $left, $changed);

        foreach (self::missing($old, $new, $dashboardDone) as $path) {
            $result = self::insert($code, $package, $path);
            $name = implode('.', $path);
            if ($result === null) {
                $left[] = sprintf("Add '%s' to config/astrolab.php:\n%s", $name, self::snippet($package, $path));

                continue;
            }
            $code = $result;
            $added[] = $name;
            $changed[] = $path;
        }

        if ($engineVersion !== null) {
            $entry = PhpArray::parse($code)?->entries['engine']->child?->entries['version'] ?? null;
            $value = $entry === null ? '' : substr($code, $entry->value, $entry->valueEnd - $entry->value);
            if ($entry !== null && preg_match(self::VERSION_DEFAULT, $value, $match) === 1 && $match[3] !== $engineVersion) {
                $value = str_replace($match[2].$match[3].$match[2], $match[2].$engineVersion.$match[2], $value);
                $code = substr_replace($code, $value, $entry->value, $entry->valueEnd - $entry->value);
                $added[] = 'engine.version → '.$engineVersion;
                $changed[] = ['engine', 'version'];
            } elseif (($old['engine']['version'] ?? $engineVersion) !== $engineVersion && ($match ?? []) === []) {
                $left[] = sprintf("Set engine.version in config/astrolab.php to '%s'.", $engineVersion);
            }
        }

        if ($changed === []) {
            return new self(null, [], $left);
        }

        $code = $crlf ? str_replace("\n", "\r\n", $code) : $code;
        if (! self::onlyChanged($appFile, $code, $old, $changed)) {
            return new self(null, [], [...$left, sprintf(
                "config/astrolab.php was left as it is, because an edit of it did not check out. Add by hand, from the package's config/astrolab.php: %s.",
                implode(', ', $added),
            )]);
        }

        return new self($code, $added, $left);
    }

    /**
     * @param  array<mixed>  $old
     * @param  list<string>  $added
     * @param  list<string>  $left
     * @param  list<list<string>>  $changed
     * @return array{0: string, 1: bool}  The code, and whether the section needs no key added.
     */
    private static function dashboard(string $code, string $package, array $old, array &$added, array &$left, array &$changed): array
    {
        $section = $old['dashboard'] ?? null;
        $fromBefore = is_array($section) && ($section['enabled'] ?? null) === false
            && array_intersect_key($section, ['domain' => 0, 'middleware' => 0, 'timezone' => 0]) === [];
        if (! $fromBefore) {
            return [$code, false];
        }

        $entry = PhpArray::parse($code)?->entries['dashboard'] ?? null;
        $text = $entry === null ? '' : substr($code, $entry->key, strlen(self::OLD_DASHBOARD));
        if ($entry === null || $text !== self::OLD_DASHBOARD) {
            $left[] = "Your 'dashboard' section in config/astrolab.php is from 0.1, was changed, and was left as it is: the dashboard stays off until you replace it with the package's.";

            return [$code, true];
        }

        $start = PhpArray::lineStart($code, $entry->key);
        $comment = PhpArray::commentStart($code, $entry->key);
        $replacement = self::snippet($package, ['dashboard']);
        if (substr($code, $comment, $start - $comment) === self::OLD_DASHBOARD_COMMENT) {
            $start = $comment;
        } elseif ($comment !== $start) {
            // The comment above is theirs: keep it, and add no second one.
            $replacement = substr($replacement, (int) strpos($replacement, "    'dashboard'"));
        }
        $added[] = 'dashboard (the section from 0.1, unchanged, is replaced: the dashboard is now on)';
        $changed[] = ['dashboard'];

        return [substr_replace($code, rtrim($replacement, "\n"), $start, $entry->key + strlen(self::OLD_DASHBOARD) - $start), true];
    }

    /**
     * Top-level keys and keys one level down. Not inside `sources`: those are the application's own
     * list, and one it took out stays out.
     *
     * @param  array<mixed>  $old
     * @param  array<mixed>  $new
     * @return list<list<string>>
     */
    private static function missing(array $old, array $new, bool $dashboardDone): array
    {
        $missing = [];
        foreach ($new as $key => $value) {
            if (! array_key_exists($key, $old)) {
                $missing[] = [(string) $key];

                continue;
            }
            if ($key === 'sources' || ($key === 'dashboard' && $dashboardDone) || ! is_array($value) || array_is_list($value) || ! is_array($old[$key])) {
                continue;
            }
            foreach (array_keys(array_diff_key($value, $old[$key])) as $child) {
                $missing[] = [(string) $key, (string) $child];
            }
        }

        return $missing;
    }

    /**
     * The package's lines for a key, with the comment above it, indented as the package has them.
     *
     * @param  list<string>  $path
     */
    private static function snippet(string $package, array $path): string
    {
        $node = PhpArray::parse($package);
        $entry = null;
        foreach ($path as $key) {
            $entry = $node?->entries[$key] ?? null;
            $node = $entry?->child;
        }
        if ($entry === null || $entry->end === null) {
            return '';
        }
        $start = PhpArray::commentStart($package, $entry->key);

        return substr($package, $start, $entry->end - $start);
    }

    /**
     * The code with the key added, after the key that comes before it in the package's file.
     * Null when there is no safe place.
     *
     * @param  list<string>  $path
     */
    private static function insert(string $code, string $package, array $path): ?string
    {
        $key = array_pop($path);
        $node = PhpArray::parse($code);
        $from = PhpArray::parse($package);
        foreach ($path as $parent) {
            $node = ($node?->entries[$parent] ?? null)?->child;
            $from = ($from?->entries[$parent] ?? null)?->child;
        }
        $snippet = self::snippet($package, [...$path, $key]);
        // The closing bracket has to be on a line of its own.
        if ($node === null || $from === null || $snippet === '' || isset($node->entries[$key])
            || trim(substr($code, PhpArray::lineStart($code, $node->close), $node->close - PhpArray::lineStart($code, $node->close))) !== '') {
            return null;
        }

        $previous = null;
        foreach (array_keys($from->entries) as $sibling) {
            if ($sibling === $key) {
                break;
            }
            $previous = $node->entries[$sibling] ?? $previous;
        }

        $comma = null;
        if ($previous === null) {
            $at = PhpArray::lineEnd($code, $node->open);
        } else {
            $at = $previous->end;
            $comma = $previous->comma ? null : $previous->valueEnd;
        }
        if ($at === null) {
            return null;
        }

        $first = array_values($node->entries)[0] ?? null;
        $indent = $first !== null
            ? substr($code, PhpArray::lineStart($code, $first->key), $first->key - PhpArray::lineStart($code, $first->key))
            : str_repeat(' ', 4 * (count($path) + 1));
        if (trim($indent) !== '') {
            return null;
        }
        $theirs = str_repeat(' ', 4 * (count($path) + 1));
        $snippet = (string) preg_replace('/^'.$theirs.'(?=.)/m', $indent, $snippet);

        // Top-level sections are kept apart by a blank line.
        if ($path === []) {
            $snippet = (str_ends_with(substr($code, 0, $at), "\n\n") ? '' : "\n").$snippet;
            $snippet .= ($code[$at] ?? '') === "\n" || $at === PhpArray::lineStart($code, $node->close) ? '' : "\n";
        }

        $code = substr_replace($code, $snippet, $at, 0);

        return $comma === null ? $code : substr_replace($code, ',', $comma, 0);
    }

    /** @return ?array<mixed> */
    private static function load(string $file): ?array
    {
        try {
            $config = (static fn (): mixed => require $file)();
        } catch (Throwable) {
            return null;
        }

        return is_array($config) ? $config : null;
    }

    /**
     * Loads the new code beside the old file and compares: apart from the changed keys, every value
     * is what it was.
     *
     * @param  array<mixed>  $old
     * @param  list<list<string>>  $changed
     */
    private static function onlyChanged(string $appFile, string $code, array $old, array $changed): bool
    {
        if (PhpArray::parse(str_replace("\r\n", "\n", $code)) === null) {
            return false;
        }

        // Not *.php: Laravel would load a leftover as config of its own.
        $trial = $appFile.'.new-'.getmypid();
        if (! Files::replace($trial, $code)) {
            return false;
        }
        try {
            $new = self::load($trial);
        } finally {
            unlink($trial);
        }
        if ($new === null) {
            return false;
        }

        foreach ($changed as $path) {
            if (count($path) === 1) {
                unset($old[$path[0]], $new[$path[0]]);
            } else {
                unset($old[$path[0]][$path[1]], $new[$path[0]][$path[1]]);
            }
        }

        return self::same($old, $new);
    }

    private static function same(mixed $a, mixed $b): bool
    {
        if (is_array($a) && is_array($b)) {
            if (count($a) !== count($b)) {
                return false;
            }
            foreach ($a as $key => $value) {
                if (! array_key_exists($key, $b) || ! self::same($value, $b[$key])) {
                    return false;
                }
            }

            return true;
        }

        // A closure is a new object every time the file is loaded.
        return is_object($a) && is_object($b) ? $a::class === $b::class : $a === $b;
    }
}
