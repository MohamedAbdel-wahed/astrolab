<?php

declare(strict_types=1);

namespace Astrolab\Support;

/**
 * Whether the user PHP runs as may read a log, and how to allow that and nothing else. Never by
 * adding the user to a group: the one that may read nginx's files, adm, may read nearly every log of
 * the server.
 */
final class Access
{
    /** Longer lists are named by what they have in common. */
    private const LISTED = 3;

    /**
     * @param  string  $file  The live log. Its rotated files count too: the engine reads them as one.
     * @return ?array{user: string, file: string, run: string, keep: string, tool: bool}  Null: it can be read already, or is not there.
     */
    public static function missing(string $file): ?array
    {
        $dir = dirname($file);
        if (Quiet::call(static fn (): bool => is_dir($dir) && ! (is_readable($dir) && is_executable($dir))) === true) {
            return self::allow([$file], $dir);
        }
        $files = array_filter(
            Quiet::call(static fn () => glob(addcslashes($file, '*?[]\\').'*')) ?: [],
            static fn (string $one): bool => preg_match('/\.(gz|bz2|xz|zst)$/D', $one) !== 1 && Quiet::call(static fn (): bool => is_file($one) && ! is_readable($one)) === true,
        );

        return $files === [] ? null : self::allow(array_values($files), null, $file);
    }

    /**
     * @param  non-empty-list<string>  $files
     * @param  ?string  $closed  Their folder, when it does not let the user in either.
     * @param  ?string  $common  What they are rotated files of.
     * @return array{user: string, file: string, run: string, keep: string, tool: bool}
     */
    public static function allow(array $files, ?string $closed = null, ?string $common = null): array
    {
        $account = function_exists('posix_getpwuid') ? posix_getpwuid(posix_geteuid()) : false;
        $user = is_array($account) ? $account['name'] : 'PHP_USER';
        $word = static fn (string $path): string => preg_match('#^[\w./@%+:,-]+$#D', $path) === 1 ? $path : "'".str_replace("'", "'\\''", $path)."'";
        $named = count($files) > self::LISTED && $common !== null ? $word($common).'*' : implode(' ', array_map($word, $files));
        $dir = $word(dirname($files[0]));

        return [
            'user' => $user,
            'file' => $files[0],
            'run' => ($closed === null ? '' : "sudo setfacl -m u:$user:rx ".$word($closed)."\n")."sudo setfacl -m u:$user:r $named",
            // For what is made there later: rotation makes a new file, which has none of the old one's permissions.
            'keep' => "sudo setfacl -d -m u:$user:r $dir",
            'tool' => Quiet::call(static fn (): bool => is_file('/usr/bin/setfacl') || is_file('/bin/setfacl')) === true,
        ];
    }
}
