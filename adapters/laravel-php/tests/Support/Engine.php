<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

/**
 * Test doubles for the engine: a fake CLI binary and a fake daemon, both tiny PHP scripts run as
 * real child processes so the transports are exercised end to end (proc_open, stdin, sockets).
 */
final class Engine
{
    /** A canonical result: a string money column well beyond 2^53. */
    public const QUERY_RESULT = [
        'rows' => [['city' => 'Cairo', 'amount_sum' => '9007199254740993']],
        'meta' => [
            'spec_version' => '1.0',
            'columns' => [
                ['name' => 'city', 'type' => 'string'],
                ['name' => 'amount_sum', 'type' => 'money', 'currency' => 'EGP', 'scale' => 2],
            ],
            'rows_scanned' => 3,
            'skipped_lines' => 0,
            'duration_ms' => 7,
            'cache_hit' => false,
            'effective_window' => ['from' => '2026-11-05T00:00:00Z', 'to' => '2026-12-04T09:30:00Z'],
            'tzdata_version' => '2026b',
            'warnings' => [],
        ],
    ];

    /** @var list<string> */
    private static array $created = [];

    public static function dir(string $suffix = ''): string
    {
        if (self::$created === []) {
            register_shutdown_function(static function (): void {
                foreach (self::$created as $dir) {
                    self::remove($dir);
                }
            });
        }

        $dir = sys_get_temp_dir().'/astrolab-engine-'.getmypid().'-'.bin2hex(random_bytes(3)).$suffix;
        mkdir($dir, 0755, true);
        self::$created[] = $dir;

        return $dir;
    }

    public static function remove(string $path): void
    {
        if (is_link($path) || (file_exists($path) && ! is_dir($path))) {
            unlink($path); // regular files, sockets, symlinks (is_file() is false for a socket)

            return;
        }
        if (! is_dir($path)) {
            return;
        }
        foreach (scandir($path) ?: [] as $entry) {
            if ($entry !== '.' && $entry !== '..') {
                self::remove($path.'/'.$entry);
            }
        }
        rmdir($path);
    }

    /** Installs the fake CLI engine at `$dir/astrolab` and returns its path. */
    public static function installCli(string $dir): string
    {
        if (! is_dir($dir)) {
            mkdir($dir, 0755, true);
        }
        $target = $dir.'/astrolab';
        copy(__DIR__.'/../Fixtures/fake-engine.php', $target);
        chmod($target, 0755);

        return $target;
    }

    /**
     * Starts the fake daemon. Returns [process, log path]. The caller must stop it.
     *
     * @return array{0: resource, 1: string}
     */
    public static function startDaemon(string $socket, string $mode = 'ok'): array
    {
        $log = $socket.'.log';
        if (file_exists($socket)) {
            unlink($socket);
        }
        $process = proc_open(
            [PHP_BINARY, __DIR__.'/../Fixtures/fake-daemon.php', $socket, $log, $mode],
            [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']],
            $pipes,
        );

        $deadline = microtime(true) + 5;
        while (! file_exists($socket) && microtime(true) < $deadline) {
            usleep(10_000);
        }

        return [$process, $log];
    }

    /** @param  resource  $process */
    public static function stopDaemon($process): void
    {
        proc_terminate($process);
        proc_close($process);
    }

    /** @return list<array<string, mixed>> */
    public static function readLog(string $path): array
    {
        if (! is_file($path)) {
            return [];
        }

        return array_map(
            static fn (string $line): array => json_decode($line, true, 512, JSON_THROW_ON_ERROR),
            array_values(array_filter(explode("\n", (string) file_get_contents($path)))),
        );
    }
}
