<?php

namespace App\Http\Controllers;

use App\Demo\Panels;
use Inertia\Inertia;
use Inertia\Response;

class DashboardController
{
    public function __invoke(Panels $panels): Response
    {
        abort_unless((bool) config('astrolab.dashboard.enabled'), 404);

        // Deferred: the page renders at once and each panel loads (and can fail) on its own.
        return Inertia::render('Dashboard', [
            'revenue' => Inertia::defer(fn () => $panels->revenue(), 'revenue'),
            'funnel' => Inertia::defer(fn () => $panels->funnel(), 'funnel'),
            'retention' => Inertia::defer(fn () => $panels->retention(), 'retention'),
            'endpoints' => Inertia::defer(fn () => $panels->endpoints(), 'endpoints'),
        ]);
    }
}
