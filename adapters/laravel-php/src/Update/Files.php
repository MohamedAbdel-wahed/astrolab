<?php

declare(strict_types=1);

namespace Astrolab\Update;

use Astrolab\Support\Quiet;

final class Files
{
    public static function read(string $path): ?string
    {
        $text = is_file($path) ? Quiet::call(static fn () => file_get_contents($path)) : null;

        return is_string($text) ? $text : null;
    }

    /**
     * Replaces a file by renaming a complete copy over it, so an interrupted run leaves the old
     * file or the new one. A link stays a link (deployments link .env), and the mode is kept.
     */
    public static function replace(string $path, string $contents): bool
    {
        $real = realpath($path);
        $target = $real === false ? $path : $real;
        $temp = $target.'.tmp-'.getmypid();
        $mode = is_file($target) ? fileperms($target) & 0777 : null;

        $done = Quiet::call(static function () use ($temp, $target, $contents, $mode): bool {
            // Empty first and closed to others: .env holds secrets.
            if (! touch($temp) || ! chmod($temp, 0600) || file_put_contents($temp, $contents) !== strlen($contents)) {
                return false;
            }

            return chmod($temp, $mode ?? 0644) && rename($temp, $target);
        }) === true;

        if (! $done) {
            Quiet::call(static fn () => unlink($temp));
        }

        return $done;
    }
}
