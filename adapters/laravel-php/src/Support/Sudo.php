<?php

declare(strict_types=1);

namespace Astrolab\Support;

/** Runs one command as root, in the terminal of whoever typed: sudo itself asks for the password there. */
class Sudo
{
    /** @param  non-empty-list<string>  $command  Words, never a line for a shell. */
    public function run(array $command): bool
    {
        $root = function_exists('posix_geteuid') && posix_geteuid() === 0;
        $process = Quiet::call(static fn () => proc_open($root ? $command : ['sudo', ...$command], [STDIN, STDOUT, STDERR], $pipes));

        return is_resource($process) && proc_close($process) === 0;
    }

    public function has(string $tool): bool
    {
        return Quiet::call(static fn (): bool => is_file('/usr/bin/'.$tool) || is_file('/bin/'.$tool)) === true;
    }
}
