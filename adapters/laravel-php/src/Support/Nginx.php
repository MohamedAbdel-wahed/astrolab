<?php

declare(strict_types=1);

namespace Astrolab\Support;

/** Finds the error log that nginx writes for this application, by reading nginx's own settings. */
final class Nginx
{
    private const USUAL = '/var/log/nginx/error.log';

    /** More files than a server has sites; includes that go round in circles end here. */
    private const MOST_FILES = 500;

    private int $read = 0;

    public function __construct(private readonly string $conf = '/etc/nginx/nginx.conf') {}

    public function isHere(): bool
    {
        return Quiet::call(fn (): bool => is_file($this->conf)) === true;
    }

    /**
     * @param  string  $public  The application's public directory: the `root` of its site.
     * @return ?array{file: string, own: bool}  own: no other site writes there. Null: no nginx here, or it keeps no such log.
     */
    public function errorLog(string $public): ?array
    {
        if (! $this->isHere()) {
            return null;
        }
        $this->read = 0;
        [$general, $sites] = $this->sites($this->tokens($this->conf));
        $public = self::real($public);

        $mine = array_values(array_filter($sites, static fn (array $site): bool => in_array($public, $site['roots'], true)));
        // One application often has several: for http, for https, for www.
        usort($mine, static fn (array $a, array $b): int => ($a['log'] === null) <=> ($b['log'] === null));
        $log = $mine[0]['log'] ?? null;
        $file = $log ?? $general ?? self::USUAL;
        if (! self::isFile($file)) {
            return null;
        }
        $others = array_filter($sites, static fn (array $site): bool => $site['log'] === $file && ! in_array($public, $site['roots'], true));

        return ['file' => $file, 'own' => $log !== null && $log !== $general && $others === []];
    }

    /** A path that can stand in .env and in the engine's settings as it is. */
    public static function isFile(string $path): bool
    {
        return $path !== '/dev/null' && preg_match('#^/(?!.*(?:^|/)\.\.(?:/|$))[\w./@%+:,-]*[\w@%+:,-]$#D', $path) === 1;
    }

    /** nginx writes the server's own time, without its zone. */
    public static function timezone(string $link = '/etc/localtime', string $name = '/etc/timezone'): string
    {
        $target = Quiet::call(static fn () => is_link($link) ? readlink($link) : false);
        $zones = [
            is_string($target) && preg_match('#zoneinfo/(.+)$#D', $target, $m) === 1 ? $m[1] : '',
            trim((string) Quiet::call(static fn () => is_file($name) ? file_get_contents($name) : '')),
        ];
        foreach ($zones as $zone) {
            if (in_array($zone, \DateTimeZone::listIdentifiers(\DateTimeZone::ALL_WITH_BC), true)) {
                return $zone;
            }
        }

        return 'UTC';
    }

    /**
     * @param  list<string>  $tokens
     * @return array{?string, list<array{roots: list<string>, log: ?string}>}  The log outside every site, and the sites.
     */
    private function sites(array $tokens): array
    {
        $general = [];
        $sites = [];
        $blocks = [];
        $site = null;
        $words = [];
        foreach ($tokens as $token) {
            if ($token === '{') {
                $blocks[] = $words[0] ?? '';
                if (($words[0] ?? '') === 'server' && $site === null) {
                    $site = ['roots' => [], 'log' => null, 'depth' => count($blocks)];
                }
                $words = [];
            } elseif ($token === '}') {
                if ($site !== null && $site['depth'] === count($blocks)) {
                    $sites[] = ['roots' => $site['roots'], 'log' => $site['log']];
                    $site = null;
                }
                array_pop($blocks);
                $words = [];
            } elseif ($token === ';') {
                $value = $words[1] ?? '';
                if (($words[0] ?? '') === 'root' && $site !== null && $value !== '') {
                    $site['roots'][] = self::real($value);
                } elseif (($words[0] ?? '') === 'error_log' && str_starts_with($value, '/')) {
                    if ($site !== null && $site['depth'] === count($blocks)) {
                        $site['log'] ??= $value;
                    } elseif ($site === null && in_array($blocks, [[], ['http']], true)) {
                        $general[count($blocks)] ??= $value;
                    }
                }
                $words = [];
            } else {
                $words[] = $token;
            }
        }

        // What http says counts for its sites, before what stands outside it.
        return [$general[1] ?? $general[0] ?? null, $sites];
    }

    /** @return list<string>  Words, quotes gone, and `{`, `}`, `;`. An include is replaced by what it names. */
    private function tokens(string $file): array
    {
        $text = ++$this->read > self::MOST_FILES ? false : Quiet::call(static fn () => is_file($file) ? file_get_contents($file, false, null, 0, 1_048_576) : false);
        if (! is_string($text)) {
            return [];
        }
        preg_match_all('/#[^\n]*|"(?:\\\\.|[^"\\\\])*"|\'(?:\\\\.|[^\'\\\\])*\'|[{};]|(?:\$\{\w+\}|[^\s{};])+/', $text, $m);

        $tokens = $statement = [];
        foreach ($m[0] as $token) {
            if ($token[0] === '#') {
                continue;
            }
            $statement[] = in_array($token[0], ['"', "'"], true) ? substr($token, 1, -1) : $token;
            if (! in_array($token, ['{', '}', ';'], true)) {
                continue;
            }
            if ($statement[0] === 'include' && count($statement) === 3) {
                $named = $statement[1][0] === '/' ? $statement[1] : dirname($this->conf).'/'.$statement[1];
                foreach (Quiet::call(static fn () => glob($named)) ?: [] as $path) {
                    $tokens = [...$tokens, ...$this->tokens($path)];
                }
            } else {
                $tokens = [...$tokens, ...$statement];
            }
            $statement = [];
        }

        return $tokens;
    }

    private static function real(string $path): string
    {
        $real = Quiet::call(static fn () => realpath($path));

        return is_string($real) ? $real : rtrim($path, '/');
    }
}
