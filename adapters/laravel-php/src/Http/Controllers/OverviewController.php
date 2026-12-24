<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Logs;
use Astrolab\Dashboard\Overview;
use Astrolab\Dashboard\Range;
use Illuminate\Contracts\View\View;
use Illuminate\Http\Request;

final class OverviewController
{
    public function __invoke(Request $request, Overview $overview, Logs $logs): View
    {
        $event = $request->query('event');
        // The names track() accepts. Anything else cannot be an event.
        abort_unless($event === null || (is_string($event) && preg_match('/^[a-zA-Z_][a-zA-Z0-9_.]{0,63}$/D', $event) === 1), 404);
        $range = Range::from($request->query('range'));

        return view('astrolab::overview', ['range' => $range, 'event' => $event] + $overview->build($range, $event)
            + ['problems' => $event === null ? $logs->problems($range) : null]);
    }
}
