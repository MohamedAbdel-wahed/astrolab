<?php

declare(strict_types=1);

namespace Astrolab\Providers;

use Illuminate\Support\Facades\Gate;
use Illuminate\Support\ServiceProvider;

/**
 * The application's own provider extends this one (`app/Providers/AstrolabServiceProvider.php`,
 * published by astrolab:install) and says who may open the dashboard outside `local`.
 */
abstract class AstrolabApplicationServiceProvider extends ServiceProvider
{
    public function boot(): void
    {
        $this->gate();
    }

    /** Nobody, until the application says otherwise. */
    protected function gate(): void
    {
        Gate::define((string) config('astrolab.dashboard.gate', 'viewAstrolab'), static fn ($user): bool => false);
    }
}
