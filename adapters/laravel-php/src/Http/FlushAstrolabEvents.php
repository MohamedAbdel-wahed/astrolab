<?php

declare(strict_types=1);

namespace Astrolab\Http;

use Closure;
use Illuminate\Contracts\Container\Container;
use Illuminate\Http\Request;
use Symfony\Component\HttpFoundation\Response;

/**
 * Terminable middleware: sends the request's buffered events AFTER the response has gone to the
 * client, so analytics never adds latency to checkout. The `track()` calls themselves are plain
 * in-memory appends.
 */
final class FlushAstrolabEvents
{
    public function __construct(private readonly Container $app) {}

    public function handle(Request $request, Closure $next): Response
    {
        return $next($request);
    }

    public function terminate(Request $request, Response $response): void
    {
        // Resolve lazily and only if track() (or anything else) resolved the client this request.
        if ($this->app->resolved('astrolab')) {
            $this->app->make('astrolab')->flush();
        }
    }
}
