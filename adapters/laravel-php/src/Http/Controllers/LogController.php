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
        $nginx = $source !== null && $logs->nginx($source);
        $filter = LogFilter::from($request, $nginx);
        $chart = $source === null ? null : $logs->chart($source, $filter);

        return view('astrolab::logs', [
            'source' => $source,
            'label' => $source === null ? 'Logs' : $logs->label($source),
            'files' => $source === null ? '' : $logs->files($source),
            'nginx' => $nginx,
            // Every line of it is an error: colouring them all would point at none.
            'calm' => $source !== null && $logs->nginxErrors($source),
            'filter' => $filter,
            'timezone' => $logs->timezone,
            'chart' => $chart,
            'days' => $chart === null ? [] : $logs->days($chart, $filter),
            'sources' => array_combine($sources, array_map($logs->label(...), $sources)),
            'choices' => $source === null ? [] : $logs->choices($source, $filter, $chart),
            'list' => $source === null ? null : $logs->list($source, $filter),
            'slowest' => $source === null ? null : $logs->slowest($source, $filter),
            // Only the newest page changes by itself.
            'live' => $source !== null && $filter->cursor === null && ! $filter->grouped,
        ]);
    }

    public function show(Request $request, Logs $logs, string $source, string $id): Response
    {
        abort_unless(in_array($source, $logs->sources(), true), 404);
        $nginx = $logs->nginx($source);
        $entry = $logs->entry($source, $id);

        return response()->view('astrolab::log', [
            'label' => $logs->label($source),
            'nginx' => $nginx,
            'entry' => $entry,
            'reasons' => $nginx ? $logs->reasons($entry->data) : null,
            // A failed request has its own list of reasons instead.
            'around' => isset($entry->data['moment']) ? null : $logs->around($entry->data['at'] ?? null, $source, $id),
            'back' => route('astrolab.logs', ['source' => $source] + $request->query(), false),
            'timezone' => $logs->timezone,
        ], $entry->status === 'empty' ? 404 : 200);
    }
}
