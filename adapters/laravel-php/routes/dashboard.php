<?php

declare(strict_types=1);

use Astrolab\Http\Controllers\AssetController;
use Astrolab\Http\Controllers\HealthController;
use Astrolab\Http\Controllers\LogController;
use Astrolab\Http\Controllers\OverviewController;
use Astrolab\Http\Controllers\ReportController;
use Astrolab\Support\Settings;
use Illuminate\Support\Facades\Route;

// Loaded by DashboardServiceProvider, which adds the path, the domain, the middleware and the
// `astrolab.` name prefix.
Route::get('/', OverviewController::class)->name('overview');
Route::get('/reports', [ReportController::class, 'index'])->name('reports.index');
Route::get('/reports/{report}', [ReportController::class, 'show'])->where('report', '[a-z0-9-]+')->name('reports.show');
if ((new Settings((array) config('astrolab')))->logsEnabled()) {
    Route::get('/logs/{source?}', [LogController::class, 'index'])->where('source', '[^/]+')->name('logs');
    Route::get('/logs/{source}/{id}', [LogController::class, 'show'])->where(['source' => '[^/]+', 'id' => '.+'])->name('logs.entry');
}
Route::get('/health', HealthController::class)->name('health');
Route::get('/assets/{file}', AssetController::class)->where('file', 'astrolab\.(css|js)')->name('asset');
