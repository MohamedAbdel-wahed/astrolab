<?php

declare(strict_types=1);

namespace Astrolab\Commands;

use Astrolab\Support\Settings;
use Illuminate\Console\Command;

/**
 * Runs `astrolab daemon` in the foreground, for a supervisor (systemd, Supervisor, a container).
 * The child gets an argument ARRAY and this process's own stdio; there is no shell.
 */
final class DaemonCommand extends Command
{
    protected $signature = 'astrolab:daemon';

    protected $description = 'Run the Astrolab engine daemon in the foreground (Unix socket, length-prefixed JSON).';

    public function handle(Settings $settings): int
    {
        $binary = $settings->binary();
        if (! is_file($binary) || ! is_executable($binary)) {
            $this->components->error('The Astrolab engine binary is missing or not executable. Run astrolab:install.');

            return self::FAILURE;
        }

        // The daemon is told which configuration to read; it does not search for one.
        $config = $settings->configPath();
        $args = is_file($config) ? [$binary, 'daemon', '--config', $config] : [$binary, 'daemon'];

        $process = proc_open($args, [0 => STDIN, 1 => STDOUT, 2 => STDERR], $pipes);
        if (! is_resource($process)) {
            $this->components->error('Could not start the engine daemon.');

            return self::FAILURE;
        }

        // Forward a stop request to the child so the daemon can unlink its socket cleanly.
        if (function_exists('pcntl_async_signals') && function_exists('pcntl_signal')) {
            pcntl_async_signals(true);
            foreach ([SIGTERM, SIGINT] as $signal) {
                pcntl_signal($signal, static function () use ($process): void {
                    proc_terminate($process, SIGTERM);
                });
            }
        }

        $exit = 0;
        while (true) {
            $status = proc_get_status($process);
            if (! $status['running']) {
                $exit = (int) $status['exitcode'];
                break;
            }
            usleep(100_000);
        }
        proc_close($process);

        return $exit === 0 ? self::SUCCESS : self::FAILURE;
    }
}
