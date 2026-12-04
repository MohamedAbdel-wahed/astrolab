<?php

declare(strict_types=1);

namespace Astrolab\Tests\Support;

/**
 * Takes over the `file://` stream wrapper and records every filesystem operation PHP attempts
 * while it is active. It proves "no disk I/O" for a code path: any open, stat, mkdir, unlink or
 * rename shows up in `stop()`.
 *
 * Everything the code under test needs must be autoloaded BEFORE `start()`, because the autoloader
 * reads files through this same wrapper.
 */
final class FileIoSpy
{
    /** @var list<string> */
    private static array $ops = [];

    /** @var resource|null */
    public $context;

    /** @var resource|false */
    private $handle = false;

    public static function start(): void
    {
        self::$ops = [];
        stream_wrapper_unregister('file');
        stream_wrapper_register('file', self::class);
    }

    /** @return list<string> */
    public static function stop(): array
    {
        stream_wrapper_restore('file');

        return self::$ops;
    }

    private static function native(callable $call): mixed
    {
        stream_wrapper_restore('file');
        try {
            return $call();
        } finally {
            stream_wrapper_unregister('file');
            stream_wrapper_register('file', self::class);
        }
    }

    public function stream_open(string $path, string $mode, int $options, ?string &$opened): bool
    {
        self::$ops[] = 'open '.$mode.' '.$path;
        $this->handle = self::native(static fn () => @fopen($path, $mode));

        return $this->handle !== false;
    }

    public function stream_read(int $count): string|false
    {
        return fread($this->handle, $count);
    }

    public function stream_write(string $data): int|false
    {
        return fwrite($this->handle, $data);
    }

    public function stream_eof(): bool
    {
        return feof($this->handle);
    }

    public function stream_close(): void
    {
        fclose($this->handle);
    }

    /** @return array<mixed>|false */
    public function stream_stat(): array|false
    {
        return fstat($this->handle);
    }

    /** @return array<mixed>|false */
    public function url_stat(string $path, int $flags): array|false
    {
        self::$ops[] = 'stat '.$path;

        return self::native(static fn () => @stat($path));
    }

    public function unlink(string $path): bool
    {
        self::$ops[] = 'unlink '.$path;

        return self::native(static fn () => @unlink($path));
    }

    public function rename(string $from, string $to): bool
    {
        self::$ops[] = 'rename '.$from;

        return self::native(static fn () => @rename($from, $to));
    }

    public function mkdir(string $path, int $mode, int $options): bool
    {
        self::$ops[] = 'mkdir '.$path;

        return self::native(static fn () => @mkdir($path, $mode, (bool) ($options & STREAM_MKDIR_RECURSIVE)));
    }

    public function dir_opendir(string $path, int $options): bool
    {
        self::$ops[] = 'opendir '.$path;

        return false;
    }
}
