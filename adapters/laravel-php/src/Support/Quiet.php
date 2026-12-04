<?php

declare(strict_types=1);

namespace Astrolab\Support;

/**
 * Runs a native call whose failure is an expected, handled outcome (a socket that is not there, a
 * broken pipe) without letting PHP's warning leak into the host's error handler or logs.
 *
 * Unlike the `@` operator it does not depend on error_reporting, which hosts and test runners
 * routinely override.
 */
final class Quiet
{
    /**
     * @template T
     *
     * @param  callable(): T  $call
     * @return T
     */
    public static function call(callable $call): mixed
    {
        set_error_handler(static fn (): bool => true);

        try {
            return $call();
        } finally {
            restore_error_handler();
        }
    }
}
