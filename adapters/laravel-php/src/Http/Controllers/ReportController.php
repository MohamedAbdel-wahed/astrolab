<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\DashboardClient;
use Astrolab\Dashboard\Panel;
use Astrolab\Dashboard\Presenter;
use Astrolab\Dashboard\Range;
use Astrolab\Exceptions\UnknownReport;
use Astrolab\Reports\ReportRegistry;
use Illuminate\Contracts\View\View;
use Illuminate\Http\RedirectResponse;
use Illuminate\Http\Request;

final class ReportController
{
    /** Each report is asked for by the page itself, so that a slow one does not hold up the others. */
    public function index(Request $request, ReportRegistry $reports): View
    {
        return view('astrolab::reports.index', [
            'range' => Range::from($request->query('range')),
            'reports' => Panel::of(static function () use ($reports): array {
                $all = $reports->refresh();

                return $all === [] ? [] : ['reports' => $all, 'skipped' => $reports->skipped()];
            }),
        ]);
    }

    /** One report's result, for its card. Opened by hand, it leads to that card. */
    public function show(Request $request, string $report, DashboardClient $client, Presenter $presenter): View|RedirectResponse
    {
        $range = Range::from($request->query('range'));

        try {
            $query = $client->astrolab->report($report);
        } catch (UnknownReport) {
            abort(404);
        }

        if (! $request->ajax()) {
            return redirect()->to(route('astrolab.reports.index', ['range' => $range->key], false).'#'.$report);
        }

        return view('astrolab::reports.result', [
            'panel' => Panel::of(static fn (): array => $presenter->present($range->applyTo($query))),
        ]);
    }
}
