<?php

declare(strict_types=1);

namespace Astrolab\Support;

/** Whether the user PHP runs as may read a file, and the one command that allows it. */
final class Access
{
    /**
     * A group that may read the file is enough; without one, its directory has to let the user in
     * by name.
     *
     * @return ?array{user: string, run: string, restart: bool}  Null: it can be read already, or is not there.
     */
    public static function missing(string $file): ?array
    {
        $dir = dirname($file);
        $closed = Quiet::call(static fn (): bool => is_dir($dir) && ! (is_readable($dir) && is_executable($dir))) === true;
        if (! $closed && Quiet::call(static fn (): bool => ! file_exists($file) || is_readable($file)) !== false) {
            return null;
        }

        $account = function_exists('posix_getpwuid') ? posix_getpwuid(posix_geteuid()) : false;
        $user = is_array($account) ? $account['name'] : 'PHP_USER';
        $stat = Quiet::call(static fn () => stat($closed ? $dir : $file));
        $owner = is_array($stat) && function_exists('posix_getgrgid') ? posix_getgrgid($stat['gid']) : false;
        $needs = $closed ? 0050 : 0040;
        $byGroup = is_array($owner) && $owner['name'] !== 'root' && ($stat['mode'] & $needs) === $needs
            && ! in_array($stat['gid'], [posix_getegid(), ...(posix_getgroups() ?: [])], true);

        return ['user' => $user, 'restart' => $byGroup, 'run' => $byGroup
            ? sprintf('sudo usermod -aG %s %s', $owner['name'], $user)
            : sprintf('sudo setfacl -R -m u:%1$s:rX -m d:u:%1$s:rX %2$s', $user, $dir)];
    }
}
