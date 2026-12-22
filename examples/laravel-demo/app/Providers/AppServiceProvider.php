<?php

namespace App\Providers;

use Illuminate\Contracts\Auth\Authenticatable;
use Illuminate\Support\Facades\Gate;
use Illuminate\Support\ServiceProvider;

class AppServiceProvider extends ServiceProvider
{
    public function boot(): void
    {
        // The demo has no login, so guests are let in on a local machine only. In a real app,
        // check the signed-in user here instead.
        Gate::define('viewAstrolab', fn (?Authenticatable $user = null): bool => $this->app->environment('local'));
    }
}
