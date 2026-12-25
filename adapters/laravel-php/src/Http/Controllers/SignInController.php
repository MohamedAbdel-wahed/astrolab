<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Password;
use Illuminate\Cache\RateLimiter;
use Illuminate\Http\RedirectResponse;
use Illuminate\Http\Request;
use Illuminate\Http\Response;

/** Signing in with the dashboard's own password. */
final class SignInController
{
    private const TRIES = 5;

    public function __construct(private readonly Password $password, private readonly RateLimiter $limiter) {}

    public function show(): Response
    {
        return self::door($this->password->isSet() ? 200 : 403, $this->password->isSet());
    }

    public function store(Request $request): RedirectResponse|Response
    {
        if (! $this->password->isSet()) {
            return self::door(403, false);
        }

        $key = 'astrolab-sign-in:'.$request->ip();
        if ($this->limiter->tooManyAttempts($key, self::TRIES)) {
            return self::door(429, true, 'Too many tries. Wait a minute, then try again.');
        }

        $given = $request->input('password');
        if (! is_string($given) || ! $this->password->signIn($request->session(), $given)) {
            $this->limiter->hit($key);

            return self::door(422, true, 'That is not the password.');
        }
        $this->limiter->clear($key);

        return new RedirectResponse(route('astrolab.overview', absolute: false));
    }

    public function destroy(Request $request): RedirectResponse
    {
        if ($request->hasSession()) {
            $this->password->signOut($request->session());
        }

        return new RedirectResponse(route('astrolab.sign-in', absolute: false));
    }

    /** An answer and not an exception: the application's own error handling must not replace it. */
    public static function door(int $status, bool $password, ?string $error = null): Response
    {
        return new Response(view('astrolab::door', ['password' => $password, 'error' => $error])->render(), $status, ['Cache-Control' => 'no-store, private']);
    }
}
