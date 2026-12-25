<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\LogFilter;
use Astrolab\Dashboard\Logs;
use Illuminate\Contracts\View\View;
use Illuminate\Http\Request;
use Illuminate\Http\Response;

final class LogController
{
    public function index(Request $request, Logs $logs, ?string $source = null): View
    {
        $sources = $logs->sources();
        abort_unless($source === null || in_array($source, $sources, true), 404);
        $source ??= $sources[0] ?? null;
        $filter = LogFilter::from($request);
        $chart = $source === null ? null : $logs->chart($source, $filter);

        return view('astrolab::logs', [
            'source' => $source,
            'label' => $source === null ? 'Logs' : $logs->label($source),
            'files' => $source === null ? '' : $logs->files($source),
            // Every line of it is an error: colouring them all would point at none.
            'calm' => $source !== null && $logs->nginxErrors($source),
            'closed' => $source === null ? null : $logs->closed($source),
            'filter' => $filter,
            'timezone' => $logs->timezone,
            'chart' => $chart,
            'days' => $chart === null ? [] : $logs->days($chart, $filter),
            'choices' => $source === null ? [] : $logs->choices($filter, $chart),
            'list' => $source === null ? null : $logs->list($source, $filter),
            // Only the newest page changes by itself.
            'live' => $source !== null && $filter->page === 1 && ! $filter->grouped,
        ]);
    }

    public function show(Request $request, Logs $logs, string $source, string $id): Response
    {
        abort_unless(in_array($source, $logs->sources(), true), 404);
        $entry = $logs->entry($source, $id);

        return response()->view('astrolab::log', [
            'label' => $logs->label($source),
            'entry' => $entry,
            'around' => $logs->around($entry->data['at'] ?? null, $source, $id),
            'back' => route('astrolab.logs', ['source' => $source] + $request->query(), false),
            'timezone' => $logs->timezone,
        ], $entry->status === 'empty' ? 404 : 200);
    }
}
