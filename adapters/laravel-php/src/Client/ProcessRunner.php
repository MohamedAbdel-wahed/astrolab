<?php

declare(strict_types=1);

namespace Astrolab\Client;

use Astrolab\Exceptions\EngineUnavailable;
use Astrolab\Exceptions\QueryTimeout;
use Astrolab\Exceptions\ResultTooLarge;
use Astrolab\Support\Quiet;

/**
 * Runs a child process with an ARGUMENT ARRAY and a deadline. The one place proc_open is called
 * for request/response work, so the "no shell strings" rule has a single choke point.
 */
final class ProcessRunner
{
    /** How much of the END of stderr is kept, for the engine's error envelope. */
    private const STDERR_TAIL_BYTES = 65_536;

    /**
     * Run one child to completion with a deadline, feeding stdin and draining both output pipes
     * without ever blocking on one while the other fills.
     *
     * @param  list<string>  $command  An ARGUMENT ARRAY. Never a string.
     * @return array{0: int, 1: string, 2: string}  Exit status, stdout and the tail of stderr. Stderr may
     *                                              hold paths: never quote it in a message.
     */
    public static function run(array $command, string $stdin, int $timeoutMs, int $maxBytes): array
    {
        $pipes = [];
        $process = Quiet::call(static function () use ($command, &$pipes) {
            return proc_open($command, [0 => ['pipe', 'r'], 1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
        });
        if (! is_resource($process)) {
            throw new EngineUnavailable('Could not start the Astrolab engine process.');
        }

        foreach ($pipes as $pipe) {
            stream_set_blocking($pipe, false);
        }

        $deadline = microtime(true) + $timeoutMs / 1000;
        $stdout = '';
        $stderr = '';
        $toWrite = $stdin;
        $stdinOpen = true;
        if ($toWrite === '') {
            fclose($pipes[0]);
            $stdinOpen = false;
        }
        $exit = null;

        try {
            while (true) {
                $remaining = $deadline - microtime(true);
                if ($remaining <= 0) {
                    proc_terminate($process, 9);
                    throw new QueryTimeout('The Astrolab engine process did not finish within the timeout.', 'timeout');
                }

                $read = [];
                foreach ([1, 2] as $i) {
                    if (isset($pipes[$i]) && is_resource($pipes[$i])) {
                        $read[$i] = $pipes[$i];
                    }
                }
                $write = $stdinOpen ? [0 => $pipes[0]] : [];
                $except = null;

                if ($read === [] && $write === []) {
                    break;
                }

                $wait = min($remaining, 0.2);
                $changed = Quiet::call(static function () use (&$read, &$write, &$except, $wait) {
                    return stream_select($read, $write, $except, (int) $wait, (int) (($wait - (int) $wait) * 1_000_000));
                });
                if ($changed === false) {
                    break;
                }

                if ($write !== []) {
                    $n = Quiet::call(static fn () => fwrite($pipes[0], $toWrite));
                    $toWrite = $n === false ? '' : (string) substr($toWrite, $n);
                    if ($toWrite === '') {
                        fclose($pipes[0]);
                        $stdinOpen = false;
                    }
                }

                foreach ($read as $key => $pipe) {
                    $chunk = fread($pipe, 65_536);
                    if ($chunk === false || ($chunk === '' && feof($pipe))) {
                        fclose($pipe);
                        unset($pipes[$key]);

                        continue;
                    }
                    if ($key === 1) {
                        $stdout .= $chunk;
                        if (strlen($stdout) > $maxBytes) {
                            proc_terminate($process, 9);
                            throw new ResultTooLarge('Engine output exceeded the configured max_response_bytes.', 'result_too_large');
                        }
                    } else {
                        // Always drained, so the child never blocks on a full pipe; only the tail
                        // is kept, because the engine writes its error envelope last.
                        $stderr = substr($stderr.$chunk, -self::STDERR_TAIL_BYTES);
                    }
                }
            }

            // Both output pipes are closed: wait for the exit status within the same deadline.
            while (true) {
                $status = proc_get_status($process);
                if (! $status['running']) {
                    $exit = $status['exitcode'];
                    break;
                }
                if (microtime(true) >= $deadline) {
                    proc_terminate($process, 9);
                    throw new QueryTimeout('The Astrolab engine process did not exit within the timeout.', 'timeout');
                }
                usleep(2_000);
            }
        } finally {
            foreach ($pipes as $pipe) {
                if (is_resource($pipe)) {
                    fclose($pipe);
                }
            }
            proc_close($process);
        }

        return [(int) $exit, $stdout, $stderr];
    }
}
