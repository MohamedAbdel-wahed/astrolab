<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Logs;
use Astrolab\Dashboard\Range;
use Illuminate\Contracts\View\View;
use Illuminate\Http\Request;

final class LogController
{
    public function __invoke(Request $request, Logs $logs, ?string $source = null): View
    {
        $sources = $logs->sources();
        abort_unless($source === null || in_array($source, $sources, true), 404);
        $source ??= $sources[0] ?? null;
        $range = Range::from($request->query('range'));

        return view('astrolab::logs', [
            'sources' => $sources,
            'source' => $source,
            'range' => $range,
            'panels' => $source === null ? [] : $logs->panels($source, $range),
        ]);
    }
}
