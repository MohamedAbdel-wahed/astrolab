<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Contracts\AstrolabClient;

/** The client the dashboard asks. See DashboardServiceProvider for how it differs from the application's. */
final class DashboardClient
{
    public function __construct(public readonly AstrolabClient $astrolab) {}
}
