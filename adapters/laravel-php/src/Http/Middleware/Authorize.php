<?php

declare(strict_types=1);

namespace Astrolab\Http\Middleware;

use Closure;
use Illuminate\Contracts\Auth\Access\Gate;
use Illuminate\Contracts\Foundation\Application;
use Illuminate\Http\Request;
use Symfony\Component\HttpFoundation\Response;

/** Everyone in the `local` environment; elsewhere whoever the gate lets in, which by default is nobody. */
final class Authorize
{
    public function __construct(
        private readonly Application $app,
        private readonly Gate $gate,
    ) {}

    public function handle(Request $request, Closure $next): Response
    {
        $ability = (string) $this->app['config']->get('astrolab.dashboard.gate', 'viewAstrolab');

        abort_unless($this->app->environment('local') || $this->gate->check($ability), 403);

        return $next($request);
    }
}
