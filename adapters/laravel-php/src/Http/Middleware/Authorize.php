<?php

declare(strict_types=1);

namespace Astrolab\Http\Middleware;

use Astrolab\Dashboard\Password;
use Astrolab\Http\Controllers\SignInController;
use Closure;
use Illuminate\Contracts\Auth\Access\Gate;
use Illuminate\Contracts\Foundation\Application;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\RedirectResponse;
use Illuminate\Http\Request;
use Symfony\Component\HttpFoundation\Response;

/** Everyone in the `local` environment; elsewhere whoever the gate lets in or has the dashboard's password. */
final class Authorize
{
    public function __construct(
        private readonly Application $app,
        private readonly Gate $gate,
        private readonly Password $password,
    ) {}

    public function handle(Request $request, Closure $next): Response
    {
        $ability = (string) $this->app['config']->get('astrolab.dashboard.gate', 'viewAstrolab');

        if ($this->app->environment('local') || $this->gate->check($ability)
            || ($request->hasSession() && $this->password->signedIn($request->session()))) {
            return $next($request);
        }

        // Answered here and not thrown: an application's own error handling may turn a 403 into anything.
        return match (true) {
            $request->expectsJson(), $request->ajax() => new JsonResponse(['message' => 'Forbidden.'], 403),
            $this->password->isSet() && $request->hasSession() => new RedirectResponse(route('astrolab.sign-in', absolute: false)),
            default => SignInController::door(403, false),
        };
    }
}
